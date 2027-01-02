//! A window's mirror of a pane, in this process, of a real
//! `wsb-wezterm-mux-server` on a socket of its own: `cargo build -p
//! wezterm-mux-server` first.
#![cfg(unix)]

mod common;

use common::{Server, PRINTER, WAIT};
use config::UnixDomain;
use mux::client::ClientRole;
use mux::domain::Domain;
use mux::pane::Pane;
use mux::Mux;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wezterm_client::domain::{ClientDomain, ClientDomainConfig};
use wezterm_client::pane::ClientPane;
use wezterm_term::StableRowIndex;

/// The pane's rows as the mirror gives them now; it asks the server for those
/// it does not hold.
fn rows(pane: &ClientPane, rows: Range<StableRowIndex>) -> Vec<String> {
    let (_, lines) = pane.get_lines(rows);
    lines
        .iter()
        .map(|line| line.as_str().trim_end().to_string())
        .collect()
}

/// Waits until `done`.
async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "never {}", what);
        smol::Timer::after(Duration::from_millis(5)).await;
    }
}

async fn scroll_through(server: Server) {
    let remote = server.panes()[0]["pane_id"].as_u64().unwrap();
    let domain = Arc::new(ClientDomain::new(
        ClientDomainConfig::Unix(UnixDomain {
            name: "t".to_string(),
            socket_path: Some(server.socket().to_path_buf()),
            no_serve_automatically: true,
            ..UnixDomain::default()
        }),
        ClientRole::Gui,
    ));
    let as_domain: Arc<dyn Domain> = domain.clone();
    Mux::get().add_domain(&as_domain);
    as_domain.attach(None).await.unwrap();
    let local = domain.remote_to_local_pane_id(remote as usize).unwrap();
    let pane = Mux::get().get_pane(local).unwrap();
    let pane = pane.downcast_ref::<ClientPane>().unwrap();

    // The round sets the pane's background, so the server sends the palette.
    server.print_round(remote, 1);
    wait_until("told the pane's new background", || {
        pane.palette().background.to_rgb_string() == "#102030"
    })
    .await;

    // Row 0 shows what was typed; line N of the round is row N.
    let line = |row: StableRowIndex| format!("round 1 line {row}.");
    for top in (1..=491).step_by(10) {
        let expected: Vec<String> = (top..top + 10).map(line).collect();
        wait_until("shown the rows scrolled to", || {
            rows(pane, top..top + 10) == expected
        })
        .await;
    }
    assert_eq!(pane.lines_held(), 200, "`scrollback_lines` is 200");

    assert_eq!(
        rows(pane, 1..2),
        [""],
        "the first row scrolled past is held no more"
    );
    wait_until("sent that row again", || rows(pane, 1..2) == [line(1)]).await;
    assert_eq!(pane.lines_held(), 200);
}

#[test]
fn a_windows_mirror_holds_scrollback_lines_and_asks_again_for_an_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("window.lua");
    std::fs::write(&config, "return { scrollback_lines = 200 }\n").unwrap();
    config::common_init(Some(&config.into_os_string()), &[], false).unwrap();
    let server = Server::running(&["sh", "-c", PRINTER]);

    Mux::set_mux(&Arc::new(Mux::new(None)));
    let executor = promise::spawn::SimpleExecutor::new();
    let done = Rc::new(Cell::new(false));
    promise::spawn::spawn({
        let done = Rc::clone(&done);
        async move {
            scroll_through(server).await;
            done.set(true);
        }
    })
    .detach();
    while !done.get() {
        executor.tick().unwrap();
    }
}
