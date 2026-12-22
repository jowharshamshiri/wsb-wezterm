//! A wsb-wezterm window attached to a real `wsb-wezterm-mux-server`: it sizes
//! the tabs of the workspace it shows, as a whole, and no other client resizes
//! them. Needs an X display, `WSB_WEZTERM_TEST_DISPLAY`, and
//! `cargo build -p wezterm-gui -p wezterm-mux-server` first.
#![cfg(unix)]

mod common;

use common::{assert_fills, display, layout, sized_by_window, split, Forwarder, Server, WAIT};
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long a window may take to start and attach: a debug build drawing
/// without a GPU on a busy machine is slow to.
const ATTACH: Duration = Duration::from_secs(90);

/// Waits up to `wait` until `check` gives a value, `what` naming it.
fn wait_for<T>(what: &str, wait: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < deadline, "never: {}", what);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The GUIs attached to the server, as `list-clients` lists them.
fn windows(server: &Server) -> Vec<Value> {
    let clients: Vec<Value> =
        serde_json::from_str(&server.cli(&["list-clients", "--format", "json"])).unwrap();
    clients
        .into_iter()
        .filter(|client| client["role"] == "gui")
        .collect()
}

/// `xdotool` on `display`, failing the test if it fails.
fn xdotool(display: &str, args: &[&str]) -> String {
    let output = Command::new("xdotool")
        .args(args)
        .env("DISPLAY", display)
        .output()
        .expect("xdotool runs");
    assert!(
        output.status.success(),
        "xdotool {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_window_sizes_the_tabs_of_the_workspace_it_shows_as_a_whole_and_a_relay_does_not() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    // A side panel: a pane split right, its right side split down.
    split(&server, 0, &["--right", "--cells", "30"]);
    split(&server, 1, &["--bottom"]);
    let elsewhere: u64 = server
        .cli(&[
            "spawn",
            "--new-window",
            "--workspace",
            "elsewhere",
            "--",
            "cat",
        ])
        .trim()
        .parse()
        .unwrap();
    assert_eq!(sized_by_window(&server, 0), Value::Null, "no window yet");

    let _window = server.window(&display, 80, 24);
    // The window tells the server the workspace it shows.
    let gui = wait_for(
        "a window attached, showing the default workspace",
        ATTACH,
        || {
            windows(&server)
                .into_iter()
                .find(|gui| gui["workspace"] == "default")
        },
    );
    let named = format!(
        "the wsb-wezterm window of {}@{} (process {})",
        gui["username"].as_str().unwrap(),
        gui["hostname"].as_str().unwrap(),
        gui["pid"]
    );
    // A window attaching to a tab takes the tab's size for itself.
    let shown = layout(&server, 0);
    assert_fills(&shown);
    let rule = sized_by_window(&server, 0);
    let said = rule
        .as_str()
        .unwrap_or_else(|| panic!("no rule is said: {}", rule));
    assert!(
        said.contains("a desktop window sizes each tab of the workspace it shows")
            && said.contains("is in workspace \"default\"")
            && said.contains(&named),
        "{}",
        said
    );

    // A relay's resize of that tab is refused, naming the rule and the
    // window, and the tab keeps the window's size.
    let mut relay = server.relay_with(&["--tab-of-pane", "0", "--sized-by-input"]);
    relay.expect("layout");
    relay.send(json!({"t": "resize", "cols": 160, "rows": 48}));
    let err = relay.expect("error");
    assert_eq!(err["sized_by_window"], rule, "{}", err);
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("a resize of the tab to 160x48 was refused"),
        "{}",
        err
    );
    drop(relay);
    assert_eq!(layout(&server, 0), shown);
    // As is `cli resize-tab`'s, which prints the rule and exits with 3.
    let output = server
        .wezterm()
        .args([
            "cli",
            "--no-auto-start",
            "resize-tab",
            "--pane-id",
            "0",
            "--cols",
            "160",
            "--rows",
            "48",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{:?}", output);
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed, json!({"sized_by_window": rule}));
    assert_eq!(layout(&server, 0), shown);

    // A tab of a workspace the window does not show is the relay's to size.
    assert_eq!(sized_by_window(&server, elsewhere), Value::Null);
    server.cli_with_input(
        &[
            "relay",
            "--tab-of-pane",
            &elsewhere.to_string(),
            "--sized-by-input",
        ],
        "{\"t\":\"resize\",\"cols\":160,\"rows\":48}\n",
    );
    let other = layout(&server, elsewhere);
    assert_eq!((&other["cols"], &other["rows"]), (&json!(160), &json!(48)));

    // The window resized resizes its tab, as a whole.
    let pid = gui["pid"].to_string();
    let found = xdotool(
        &display,
        &["search", "--sync", "--onlyvisible", "--pid", &pid],
    );
    let ids: Vec<&str> = found.split_whitespace().collect();
    assert_eq!(
        ids.len(),
        1,
        "the window is the one on the display: {}",
        found
    );
    xdotool(&display, &["windowsize", "--sync", ids[0], "1400", "900"]);
    let resized = wait_for("the window's resize reached the tab", WAIT, || {
        let tab = layout(&server, 0);
        (tab["cols"] != shown["cols"] || tab["rows"] != shown["rows"]).then_some(tab)
    });
    assert_fills(&resized);
    assert_eq!(
        common::shape(&resized["root"]).matches(':').count(),
        3,
        "the tab keeps its three panes: {}",
        resized
    );
}

/// Send `signal` to the server's process.
fn signal(server: &Server, signal: &str) {
    let status = Command::new("kill")
        .args([&format!("-{}", signal), &server.child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "kill -{} failed", signal);
}

/// Waits until the window's program has exited, failing the test with what
/// it logged if it has not within `wait`.
fn wait_for_exit(window: &mut common::Window, wait: Duration) {
    let deadline = Instant::now() + wait;
    while window.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the window is still open {:?} on; it logged: {}",
            wait,
            window.logged()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Asks the X window `id` on `display` to close, as its close button does:
/// the window manager's WM_DELETE_WINDOW message.
#[cfg(not(target_os = "macos"))]
fn close_window(display: &str, id: &str) {
    use xcb::Xid;
    let (conn, _) = xcb::Connection::connect(Some(display)).expect("the X display");
    let atom = |name: &str| {
        let cookie = conn.send_request(&xcb::x::InternAtom {
            only_if_exists: false,
            name: name.as_bytes(),
        });
        conn.wait_for_reply(cookie).expect("an atom").atom()
    };
    let (protocols, delete) = (atom("WM_PROTOCOLS"), atom("WM_DELETE_WINDOW"));
    let window: xcb::x::Window = xcb::XidNew::new(id.parse::<u32>().expect("a window id"));
    conn.send_and_check_request(&xcb::x::SendEvent {
        propagate: false,
        destination: xcb::x::SendEventDest::Window(window),
        event_mask: xcb::x::EventMask::empty(),
        event: &xcb::x::ClientMessageEvent::new(
            window,
            protocols,
            xcb::x::ClientMessageData::Data32([
                delete.resource_id(),
                xcb::x::CURRENT_TIME,
                0,
                0,
                0,
            ]),
        ),
    })
    .expect("the close message is sent");
}

/// Whether `window` shows the server's pane `pane`: a window logs each pane
/// of the server as it attaches it. A GUI is listed by the server as soon as
/// it connects, before it attaches anything; it tells the server the
/// workspace it shows, and has the server's answer, before it asks for the
/// panes to attach.
fn shows_pane(window: &common::Window, pane: u64) -> bool {
    window.logged().contains(&format!(
        "pane {pane} of the terminal server shows here as pane"
    ))
}

/// Two GUIs show the same window of the multiplexer. Closing it in one
/// closes that GUI's window and leaves the pane running, which the other
/// still shows; closing it in the last GUI that shows it closes the pane, as
/// closing a window closes its tabs.
#[cfg(not(target_os = "macos"))]
#[test]
fn closing_a_window_another_gui_still_shows_leaves_its_panes_running() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let never = "window_close_confirmation = 'NeverPrompt'";
    let mut first = server.window_named(&display, 80, 24, server.socket(), "first", never);
    let first_gui = wait_for("the first window showing the pane", ATTACH, || {
        shows_pane(&first, 0)
            .then(|| windows(&server).pop())
            .flatten()
    });
    let first_id = window_of(&display, &first_gui);
    let mut second = server.window_named(&display, 80, 24, server.socket(), "second", never);
    let second_gui = wait_for("the second window showing the pane", ATTACH, || {
        shows_pane(&second, 0)
            .then(|| {
                windows(&server)
                    .into_iter()
                    .find(|gui| gui["pid"] != first_gui["pid"])
            })
            .flatten()
    });
    let second_id = window_of(&display, &second_gui);

    close_window(&display, &first_id);
    wait_for_exit(&mut first, WAIT);
    let panes = server.panes();
    assert_eq!(
        panes.len(),
        1,
        "the pane runs on while the second GUI shows it; the first logged: {}",
        first.logged()
    );
    let ended = server
        .wezterm()
        .args(["cli", "--no-auto-start", "pane-end", "--pane-id", "0"])
        .output()
        .unwrap();
    assert_eq!(
        ended.status.code(),
        Some(3),
        "the pane was not closed: {}",
        String::from_utf8_lossy(&ended.stdout)
    );
    assert_eq!(
        windows(&server)
            .iter()
            .map(|gui| gui["pid"].clone())
            .collect::<Vec<_>>(),
        vec![second_gui["pid"].clone()],
        "the second GUI still shows it"
    );
    // The logs say what closed and what was kept, and which GUI by its
    // process, so that a close can be read from them afterwards.
    let kept = format!(
        "pane 0 runs on: a window showing it closed, and the GUI of {}@{} (process {}) still shows it",
        second_gui["username"].as_str().unwrap(),
        second_gui["hostname"].as_str().unwrap(),
        second_gui["pid"]
    );
    assert!(server.logged().contains(&kept), "{}", server.logged());
    assert!(
        first.logged().contains("closes, and with it its tabs"),
        "{}",
        first.logged()
    );

    close_window(&display, &second_id);
    wait_for_exit(&mut second, WAIT);
    let end = wait_for("the pane's close", WAIT, || {
        let output = server
            .wezterm()
            .args(["cli", "--no-auto-start", "pane-end", "--pane-id", "0"])
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| serde_json::from_slice::<Value>(&output.stdout).unwrap())
    });
    assert_eq!(end["closed"]["why"], "window", "{end}");
    let closed = format!(
        "pane 0 closes: closed for its window, by the client of {}@{} (process {})",
        second_gui["username"].as_str().unwrap(),
        second_gui["hostname"].as_str().unwrap(),
        second_gui["pid"]
    );
    assert!(server.logged().contains(&closed), "{}", server.logged());
}

/// A server stopped by SIGTERM tells its clients before it closes its panes:
/// the window says the server is stopping, on which signal from which
/// process, and closes as its panes do, whether it reads that before or
/// after the connection ends.
#[test]
fn a_window_whose_server_is_stopped_says_so_and_closes() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let mut window = server.window(&display, 80, 24);
    wait_for("a window attached", ATTACH, || windows(&server).pop());

    // SAFETY: kill(2) on the server this test started.
    assert_eq!(
        unsafe { libc::kill(server.child.id() as i32, libc::SIGTERM) },
        0
    );
    wait_for_exit(&mut window, WAIT);
    let logged = window.logged();
    let said = format!(
        "the terminal server is stopping, on signal {} from process {}, so its windows close",
        libc::SIGTERM,
        std::process::id()
    );
    assert!(logged.contains(&said), "{}", logged);
}

/// A server that dies, leaving its socket behind: the window's connection
/// ends, the server is not there to connect to again, and the window says it
/// lost the server and closes. As the dying server's descriptors close, its
/// listening socket may close after the window's connection: connecting again
/// then finds the socket refusing, or reaches the closing listener, which
/// ends that connection before the server says which it is. Either way the
/// server is gone. The server lists the window as soon as it connects, so
/// the server may die while the window is still attaching to it: the attach
/// then fails with the connection, and the window says so as it ends.
#[test]
fn a_window_whose_server_dies_says_so_and_closes() {
    let display = display();
    let mut server = Server::sized(80, 24, &["cat"]);
    let mut window = server.window(&display, 80, 24);
    wait_for("a window attached", ATTACH, || windows(&server).pop());

    signal(&server, "KILL");
    server.child.wait().unwrap();
    wait_for_exit(&mut window, WAIT);
    let logged = window.logged();
    let gave_up = logged.contains("the connection to the terminal server ended")
        && logged.contains("lost the terminal server, so its windows close")
        && (logged.contains("Connection refused")
            || logged
                .contains("the connection made again ended before the server said which it is"));
    let attach_failed =
        logged.contains("the connection to the server failed") && logged.contains("; terminating");
    assert!(gave_up || attach_failed, "{}", logged);
}

/// A server paused for longer than a command waits on one, with a window's
/// request waiting on it: the window waits for it on the same connection,
/// and once it runs again the request is answered and the window is as it
/// was.
#[test]
fn a_window_whose_server_pauses_waits_for_it_and_keeps_its_window() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let mut window = server.window(&display, 80, 24);
    let gui = wait_for("a window attached", ATTACH, || windows(&server).pop());
    let id = window_of(&display, &gui);
    let shown = layout(&server, 0);

    // The server stops, with its connection open; the window then asks it
    // to resize its tab, and no answer comes.
    signal(&server, "STOP");
    xdotool(&display, &["windowsize", "--sync", &id, "1400", "900"]);
    std::thread::sleep(codec::STALL_LIMIT + Duration::from_secs(5));
    let still = window.child.try_wait().unwrap();
    signal(&server, "CONT");
    assert!(
        still.is_none(),
        "the window closed while its server was paused: {}",
        window.logged()
    );

    let resized = wait_for("the window's resize reached the tab", WAIT, || {
        let tab = layout(&server, 0);
        (tab["cols"] != shown["cols"] || tab["rows"] != shown["rows"]).then_some(tab)
    });
    assert_fills(&resized);
    assert_eq!(shown_windows(&display, &gui), vec![id]);
    // It neither gave the server up nor connected to it again.
    let logged = window.logged();
    assert!(
        !logged.contains("the server answered nothing")
            && !logged.contains("the connection to the terminal server ended")
            && !logged.contains("lost the terminal server"),
        "{}",
        logged
    );
}

/// A window whose connection ends while its server runs connects again, to
/// the same server, and keeps its window on the same tab: the server lists
/// it again, as the GUI showing the default workspace, and the window still
/// sizes the tab.
#[test]
fn a_window_whose_connection_ends_while_its_server_runs_connects_again_and_keeps_its_window() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let forwarder = Forwarder::new(server.socket(), &server.dir().join("f"));
    let window = server.window_on(&display, 80, 24, forwarder.path());
    let gui = wait_for("a window attached", ATTACH, || windows(&server).pop());
    let id = window_of(&display, &gui);
    let shown = layout(&server, 0);
    assert_eq!(forwarder.passed(), 1);

    forwarder.cut();
    wait_for("the window attached again", WAIT, || {
        window
            .logged()
            .contains("attached to the terminal server again")
            .then_some(())
    });
    assert_eq!(forwarder.passed(), 2, "{}", window.logged());
    let listed = wait_for("the server listed the window again", WAIT, || {
        let listed = windows(&server);
        (listed.len() == 1 && listed[0]["workspace"] == "default").then_some(listed)
    });
    assert_eq!(listed[0]["pid"], gui["pid"]);
    assert_eq!(shown_windows(&display, &gui), vec![id.clone()]);

    xdotool(&display, &["windowsize", "--sync", &id, "1400", "900"]);
    let resized = wait_for("the window's resize reached the tab", WAIT, || {
        let tab = layout(&server, 0);
        (tab["cols"] != shown["cols"] || tab["rows"] != shown["rows"]).then_some(tab)
    });
    assert_fills(&resized);
    let logged = window.logged();
    assert!(
        logged.contains("the connection to the terminal server ended")
            && !logged.contains("lost the terminal server"),
        "{}",
        logged
    );
}

/// A window whose connection ends, and whose socket then reaches another
/// server, has lost the server it showed: it says so and closes, rather than
/// showing another server's panes in its windows.
#[test]
fn a_window_whose_socket_reaches_another_server_says_so_and_closes() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let other = Server::sized(80, 24, &["cat"]);
    let forwarder = Forwarder::new(server.socket(), &server.dir().join("f"));
    let mut window = server.window_on(&display, 80, 24, forwarder.path());
    wait_for("a window attached", ATTACH, || windows(&server).pop());

    forwarder.pass_to(other.socket());
    forwarder.cut();
    wait_for_exit(&mut window, WAIT);
    let logged = window.logged();
    assert!(
        logged.contains("lost the terminal server, so its windows close")
            && logged.contains("another process than the one the windows showed"),
        "{}",
        logged
    );
    assert_eq!(windows(&other), Vec::<Value>::new());
}

/// Send `signal` to the window's process.
fn signal_window(window: &common::Window, signal: &str) {
    let status = Command::new("kill")
        .args([&format!("-{}", signal), &window.child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success(), "kill -{} failed", signal);
}

/// A window paused for a minute, as an operating system pauses a program
/// whose windows are hidden or whose display sleeps, while its pane writes
/// far more than the socket holds: the server keeps it, and once it runs
/// again it shows the same window, on the same tab, which it still sizes.
#[test]
fn a_window_paused_for_a_minute_keeps_its_window_and_its_server() {
    const PAUSE: Duration = Duration::from_secs(60);
    let display = display();
    let server = Server::sized(
        80,
        24,
        &["sh", "-c", "while :; do seq 1 3000; sleep 0.1; done"],
    );
    let mut window = server.window(&display, 80, 24);
    let gui = wait_for("a window attached", ATTACH, || windows(&server).pop());
    let id = window_of(&display, &gui);
    let shown = layout(&server, 0);

    signal_window(&window, "STOP");
    std::thread::sleep(PAUSE);
    signal_window(&window, "CONT");

    // The window runs on, attached, for as long as the server would have
    // taken to drop it and the window to close.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = window.child.try_wait().unwrap() {
            panic!(
                "the window closed ({status}) after its pause; it logged: {}\nthe server logged: {}",
                window.logged(),
                server.logged()
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        windows(&server)
            .iter()
            .map(|client| client["pid"].clone())
            .collect::<Vec<_>>(),
        vec![gui["pid"].clone()],
        "the server lists the paused window; it logged: {}",
        server.logged()
    );
    assert_eq!(shown_windows(&display, &gui), vec![id.clone()]);

    // The same window still sizes the same tab.
    xdotool(&display, &["windowsize", "--sync", &id, "1400", "900"]);
    let resized = wait_for("the window's resize reached the tab", WAIT, || {
        let tab = layout(&server, 0);
        (tab["cols"] != shown["cols"] || tab["rows"] != shown["rows"]).then_some(tab)
    });
    assert_fills(&resized);
    assert!(window.child.try_wait().unwrap().is_none());
    let logged = server.logged();
    assert!(!logged.contains("dropping"), "{}", logged);
}

/// The size of the X screen of `display`, in pixels.
fn screen(display: &str) -> (u64, u64) {
    let said = xdotool(display, &["getdisplaygeometry"]);
    let mut sizes = said.split_whitespace().map(|n| n.parse::<u64>().unwrap());
    (sizes.next().unwrap(), sizes.next().unwrap())
}

/// The size of the X window `id` on `display`, in pixels, as the X server
/// has it.
fn geometry(display: &str, id: &str) -> (u64, u64) {
    let said = xdotool(display, &["getwindowgeometry", id]);
    let size = said
        .split("Geometry:")
        .nth(1)
        .unwrap_or_else(|| panic!("xdotool printed no geometry: {}", said))
        .trim();
    let (width, height) = size.split_once('x').unwrap();
    (width.parse().unwrap(), height.parse().unwrap())
}

/// The X windows the GUI `gui` shows on `display`, none while it shows none.
fn shown_windows(display: &str, gui: &Value) -> Vec<String> {
    let output = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--pid", &gui["pid"].to_string()])
        .env("DISPLAY", display)
        .output()
        .expect("xdotool runs");
    // xdotool search exits with 1 when it finds no window.
    assert!(
        output.status.code() == Some(0) || output.status.code() == Some(1),
        "xdotool search: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// The one X window the GUI `gui` shows on `display`, once it shows it.
fn window_of(display: &str, gui: &Value) -> String {
    let mut ids = wait_for("the GUI shows its window", ATTACH, || {
        let ids = shown_windows(display, gui);
        (!ids.is_empty()).then_some(ids)
    });
    assert_eq!(ids.len(), 1, "the GUI shows one window: {:?}", ids);
    ids.remove(0)
}

#[test]
fn each_window_attaching_to_a_tab_larger_than_its_screen_is_the_screens_size_and_sizes_its_tab_to_it() {
    let display = display();
    let (screen_width, screen_height) = screen(&display);
    // Two windows of the default workspace, each with a tab of more cells
    // than any screen a test runs on holds: the GUI shows the first in the
    // window it opens as it attaches, and opens another for the second,
    // whose tab it knows before it makes that window.
    let server = Server::sized(400, 150, &["cat"]);
    split(&server, 0, &["--right", "--cells", "60"]);
    let second: u64 = server
        .cli(&["spawn", "--new-window", "--", "cat"])
        .trim()
        .parse()
        .unwrap();
    let window = server.window(&display, 80, 24);
    let gui = wait_for("a window attached, showing the default workspace", ATTACH, || {
        windows(&server)
            .into_iter()
            .find(|gui| gui["workspace"] == "default")
    });
    // Each window takes its tab's size, as much of it as its screen holds,
    // and its tab takes the window's.
    let deadline = Instant::now() + ATTACH;
    loop {
        let shown: Vec<(u64, u64)> = shown_windows(&display, &gui)
            .iter()
            .map(|id| geometry(&display, id))
            .collect();
        let tabs = [layout(&server, 0), layout(&server, second)];
        let sizes: Vec<(u64, u64)> = tabs
            .iter()
            .map(|tab| (tab["cols"].as_u64().unwrap(), tab["rows"].as_u64().unwrap()))
            .collect();
        if shown.len() == 2
            && shown.iter().all(|&size| size == (screen_width, screen_height))
            && sizes.iter().all(|&(cols, rows)| cols < 400 && rows < 150)
        {
            for tab in &tabs {
                assert_fills(tab);
            }
            assert_eq!(
                common::shape(&tabs[0]["root"]).matches(':').count(),
                2,
                "the first tab keeps its two panes: {}",
                tabs[0]
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the windows are {:?} pixels on a screen of {}x{}, and their tabs {:?} cells; the GUI logged: {}",
            shown,
            screen_width,
            screen_height,
            sizes,
            window.logged()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_window_of_its_screens_size_whose_font_grows_gives_its_tab_the_cells_it_then_holds() {
    let display = display();
    let (screen_width, screen_height) = screen(&display);
    // A window of its screen's size: it attaches to a tab of more cells than
    // any screen a test runs on holds, and takes as much of it as fits.
    let server = Server::sized(400, 150, &["cat"]);
    let window = server.window(&display, 80, 24);
    let gui = wait_for("a window attached, showing the default workspace", ATTACH, || {
        windows(&server)
            .into_iter()
            .find(|gui| gui["workspace"] == "default")
    });
    let id = window_of(&display, &gui);
    let before = wait_for("the window the screen's size, and its tab smaller than it was", ATTACH, || {
        let tab = layout(&server, 0);
        (geometry(&display, &id) == (screen_width, screen_height)
            && tab["cols"].as_u64().unwrap() < 400
            && tab["rows"].as_u64().unwrap() < 150)
            .then_some(tab)
    });
    // A larger font keeps the window's rows and columns, so the window asks
    // for more pixels; the screen has none to give, and the window holds
    // fewer cells of the larger font.
    xdotool(&display, &["windowfocus", "--sync", &id]);
    xdotool(&display, &["key", "--window", &id, "ctrl+equal"]);
    let deadline = Instant::now() + WAIT;
    loop {
        let tab = layout(&server, 0);
        let shown = geometry(&display, &id);
        if tab["cols"].as_u64() < before["cols"].as_u64() && tab["rows"].as_u64() < before["rows"].as_u64() {
            assert_eq!(shown, (screen_width, screen_height), "the window keeps its screen's size");
            assert_fills(&tab);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the window is {}x{} pixels on a screen of {}x{}, and its tab {}x{} cells, as before the font grew; the GUI logged: {}",
            shown.0,
            shown.1,
            screen_width,
            screen_height,
            tab["cols"],
            tab["rows"],
            window.logged()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Resizes the X window `id` to `width` x `height` pixels and waits until
/// each of `panes`' tabs has `cols` or more columns and `rows` or more rows,
/// all of one size: the size a window gives the tabs it shows.
fn resize_and_expect(
    display: &str,
    server: &Server,
    window: &common::Window,
    id: &str,
    (width, height): (u64, u64),
    panes: &[u64],
    (cols, rows): (u64, u64),
) {
    xdotool(
        display,
        &["windowsize", id, &width.to_string(), &height.to_string()],
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let tabs: Vec<Value> = panes.iter().map(|&pane| layout(server, pane)).collect();
        let sizes: Vec<(u64, u64)> = tabs
            .iter()
            .map(|tab| (tab["cols"].as_u64().unwrap(), tab["rows"].as_u64().unwrap()))
            .collect();
        if sizes
            .iter()
            .all(|&size| size == sizes[0] && size.0 >= cols && size.1 >= rows)
        {
            tabs.iter().for_each(assert_fills);
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the window is {:?} pixels, and the tabs of its panes {:?} are {:?} cells; the GUI logged: {}",
            geometry(display, id),
            panes,
            sizes,
            window.logged()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_tab_and_a_window_opened_from_a_window_take_its_size_as_it_is_resized() {
    let display = display();
    let server = Server::sized(80, 24, &["cat"]);
    let window = server.window(&display, 80, 24);
    // A key opens a tab beside the window's own only once the window shows it.
    let gui = wait_for("the window showing the pane", ATTACH, || {
        shows_pane(&window, 0)
            .then(|| windows(&server).pop())
            .flatten()
    });
    let first = window_of(&display, &gui);
    // The pane the server opened when the window asked it for one.
    let opened = |key: &str, known: &[u64]| {
        let what = format!("the server opened a pane for the window's {key}");
        wait_for(&what, WAIT, || {
            server
                .panes()
                .iter()
                .map(|pane| pane["pane_id"].as_u64().unwrap())
                .find(|pane| !known.contains(pane))
        })
    };

    // A tab opened by the window's own key, beside one the server had.
    xdotool(&display, &["windowfocus", "--sync", &first]);
    xdotool(&display, &["key", "--window", &first, "ctrl+shift+t"]);
    let tab = opened("ctrl+shift+t", &[0]);
    resize_and_expect(
        &display,
        &server,
        &window,
        &first,
        (1200, 800),
        &[0, tab],
        (90, 30),
    );

    // A window opened by the window's own key.
    xdotool(&display, &["key", "--window", &first, "ctrl+shift+n"]);
    let pane = opened("ctrl+shift+n", &[0, tab]);
    let second = wait_for("the GUI shows the window it opened", ATTACH, || {
        shown_windows(&display, &gui)
            .into_iter()
            .find(|id| *id != first)
    });
    let before = layout(&server, pane);
    let (cols, rows) = (
        before["cols"].as_u64().unwrap(),
        before["rows"].as_u64().unwrap(),
    );
    let (width, height) = geometry(&display, &second);
    resize_and_expect(
        &display,
        &server,
        &window,
        &second,
        (width + 200, height + 150),
        &[pane],
        (cols + 5, rows + 3),
    );
}
