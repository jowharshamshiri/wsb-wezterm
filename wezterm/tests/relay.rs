//! `wsb-wezterm cli relay` against a real `wsb-wezterm-mux-server`, on a socket of
//! its own. The server is the one built beside this crate's `wsb-wezterm`:
//! `cargo build -p wezterm-mux-server` first.
#![cfg(unix)]

mod common;

use common::{Server, PRINTER, WAIT};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[test]
fn a_relay_mirrors_a_pane_and_types_into_it() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);

    let hello = relay.expect("hello");
    assert_eq!(
        (hello["cols"].as_u64(), hello["rows"].as_u64()),
        (Some(40), Some(10))
    );
    assert_eq!(hello["palette"]["ansi"].as_array().unwrap().len(), 16);
    assert_eq!(hello["title"], "cat");
    assert_eq!(hello["sized_by_input"], false);

    let clients: Vec<Value> =
        serde_json::from_str(&server.cli(&["list-clients", "--format", "json"])).unwrap();
    assert_eq!(
        clients
            .iter()
            .map(|c| c["role"].clone())
            .collect::<Vec<_>>(),
        vec![json!("relay")]
    );

    // The terminal echoes what is typed, and cat prints it again.
    relay.send(json!({"t": "text", "text": "hi"}));
    relay.send(json!({"t": "key", "key": "Enter"}));
    relay.expect_screen_showing("hi\nhi");

    relay.send(json!({"t": "repaint"}));
    let repaint = relay.expect("screen");
    assert!(repaint["data"].as_str().unwrap().contains("\u{1b}[2J"));
}

#[test]
fn a_relay_never_resizes_a_pane_it_was_not_given() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);
    relay.expect("hello");
    relay.send(json!({"t": "resize", "cols": 20, "rows": 5}));
    let error = relay.expect("error");
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("--sized-by-input"));
    assert_eq!(server.panes()[0]["size"]["cols"], 40);
}

#[test]
fn a_relay_sized_by_input_resizes_its_pane() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &["--sized-by-input"]);
    assert_eq!(relay.expect("hello")["sized_by_input"], true);
    relay.send(json!({"t": "resize", "cols": 30, "rows": 6}));
    let size = relay.expect("size");
    assert_eq!(
        (size["cols"].as_u64(), size["rows"].as_u64()),
        (Some(30), Some(6))
    );
    assert_eq!(server.panes()[0]["size"]["cols"], 30);
}

#[test]
fn a_relay_refuses_what_is_not_an_event_and_keeps_going() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);
    relay.expect("hello");
    relay.send(json!({"t": "exec", "command": "true"}));
    assert!(relay.expect("error")["message"]
        .as_str()
        .unwrap()
        .contains("not a relay event"));
    relay.send(json!({"t": "key", "key": "a", "mods": "LEADER"}));
    relay.expect("error");
    relay.send(json!({"t": "text", "text": "ok"}));
    relay.expect_screen_showing("ok");
}

#[test]
fn a_relay_ends_with_its_pane() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);
    relay.expect("hello");
    server.cli(&["kill-pane", "--pane-id", &pane.to_string()]);
    relay.expect("exit");
    assert!(relay.child.wait().unwrap().success());
}

#[test]
fn a_relay_ends_when_its_input_does() {
    let server = Server::start();
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);
    relay.expect("hello");
    relay.stdin.take();
    assert!(relay.child.wait().unwrap().success());
    assert_eq!(server.panes().len(), 1, "the pane outlives its relay");
}

#[test]
fn a_relay_for_a_pane_that_does_not_exist_fails() {
    let server = Server::start();
    let mut relay = server.relay(999, &[]);
    let error = relay.expect("error");
    assert!(error["message"].as_str().unwrap().contains("no pane 999"));
    assert!(!relay.child.wait().unwrap().success());
}

#[test]
fn a_relay_whose_input_ends_delivers_what_it_was_given_first_in_order() {
    // The program in the pane takes bracketed pastes and records the bytes it
    // reads, raw, until it has as many as a paste of "hello\nworld" and an
    // Enter make.
    let expected = "\u{1b}[200~hello\nworld\u{1b}[201~\r";
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("record");
    let script = format!(
        "stty raw -echo; printf '\\033[?2004hready'; head -c {} > '{}'; sleep 60",
        expected.len(),
        record.display()
    );
    let server = Server::running(&["sh", "-c", &script]);
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    server.wait_for_text(pane, "ready");

    // The input ends as soon as the paste and the Enter are written, before
    // the relay has so much as said hello.
    let mut relay = server.relay(pane, &[]);
    relay.send(json!({"t": "paste", "text": "hello\nworld"}));
    relay.send(json!({"t": "key", "key": "Enter"}));
    relay.stdin.take();
    let status = relay.child.wait().unwrap();
    assert!(status.success(), "the relay exited with {}", status);

    let deadline = Instant::now() + WAIT;
    loop {
        let got = std::fs::read(&record).unwrap_or_default();
        if got.len() >= expected.len() {
            assert_eq!(String::from_utf8_lossy(&got), expected);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the pane received only {:?}",
            String::from_utf8_lossy(&got)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The `text` event of pane `pane`, from a text relay: its text, and when
/// the relay asked for it.
fn text_of(relay: &mut common::Relay, pane: u64, showing: &str) -> (String, u64) {
    let event = relay.expect_where(&format!("text of pane {pane} showing {showing:?}"), |event| {
        event["t"] == "text"
            && event["pane"] == pane
            && event["text"].as_str().is_some_and(|text| text.contains(showing))
    });
    (event["text"].as_str().unwrap().to_string(), event["read_at_ms"].as_u64().unwrap())
}

/// Now, in milliseconds since the Unix epoch.
fn millis_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

#[test]
fn a_text_relay_sends_each_panes_styled_text_then_only_a_changed_one() {
    let server = Server::running(&["sh", "-c", "printf '\\033[2mfaint\\033[0m plain'; exec cat"]);
    let first = server.panes()[0]["pane_id"].as_u64().unwrap();
    server.wait_for_text(first, "plain");
    let out = server.cli(&["spawn", "--pane-id", &first.to_string(), "--", "cat"]);
    let second: u64 = out.trim().parse().unwrap();
    let mut relay = server.relay_with(&["--text-of-panes"]);

    let (text, _) = text_of(&mut relay, first, "plain");
    assert!(
        text.contains("\u{1b}[0;2mfaint"),
        "the escapes that style it come with it: {:?}",
        text
    );
    text_of(&mut relay, second, "");
    let clients: Vec<Value> =
        serde_json::from_str(&server.cli(&["list-clients", "--format", "json"])).unwrap();
    assert_eq!(clients.len(), 1, "one client follows every pane: {:?}", clients);

    let sending = millis_now();
    server.cli(&["send-text", "--pane-id", &second.to_string(), "--no-paste", "hello\r"]);
    let (_, read_at_ms) = text_of(&mut relay, second, "hello");
    assert!(
        read_at_ms >= sending,
        "a screen showing the text was asked for after it was sent: {} < {}",
        read_at_ms,
        sending
    );
    let later = relay.events_within(Duration::from_secs(2));
    assert!(
        later.iter().all(|event| event["pane"] == second),
        "a pane that did not change is not sent again: {:?}",
        later
    );
}

#[test]
fn a_text_relay_says_a_pane_is_gone_and_takes_no_input() {
    let server = Server::start();
    let first = server.panes()[0]["pane_id"].as_u64().unwrap();
    let out = server.cli(&["spawn", "--pane-id", &first.to_string(), "--", "cat"]);
    let second: u64 = out.trim().parse().unwrap();
    let mut relay = server.relay_with(&["--text-of-panes"]);
    text_of(&mut relay, first, "");
    text_of(&mut relay, second, "");

    server.cli(&["kill-pane", "--pane-id", &second.to_string()]);
    let gone = relay.expect("gone");
    assert_eq!(gone["pane"], second);

    relay.send(json!({"t": "text", "text": "hi"}));
    assert!(relay.expect("error")["message"].as_str().unwrap().contains("takes no input"));
    assert_eq!(server.panes().len(), 1, "the relay goes on with the panes there are");
    relay.stdin.take();
    assert!(relay.child.wait().unwrap().success());
}

#[test]
fn a_relay_holds_no_line_it_does_not_draw() {
    let server = Server::running(&["sh", "-c", PRINTER]);
    let drawn = server.panes()[0]["pane_id"].as_u64().unwrap();
    let id = drawn.to_string();
    let out = server.cli(&["spawn", "--pane-id", &id, "--", "sh", "-c", PRINTER]);
    let other: u64 = out.trim().parse().unwrap();

    let mut layout = server.relay_with(&["--tab-of-pane", &id, "--layout-only"]);
    layout.expect("layout");
    let mut text = server.relay_with(&["--text-of-panes"]);
    text_of(&mut text, other, "");
    let mut pane = server.relay(drawn, &[]);
    pane.expect("hello");
    let mut tab = server.relay_with(&["--tab-of-pane", &id]);
    tab.expect("hello");

    // More lines than `scrollback_lines`, which is 3500, each round seen by
    // the relays on its own.
    for round in 1..=8 {
        server.print_round(drawn, round);
        pane.expect_screen_showing(&format!("round {round} line 500."));
        server.print_round(other, round);
    }
    text_of(&mut text, other, "round 8 line 500.");

    let none = BTreeMap::from([(drawn, 0), (other, 0)]);
    assert_eq!(layout.lines_held(), none, "a layout-only relay");
    assert_eq!(text.lines_held(), none, "a text relay");
    // The pane's screen is 10 rows.
    let screen = BTreeMap::from([(drawn, 10), (other, 0)]);
    assert_eq!(pane.lines_held(), screen, "a pane's relay");
    assert_eq!(tab.lines_held(), screen, "a tab's relay");
}

#[test]
fn a_relay_scrolled_back_shows_the_scrollback_while_the_pane_prints_on() {
    let server = Server::running(&["sh", "-c", PRINTER]);
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    server.print_round(pane, 1);
    let mut relay = server.relay(pane, &[]);
    relay.expect_screen_showing("round 1 line 500.");

    relay.send(json!({"t": "scroll", "rows": 100}));
    relay.expect_screen_showing("round 1 line 395.");
    server.print_round(pane, 2);
    relay.send(json!({"t": "repaint"}));
    relay.expect_where("repaint", |event| {
        event["t"] == "screen" && event["data"].as_str().unwrap().contains("\u{1b}[2J")
    });
    relay.expect_screen_showing("round 1 line 395.");

    relay.send(json!({"t": "bottom"}));
    relay.expect_screen_showing("round 2 line 500.");
    relay.send(json!({"t": "scroll", "rows": 300}));
    relay.expect_screen_showing("round 2 line 195.");
    let held = relay.lines_held()[&pane];
    assert!(
        (10..=20).contains(&held),
        "the pane's screen and the rows scrolled back to, 10 rows each, not {}",
        held
    );
}
