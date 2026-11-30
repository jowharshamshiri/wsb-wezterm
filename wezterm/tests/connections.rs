//! A client's connection to a real `wsb-wezterm-mux-server`, on a socket of
//! its own, as the multiplexer protocol has it: a client may send while
//! replies are on their way to it, and one that stops reading stalls no
//! other client. The server is the one built beside this crate's
//! `wsb-wezterm`: `cargo build -p wezterm-mux-server` first.
#![cfg(unix)]

mod common;

use codec::{ClientKind, DecodedPdu, Pdu, Ping, SetClientId};
use common::{Server, WAIT};
use mux::client::{ClientId, ClientRole};
use serde_json::Value;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// How long a client waits on a server that answers nothing (the client's
/// own limit), which a server waits on a client far longer than.
const STALL_LIMIT: Duration = Duration::from_secs(30);

fn encode(pdu: Pdu, serial: u64) -> Vec<u8> {
    let mut bytes = vec![];
    pdu.encode(&mut bytes, serial).unwrap();
    bytes
}

/// The clients the server lists with this test process's pid: the raw
/// connections the test made itself.
fn own_clients(server: &Server) -> Vec<Value> {
    let clients: Vec<Value> =
        serde_json::from_str(&server.cli(&["list-clients", "--format", "json"])).unwrap();
    clients
        .into_iter()
        .filter(|c| c["pid"].as_u64() == Some(std::process::id() as u64))
        .collect()
}

#[test]
fn a_client_sending_while_its_replies_wait_is_read_and_answered() {
    let server = Server::start();
    let stream = UnixStream::connect(server.socket()).unwrap();

    // A client that writes its requests one after another and reads the
    // replies after: far more of both than the socket holds either way, so
    // the server must read while its replies wait to be written.
    const PINGS: u64 = 300_000;
    let mut requests = vec![];
    for serial in 1..=PINGS {
        requests.extend(encode(Pdu::Ping(Ping {}), serial));
    }
    let mut writer = stream.try_clone().unwrap();
    let (sent, written) = channel();
    std::thread::spawn(move || sent.send(writer.write_all(&requests)));
    written
        .recv_timeout(WAIT)
        .unwrap_or_else(|_| {
            panic!(
                "the server stopped reading the client's requests while its replies waited: \
                 {} bytes of pings were not taken in {:?}",
                PINGS * 3,
                WAIT
            )
        })
        .unwrap();

    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut replies = BufReader::new(stream);
    for serial in 1..=PINGS {
        let DecodedPdu { serial: got, pdu } = Pdu::decode(&mut replies)
            .unwrap_or_else(|err| panic!("reply {} of {}: {:#}", serial, PINGS, err));
        assert_eq!((got, pdu.pdu_name()), (serial, "Pong"));
    }
    // The server still answers others.
    assert_eq!(server.panes().len(), 1);
}

#[test]
fn a_client_that_stops_reading_stalls_no_other_and_is_kept_until_it_closes() {
    // A pane that prints without pause, as a busy session does, and gives
    // itself a new long title each line: every client is sent its changes
    // and told of each title.
    let server = Server::sized(
        80,
        24,
        &[
            "sh",
            "-c",
            "t=$(printf '%0500d' 0); while :; do printf '\\033]0;%s %s\\007' $RANDOM \"$t\"; \
             echo \"$RANDOM $RANDOM $RANDOM\"; done",
        ],
    );
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();
    let mut relay = server.relay(pane, &[]);
    relay.expect("hello");

    // A client that says who it is, and then reads nothing more, as one
    // that is paused does.
    let mut stalled = UnixStream::connect(server.socket()).unwrap();
    stalled
        .write_all(&encode(
            Pdu::SetClientId(SetClientId {
                client_id: ClientId::new(),
                kind: ClientKind::Client(ClientRole::Command),
            }),
            1,
        ))
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while own_clients(&server).is_empty() {
        assert!(
            Instant::now() < deadline,
            "the server never listed the client"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let stalled_at = Instant::now();
    std::thread::sleep(Duration::from_secs(3));
    let settled = resident_kb(&server);

    // While it holds what the server sent it unread, for longer than a
    // client waits on a server, the others are answered and kept up to
    // date, the server keeps it, and what waits for it, each title once,
    // leaves the server's memory where it was.
    const BOUND_KB: u64 = 64 * 1024;
    while stalled_at.elapsed() < STALL_LIMIT + Duration::from_secs(5) {
        let started = Instant::now();
        assert_eq!(server.panes().len(), 1);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the server took {:?} to list its panes",
            started.elapsed()
        );
        relay.expect("screen");
        let now = resident_kb(&server);
        assert!(
            now.saturating_sub(settled) < BOUND_KB,
            "the server grew from {} kB to {} kB in {:?} while a client read nothing",
            settled,
            now,
            stalled_at.elapsed()
        );
        assert_eq!(
            own_clients(&server).len(),
            1,
            "the server let go of a client that read nothing for {:?}",
            stalled_at.elapsed()
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    // Once it closes its end, the server lets it go at once.
    drop(stalled);
    let closed_at = Instant::now();
    while !own_clients(&server).is_empty() {
        assert!(
            closed_at.elapsed() < Duration::from_secs(5),
            "the server still lists a client {:?} after it closed its connection",
            closed_at.elapsed()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    relay.expect("screen");
}

/// A client that connects again says who it is from its new connection
/// while its old one may still be ending: the old one ending leaves the new
/// one listed.
#[test]
fn a_client_listed_from_a_new_connection_stays_listed_when_its_old_one_ends() {
    let server = Server::start();
    let client_id = ClientId::new();
    let say_who = |stream: &mut UnixStream| {
        stream
            .write_all(&encode(
                Pdu::SetClientId(SetClientId {
                    client_id: client_id.clone(),
                    kind: ClientKind::Client(ClientRole::Command),
                }),
                1,
            ))
            .unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let DecodedPdu { serial, pdu } =
            Pdu::decode(&mut BufReader::new(stream.try_clone().unwrap()))
                .expect("the server answers SetClientId");
        assert_eq!((serial, pdu.pdu_name()), (1, "UnitResponse"));
    };
    let mut old = UnixStream::connect(server.socket()).unwrap();
    say_who(&mut old);
    let mut new = UnixStream::connect(server.socket()).unwrap();
    say_who(&mut new);
    assert_eq!(own_clients(&server).len(), 1);

    drop(old);
    // Once the server has seen the old connection end, it still lists the
    // client, from its new one.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        own_clients(&server).len(),
        1,
        "the old connection ending took the client's new one off the list"
    );
    drop(new);
    let closed_at = Instant::now();
    while !own_clients(&server).is_empty() {
        assert!(
            closed_at.elapsed() < Duration::from_secs(5),
            "the server still lists a client whose connections both ended"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The server's resident memory, in kB, as `ps` reports it.
fn resident_kb(server: &Server) -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &server.child.id().to_string()])
        .output()
        .unwrap();
    assert!(output.status.success(), "ps found no server");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn a_busy_pane_watched_by_clients_leaves_the_server_memory_bounded() {
    // A pane that, once told to go, draws one frame after another in
    // synchronized output, as a full-screen program does: the end of each
    // frame is a change the clients are told of.
    let server = Server::sized(
        200,
        50,
        &[
            "sh",
            "-c",
            r#"read go; i=0; while :; do printf '\033[?2026h\r%s\033[?2026l' $i; i=$((i+1)); done"#,
        ],
    );
    let pane = server.panes()[0]["pane_id"].as_u64().unwrap();

    // Clients that watch the pane and read all they are sent, as the relays
    // of a web terminal do.
    const RELAYS: usize = 2;
    let mut relays: Vec<_> = (0..RELAYS).map(|_| server.relay(pane, &[])).collect();
    for relay in &mut relays {
        relay.expect("hello");
    }
    let settled = resident_kb(&server);

    // The server tells each client the latest state of the pane, never a
    // backlog of every frame it drew: its memory stays where it was however
    // long the pane draws. The test stops at the first reading past the
    // bound, which ends the server with it.
    const BOUND_KB: u64 = 64 * 1024;
    const WATCHED: Duration = Duration::from_secs(30);
    server.cli(&["send-text", "--pane-id", &pane.to_string(), "--no-paste", "go\n"]);
    let started = Instant::now();
    while started.elapsed() < WATCHED {
        let now = resident_kb(&server);
        assert!(
            now.saturating_sub(settled) < BOUND_KB,
            "the server grew from {} kB to {} kB in {:?} while {} clients watched a pane \
             drawing frames",
            settled,
            now,
            started.elapsed(),
            RELAYS
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // It answers the next request at once, and goes on telling the clients
    // of the pane.
    let asked = Instant::now();
    assert_eq!(server.panes().len(), 1);
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the server took {:?} to list its panes",
        asked.elapsed()
    );
    for relay in &mut relays {
        relay.expect("screen");
    }
}
