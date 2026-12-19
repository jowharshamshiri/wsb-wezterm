use crate::sessionhandler::{PduSender, SessionHandler};
use anyhow::Context;
use async_ossl::AsyncSslStream;
use codec::{Connection, DecodedPdu, Event, Pdu};
use mux::pane::PaneId;
use mux::{Mux, MuxNotification};
use smol::Async;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wezterm_term::Alert;
use wezterm_uds::UnixStream;

#[cfg(unix)]
pub trait AsRawDesc: std::os::unix::io::AsRawFd + std::os::fd::AsFd {}
#[cfg(windows)]
pub trait AsRawDesc: std::os::windows::io::AsRawSocket + std::os::windows::io::AsSocket {}

impl AsRawDesc for UnixStream {}
impl AsRawDesc for AsyncSslStream {}

/// How many clients told that the server stops have not been sent that yet.
static STOP_NOTICES_OWED: AtomicUsize = AtomicUsize::new(0);

/// How many clients are still owed the server's notice that it stops
/// (`ServerStopping`): the server waits for each to be written before it
/// exits, so that every client hears why its panes close. A client that is
/// gone is owed nothing.
pub fn stop_notices_owed() -> usize {
    STOP_NOTICES_OWED.load(Ordering::SeqCst)
}

/// Held by a client's outbox from the server's stop notice reaching it until
/// that is written to the client, or the client is gone.
struct StopNoticeOwed;

impl StopNoticeOwed {
    fn new() -> Self {
        STOP_NOTICES_OWED.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for StopNoticeOwed {
    fn drop(&mut self) {
        STOP_NOTICES_OWED.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What waits to be sent to one client: replies in the order they came, the
/// notifications it is to be told of, each kept once, as the latest of its
/// kind, and the panes whose changes it has not been sent yet, each once
/// however often it changed. Nothing is written to the client while it has
/// not taken what was written before, and a pane's changes are worked out
/// only then: a client that reads slowly is sent the latest state, never a
/// backlog, and one that stops reading, as a paused program does, costs no
/// more than one of each.
#[derive(Default)]
struct Outbox {
    pdus: VecDeque<DecodedPdu>,
    notifications: VecDeque<MuxNotification>,
    changed_panes: VecDeque<PaneId>,
    changed: HashSet<PaneId>,
    /// The server's stop notice is kept or being written for the client.
    stop_notice: Option<StopNoticeOwed>,
    /// The session has ended: nothing more is kept for it.
    closed: bool,
}

impl Outbox {
    /// Keep `notification` for the client, in place of an older one it
    /// replaces; one that tells the client nothing is not kept.
    fn notify(&mut self, notification: MuxNotification) {
        if let MuxNotification::PaneOutput(pane_id) = notification {
            self.pane_changed(pane_id);
            return;
        }
        // The server stopping goes out as it is told, among the replies,
        // ahead of every pane change worked out after it: the client hears
        // it before any of its panes closes.
        if let MuxNotification::ServerStopping(signal) = notification {
            self.pdus.push_back(DecodedPdu {
                serial: 0,
                pdu: Pdu::ServerStopping(codec::ServerStopping { signal }),
            });
            self.stop_notice.get_or_insert_with(StopNoticeOwed::new);
            return;
        }
        if !tells_client(&notification) {
            return;
        }
        self.notifications
            .retain(|older| !replaces(&notification, older));
        self.notifications.push_back(notification);
    }

    fn pane_changed(&mut self, pane_id: PaneId) {
        if self.changed.insert(pane_id) {
            self.changed_panes.push_back(pane_id);
        }
    }

    fn next_changed_pane(&mut self) -> Option<PaneId> {
        let pane_id = self.changed_panes.pop_front()?;
        self.changed.remove(&pane_id);
        Some(pane_id)
    }
}

/// An outbox shared with the mux and the session's replies, and the bell that
/// tells the session something was put in it.
#[derive(Clone)]
struct Mailbox {
    outbox: Arc<Mutex<Outbox>>,
    bell: smol::channel::Sender<()>,
}

impl Mailbox {
    /// Put something in the outbox with `f`; false, and nothing put, once
    /// the session has ended.
    fn put(&self, f: impl FnOnce(&mut Outbox)) -> bool {
        {
            let mut outbox = self.outbox.lock().unwrap();
            if outbox.closed {
                return false;
            }
            f(&mut outbox);
        }
        // A full bell has been rung already.
        self.bell.try_send(()).ok();
        true
    }

    /// End the session: what was kept for it goes, a stop notice owed to it
    /// with the rest.
    fn close(&self) {
        *self.outbox.lock().unwrap() = Outbox {
            closed: true,
            ..Outbox::default()
        };
    }
}

pub async fn process<T>(stream: T) -> anyhow::Result<()>
where
    T: 'static,
    T: std::io::Read,
    T: std::io::Write,
    T: AsRawDesc,
    T: std::fmt::Debug,
    T: async_io::IoSafe,
{
    let stream = smol::Async::new(stream)?;
    process_async(stream).await
}

/// Serve one client: read its requests while writing what waits for it,
/// until it goes away. A client that stops reading is kept, however long it
/// pauses: what waits for it waits in its outbox.
pub async fn process_async<T>(stream: Async<T>) -> anyhow::Result<()>
where
    T: 'static,
    T: std::io::Read,
    T: std::io::Write,
    T: std::fmt::Debug,
    T: async_io::IoSafe,
{
    log::trace!("process_async called");

    let (bell, rung) = smol::channel::bounded::<()>(1);
    let mailbox = Mailbox {
        outbox: Arc::new(Mutex::new(Outbox::default())),
        bell,
    };

    let mut handler = SessionHandler::new(PduSender::new({
        let mailbox = mailbox.clone();
        move |pdu| {
            if mailbox.put(|outbox| outbox.pdus.push_back(pdu)) {
                Ok(())
            } else {
                Err(anyhow::anyhow!("the client is gone"))
            }
        }
    }));

    {
        // The session stays subscribed until it ends: its next notification
        // after that unsubscribes it.
        let mailbox = mailbox.clone();
        Mux::get().subscribe(move |n| mailbox.put(|outbox| outbox.notify(n)));
    }

    let mut connection = Connection::new(stream, None);
    let result = serve(&mut connection, &mut handler, &mailbox, &rung).await;
    mailbox.close();
    match result {
        Ok(()) => Ok(()),
        Err(err) if client_went_away(&err) => {
            log::debug!("{} went away: {:#}", handler.client_name(), err);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

async fn serve<S>(
    connection: &mut Connection<S>,
    handler: &mut SessionHandler,
    mailbox: &Mailbox,
    rung: &smol::channel::Receiver<()>,
) -> anyhow::Result<()>
where
    S: smol::io::AsyncRead + smol::io::AsyncWrite + Unpin,
{
    // The server's stop notice is queued on the connection: once all that
    // is queued is written, the client has it.
    let mut stop_notice_queued = false;
    loop {
        if stop_notice_queued && connection.pending() == 0 {
            stop_notice_queued = false;
            mailbox.outbox.lock().unwrap().stop_notice = None;
        }
        // What waits stays in the outbox, kept as its latest, until the
        // client has taken what was written before.
        if connection.pending() == 0 {
            let (pdus, notifications) = {
                let mut outbox = mailbox.outbox.lock().unwrap();
                (
                    std::mem::take(&mut outbox.pdus),
                    std::mem::take(&mut outbox.notifications),
                )
            };
            for decoded in pdus {
                if let Pdu::ServerStopping(_) = &decoded.pdu {
                    stop_notice_queued = true;
                }
                connection.send(&decoded.pdu, decoded.serial)?;
            }
            for notification in notifications {
                if let Some(pdu) = notification_pdu(notification, handler, mailbox) {
                    connection.send(&pdu, 0)?;
                }
            }
        }
        if connection.pending() == 0 {
            let changed = mailbox.outbox.lock().unwrap().next_changed_pane();
            if let Some(pane_id) = changed {
                // Its changes go into the outbox, to be sent next time round.
                handler.push_pane_changes(pane_id)?;
                continue;
            }
        }
        match connection.next(rung.recv()).await? {
            Event::Pdu(decoded) => handler.process_one(*decoded),
            Event::Drained => {}
            Event::Other(rang) => {
                rang.context("the session's bell closed while the session runs")?;
            }
        }
    }
}

/// The PDU that tells the client of `notification`, if one does; a pane's
/// output and alerts go with the pane's next changes instead.
fn notification_pdu(
    notification: MuxNotification,
    handler: &mut SessionHandler,
    mailbox: &Mailbox,
) -> Option<Pdu> {
    match notification {
        MuxNotification::PaneOutput(pane_id) => {
            mailbox.outbox.lock().unwrap().pane_changed(pane_id);
            None
        }
        MuxNotification::Alert { pane_id, alert } => {
            handler.per_pane(pane_id).lock().unwrap().alert(alert);
            mailbox.outbox.lock().unwrap().pane_changed(pane_id);
            None
        }
        MuxNotification::PaneRemoved(pane_id) => {
            Some(Pdu::PaneRemoved(codec::PaneRemoved { pane_id }))
        }
        MuxNotification::AssignClipboard {
            pane_id,
            selection,
            clipboard,
        } => Some(Pdu::SetClipboard(codec::SetClipboard {
            pane_id,
            clipboard,
            selection,
        })),
        MuxNotification::TabAddedToWindow { tab_id, window_id } => {
            Some(Pdu::TabAddedToWindow(codec::TabAddedToWindow {
                tab_id,
                window_id,
            }))
        }
        MuxNotification::WindowWorkspaceChanged(window_id) => {
            let workspace = Mux::get()
                .get_window(window_id)
                .map(|w| w.get_workspace().to_string())?;
            Some(Pdu::WindowWorkspaceChanged(codec::WindowWorkspaceChanged {
                window_id,
                workspace,
            }))
        }
        MuxNotification::PaneFocused(pane_id) => {
            Some(Pdu::PaneFocused(codec::PaneFocused { pane_id }))
        }
        MuxNotification::TabLayoutChanged(tab_id) => {
            Some(Pdu::TabLayoutChanged(codec::TabLayoutChanged { tab_id }))
        }
        MuxNotification::TabTitleChanged { tab_id, title } => {
            Some(Pdu::TabTitleChanged(codec::TabTitleChanged {
                tab_id,
                title,
            }))
        }
        MuxNotification::WindowTitleChanged { window_id, title } => {
            Some(Pdu::WindowTitleChanged(codec::WindowTitleChanged {
                window_id,
                title,
            }))
        }
        MuxNotification::TabVarChanged {
            tab_id,
            name,
            value,
        } => Some(Pdu::TabVarChanged(codec::TabVarChanged {
            tab_id,
            name,
            value,
        })),
        MuxNotification::WindowVarChanged {
            window_id,
            name,
            value,
        } => Some(Pdu::WindowVarChanged(codec::WindowVarChanged {
            window_id,
            name,
            value,
        })),
        MuxNotification::WorkspaceRenamed {
            old_workspace,
            new_workspace,
        } => Some(Pdu::RenameWorkspace(codec::RenameWorkspace {
            old_workspace,
            new_workspace,
        })),
        // Put among the replies as it is told (`Outbox::notify`).
        MuxNotification::ServerStopping(_) => None,
        MuxNotification::PaneAdded(_)
        | MuxNotification::SaveToDownloads { .. }
        | MuxNotification::WindowRemoved(_)
        | MuxNotification::WindowCreated(_)
        | MuxNotification::WindowInvalidated(_)
        | MuxNotification::ActiveWorkspaceChanged(_)
        | MuxNotification::Empty => None,
    }
}

/// Whether the client is told of `notification` at all (`notification_pdu`).
fn tells_client(notification: &MuxNotification) -> bool {
    match notification {
        MuxNotification::PaneOutput(_)
        | MuxNotification::Alert { .. }
        | MuxNotification::PaneRemoved(_)
        | MuxNotification::AssignClipboard { .. }
        | MuxNotification::TabAddedToWindow { .. }
        | MuxNotification::WindowWorkspaceChanged(_)
        | MuxNotification::PaneFocused(_)
        | MuxNotification::TabLayoutChanged(_)
        | MuxNotification::TabTitleChanged { .. }
        | MuxNotification::WindowTitleChanged { .. }
        | MuxNotification::TabVarChanged { .. }
        | MuxNotification::WindowVarChanged { .. }
        | MuxNotification::WorkspaceRenamed { .. } => true,
        // Put among the replies as it is told (`Outbox::notify`).
        MuxNotification::ServerStopping(_)
        | MuxNotification::PaneAdded(_)
        | MuxNotification::SaveToDownloads { .. }
        | MuxNotification::WindowRemoved(_)
        | MuxNotification::WindowCreated(_)
        | MuxNotification::WindowInvalidated(_)
        | MuxNotification::ActiveWorkspaceChanged(_)
        | MuxNotification::Empty => false,
    }
}

/// Whether `newer` tells the client all that `older` did: both say the
/// latest state of the same thing (a title, a variable, the focused pane, a
/// clipboard), or ask it to look again at the same tab, or tell it of the
/// same pane's end or the same kind of alert of a pane.
fn replaces(newer: &MuxNotification, older: &MuxNotification) -> bool {
    use MuxNotification as N;
    match (newer, older) {
        (N::TabTitleChanged { tab_id: a, .. }, N::TabTitleChanged { tab_id: b, .. }) => a == b,
        (
            N::WindowTitleChanged { window_id: a, .. },
            N::WindowTitleChanged { window_id: b, .. },
        ) => a == b,
        (
            N::TabVarChanged {
                tab_id: a, name: x, ..
            },
            N::TabVarChanged {
                tab_id: b, name: y, ..
            },
        ) => a == b && x == y,
        (
            N::WindowVarChanged {
                window_id: a,
                name: x,
                ..
            },
            N::WindowVarChanged {
                window_id: b,
                name: y,
                ..
            },
        ) => a == b && x == y,
        (N::PaneFocused(_), N::PaneFocused(_)) => true,
        (N::TabLayoutChanged(a), N::TabLayoutChanged(b)) => a == b,
        (N::TabAddedToWindow { tab_id: a, .. }, N::TabAddedToWindow { tab_id: b, .. }) => a == b,
        (N::WindowWorkspaceChanged(a), N::WindowWorkspaceChanged(b)) => a == b,
        (
            N::AssignClipboard {
                pane_id: a,
                selection: x,
                ..
            },
            N::AssignClipboard {
                pane_id: b,
                selection: y,
                ..
            },
        ) => a == b && x == y,
        (N::PaneRemoved(a), N::PaneRemoved(b)) => a == b,
        (
            N::Alert {
                pane_id: a,
                alert: x,
            },
            N::Alert {
                pane_id: b,
                alert: y,
            },
        ) => a == b && alert_replaces(x, y),
        _ => false,
    }
}

/// Whether the alert `newer` of a pane tells the client all that `older`
/// did: the same kind, and for a user variable the same variable.
pub(crate) fn alert_replaces(newer: &Alert, older: &Alert) -> bool {
    match (newer, older) {
        (Alert::SetUserVar { name: a, .. }, Alert::SetUserVar { name: b, .. }) => a == b,
        (newer, older) => std::mem::discriminant(newer) == std::mem::discriminant(older),
    }
}

/// Whether `err` says the client closed its end, which is how a client
/// leaves.
fn client_went_away(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|err| {
            matches!(
                err.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
            )
        })
}

#[cfg(test)]
mod test {
    use super::*;
    use wezterm_term::ClipboardSelection;

    fn kept(notifications: Vec<MuxNotification>) -> Outbox {
        let mut outbox = Outbox::default();
        for notification in notifications {
            outbox.notify(notification);
        }
        outbox
    }

    fn described(outbox: &Outbox) -> Vec<String> {
        outbox
            .notifications
            .iter()
            .map(|n| format!("{:?}", n))
            .collect()
    }

    #[test]
    fn a_title_or_variable_set_again_is_kept_once_as_its_latest_value() {
        let mut notifications = vec![];
        for i in 0..1000 {
            notifications.push(MuxNotification::TabTitleChanged {
                tab_id: 1,
                title: format!("t{i}"),
            });
            notifications.push(MuxNotification::TabVarChanged {
                tab_id: 1,
                name: "a".to_string(),
                value: Some(format!("v{i}")),
            });
            notifications.push(MuxNotification::WindowTitleChanged {
                window_id: 2,
                title: format!("w{i}"),
            });
            notifications.push(MuxNotification::WindowVarChanged {
                window_id: 2,
                name: "b".to_string(),
                value: Some(format!("x{i}")),
            });
        }
        let outbox = kept(notifications);
        assert_eq!(
            described(&outbox),
            vec![
                format!(
                    "{:?}",
                    MuxNotification::TabTitleChanged {
                        tab_id: 1,
                        title: "t999".to_string()
                    }
                ),
                format!(
                    "{:?}",
                    MuxNotification::TabVarChanged {
                        tab_id: 1,
                        name: "a".to_string(),
                        value: Some("v999".to_string())
                    }
                ),
                format!(
                    "{:?}",
                    MuxNotification::WindowTitleChanged {
                        window_id: 2,
                        title: "w999".to_string()
                    }
                ),
                format!(
                    "{:?}",
                    MuxNotification::WindowVarChanged {
                        window_id: 2,
                        name: "b".to_string(),
                        value: Some("x999".to_string())
                    }
                ),
            ]
        );
    }

    #[test]
    fn notifications_of_different_things_are_each_kept_in_order() {
        let outbox = kept(vec![
            MuxNotification::TabTitleChanged {
                tab_id: 1,
                title: "one".to_string(),
            },
            MuxNotification::TabTitleChanged {
                tab_id: 2,
                title: "two".to_string(),
            },
            MuxNotification::TabVarChanged {
                tab_id: 1,
                name: "a".to_string(),
                value: None,
            },
            MuxNotification::TabVarChanged {
                tab_id: 1,
                name: "b".to_string(),
                value: None,
            },
            MuxNotification::AssignClipboard {
                pane_id: 3,
                selection: ClipboardSelection::Clipboard,
                clipboard: None,
            },
            MuxNotification::AssignClipboard {
                pane_id: 3,
                selection: ClipboardSelection::PrimarySelection,
                clipboard: None,
            },
            MuxNotification::PaneRemoved(4),
            MuxNotification::PaneRemoved(5),
            MuxNotification::WorkspaceRenamed {
                old_workspace: "a".to_string(),
                new_workspace: "b".to_string(),
            },
            MuxNotification::WorkspaceRenamed {
                old_workspace: "b".to_string(),
                new_workspace: "c".to_string(),
            },
        ]);
        assert_eq!(outbox.notifications.len(), 10, "{:?}", described(&outbox));
    }

    #[test]
    fn a_later_notification_of_the_same_thing_moves_to_the_back() {
        let outbox = kept(vec![
            MuxNotification::PaneFocused(1),
            MuxNotification::TabLayoutChanged(7),
            MuxNotification::PaneFocused(2),
            MuxNotification::TabLayoutChanged(7),
        ]);
        assert_eq!(
            described(&outbox),
            vec![
                format!("{:?}", MuxNotification::PaneFocused(2)),
                format!("{:?}", MuxNotification::TabLayoutChanged(7)),
            ]
        );
    }

    #[test]
    fn an_alert_is_kept_once_per_pane_kind_and_user_variable() {
        let mut notifications = vec![];
        for i in 0..100 {
            for pane_id in [1, 2] {
                notifications.push(MuxNotification::Alert {
                    pane_id,
                    alert: Alert::Bell,
                });
                notifications.push(MuxNotification::Alert {
                    pane_id,
                    alert: Alert::WindowTitleChanged(format!("w{i}")),
                });
                for name in ["x", "y"] {
                    notifications.push(MuxNotification::Alert {
                        pane_id,
                        alert: Alert::SetUserVar {
                            name: name.to_string(),
                            value: format!("{i}"),
                        },
                    });
                }
            }
        }
        let outbox = kept(notifications);
        // Per pane: a bell, its latest title, and each variable's latest value.
        assert_eq!(outbox.notifications.len(), 8, "{:?}", described(&outbox));
        assert!(described(&outbox)
            .iter()
            .any(|n| n.contains("w99") && n.contains("pane_id: 2")));
        assert!(!described(&outbox).iter().any(|n| n.contains("w98")));
    }

    #[test]
    fn output_is_kept_as_the_panes_that_changed_and_notifications_that_tell_nothing_are_not_kept() {
        let mut notifications = vec![];
        for _ in 0..1000 {
            notifications.push(MuxNotification::PaneOutput(1));
            notifications.push(MuxNotification::PaneOutput(2));
            notifications.push(MuxNotification::PaneAdded(3));
            notifications.push(MuxNotification::WindowCreated(4));
            notifications.push(MuxNotification::WindowInvalidated(4));
            notifications.push(MuxNotification::Empty);
        }
        let mut outbox = kept(notifications);
        assert!(outbox.notifications.is_empty(), "{:?}", described(&outbox));
        assert_eq!(outbox.next_changed_pane(), Some(1));
        assert_eq!(outbox.next_changed_pane(), Some(2));
        assert_eq!(outbox.next_changed_pane(), None);
    }

    #[test]
    fn a_panes_alerts_waiting_to_be_sent_are_kept_once_per_kind() {
        let mut per_pane = crate::sessionhandler::PerPane::default();
        for i in 0..100 {
            per_pane.alert(Alert::Bell);
            per_pane.alert(Alert::PaletteChanged);
            per_pane.alert(Alert::TabTitleChanged(Some(format!("t{i}"))));
        }
        assert_eq!(per_pane.waiting_alerts().len(), 3);
        assert_eq!(
            per_pane.waiting_alerts()[2],
            Alert::TabTitleChanged(Some("t99".to_string()))
        );
    }

    /// The server stopping is put among the replies as it is told, where the
    /// changes of the panes it then closes follow it: the client hears it
    /// before any pane closes, even if a pane's earlier change and a
    /// notification wait to be sent.
    #[test]
    fn the_server_stopping_is_sent_ahead_of_every_pane_change_after_it() {
        let signal = mux::pane_end::SignalSeen {
            number: libc::SIGTERM,
            sender: Some(4242),
            lineage: vec![],
        };
        let mut outbox = kept(vec![
            MuxNotification::PaneOutput(1),
            MuxNotification::TabLayoutChanged(7),
            MuxNotification::ServerStopping(signal.clone()),
        ]);
        assert_eq!(outbox.pdus.len(), 1);
        assert_eq!(
            outbox.pdus[0].pdu,
            Pdu::ServerStopping(codec::ServerStopping { signal })
        );
        assert_eq!(outbox.pdus[0].serial, 0, "it answers no request");
        assert_eq!(
            described(&outbox),
            vec![format!("{:?}", MuxNotification::TabLayoutChanged(7))],
            "it is no notification to be replaced or kept as its latest"
        );
        assert_eq!(outbox.next_changed_pane(), Some(1));
    }
}
