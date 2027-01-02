use crate::domain::ClientInner;
use crate::pane::mousestate::MouseState;
use crate::pane::renderable::{hydrate_lines, Mirrored, RenderableInner, RenderableState};
use anyhow::bail;
use async_trait::async_trait;
use codec::*;
use config::configuration;
use config::keyassignment::ScrollbackEraseMode;
use mux::client::ClientRole;
use mux::domain::DomainId;
use mux::pane::{
    alloc_pane_id, CachePolicy, CloseReason, ForEachPaneLogicalLine, LogicalLine, Pane, PaneId,
    Pattern, SearchResult, WithPaneLines,
};
use mux::renderable::{RenderableDimensions, StableCursorPosition};
use mux::tab::TabId;
use mux::{Mux, MuxNotification};
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};
use rangeset::RangeSet;
use ratelim::RateLimiter;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;
use termwiz::input::KeyEvent;
use termwiz::surface::SequenceNo;
use url::Url;
use wezterm_dynamic::Value;
use wezterm_term::color::ColorPalette;
use wezterm_term::{
    Alert, Clipboard, KeyCode, KeyModifiers, Line, MouseEvent, Progress, StableRowIndex,
    TerminalConfiguration, TerminalSize,
};

pub struct ClientPane {
    client: Arc<ClientInner>,
    local_pane_id: PaneId,
    pub remote_pane_id: PaneId,
    pub remote_tab_id: TabId,
    pub renderable: Mutex<RenderableState>,
    configured_palette: Mutex<ColorPalette>,
    palette: Mutex<ColorPalette>,
    application_palette: Mutex<bool>,
    writer: Mutex<PaneWriter>,
    mouse: Arc<Mutex<MouseState>>,
    clipboard: Mutex<Option<Arc<dyn Clipboard>>>,
    mouse_grabbed: Mutex<bool>,
    alt_screen_active: Mutex<bool>,
    ignore_next_kill: Mutex<bool>,
    user_vars: Mutex<HashMap<String, String>>,
    config: Mutex<Option<Arc<dyn TerminalConfiguration>>>,
    unseen_output: Mutex<bool>,
    progress: Mutex<Progress>,
    resizes: Arc<Mutex<Resizes>>,
}

/// The sizes this client asks the server to give a pane alone in its tab
/// (`resize_request`). They are sent one at a time, the next only once the
/// server has applied the last, and only the most recent size waits to be
/// sent: requests sent together could be applied in any order, and an earlier
/// size could be the one the pane is left at.
struct Resizes {
    /// The size most recently asked for.
    wanted: TerminalSize,
    /// The size the server last applied at our request in this run of
    /// requests; None while none has been.
    applied: Option<TerminalSize>,
    in_flight: bool,
    /// Who waits for the requests in flight to end (`resize_request`): told
    /// how, once no request is left to send.
    waiters: Vec<smol::channel::Sender<Result<(), String>>>,
}

impl Resizes {
    /// No request is in flight any more; `outcome` is how the last ended.
    fn settle(&mut self, outcome: Result<(), String>) {
        self.in_flight = false;
        for waiter in self.waiters.drain(..) {
            waiter.try_send(outcome.clone()).ok();
        }
    }
}

/// Send `resizes.wanted` until the server has applied it, one request at a time.
async fn send_resizes(
    client: Arc<ClientInner>,
    remote_tab_id: TabId,
    remote_pane_id: PaneId,
    resizes: Arc<Mutex<Resizes>>,
) {
    loop {
        let size = {
            let mut state = resizes.lock();
            if Some(state.wanted) == state.applied {
                state.settle(Ok(()));
                return;
            }
            state.wanted
        };
        let result = client
            .client
            .resize(Resize {
                containing_tab_id: remote_tab_id,
                pane_id: remote_pane_id,
                size,
            })
            .await;
        let mut state = resizes.lock();
        match result {
            Ok(_) => state.applied = Some(size),
            Err(err) => {
                let message = format!("resizing remote pane {remote_pane_id} to {size:?}: {err:#}");
                log::error!("{message}");
                state.settle(Err(message));
                return;
            }
        }
    }
}

impl ClientPane {
    /// Sends a paste to the server's pane, as `send_paste` does. The future
    /// ends once the server has taken it, or with why it did not; requests
    /// sent one after the other's end reach the pane in that order.
    pub fn paste_request(&self, text: &str) -> impl Future<Output = anyhow::Result<()>> + 'static {
        {
            let renderable = self.renderable.lock();
            let mut inner = renderable.inner.borrow_mut();
            inner.predict_from_paste(text);
            inner.update_last_send();
        }
        let client = Arc::clone(&self.client);
        let pane_id = self.remote_pane_id;
        let data = text.to_owned();
        async move {
            client
                .client
                .send_paste(SendPaste { pane_id, data })
                .await?;
            Ok(())
        }
    }

    /// Sends a key press to the server's pane, as `key_down` does; the future
    /// ends as `paste_request`'s does.
    pub fn key_down_request(
        &self,
        key: KeyCode,
        mods: KeyModifiers,
    ) -> impl Future<Output = anyhow::Result<()>> + 'static {
        let input_serial;
        {
            let renderable = self.renderable.lock();
            let mut inner = renderable.inner.borrow_mut();
            inner.input_serial = InputSerial::now();
            input_serial = inner.input_serial;
            inner.predict_from_key_event(key, mods);
            inner.update_last_send();
        }
        let client = Arc::clone(&self.client);
        let pane_id = self.remote_pane_id;
        async move {
            client
                .client
                .key_down(SendKeyDown {
                    pane_id,
                    event: KeyEvent {
                        key,
                        modifiers: mods,
                    },
                    input_serial,
                })
                .await?;
            Ok(())
        }
    }

    /// Sends a mouse event to the server's pane. Unlike `mouse_event`, which
    /// merges the moves and wheel turns it has not sent yet, it sends the
    /// event as it is; the future ends as `paste_request`'s does.
    pub fn mouse_event_request(
        &self,
        event: MouseEvent,
    ) -> impl Future<Output = anyhow::Result<()>> + 'static {
        self.renderable.lock().inner.borrow_mut().update_last_send();
        let client = Arc::clone(&self.client);
        let pane_id = self.remote_pane_id;
        async move {
            client
                .client
                .mouse_event(SendMouseEvent { pane_id, event })
                .await?;
            Ok(())
        }
    }

    /// Asks the server to size the pane, and so its tab, which must hold no
    /// other pane: a pane of a tab with others is sized by the tab's layout,
    /// and the server refuses it. The future ends once no size is left to
    /// send, or with why the last request failed.
    pub fn resize_request(
        &self,
        size: TerminalSize,
    ) -> anyhow::Result<impl Future<Output = anyhow::Result<()>> + 'static> {
        self.resize(size)?;
        let mut resizes = self.resizes.lock();
        resizes.wanted = size;
        if !resizes.in_flight {
            resizes.applied = None;
            resizes.in_flight = true;
            promise::spawn::spawn(send_resizes(
                Arc::clone(&self.client),
                self.remote_tab_id,
                self.remote_pane_id,
                Arc::clone(&self.resizes),
            ))
            .detach();
        }
        drop(resizes);
        Ok(self.resizes_sent())
    }

    /// Ends once no size asked of the pane is left to send to the server,
    /// with why the last request failed if it did: at once when none is.
    pub fn resizes_sent(&self) -> impl Future<Output = anyhow::Result<()>> + 'static {
        let waiting = {
            let mut resizes = self.resizes.lock();
            if resizes.in_flight {
                let (tx, rx) = smol::channel::bounded(1);
                resizes.waiters.push(tx);
                Some(rx)
            } else {
                None
            }
        };
        async move {
            match waiting {
                None => Ok(()),
                Some(rx) => rx
                    .recv()
                    .await
                    .map_err(|_| anyhow::anyhow!("the client stopped resizing the pane"))?
                    .map_err(anyhow::Error::msg),
            }
        }
    }

    pub fn new(
        client: &Arc<ClientInner>,
        remote_tab_id: TabId,
        remote_pane_id: PaneId,
        size: TerminalSize,
        title: &str,
    ) -> Self {
        let local_pane_id = alloc_pane_id();
        let writer = PaneWriter {
            client: Arc::clone(client),
            remote_pane_id,
        };

        let mouse = Arc::new(Mutex::new(MouseState::new(
            remote_pane_id,
            client.client.clone(),
        )));

        let fetch_limiter =
            RateLimiter::new(|config| config.ratelimit_mux_line_prefetches_per_second);

        let render = RenderableState {
            inner: RefCell::new(RenderableInner::new(
                client,
                remote_pane_id,
                local_pane_id,
                RenderableDimensions {
                    cols: size.cols as _,
                    viewport_rows: size.rows as _,
                    scrollback_rows: size.rows as _,
                    physical_top: 0,
                    scrollback_top: 0,
                    dpi: size.dpi,
                    pixel_width: size.pixel_width,
                    pixel_height: size.pixel_height,
                    reverse_video: false,
                },
                title,
                fetch_limiter,
                match client.role {
                    ClientRole::Gui | ClientRole::Command => Mirrored::Scrollback,
                    // A relay says which panes it draws (`mirror_screen`).
                    ClientRole::Relay => Mirrored::Nothing,
                },
            )),
        };

        let config = configuration();
        let palette: ColorPalette = config.resolved_palette.clone().into();

        // A GUI advises the server of its palette preference; a client
        // that shows no windows leaves the pane's palette to them.
        if client.role == ClientRole::Gui {
            promise::spawn::spawn({
                let palette = palette.clone();
                let client = Arc::clone(client);
                async move {
                    client
                        .client
                        .set_configured_palette_for_pane(SetPalette {
                            pane_id: remote_pane_id,
                            palette,
                        })
                        .await
                }
            })
            .detach();
        }

        Self {
            client: Arc::clone(client),
            mouse,
            remote_pane_id,
            local_pane_id,
            remote_tab_id,
            application_palette: Mutex::new(false),
            renderable: Mutex::new(render),
            writer: Mutex::new(writer),
            configured_palette: Mutex::new(palette.clone()),
            palette: Mutex::new(palette),
            clipboard: Mutex::new(None),
            mouse_grabbed: Mutex::new(false),
            alt_screen_active: Mutex::new(false),
            // The server made the pane at this size.
            resizes: Arc::new(Mutex::new(Resizes {
                wanted: size,
                applied: Some(size),
                in_flight: false,
                waiters: vec![],
            })),
            ignore_next_kill: Mutex::new(false),
            unseen_output: Mutex::new(false),
            user_vars: Mutex::new(HashMap::new()),
            config: Mutex::new(None),
            progress: Mutex::new(Progress::default()),
        }
    }

    /// Keeps the lines of the pane's screen from now on, and while the client
    /// shows the rows from `view_top` instead, scrolled back, of a screen of
    /// those, and no other: for a relay, which keeps none until it draws the
    /// pane.
    pub fn mirror_screen(&self, view_top: Option<StableRowIndex>) {
        let renderable = self.renderable.lock();
        renderable.inner.borrow_mut().mirror_screen(view_top);
    }

    /// Keeps no line of the pane from now on.
    pub fn mirror_nothing(&self) {
        self.renderable.lock().inner.borrow_mut().mirror_nothing();
    }

    /// How many of the pane's lines the client holds.
    pub fn lines_held(&self) -> usize {
        self.renderable.lock().inner.borrow().lines_held()
    }

    pub async fn process_unilateral(&self, pdu: Pdu) -> anyhow::Result<()> {
        match pdu {
            Pdu::GetPaneRenderChangesResponse(mut delta) => {
                *self.mouse_grabbed.lock() = delta.mouse_grabbed;
                *self.alt_screen_active.lock() = delta.alt_screen_active;

                let bonus_lines = std::mem::take(&mut delta.bonus_lines);
                let mirrors_nothing = self.renderable.lock().inner.borrow().mirrors_nothing();
                let bonus_lines = if mirrors_nothing {
                    vec![]
                } else {
                    hydrate_lines(Arc::clone(&self.client), delta.pane_id, bonus_lines).await
                };

                self.renderable
                    .lock()
                    .inner
                    .borrow_mut()
                    .apply_changes_to_surface(delta, bonus_lines);
            }
            Pdu::SetClipboard(SetClipboard {
                clipboard,
                selection,
                ..
            }) => match self.clipboard.lock().as_ref() {
                Some(clip) => {
                    log::debug!(
                        "Pdu::SetClipboard pane={} remote={} {:?} {:?}",
                        self.local_pane_id,
                        self.remote_pane_id,
                        selection,
                        clipboard
                    );
                    clip.set_contents(selection, clipboard)?;
                }
                None => {
                    log::error!("ClientPane: Ignoring SetClipboard request {:?}", clipboard);
                }
            },
            Pdu::SetPalette(SetPalette { palette, .. }) => {
                *self.application_palette.lock() = palette != *self.configured_palette.lock();

                *self.palette.lock() = palette;
                let mux = Mux::get();
                self.renderable.lock().inner.borrow_mut().make_all_stale();
                mux.notify(MuxNotification::Alert {
                    pane_id: self.local_pane_id,
                    alert: Alert::PaletteChanged,
                });
            }
            Pdu::NotifyAlert(NotifyAlert { alert, .. }) => {
                let mux = Mux::get();
                match &alert {
                    Alert::SetUserVar { name, value } => {
                        self.user_vars.lock().insert(name.clone(), value.clone());
                    }
                    Alert::OutputSinceFocusLost => {
                        *self.unseen_output.lock() = true;
                        mux.notify(MuxNotification::Alert {
                            pane_id: self.local_pane_id,
                            alert: Alert::OutputSinceFocusLost,
                        });
                    }
                    Alert::Progress(progress) => {
                        *self.progress.lock() = progress.clone();
                        mux.notify(MuxNotification::Alert {
                            pane_id: self.local_pane_id,
                            alert: Alert::Progress(progress.clone()),
                        });
                    }
                    _ => {}
                }
                mux.notify(MuxNotification::Alert {
                    pane_id: self.local_pane_id,
                    alert,
                });
            }
            Pdu::PaneRemoved(PaneRemoved { pane_id }) => {
                log::trace!("remote pane {} has been removed", pane_id);
                self.renderable.lock().inner.borrow_mut().dead = true;
                let mux = Mux::get();
                mux.prune_dead_windows();

                self.client.expire_stale_mappings();
            }
            Pdu::PaneFocused(PaneFocused { pane_id }) => {
                // We get here whenever the pane focus is changed on the
                // server. That might be due to the user here in the GUI
                // doing things, or it may be due to a "remote"
                // `wsb-wezterm cli activate-pane-direction` or similar call
                // from some other actor.
                // The latter case is the important one: it is desirable
                // for the focus change to be reflected locally after it
                // has been changed on the server, so we work to apply
                // it here.
                log::trace!("advised of remote pane focus: {pane_id}");

                let mux = Mux::get();
                if let Err(err) = mux.focus_pane_and_containing_tab(self.local_pane_id) {
                    log::error!("Error reconciling remote PaneFocused notification: {err:#}");
                }
            }
            _ => bail!("unhandled unilateral pdu: {:?}", pdu),
        };
        Ok(())
    }

    pub fn remote_pane_id(&self) -> TabId {
        self.remote_pane_id
    }

    /// Arrange to suppress the next Pane::kill call.
    /// This is a bit of a hack that we use when closing a window;
    /// our Domain::local_window_is_closing impl calls this for each
    /// ClientPane in the window so that closing a window effectively
    /// "detaches" the window so that reconnecting later will resume
    /// from where they left off.
    /// It isn't perfect.
    pub fn ignore_next_kill(&self) {
        *self.ignore_next_kill.lock() = true;
    }
}

#[async_trait(?Send)]
impl Pane for ClientPane {
    fn pane_id(&self) -> PaneId {
        self.local_pane_id
    }

    fn get_metadata(&self) -> Value {
        let renderable = self.renderable.lock();
        let inner = renderable.inner.borrow();

        let mut map: BTreeMap<Value, Value> = BTreeMap::new();
        map.insert(
            Value::String("is_tardy".to_string()),
            Value::Bool(inner.is_tardy()),
        );
        map.insert(
            Value::String("since_last_response_ms".to_string()),
            Value::U64(inner.last_recv_time.elapsed().as_millis() as u64),
        );

        Value::Object(map.into())
    }

    fn get_cursor_position(&self) -> StableCursorPosition {
        self.renderable.lock().get_cursor_position()
    }

    fn get_dimensions(&self) -> RenderableDimensions {
        self.renderable.lock().get_dimensions()
    }

    fn with_lines_mut(&self, lines: Range<StableRowIndex>, with_lines: &mut dyn WithPaneLines) {
        mux::pane::impl_with_lines_via_get_lines(self, lines, with_lines);
    }

    fn for_each_logical_line_in_stable_range_mut(
        &self,
        lines: Range<StableRowIndex>,
        for_line: &mut dyn ForEachPaneLogicalLine,
    ) {
        mux::pane::impl_for_each_logical_line_via_get_logical_lines(self, lines, for_line);
    }

    fn get_lines(&self, lines: Range<StableRowIndex>) -> (StableRowIndex, Vec<Line>) {
        self.renderable.lock().get_lines(lines)
    }

    fn get_logical_lines(&self, lines: Range<StableRowIndex>) -> Vec<LogicalLine> {
        mux::pane::impl_get_logical_lines_via_get_lines(self, lines)
    }

    fn get_current_seqno(&self) -> SequenceNo {
        self.renderable.lock().get_current_seqno()
    }

    fn get_changed_since(
        &self,
        lines: Range<StableRowIndex>,
        seqno: SequenceNo,
    ) -> RangeSet<StableRowIndex> {
        self.renderable.lock().get_changed_since(lines, seqno)
    }

    fn set_clipboard(&self, clipboard: &Arc<dyn Clipboard>) {
        self.clipboard.lock().replace(Arc::clone(clipboard));
    }

    fn get_title(&self) -> String {
        let renderable = self.renderable.lock();
        let inner = renderable.inner.borrow();
        inner.title.clone()
    }

    fn get_progress(&self) -> Progress {
        self.progress.lock().clone()
    }

    fn send_paste(&self, text: &str) -> anyhow::Result<()> {
        promise::spawn::spawn(self.paste_request(text)).detach();
        Ok(())
    }

    fn reader(&self) -> anyhow::Result<Option<Box<dyn std::io::Read + Send>>> {
        Ok(None)
    }

    fn writer(&self) -> MappedMutexGuard<'_, dyn std::io::Write> {
        MutexGuard::map(self.writer.lock(), |writer| {
            let w: &mut dyn std::io::Write = writer;
            w
        })
    }

    fn set_zoomed(&self, zoomed: bool) {
        let render = self.renderable.lock();
        let mut inner = render.inner.borrow_mut();
        let client = Arc::clone(&self.client);
        let remote_pane_id = self.remote_pane_id;
        let remote_tab_id = self.remote_tab_id;
        // Invalidate any cached rows on a resize
        inner.make_all_stale();
        promise::spawn::spawn(async move {
            client
                .client
                .set_zoomed(SetPaneZoomed {
                    containing_tab_id: remote_tab_id,
                    pane_id: remote_pane_id,
                    zoomed,
                })
                .await
        })
        .detach();
        inner.update_last_send();
    }

    /// Shows the pane at `size` until the server's next update says its
    /// size, and asks the server nothing: the server's tab sizes its panes by
    /// its layout, and the mirror tab asks it for the tab's size and dividers
    /// (`mux::tab::TabMirror`). `resize_request` asks the server to size a
    /// pane alone in its tab.
    fn resize(&self, size: TerminalSize) -> anyhow::Result<()> {
        let render = self.renderable.lock();
        let mut inner = render.inner.borrow_mut();

        let cols = size.cols as usize;
        let rows = size.rows as usize;

        if inner.dimensions.cols != cols
            || inner.dimensions.viewport_rows != rows
            || inner.dimensions.pixel_width != size.pixel_width
            || inner.dimensions.pixel_height != size.pixel_height
        {
            let dimensions = RenderableDimensions {
                cols,
                viewport_rows: rows,
                pixel_width: size.pixel_width,
                pixel_height: size.pixel_height,
                ..inner.dimensions
            };
            inner.resized(dimensions);
        }
        Ok(())
    }

    async fn search(
        &self,
        pattern: Pattern,
        range: Range<StableRowIndex>,
        limit: Option<u32>,
    ) -> anyhow::Result<Vec<SearchResult>> {
        match self
            .client
            .client
            .search_scrollback(SearchScrollbackRequest {
                pane_id: self.remote_pane_id,
                pattern,
                range,
                limit,
            })
            .await
        {
            Ok(SearchScrollbackResponse { results }) => Ok(results),
            Err(e) => Err(e),
        }
    }

    fn key_down(&self, key: KeyCode, mods: KeyModifiers) -> anyhow::Result<()> {
        promise::spawn::spawn(self.key_down_request(key, mods)).detach();
        Ok(())
    }

    fn key_up(&self, _key: KeyCode, _mods: KeyModifiers) -> anyhow::Result<()> {
        // TODO: decide how to handle key_up for mux client
        Ok(())
    }

    fn kill(&self) {
        let mut ignore = self.ignore_next_kill.lock();
        if *ignore {
            *ignore = false;
            return;
        }
        let client = Arc::clone(&self.client);
        let remote_pane_id = self.remote_pane_id;
        let local_domain_id = self.client.local_domain_id;
        // What this client closed, as its own multiplexer kept it: the pane
        // itself unless a tab or window of it was closed.
        let why = Mux::get()
            .pane_end(self.local_pane_id)
            .and_then(|end| end.closed)
            .map(|closed| closed.why)
            .unwrap_or(mux::pane_end::ClosedFor::Pane);

        // We only want to ask the server to kill the pane if the user
        // explicitly requested it to die.
        // Domain detaching can implicitly call Pane::kill on the panes
        // in the domain, so we need to check here whether the domain is
        // in the detached state; if so then we must skip sending the
        // kill to the server.
        let mut send_kill = true;

        {
            let mux = Mux::get();
            if let Some(client_domain) = mux.get_domain(local_domain_id) {
                if client_domain.state() == mux::domain::DomainState::Detached {
                    send_kill = false;
                }
            }
        }

        if send_kill {
            // Held until the server answers: closing a GUI's last window
            // empties its multiplexer, and an empty multiplexer ends the GUI
            // unless an activity holds it, which would end it before the
            // server was asked to close the panes of that window.
            let activity = mux::activity::Activity::new();
            promise::spawn::spawn(async move {
                let _activity = activity;
                client
                    .client
                    .kill_pane(KillPane {
                        pane_id: remote_pane_id,
                        why,
                    })
                    .await
            })
            .detach();
        }
    }

    fn mouse_event(&self, event: MouseEvent) -> anyhow::Result<()> {
        self.mouse.lock().append(event);
        if MouseState::next(Arc::clone(&self.mouse)) {
            self.renderable.lock().inner.borrow_mut().update_last_send();
        }
        Ok(())
    }

    fn is_dead(&self) -> bool {
        self.renderable.lock().inner.borrow().dead
    }

    fn palette(&self) -> ColorPalette {
        self.palette.lock().clone()
    }

    fn domain_id(&self) -> DomainId {
        self.client.local_domain_id
    }

    fn is_mouse_grabbed(&self) -> bool {
        *self.mouse_grabbed.lock()
    }

    fn is_alt_screen_active(&self) -> bool {
        *self.alt_screen_active.lock()
    }

    fn get_current_working_dir(&self, _policy: CachePolicy) -> Option<Url> {
        self.renderable.lock().inner.borrow().working_dir.clone()
    }

    fn focus_changed(&self, focused: bool) {
        if focused {
            self.advise_focus();
            *self.unseen_output.lock() = false;
        }
    }

    fn erase_scrollback(&self, erase_mode: ScrollbackEraseMode) {
        let client = Arc::clone(&self.client);
        let remote_pane_id = self.remote_pane_id;
        promise::spawn::spawn(async move {
            client
                .client
                .erase_scrollback(EraseScrollbackRequest {
                    pane_id: remote_pane_id,
                    erase_mode,
                })
                .await
        })
        .detach();
    }

    fn advise_focus(&self) {
        let mut focused_pane = self.client.focused_remote_pane_id.lock().unwrap();
        if *focused_pane != Some(self.remote_pane_id) {
            focused_pane.replace(self.remote_pane_id);
            let client = Arc::clone(&self.client);
            let remote_pane_id = self.remote_pane_id;
            promise::spawn::spawn(async move {
                client
                    .client
                    .set_focused_pane_id(SetFocusedPane {
                        pane_id: remote_pane_id,
                    })
                    .await
            })
            .detach();
        }
    }

    fn has_unseen_output(&self) -> bool {
        *self.unseen_output.lock()
    }

    fn can_close_without_prompting(&self, reason: CloseReason) -> bool {
        match reason {
            CloseReason::Window => true,
            CloseReason::Tab => false,
            CloseReason::Pane => false,
        }
    }

    fn copy_user_vars(&self) -> HashMap<String, String> {
        self.user_vars.lock().clone()
    }

    fn set_config(&self, config: Arc<dyn TerminalConfiguration>) {
        let palette = config.color_palette();
        // If the application running in the pane hasn't changed the
        // palette through escape sequences, speculatively adopt the
        // new palette so that it updates with the lowest latency.
        if !*self.application_palette.lock() {
            *self.palette.lock() = palette.clone();
        }
        *self.configured_palette.lock() = palette.clone();

        // and now send the color palette to the server
        let client = Arc::clone(&self.client);
        let remote_pane_id = self.remote_pane_id;
        promise::spawn::spawn(async move {
            client
                .client
                .set_configured_palette_for_pane(SetPalette {
                    pane_id: remote_pane_id,
                    palette,
                })
                .await
        })
        .detach();
        self.config.lock().replace(config);
    }

    fn get_config(&self) -> Option<Arc<dyn TerminalConfiguration>> {
        self.config.lock().clone()
    }
}

struct PaneWriter {
    client: Arc<ClientInner>,
    remote_pane_id: TabId,
}

impl std::io::Write for PaneWriter {
    fn write(&mut self, data: &[u8]) -> Result<usize, std::io::Error> {
        promise::spawn::block_on(self.client.client.write_to_pane(WriteToPane {
            pane_id: self.remote_pane_id,
            data: data.to_vec(),
        }))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, format!("{}", e)))?;
        Ok(data.len())
    }

    fn flush(&mut self) -> Result<(), std::io::Error> {
        Ok(())
    }
}
