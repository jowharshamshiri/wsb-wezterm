//! How a real `wsb-wezterm-mux-server` starts and stops: it runs the program
//! it was given in a pane of its own whatever its `mux-startup` event opened,
//! and names that pane (`wsb-wezterm cli startup`); a stop that arrives while
//! it is starting waits for the panes it is opening, closes them as any stop
//! does, and opens no pane after it. A server never takes the socket of one
//! that is alive. `cargo build -p wezterm-mux-server`
//! first.
#![cfg(unix)]

mod common;

use common::{Server, WAIT};
use serde_json::Value;
use std::path::Path;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

/// A folder for the marks the test's programs and configuration leave,
/// apart from the server's own folder, whose changes reload its
/// configuration.
fn marks() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("marks")
        .tempdir_in("/tmp")
        .unwrap()
}

/// Lua that writes the file `path`.
fn lua_mark(path: &Path) -> String {
    format!(
        "do local f = assert(io.open('{}', 'w')); f:write('x'); f:close() end",
        path.display()
    )
}

/// Lua that waits until the file `path` is there.
fn lua_wait(path: &Path) -> String {
    format!(
        "while true do local f = io.open('{}', 'r'); if f then f:close(); break end; \
         wezterm.sleep_ms(20) end",
        path.display()
    )
}

/// A program that leaves the mark `path` as soon as it runs, then runs on.
fn marking_program(path: &Path) -> Vec<String> {
    vec![
        "sh".to_string(),
        "-c".to_string(),
        format!("echo ran > '{}'; exec cat", path.display()),
    ]
}

fn wait_for(path: &Path, what: &str, server: &Server) {
    let deadline = Instant::now() + WAIT;
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{what}; the server logged: {}",
            server.logged()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn terminate(server: &Server) {
    // SAFETY: kill(2) on the server this test started.
    assert_eq!(
        unsafe { libc::kill(server.child.id() as i32, libc::SIGTERM) },
        0
    );
}

fn exit_of(server: &mut Server) -> ExitStatus {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "the server never exited; it logged: {}",
            server.logged()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What `wsb-wezterm cli startup` says of the server's start-up, once
/// `done` holds of it.
fn startup_once(server: &Server, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let said: Value = serde_json::from_str(&server.cli(&["startup"])).unwrap();
        if done(&said) {
            return said;
        }
        assert!(
            Instant::now() < deadline,
            "the server never said {}; it says {}",
            what,
            said
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The end `pane-end` prints for `pane`, once `done` holds of it.
fn end_once(server: &Server, pane: u64, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let output = server
            .wezterm()
            .args(["cli", "--no-auto-start", "pane-end", "--pane-id"])
            .arg(pane.to_string())
            .output()
            .unwrap();
        if output.status.success() {
            let end: Value = serde_json::from_slice(&output.stdout).unwrap();
            if done(&end) {
                return end;
            }
        }
        assert!(
            Instant::now() < deadline,
            "pane {pane} never showed {what}; pane-end says {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn program_args(program: &[String]) -> Vec<&str> {
    program.iter().map(String::as_str).collect()
}

#[test]
fn a_server_whose_startup_opens_panes_runs_its_program_in_a_pane_of_its_own_and_names_it() {
    let marks = marks();
    let given = marks.path().join("given");
    let program = marking_program(&given);
    // A window split in two, as WezTerm's documentation of the event shows.
    let server = Server::configured(
        40,
        10,
        &program_args(&program),
        "wezterm.on('mux-startup', function() \
           local tab, pane, window = wezterm.mux.spawn_window { args = { 'cat' } }; \
           pane:split { direction = 'Top', args = { 'cat' } } \
         end)",
    );
    wait_for(&given, "the program the server was given never ran", &server);

    let said = startup_once(&server, "it started", |said| said["state"] != "starting");
    assert_eq!(said["state"], "started", "{said}");
    let pane = said["pane_id"]
        .as_u64()
        .unwrap_or_else(|| panic!("the server names no pane of its program: {}", said));
    let panes = server.panes();
    let listed = |id: u64| {
        panes
            .iter()
            .find(|p| p["pane_id"] == id)
            .unwrap_or_else(|| panic!("pane {} is not listed: {:?}", id, panes))
    };
    let own = listed(pane);
    let beside: Vec<&Value> = panes
        .iter()
        .filter(|p| p["tab_id"] == own["tab_id"] && p["pane_id"] != pane)
        .collect();
    assert!(
        beside.is_empty(),
        "the program's pane shares its tab with {:?}",
        beside
    );
    let opened: Vec<&Value> = panes.iter().filter(|p| p["pane_id"] != pane).collect();
    assert_eq!(
        opened.len(),
        2,
        "the startup event's split window is there beside it: {panes:?}"
    );
    assert!(
        opened.iter().all(|p| p["window_id"] != own["window_id"]),
        "the program's pane is in a window of its own: {:?}",
        panes
    );
}

#[test]
fn a_server_stopped_as_soon_as_it_listens_exits_having_run_nothing() {
    let marks = marks();
    let listening = marks.path().join("listening");
    let go = marks.path().join("go");
    let given = marks.path().join("given");
    let program = marking_program(&given);
    // Start-up holds in its startup event until the test lets it go: the
    // server listens, and has not opened its first pane.
    let mut server = Server::configured(
        40,
        10,
        &program_args(&program),
        &format!(
            "wezterm.on('mux-startup', function() {} {} end)",
            lua_mark(&listening),
            lua_wait(&go)
        ),
    );
    wait_for(&listening, "the server never ran its startup event", &server);
    terminate(&server);
    let said = startup_once(&server, "it is stopping", |said| said["state"] != "starting");
    assert_eq!(said["state"], "stopping", "{said}");
    std::fs::write(&go, "").unwrap();

    let status = exit_of(&mut server);
    assert!(status.success(), "{status:?}; it logged: {}", server.logged());
    assert!(
        !given.exists(),
        "the program the server was given ran though the server was stopped before it opened it"
    );
}

#[test]
fn a_server_stopped_while_it_opens_its_first_pane_closes_it_keeping_its_end() {
    let marks = marks();
    let listening = marks.path().join("listening");
    let go = marks.path().join("go");
    let ready = marks.path().join("ready");
    let given = marks.path().join("given");
    let program = marking_program(&given);
    // The startup event opens the server's first pane once the test lets it
    // go, and ends once that pane's program is ready for its hangup: a stop
    // that arrives before then arrives while the pane is being opened. The
    // program takes a while to end on its hangup, as one that records how it
    // ended does.
    let mut server = Server::configured(
        40,
        10,
        &program_args(&program),
        &format!(
            "wezterm.on('mux-startup', function() {} {} \
               wezterm.mux.spawn_window {{ args = {{ 'sh', '-c', \
                 \"trap 'sleep 2; exit 0' HUP; echo > '{}'; while :; do sleep 0.1; done\" }} }}; \
               {} \
             end)",
            lua_mark(&listening),
            lua_wait(&go),
            ready.display(),
            lua_wait(&ready)
        ),
    );
    wait_for(&listening, "the server never ran its startup event", &server);
    terminate(&server);
    std::fs::write(&go, "").unwrap();

    let end = end_once(&server, 0, "its close", |end| !end["closed"].is_null());
    let closed = &end["closed"];
    assert_eq!(closed["why"], "server_exiting", "{end}");
    assert_eq!(closed["signal"]["number"], libc::SIGTERM, "{end}");
    assert_eq!(closed["signal"]["sender"], std::process::id(), "{end}");
    assert!(
        end["program"].is_null(),
        "the server answers while the pane's program is still ending: {}",
        end
    );
    let status = exit_of(&mut server);
    assert!(status.success(), "{status:?}; it logged: {}", server.logged());
    assert!(
        !given.exists(),
        "the program the server was given ran though the server was stopped before it opened it"
    );
}

#[test]
fn a_second_server_leaves_the_socket_of_one_that_is_alive() {
    let marks = marks();
    let server = Server::start();
    let before = server.panes();
    let said = marks.path().join("said");
    let mut second = server
        .another()
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = second.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            second.kill().unwrap();
            second.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let said = std::fs::read_to_string(&said).unwrap();
    let status = status.unwrap_or_else(|| panic!("the second server ran on: {}", said));
    assert!(!status.success(), "{}", said);
    assert!(
        said.contains(&format!(
            "another process is listening on {}",
            server.socket().display()
        )),
        "{}",
        said
    );
    assert_eq!(
        server.panes(),
        before,
        "the first server is still the one its socket reaches"
    );
}

#[test]
fn a_server_takes_the_socket_one_that_was_killed_left_behind() {
    let mut server = Server::start();
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    assert!(server.socket().exists(), "a killed server leaves its socket");
    let mut next = server.another().spawn().unwrap();
    let deadline = Instant::now() + WAIT;
    let answered = loop {
        let listed = server
            .wezterm()
            .args(["cli", "--no-auto-start", "list"])
            .output()
            .unwrap();
        if listed.status.success() || Instant::now() > deadline {
            break listed;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    next.kill().unwrap();
    next.wait().unwrap();
    assert!(
        answered.status.success(),
        "{}",
        String::from_utf8_lossy(&answered.stderr)
    );
}
