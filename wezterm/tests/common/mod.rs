//! A real `wsb-wezterm-mux-server` on a socket of its own, driven by the
//! `wsb-wezterm` built beside it: `cargo build -p wezterm-mux-server` first.
#![allow(dead_code)]

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wezterm_term::color::ColorPalette;
use wezterm_term::{Terminal, TerminalConfiguration, TerminalSize};

pub const WAIT: Duration = Duration::from_secs(20);

/// A program that prints 500 lines for each line it reads, naming it, and sets
/// the pane's background color before them.
pub const PRINTER: &str = "while read round; do printf '\\033]11;#102030\\007'; i=0; \
                           while [ $i -lt 500 ]; do i=$((i+1)); \
                           echo \"round $round line $i.\"; done; done";

pub struct Server {
    dir: tempfile::TempDir,
    config: PathBuf,
    socket: PathBuf,
    pub child: Child,
}

impl Server {
    /// A server whose first pane runs `cat`, 40x10.
    pub fn start() -> Self {
        Self::running(&["cat"])
    }

    /// A server whose first pane runs `program`, 40x10.
    pub fn running(program: &[&str]) -> Self {
        Self::sized(40, 10, program)
    }

    /// A server whose first pane runs `program` in a tab of `cols` by `rows`
    /// cells. A pane spawned without a program runs `cat`.
    pub fn sized(cols: usize, rows: usize, program: &[&str]) -> Self {
        Self::configured(cols, rows, program, "")
    }

    /// A server as `sized` makes, whose configuration runs the Lua `prelude`
    /// first, with `wezterm` the module, before it returns its settings: to
    /// handle its events, such as `mux-startup`.
    pub fn configured(cols: usize, rows: usize, program: &[&str], prelude: &str) -> Self {
        // A unix socket path is limited to about 100 bytes.
        let dir = tempfile::Builder::new()
            .prefix("relay")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("s");
        let config = dir.path().join("wsb-wezterm.lua");
        std::fs::write(
            &config,
            format!(
                "local wezterm = require 'wsb-wezterm'\n{prelude}\n\
                 return {{ unix_domains = {{ {{ name = 't', socket_path = '{}' }} }}, \
                 initial_cols = {cols}, initial_rows = {rows}, default_prog = {{ 'cat' }} }}\n",
                socket.display()
            ),
        )
        .unwrap();
        let server =
            Path::new(env!("CARGO_BIN_EXE_wsb-wezterm")).with_file_name("wsb-wezterm-mux-server");
        assert!(
            server.exists(),
            "{} is missing; build it with: cargo build -p wezterm-mux-server",
            server.display()
        );
        let mut command = Command::new(server);
        command
            .args(["--config-file"])
            .arg(&config)
            .arg("--")
            .args(program);
        let child = Self::environment(&mut command, dir.path(), &socket, &config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + WAIT;
        while !socket.exists() {
            assert!(
                Instant::now() < deadline,
                "the server never made its socket"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            dir,
            config,
            socket,
            child,
        }
    }

    /// Another server of this one's configuration, so for this one's socket.
    pub fn another(&self) -> Command {
        let server =
            Path::new(env!("CARGO_BIN_EXE_wsb-wezterm")).with_file_name("wsb-wezterm-mux-server");
        let mut command = Command::new(server);
        command.arg("--config-file").arg(&self.config);
        Self::environment(&mut command, self.dir.path(), &self.socket, &self.config);
        command
    }

    fn environment<'a>(
        command: &'a mut Command,
        dir: &Path,
        socket: &Path,
        config: &Path,
    ) -> &'a mut Command {
        command
            .env("WSB_WEZTERM_UNIX_SOCKET", socket)
            .env("WSB_WEZTERM_CONFIG_FILE", config)
            .env("XDG_RUNTIME_DIR", dir)
            .env_remove("WSB_WEZTERM_PANE")
    }

    /// The server's unix socket.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The server's own folder, which ends with it.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// What the server has logged so far: its log file, named for its
    /// process, under its runtime folder, which the server makes only once
    /// it logs something.
    pub fn logged(&self) -> String {
        let name = format!("-log-{}.txt", self.child.id());
        fn find(dir: &Path, name: &str) -> Option<PathBuf> {
            for entry in std::fs::read_dir(dir).ok()? {
                let path = entry.ok()?.path();
                if path.is_dir() {
                    if let Some(found) = find(&path, name) {
                        return Some(found);
                    }
                } else if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(name))
                {
                    return Some(path);
                }
            }
            None
        }
        match find(self.dir.path(), &name) {
            Some(log) => std::fs::read_to_string(log).unwrap(),
            None => String::new(),
        }
    }

    pub fn wezterm(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wsb-wezterm"));
        command.arg("--config-file").arg(&self.config);
        Self::environment(&mut command, self.dir.path(), &self.socket, &self.config);
        command
    }

    /// What `wsb-wezterm cli` prints, failing the test if it fails.
    pub fn cli(&self, args: &[&str]) -> String {
        self.cli_with_input(args, "")
    }

    /// What `wsb-wezterm cli` prints given `input` on stdin, failing the
    /// test if it fails.
    pub fn cli_with_input(&self, args: &[&str], input: &str) -> String {
        let output = self.run_cli(args, input);
        assert!(
            output.status.success(),
            "wsb-wezterm cli {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// What `wsb-wezterm cli` says on stderr, failing the test unless it
    /// fails.
    pub fn cli_fails(&self, args: &[&str], input: &str) -> String {
        let output = self.run_cli(args, input);
        assert!(
            !output.status.success(),
            "wsb-wezterm cli {:?} succeeded: {}",
            args,
            String::from_utf8_lossy(&output.stdout)
        );
        String::from_utf8(output.stderr).unwrap()
    }

    fn run_cli(&self, args: &[&str], input: &str) -> std::process::Output {
        let mut child = self
            .wezterm()
            .args(["cli", "--no-auto-start"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        // A server that stops answering fails the test, rather than hanging
        // it.
        let (sent, output) = channel();
        std::thread::spawn(move || sent.send(child.wait_with_output()));
        output
            .recv_timeout(WAIT)
            .unwrap_or_else(|_| panic!("wsb-wezterm cli {:?} did not end within {:?}", args, WAIT))
            .unwrap()
    }

    pub fn panes(&self) -> Vec<Value> {
        serde_json::from_str(&self.cli(&["list", "--format", "json"])).unwrap()
    }

    /// A relay of the pane `pane`, with `extra` arguments.
    pub fn relay(&self, pane: u64, extra: &[&str]) -> Relay {
        let pane = pane.to_string();
        self.relay_with(&[&["--pane-id", &pane], extra].concat())
    }

    /// A relay with `args`.
    pub fn relay_with(&self, args: &[&str]) -> Relay {
        let log = tempfile::NamedTempFile::new().unwrap();
        let mut child = self
            .wezterm()
            .args(["cli", "--no-auto-start", "relay"])
            .args(args)
            .env("WSB_WEZTERM_LOG", "info,wsb_wezterm::cli::relay=debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log.reopen().unwrap())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let value: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("{:?} is not JSON: {}", line, err));
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        Relay {
            stdin: child.stdin.take(),
            child,
            rx,
            log,
            screen: String::new(),
            shown: None,
        }
    }
}

impl Server {
    /// A wsb-wezterm window on the X display `display`, attached to this
    /// server (`wsb-wezterm connect`), its terminal `cols` by `rows` cells to
    /// start with. It shows the default workspace.
    pub fn window(&self, display: &str, cols: usize, rows: usize) -> Window {
        self.window_on(display, cols, rows, &self.socket)
    }

    /// A window as `window` makes, whose domain connects to the unix socket
    /// `socket`, which passes its connections on to this server.
    pub fn window_on(&self, display: &str, cols: usize, rows: usize, socket: &Path) -> Window {
        self.window_named(display, cols, rows, socket, "window", "")
    }

    /// A window as `window` makes, of its own name `name` (its folder and its
    /// log are named by it, so that several attach at once), with the Lua
    /// `settings` added to its configuration's table.
    pub fn window_named(
        &self,
        display: &str,
        cols: usize,
        rows: usize,
        socket: &Path,
        name: &str,
        settings: &str,
    ) -> Window {
        // The window watches the folder of its configuration and loads it
        // again at each change there, sizing its tabs again: the folder
        // holds nothing else, so that the log, sockets and files of the test
        // change nothing in it.
        let folder = self.dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let config = folder.join("window.lua");
        std::fs::write(
            &config,
            format!(
                "return {{ unix_domains = {{ {{ name = 't', socket_path = '{}' }} }}, \
                 initial_cols = {cols}, initial_rows = {rows}, {settings} }}\n",
                socket.display()
            ),
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_wsb-wezterm"));
        command
            .arg("--config-file")
            .arg(&config)
            .args(["connect", "t"]);
        let log = self.dir.path().join(format!("{name}.log"));
        let child = Self::environment(&mut command, self.dir.path(), &self.socket, &config)
            .env("DISPLAY", display)
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        Window { child, log }
    }

    /// Has the `PRINTER` in `pane` print round `round`, until the pane shows
    /// its last line.
    pub fn print_round(&self, pane: u64, round: usize) {
        let input = format!("{round}\r");
        self.cli(&["send-text", "--pane-id", &pane.to_string(), "--no-paste", &input]);
        self.wait_for_text(pane, &format!("round {round} line 500."));
    }

    /// Wait until the pane shows `text`.
    pub fn wait_for_text(&self, pane: u64, text: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let shown = self.cli(&["get-text", "--pane-id", &pane.to_string()]);
            if shown.contains(text) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the pane never showed {:?}; it shows {:?}",
                text,
                shown
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// A wsb-wezterm window, ended with the test.
pub struct Window {
    pub child: Child,
    /// Where what it logs goes.
    pub log: PathBuf,
}

impl Window {
    /// What it has logged so far.
    pub fn logged(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// The X display a test with a window shows it on, `WSB_WEZTERM_TEST_DISPLAY`
/// (a virtual one, such as an Xvfb's, will do).
pub fn display() -> String {
    std::env::var("WSB_WEZTERM_TEST_DISPLAY").unwrap_or_else(|_| {
        panic!(
            "WSB_WEZTERM_TEST_DISPLAY is not set: name the X display a wsb-wezterm window \
             is shown on, such as :97 of an Xvfb"
        )
    })
}

pub struct Relay {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    /// Where what it logs goes.
    log: tempfile::NamedTempFile,
    /// Every `screen` event's data so far.
    pub screen: String,
    /// A terminal showing what the relay painted for one pane, as the
    /// program the relay serves would: made by the pane's `hello`, remade by
    /// its `size` events.
    shown: Option<Terminal>,
}

#[derive(Debug)]
struct Shown;

impl TerminalConfiguration for Shown {
    fn color_palette(&self) -> ColorPalette {
        ColorPalette::default()
    }
}

fn terminal(event: &Value) -> Terminal {
    let size = |field: &str| event[field].as_u64().unwrap() as usize;
    Terminal::new(
        TerminalSize {
            cols: size("cols"),
            rows: size("rows"),
            pixel_width: 0,
            pixel_height: 0,
            dpi: 0,
        },
        Arc::new(Shown),
        "relay-test",
        "0",
        Box::new(std::io::sink()),
    )
}

impl Relay {
    pub fn send(&mut self, event: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", event).unwrap();
        stdin.flush().unwrap();
    }

    /// The first event of type `t`, keeping the screen's data on the way.
    pub fn expect(&mut self, t: &str) -> Value {
        self.expect_where(&format!("{t:?}"), |event| event["t"] == t)
    }

    /// The next event `wanted` takes, `what` naming it; keeps the screen's
    /// data on the way.
    pub fn expect_where(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .rx
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {what} event; the screen was {:?}", self.screen));
            // The screen of a single pane's relay, whose events name no pane.
            if event.get("pane").is_none() {
                match event["t"].as_str() {
                    Some("hello") | Some("size") => self.shown = Some(terminal(&event)),
                    Some("screen") => {
                        let data = event["data"].as_str().unwrap();
                        self.screen.push_str(data);
                        if let Some(shown) = self.shown.as_mut() {
                            shown.advance_bytes(data);
                        }
                    }
                    _ => {}
                }
            }
            if wanted(&event) {
                return event;
            }
        }
    }

    /// Every event the relay sends within `quiet`, which it ends.
    pub fn events_within(&mut self, quiet: Duration) -> Vec<Value> {
        let deadline = Instant::now() + quiet;
        let mut events = Vec::new();
        while let Ok(event) = self.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            events.push(event);
        }
        events
    }

    /// Ends the relay's input, and with it the relay: how many lines it held
    /// of each pane of the multiplexer, by the pane's id, as it logs at its
    /// end.
    pub fn lines_held(mut self) -> BTreeMap<u64, usize> {
        self.stdin.take();
        assert!(self.child.wait().unwrap().success());
        let log = std::fs::read_to_string(self.log.path()).unwrap();
        log.lines()
            .filter_map(|line| line.split_once("the relay held "))
            .map(|(_, held)| {
                let (lines, pane) = held.split_once(" lines of pane ").unwrap();
                (pane.parse().unwrap(), lines.parse().unwrap())
            })
            .collect()
    }

    /// The lines a terminal shows after the relay's paints, without their
    /// trailing blanks, joined with newlines.
    pub fn shown(&self) -> String {
        let Some(shown) = self.shown.as_ref() else {
            return String::new();
        };
        let screen = shown.screen();
        let rows = screen.physical_rows as i64;
        screen
            .lines_in_phys_range(screen.phys_range(&(0..rows)))
            .iter()
            .map(|line| line.as_str().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Waits for paints after which a terminal shows `text`, however the
    /// relay split them into frames.
    pub fn expect_screen_showing(&mut self, text: &str) {
        while !self.shown().contains(text) {
            let shown = self.shown();
            self.expect_where(
                &format!("screen showing {text:?} (it shows {shown:?})"),
                |e| e["t"] == "screen",
            );
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// The layout of the tab holding `pane`, as `get-layout` prints it, without
/// `sized_by_window` ([`sized_by_window`]): as a relay's layout event has it.
pub fn layout(server: &Server, pane: u64) -> Value {
    let mut shown = get_layout(server, pane);
    let said = shown.as_object_mut().unwrap().remove("sized_by_window");
    assert!(
        said.is_some(),
        "get-layout says whether a window sizes the tab: {}",
        shown
    );
    shown
}

/// What `get-layout` prints for the tab holding `pane`.
pub fn get_layout(server: &Server, pane: u64) -> Value {
    serde_json::from_str(&server.cli(&["get-layout", "--pane-id", &pane.to_string()])).unwrap()
}

/// Whether a desktop window sizes the tab holding `pane`, as `get-layout`
/// says it: the rule and each window, or null.
pub fn sized_by_window(server: &Server, pane: u64) -> Value {
    get_layout(server, pane)["sized_by_window"].clone()
}

/// Checks that each split of the tab `tab` (a layout) is filled by its first
/// part, the one-cell divider and its second part, with every part where the
/// split puts it: a tab resized pane by pane, half way, does not add up.
pub fn assert_fills(tab: &Value) {
    fn fills(node: &Value, left: u64, top: u64, cols: u64, rows: u64, tab: &Value) {
        let (place, split) = match node.get("pane") {
            Some(pane) => (pane, None),
            None => (&node["split"], Some(&node["split"])),
        };
        let at = |field: &str| place[field].as_u64().unwrap();
        assert_eq!(
            (at("left"), at("top"), at("cols"), at("rows")),
            (left, top, cols, rows),
            "{} is not where its split puts it in {tab}",
            shape(node)
        );
        let Some(split) = split else {
            return;
        };
        let first = |field: &str| {
            let first = &split["first"];
            first.get("pane").unwrap_or(&first["split"])[field]
                .as_u64()
                .unwrap()
        };
        if split["direction"] == "horizontal" {
            let first_cols = first("cols");
            assert!(
                first_cols + 1 < cols,
                "{} leaves no second part in {tab}",
                shape(node)
            );
            fills(&split["first"], left, top, first_cols, rows, tab);
            fills(
                &split["second"],
                left + first_cols + 1,
                top,
                cols - first_cols - 1,
                rows,
                tab,
            );
        } else {
            let first_rows = first("rows");
            assert!(
                first_rows + 1 < rows,
                "{} leaves no second part in {tab}",
                shape(node)
            );
            fills(&split["first"], left, top, cols, first_rows, tab);
            fills(
                &split["second"],
                left,
                top + first_rows + 1,
                cols,
                rows - first_rows - 1,
                tab,
            );
        }
    }
    let side = |field: &str| tab[field].as_u64().unwrap();
    fills(&tab["root"], 0, 0, side("cols"), side("rows"), tab);
}

/// A tree in short: a pane as `id:COLSxROWS@LEFT,TOP`, a horizontal split as
/// `(first | second)`, a vertical one as `(first / second)`.
pub fn shape(node: &Value) -> String {
    if let Some(pane) = node.get("pane") {
        return format!(
            "{}:{}x{}@{},{}",
            pane["id"], pane["cols"], pane["rows"], pane["left"], pane["top"]
        );
    }
    let split = &node["split"];
    let divider = match split["direction"].as_str().unwrap() {
        "horizontal" => "|",
        "vertical" => "/",
        other => panic!("a split's direction is {:?}", other),
    };
    format!(
        "({} {divider} {})",
        shape(&split["first"]),
        shape(&split["second"])
    )
}

/// The shape of the tab holding `pane`.
pub fn tab_shape(server: &Server, pane: u64) -> String {
    shape(&layout(server, pane)["root"])
}

/// Splits `pane` with `args`, returning the new pane.
pub fn split(server: &Server, pane: u64, args: &[&str]) -> u64 {
    let pane = pane.to_string();
    let out = server.cli(&[&["split-pane", "--pane-id", &pane], args].concat());
    out.trim().parse().unwrap()
}

/// A unix socket that passes each connection made to it on to a server's
/// socket, copying both ways, until it is told to cut the connections it
/// passes: the server runs on, and a client sees its connection end.
pub struct Forwarder {
    path: PathBuf,
    state: Arc<std::sync::Mutex<Forwarding>>,
}

struct Forwarding {
    /// The server socket the next connection is passed to.
    to: PathBuf,
    /// Both ends of each connection passed, to cut.
    passed: Vec<std::os::unix::net::UnixStream>,
    /// How many connections it has passed.
    count: usize,
}

impl Forwarder {
    /// A socket at `path` passing connections on to the server socket `to`.
    pub fn new(to: &Path, path: &Path) -> Self {
        use std::os::unix::net::{UnixListener, UnixStream};
        let listener = UnixListener::bind(path).unwrap();
        let state = Arc::new(std::sync::Mutex::new(Forwarding {
            to: to.to_path_buf(),
            passed: vec![],
            count: 0,
        }));
        std::thread::spawn({
            let state = Arc::clone(&state);
            move || {
                for client in listener.incoming() {
                    let Ok(client) = client else { break };
                    let to = state.lock().unwrap().to.clone();
                    let Ok(server) = UnixStream::connect(&to) else {
                        continue;
                    };
                    {
                        let mut state = state.lock().unwrap();
                        state.passed.push(client.try_clone().unwrap());
                        state.passed.push(server.try_clone().unwrap());
                        state.count += 1;
                    }
                    for (mut from, mut into) in [
                        (client.try_clone().unwrap(), server.try_clone().unwrap()),
                        (server, client),
                    ] {
                        std::thread::spawn(move || {
                            std::io::copy(&mut from, &mut into).ok();
                            into.shutdown(std::net::Shutdown::Write).ok();
                        });
                    }
                }
            }
        });
        Self {
            path: path.to_path_buf(),
            state,
        }
    }

    /// Where clients connect.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// End every connection passed so far, at both ends.
    pub fn cut(&self) {
        for stream in self.state.lock().unwrap().passed.drain(..) {
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
    }

    /// Pass the connections made from now on to the server socket `to`.
    pub fn pass_to(&self, to: &Path) {
        self.state.lock().unwrap().to = to.to_path_buf();
    }

    /// How many connections it has passed.
    pub fn passed(&self) -> usize {
        self.state.lock().unwrap().count
    }
}
