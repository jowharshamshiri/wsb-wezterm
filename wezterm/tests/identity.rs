//! The name and version each program reports itself by, which programs that
//! drive it read from `--version`.
use std::path::{Path, PathBuf};
use std::process::Command;

/// The version wsb assigns the wsb-wezterm project, its version.txt: every
/// program names itself by it.
fn project_version() -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../version.txt");
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("cannot read {}: {}", file.display(), e));
    text.trim().to_string()
}

/// The program `name`, built beside `wsb-wezterm`.
fn program(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_wsb-wezterm")).with_file_name(format!(
        "{}{}",
        name,
        std::env::consts::EXE_SUFFIX
    ));
    assert!(
        path.exists(),
        "{} is missing; build it with: cargo build -p wezterm -p wezterm-gui -p wezterm-mux-server",
        path.display()
    );
    path
}

/// What `program --version` prints, failing the test if it fails.
fn version_of(program: &Path) -> String {
    let output = Command::new(program)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("run {} --version: {}", program.display(), e));
    assert!(
        output.status.success(),
        "{}: {:?}",
        program.display(),
        output
    );
    String::from_utf8(output.stdout).expect("utf-8 version")
}

/// Each program answers `--version` with its name and the project's version,
/// the same in each. The GUI answers before it starts anything else, so it
/// must know its version before then.
#[test]
fn every_program_names_itself_by_the_projects_version() {
    let version = project_version();
    for name in ["wsb-wezterm", "wsb-wezterm-gui", "wsb-wezterm-mux-server"] {
        assert_eq!(
            version_of(&program(name)),
            format!("{} {}\n", name, version),
            "{} --version",
            name
        );
    }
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
    assert_eq!(
        info,
        serde_json::json!({
            "program": "wsb-wezterm",
            "version": project_version(),
            "commit": option_env!("WSB_WEZTERM_SOURCE_COMMIT"),
            "release": null,
        })
    );
}
