//! The multiplexer server's start-up and a stop, through one interlock: the
//! phase start-up is in, and what each event does in it, are what
//! `wezterm_mux_server_formal::interlock` decides, proved in Lean.
//!
//! The server opens its first panes after it listens: its configuration's
//! `mux-startup` event, then the program it was given. Each such spawn asks
//! the interlock first ([`begin`]) and tells it when its panes are in the
//! multiplexer ([`spawned`]). A stop ([`stop`]) that arrives while the server
//! is not opening panes may close every pane at once; one that arrives
//! during a spawn waits until it is over; and once a stop has arrived, no
//! spawn begins. So a stop never leaves a pane spawned that it does not
//! close, and every pane it closes keeps the end the server records for it.
//!
//! Only a server's own start-up takes the interlock ([`install`]); a
//! multiplexer that has none, such as the one a GUI runs, reports no
//! start-up ([`report`]).

use anyhow::{anyhow, bail};
use codec::{Startup, StartupState};
use mux::pane::PaneId;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use wezterm_mux_server_formal::interlock::{self, Act, Event, Phase, Report};

struct Held {
    phase: Phase,
    /// The pane of the program the server was given, once start-up is done.
    pane: Option<PaneId>,
}

struct Interlock {
    held: Mutex<Held>,
    changed: Condvar,
}

impl Interlock {
    fn hold(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

static INTERLOCK: OnceLock<Interlock> = OnceLock::new();

/// Make this process's start-up go through the interlock: called once, by
/// the server, before it listens or takes over its stop signals.
pub fn install() -> anyhow::Result<()> {
    INTERLOCK
        .set(Interlock {
            held: Mutex::new(Held {
                phase: Phase::Starting,
                pane: None,
            }),
            changed: Condvar::new(),
        })
        .map_err(|_| anyhow!("the server's start-up interlock is installed twice"))
}

fn installed() -> anyhow::Result<&'static Interlock> {
    INTERLOCK
        .get()
        .ok_or_else(|| anyhow!("this process's start-up has no interlock: the server installs it before it listens"))
}

/// Take `event` in `held`, failing on one the interlock refuses: the
/// server's start-up calls these in an order the interlock admits, so a
/// refusal is a defect of the caller.
fn take(lock: &Interlock, held: &mut Held, event: Event) -> anyhow::Result<Act> {
    let (phase, act) = interlock::step(held.phase.clone(), event.clone());
    if act == Act::Refuse {
        bail!(
            "the server's start-up cannot take {event:?} while it is {:?}",
            held.phase
        );
    }
    held.phase = phase;
    lock.changed.notify_all();
    Ok(act)
}

/// The server is about to open panes: whether it opens them. It opens none
/// once a stop has arrived.
pub fn begin() -> anyhow::Result<bool> {
    let lock = installed()?;
    let mut held = lock.hold();
    match take(lock, &mut held, Event::Begin)? {
        Act::Spawn => Ok(true),
        Act::Skip => Ok(false),
        act => bail!("the server's start-up answered a spawn with {act:?}"),
    }
}

/// The panes the server was opening are in the multiplexer, or it failed to
/// open them; `last` when that ends start-up, with `pane` the pane of the
/// program it was given, if it opened one. Returns whether a stop waited for
/// this spawn: it closes the panes now, and the server is stopping.
pub fn spawned(last: bool, pane: Option<PaneId>) -> anyhow::Result<bool> {
    let lock = installed()?;
    let mut held = lock.hold();
    if last {
        held.pane = pane;
    }
    match take(lock, &mut held, Event::Spawned { last })? {
        Act::Nothing => Ok(false),
        Act::Close => Ok(true),
        act => bail!("the server's start-up answered the end of a spawn with {act:?}"),
    }
}

/// A stop arrived. Returns once the server may close every pane it has:
/// at once, or, during a spawn, once that spawn is over. Returns false for a
/// stop that arrives once the server is stopping already, which changes
/// nothing.
pub fn stop() -> anyhow::Result<bool> {
    let lock = installed()?;
    let mut held = lock.hold();
    match take(lock, &mut held, Event::Stop)? {
        Act::Close => Ok(true),
        Act::Wait => {
            while held.phase != Phase::Stopped {
                held = lock
                    .changed
                    .wait(held)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            Ok(true)
        }
        Act::Nothing => Ok(false),
        act => bail!("the server's start-up answered a stop with {act:?}"),
    }
}

/// What the server says of its start-up: where it is, and the pane of the
/// program it was given once it opened it; none where this process's
/// start-up takes no interlock.
pub fn report() -> Option<Startup> {
    let lock = INTERLOCK.get()?;
    let held = lock.hold();
    Some(Startup {
        state: match interlock::report(held.phase.clone()) {
            Report::Starting => StartupState::Starting,
            Report::Started => StartupState::Started,
            Report::Stopping => StartupState::Stopping,
        },
        pane_id: held.pane,
    })
}
