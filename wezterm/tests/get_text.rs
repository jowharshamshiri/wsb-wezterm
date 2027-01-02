//! `wsb-wezterm cli get-text` against a real `wsb-wezterm-mux-server`, on a
//! socket of its own: `cargo build -p wezterm-mux-server` first.
#![cfg(unix)]

mod common;

use common::Server;
use config::UnixDomain;
use mux::connui::ConnectionUI;
use wezterm_client::client::Client;

/// A pane of 40 by 10 cells whose program printed `lines` lines and waits.
fn printed(lines: usize) -> Server {
    let program =
        format!("i=0; while [ $i -lt {lines} ]; do i=$((i+1)); echo \"line $i.\"; done; exec cat");
    let server = Server::running(&["sh", "-c", &program]);
    server.wait_for_text(0, &format!("line {lines}."));
    server
}

/// What `get-text` prints of pane 0 with `args`, row by row.
fn get_text(server: &Server, args: &[&str]) -> Vec<String> {
    server
        .cli(&[&["get-text", "--pane-id", "0"], args].concat())
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect()
}

/// The lines `from` to `to` of the program, and `blank` blank rows.
fn lines(from: usize, to: usize, blank: usize) -> Vec<String> {
    let blank = std::iter::repeat(String::new()).take(blank);
    (from..=to)
        .map(|n| format!("line {n}."))
        .chain(blank)
        .collect()
}

/// What pane 0 shows, row by row: what a relay of it paints.
fn shown(server: &Server, last: &str) -> Vec<String> {
    let mut relay = server.relay(0, &[]);
    relay.expect_screen_showing(last);
    relay.shown().split('\n').map(str::to_string).collect()
}

fn resize(server: &Server, rows: usize) {
    server.cli(&[
        "resize-tab",
        "--pane-id",
        "0",
        "--cols",
        "40",
        "--rows",
        &rows.to_string(),
    ]);
}

#[test]
fn get_text_gives_the_rows_of_the_screen_and_no_other_also_after_a_resize() {
    let server = printed(30);
    assert_eq!(get_text(&server, &[]), lines(22, 30, 1));
    for rows in [6, 14] {
        resize(&server, rows);
        let text = get_text(&server, &[]);
        assert_eq!(text.len(), rows, "{:?}", text);
        assert_eq!(text, shown(&server, "line 30."));
    }

    // A screen that held all its program printed has no scrollback until it
    // is made smaller than that.
    let server = printed(8);
    assert_eq!(get_text(&server, &[]), lines(1, 8, 2));
    for rows in [12, 5, 10] {
        resize(&server, rows);
        let text = get_text(&server, &[]);
        assert_eq!(text.len(), rows, "{:?}", text);
        assert_eq!(text, shown(&server, "line 8."));
    }
}

#[test]
fn get_text_gives_the_rows_of_a_given_range_that_the_pane_has() {
    // Row 0 of the screen shows line 22, row 8 line 30, and row 9 is blank.
    let server = printed(30);
    for (args, expected) in [
        (
            &["--start-line", "2", "--end-line", "4"][..],
            lines(24, 26, 0),
        ),
        (&["--start-line", "0", "--end-line", "0"], lines(22, 22, 0)),
        (&["--end-line", "3"], lines(22, 25, 0)),
        (&["--start-line", "-2"], lines(20, 30, 1)),
        (
            &["--start-line", "-3", "--end-line", "-2"],
            lines(19, 20, 0),
        ),
        (&["--start-line", "-500"], lines(1, 30, 1)),
        // Past the last row there is nothing, and nothing before the start.
        (&["--start-line", "5", "--end-line", "40"], lines(27, 30, 1)),
        (&["--start-line", "30", "--end-line", "31"], vec![]),
        (&["--start-line", "5", "--end-line", "2"], vec![]),
        (&["--start-line", "30", "--escapes"], vec![]),
    ] {
        assert_eq!(get_text(&server, args), expected, "{:?}", args);
    }
}

#[test]
fn a_text_relay_gives_the_rows_of_the_screen_and_no_other() {
    let server = printed(30);
    let mut relay = server.relay_with(&["--text-of-panes"]);
    let text = relay.expect("text")["text"].as_str().unwrap().to_string();
    assert!(text.contains("line 22."), "{:?}", text);
    assert!(!text.contains("line 21."), "{:?}", text);
    let escapes = server.cli(&["get-text", "--pane-id", "0", "--escapes"]);
    assert_eq!(escapes.trim_end_matches('\n'), text.trim_end_matches('\n'));
}

#[test]
fn a_request_for_a_range_that_ends_before_it_starts_leaves_the_server_running() {
    let server = printed(30);
    let unix = UnixDomain {
        name: "t".to_string(),
        socket_path: Some(server.socket().to_path_buf()),
        no_serve_automatically: true,
        ..UnixDomain::default()
    };
    let client =
        Client::new_unix_domain(None, &unix, true, &mut ConnectionUI::new_headless(), true)
            .unwrap();
    // Row 21 is the first of the screen, which shows line 22.
    let rows = |lines: std::ops::Range<isize>| {
        let request = codec::GetLines {
            pane_id: 0,
            lines: vec![lines],
        };
        let response = smol::block_on(client.get_lines(request)).unwrap();
        let (lines, _) = response.lines.extract_data();
        lines.into_iter().map(|(row, _)| row).collect::<Vec<_>>()
    };
    assert_eq!(rows(26..28), [26, 27]);
    assert!(rows(26..24).is_empty());
    assert!(rows(26..0).is_empty());
    assert!(rows(500..3).is_empty());
    assert!(rows(21..21).is_empty());
    // A whole screen's rows that reach past the last are the bottom ones.
    assert_eq!(rows(23..33), (21..31).collect::<Vec<_>>());
    assert_eq!(get_text(&server, &[]), lines(22, 30, 1));
}
