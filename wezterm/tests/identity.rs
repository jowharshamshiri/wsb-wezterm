//! The name the command line program reports itself by, which programs that
//! drive it read from `--version`.
use std::process::Command;

#[test]
fn version_names_the_program_and_its_build() {
    let output = Command::new(env!("CARGO_BIN_EXE_wsb-wezterm"))
        .arg("--version")
        .output()
        .expect("run wsb-wezterm --version");
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 version");
    let mut words = stdout.split_whitespace();
    assert_eq!(words.next(), Some("wsb-wezterm"), "{:?}", stdout);
    let build = words.next().expect("a build after the name");
    assert!(
        build.len() >= "YYYYMMDD-HHMMSS-HASH".len() && build.matches('-').count() == 2,
        "{:?}",
        stdout
    );
    assert_eq!(words.next(), None, "{:?}", stdout);
}

/// `wsb-wezterm --build-info`, given alone, says what the program is as one line of JSON: the
/// program, the version `--version` names it by, the commit it was built from (none for a
/// build given none, as this test's is) and the release line it follows (none for a build from
/// source).
#[test]
fn build_info_says_what_the_program_is() {
    let output = Command::new(env!("CARGO_BIN_EXE_wsb-wezterm"))
        .arg("--build-info")
        .output()
        .expect("run wsb-wezterm --build-info");
    assert!(output.status.success(), "{:?}", output);
    let stdout = String::from_utf8(output.stdout).expect("utf-8 build info");
    assert_eq!(stdout.lines().count(), 1, "{:?}", stdout);
    let info: serde_json::Value = serde_json::from_str(&stdout).expect("JSON");
    let version = Command::new(env!("CARGO_BIN_EXE_wsb-wezterm"))
        .arg("--version")
        .output()
        .expect("run wsb-wezterm --version");
    let named = String::from_utf8(version.stdout).expect("utf-8 version");
    let build = named
        .split_whitespace()
        .nth(1)
        .expect("a build after the name");
    assert_eq!(
        info,
        serde_json::json!({
            "program": "wsb-wezterm",
            "version": build,
            "commit": option_env!("WSB_WEZTERM_SOURCE_COMMIT"),
            "release": null,
        })
    );
}
