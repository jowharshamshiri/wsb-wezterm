//! Building the programs, and checking what was built before it is archived.

use crate::layout::PROGRAMS;
use crate::{glibc, source_commit, Result};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The cargo packages whose binaries are [`PROGRAMS`].
const PACKAGES: [&str; 4] = [
    "wezterm",
    "wezterm-gui",
    "wezterm-mux-server",
    "strip-ansi-escapes",
];

/// The oldest system the programs are built to run on.
pub enum Floor {
    /// macOS: the deployment target, as `11.0`.
    MacOs(&'static str),
    /// Linux: the glibc, as `2.34`, which zig compiles and links the programs for.
    Glibc(&'static str),
}

/// What a build produced, the paths of the machine it was built on, which no program may carry,
/// and on Linux the glibc no program may need a newer version of.
pub struct Built {
    pub programs: Vec<(&'static str, PathBuf)>,
    pub machine_paths: Vec<PathBuf>,
    pub glibc: Option<glibc::Release>,
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let shown = format!("{:?}", cmd);
    let out = cmd
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cannot run {}: {}", shown, e))?;
    if !out.status.success() {
        return Err(format!("{} failed ({})", shown, out.status));
    }
    Ok(out.stdout)
}

/// The version being released: the repository's version.txt, which every program names itself by
/// (wezterm-version's build script).
pub fn version(repo: &Path) -> Result<String> {
    crate::version_file::read(&repo.join("version.txt"))
}

/// Cargo's home, as the dependency graph reads crates from it.
fn cargo_home(meta: &serde_json::Value) -> Option<PathBuf> {
    meta["packages"].as_array()?.iter().find_map(|p| {
        let manifest = p["manifest_path"].as_str()?;
        ["/registry/", "/git/checkouts/"].iter().find_map(|marker| {
            manifest
                .find(marker)
                .map(|at| PathBuf::from(&manifest[..at]))
        })
    })
}

/// The flags that replace this machine's paths, wherever rustc writes one into a program, with
/// fixed ones; rustc applies the last prefix that matches, so the most specific comes last.
fn remaps(pairs: &[(PathBuf, &str)]) -> String {
    pairs
        .iter()
        .map(|(from, to)| format!("--remap-path-prefix={}={}", from.display(), to))
        .collect::<Vec<_>>()
        .join("\u{1f}")
}

/// The target rustc builds for when given none: this machine's, which the programs are built for.
pub(crate) fn rustc_host() -> Result<String> {
    let out = run(Command::new("rustc").arg("-vV"))?;
    String::from_utf8_lossy(&out)
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .map(|h| h.trim().to_owned())
        .ok_or_else(|| "rustc -vV names no host".to_owned())
}

/// Runs git in `repo` with the environment's repository variables removed, which a hook sets
/// and which would point git elsewhere; its output, trimmed.
fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = run(Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE"))?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// The commit a release is built from: the checkout's own HEAD when it holds nothing else, its
/// submodules included, or, for a tree with no git metadata of its own (a release guest's), the
/// commit `get` gives in [`source_commit::SOURCE_COMMIT`]; one given that the checkout is not is
/// refused, naming both. A release says it was built from that commit (`--build-info`).
pub fn source_commit(repo: &Path, get: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    let given = source_commit::given(get)?;
    if !repo.join(".git").exists() {
        return given.ok_or_else(|| {
            format!(
                "{} has no git metadata of its own, and {} names no commit: a release says the \
                 commit it is built from",
                repo.display(),
                source_commit::SOURCE_COMMIT
            )
        });
    }
    let changed = git(repo, &["status", "--porcelain", "--ignore-submodules=none"])?;
    if !changed.is_empty() {
        return Err(format!(
            "{} holds changes no commit has, and a release is built from exactly a commit: {}",
            repo.display(),
            changed.lines().take(10).collect::<Vec<_>>().join("; ")
        ));
    }
    let head = git(repo, &["rev-parse", "HEAD"])?;
    if !source_commit::is_commit(&head) {
        return Err(format!(
            "{} names its HEAD as {:?}, not a commit",
            repo.display(),
            head
        ));
    }
    match given {
        Some(given) if given != head => Err(format!(
            "{} names {}, and the checkout at {} is {}: a release names the commit it is built from",
            source_commit::SOURCE_COMMIT,
            given,
            repo.display(),
            head
        )),
        _ => Ok(head),
    }
}

/// Builds the programs for this machine's platform and `floor`, given the release line in the
/// environment, which the build bakes into `wsb-wezterm`, and `commit`, which it names. On Linux
/// zig, found on PATH, compiles the C and C++ and links the programs for the glibc of the floor
/// (the `glibc` module says why). A build that leaves a symbolic link in cargo's build folder
/// fails, naming the links.
pub fn build(repo: &Path, floor: Floor, commit: &str) -> Result<Built> {
    let meta: serde_json::Value = serde_json::from_slice(&run(Command::new("cargo")
        .current_dir(repo)
        .args(["metadata", "--format-version", "1", "--locked"]))?)
    .map_err(|e| format!("cargo metadata: {}", e))?;
    let target_dir = PathBuf::from(
        meta["target_directory"]
            .as_str()
            .ok_or("cargo metadata names no target directory")?,
    );
    let sysroot = PathBuf::from(
        String::from_utf8_lossy(&run(Command::new("rustc").args(["--print", "sysroot"]))?).trim(),
    );
    let host = rustc_host()?;
    let mut pairs: Vec<(PathBuf, &str)> = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.parent().is_some())
    {
        pairs.push((home, "/home"));
    }
    if let Some(home) = cargo_home(&meta) {
        pairs.push((home, "/cargo"));
    }
    let zig = match floor {
        Floor::Glibc(release) => {
            let release = glibc::Release::parse(release)
                .ok_or_else(|| format!("{:?} is not a glibc release", release))?;
            let target = glibc::zig_target(&host, &release)?;
            let zig = glibc::Zig::prepare(
                &glibc::find_zig(&std::env::var_os("PATH").unwrap_or_default())?,
                &target,
                Path::new(glibc::SYSTEM_HEADERS),
            )?;
            eprintln!(
                "wsb-wezterm-dist: compiling and linking with zig {} ({}) for {}",
                zig.version()?,
                zig.home.display(),
                target
            );
            pairs.push((zig.home.clone(), "/zig"));
            Some((zig, release))
        }
        Floor::MacOs(_) => None,
    };
    pairs.extend([
        (repo.to_path_buf(), "/wsb-wezterm"),
        (target_dir.clone(), "/build"),
        (sysroot, "/rustc"),
    ]);

    let mut cmd = Command::new("cargo");
    cmd.current_dir(repo)
        .env("CARGO_ENCODED_RUSTFLAGS", remaps(&pairs))
        .env(source_commit::SOURCE_COMMIT, commit)
        .args([
            "build",
            "--locked",
            "--release",
            "--message-format=json-render-diagnostics",
        ]);
    for package in PACKAGES {
        cmd.args(["-p", package]);
    }
    if zig.is_some() {
        // OpenSSL, which a build from source on Linux takes from the system, is built from its
        // source too and linked statically: the system's OpenSSL headers sit among its glibc's,
        // which zig must not be shown, and its libssl is of the system's own version, which a
        // release cannot know.
        cmd.args(["--features", "openssl/vendored"]);
    }
    if let Floor::MacOs(target) = floor {
        cmd.env("MACOSX_DEPLOYMENT_TARGET", target);
    }
    if let Some((zig, _)) = &zig {
        zig.apply(
            &mut cmd,
            &host,
            &std::env::var_os("PATH").unwrap_or_default(),
        )?;
    }
    let shown = format!("{:?}", cmd);
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot run {}: {}", shown, e))?;
    let stdout = child.stdout.take().expect("piped");
    let mut programs: Vec<(&'static str, PathBuf)> = Vec::new();
    for line in std::io::BufReader::new(stdout).lines() {
        let line = line.map_err(|e| format!("reading cargo's messages: {}", e))?;
        if let Some((name, path)) = executable(&line)? {
            programs.retain(|(n, _)| *n != name);
            programs.push((name, path));
        }
    }
    let status = child
        .wait()
        .map_err(|e| format!("waiting for {}: {}", shown, e))?;
    if !status.success() {
        return Err(format!("{} failed ({})", shown, status));
    }
    for program in PROGRAMS {
        if !programs.iter().any(|(n, _)| *n == program) {
            return Err(format!(
                "cargo built no {}: its messages name no such executable",
                program
            ));
        }
    }
    no_links(&target_dir)?;
    let mut machine_paths: Vec<PathBuf> = pairs.into_iter().map(|(from, _)| from).collect();
    // Not remapped, as a path that changes from one build to the next would have cargo build
    // everything again: no program names it.
    machine_paths.extend(zig.as_ref().map(|(zig, _)| zig.folder().to_path_buf()));
    Ok(Built {
        programs,
        machine_paths,
        glibc: zig.map(|(_, release)| release),
    })
}

/// The symbolic links in `folder` and in every folder in it, sorted, never following one.
pub fn links(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {}", dir.display(), e))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read {}: {}", dir.display(), e))?;
            let kind = entry
                .file_type()
                .map_err(|e| format!("cannot read {}: {}", entry.path().display(), e))?;
            if kind.is_symlink() {
                found.push(entry.path());
            } else if kind.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Refuses a build folder that holds a symbolic link, naming the links: a build folder is kept
/// from one build to the next, in a cache a release machine is given and hands back, which takes
/// no link.
fn no_links(folder: &Path) -> Result<()> {
    let found = links(folder)?;
    if found.is_empty() {
        return Ok(());
    }
    let shown: Vec<String> = found
        .iter()
        .take(10)
        .map(|link| link.display().to_string())
        .collect();
    Err(format!(
        "the build left {} symbolic link(s) in its build folder {}, which is kept for the next \
         build in a cache that takes no link: {}{}",
        found.len(),
        folder.display(),
        shown.join(", "),
        if found.len() > shown.len() {
            ", …"
        } else {
            ""
        }
    ))
}

/// The program a line of cargo's messages says was built, if it is one of [`PROGRAMS`].
fn executable(line: &str) -> Result<Option<(&'static str, PathBuf)>> {
    if !line.starts_with('{') {
        return Ok(None);
    }
    let message: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| format!("cargo wrote a message that is not JSON ({}): {}", e, line))?;
    let is_bin = message["target"]["kind"]
        .as_array()
        .is_some_and(|k| k.iter().any(|k| k == "bin"));
    if message["reason"] != "compiler-artifact" || !is_bin {
        return Ok(None);
    }
    let Some(name) = PROGRAMS.iter().find(|p| message["target"]["name"] == **p) else {
        return Ok(None);
    };
    let path = message["executable"]
        .as_str()
        .ok_or_else(|| format!("cargo built {} and names no executable for it", name))?;
    Ok(Some((name, PathBuf::from(path))))
}

/// What a release of `version` built from `commit` on the release line `line` (as the build
/// bakes it: registry, channel, environment, roots, charter roots) answers to `--build-info`.
pub fn expected_build_info(version: &str, commit: &str, line: &str) -> serde_json::Value {
    let parts: Vec<&str> = line.split(' ').collect();
    serde_json::json!({
        "program": "wsb-wezterm",
        "version": version,
        "commit": commit,
        "release": {"channel": parts[1], "registry": parts[0], "environment": parts[2]},
    })
}

/// The programs that answer `--version` with their name and the release's version.
const NAMED_BY_VERSION: [&str; 3] = ["wsb-wezterm", "wsb-wezterm-gui", "wsb-wezterm-mux-server"];

/// Holds the programs to what a release is: none carries the build machine's paths, on Linux
/// none needs a glibc newer than the floor it was built for, each of [`NAMED_BY_VERSION`] says
/// it is this version, and `wsb-wezterm`, which upgrades the set, carries the release line it
/// was given and says in `--build-info` that it is this version built from `commit` on that
/// line.
pub fn check(built: &Built, version: &str, line: &str, commit: &str) -> Result<()> {
    for (name, path) in &built.programs {
        let bytes =
            std::fs::read(path).map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        if let Some(found) = carried(&bytes, &built.machine_paths) {
            return Err(format!(
                "{} ({}) carries the build machine's path {}: it was built without its paths remapped",
                name,
                path.display(),
                found.display()
            ));
        }
        if let Some(floor) = &built.glibc {
            glibc::check(name, path, floor)?;
        }
        if NAMED_BY_VERSION.contains(name) {
            let said = says(path, "--version")?;
            if said != format!("{} {}", name, version) {
                return Err(format!(
                    "{} says {:?}, and the release is {} {}",
                    path.display(),
                    said,
                    name,
                    version
                ));
            }
        }
        if *name == "wsb-wezterm" {
            if !bytes.windows(line.len()).any(|w| w == line.as_bytes()) {
                return Err(format!(
                    "{} was built without the release line it was given ({})",
                    path.display(),
                    line
                ));
            }
            let answered = says(path, "--build-info")?;
            let info: serde_json::Value = serde_json::from_str(&answered).map_err(|e| {
                format!(
                    "{} --build-info printed {:?}, not JSON: {}",
                    path.display(),
                    answered,
                    e
                )
            })?;
            let expected = expected_build_info(version, commit, line);
            if info != expected {
                return Err(format!(
                    "{} --build-info says {}, and the release is {}",
                    path.display(),
                    info,
                    expected
                ));
            }
        }
    }
    Ok(())
}

/// The first of `paths`, followed by a separator, that `bytes` contains.
fn carried<'a>(bytes: &[u8], paths: &'a [PathBuf]) -> Option<&'a PathBuf> {
    paths.iter().find(|path| {
        let needle = format!("{}{}", path.display(), std::path::MAIN_SEPARATOR);
        bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}

/// The first line `<program> <argument>` prints, run with nothing of this machine's
/// environment but its path.
fn says(program: &Path, argument: &str) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.arg(argument).env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    let out = run(&mut cmd)?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_owned())
}

/// The terminfo entry compiled by the system's `tic` into a folder of its own, `into`, as a
/// macOS bundle carries it.
pub fn compile_terminfo(repo: &Path, into: &Path) -> Result<()> {
    std::fs::create_dir_all(into)
        .map_err(|e| format!("cannot create {}: {}", into.display(), e))?;
    run(Command::new("tic")
        .arg("-x")
        .arg("-o")
        .arg(into)
        .arg(repo.join("termwiz/data/wsb-wezterm.terminfo")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_programs_executables_are_taken_from_cargos_messages() {
        let artifact = |name: &str, kind: &str, exe: &str| {
            serde_json::json!({
                "reason": "compiler-artifact",
                "target": { "name": name, "kind": [kind] },
                "executable": exe,
            })
            .to_string()
        };
        assert_eq!(
            executable(&artifact("wsb-wezterm-gui", "bin", "/b/wsb-wezterm-gui")).unwrap(),
            Some(("wsb-wezterm-gui", PathBuf::from("/b/wsb-wezterm-gui")))
        );
        assert_eq!(
            executable(&artifact("wezterm", "lib", "/b/libwezterm.rlib")).unwrap(),
            None
        );
        assert_eq!(
            executable(&artifact("sync-color-schemes", "bin", "/b/x")).unwrap(),
            None
        );
        assert_eq!(executable("   Compiling wezterm v0.1.0").unwrap(), None);
    }

    #[test]
    fn a_program_carrying_a_build_machine_path_is_caught() {
        let paths = [PathBuf::from("/home/someone")];
        assert_eq!(
            carried(b"x /home/someone/src/lib.rs", &paths),
            Some(&paths[0])
        );
        assert_eq!(carried(b"x /wsb-wezterm/src/lib.rs", &paths), None);
    }

    /// A build folder holding a symbolic link, at any depth, to a file, to a folder or to
    /// nothing, is refused, naming each; a link to a folder is not followed.
    #[cfg(unix)]
    #[test]
    fn a_build_folder_holding_a_symbolic_link_is_refused_naming_each() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("target");
        let deep = folder.join("release").join("build").join("out");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("lib.a"), "").unwrap();
        no_links(&folder).unwrap();

        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("hidden.h"), "").unwrap();
        std::os::unix::fs::symlink(outside.join("hidden.h"), outside.join("inner")).unwrap();
        let to_file = deep.join("lib.so");
        let to_folder = folder.join("release").join("include");
        let to_nothing = folder.join("lld.id");
        std::os::unix::fs::symlink(deep.join("lib.a"), &to_file).unwrap();
        std::os::unix::fs::symlink(&outside, &to_folder).unwrap();
        std::os::unix::fs::symlink("6f1ed002ab5595859014ebf0951522d9", &to_nothing).unwrap();
        let mut expected = vec![to_file, to_folder, to_nothing];
        expected.sort();
        assert_eq!(links(&folder).unwrap(), expected);
        let e = no_links(&folder).unwrap_err();
        assert!(
            e.contains("left 3 symbolic link(s)")
                && e.contains(&folder.display().to_string())
                && expected
                    .iter()
                    .all(|link| e.contains(&link.display().to_string())),
            "{}",
            e
        );
    }

    #[test]
    fn a_release_is_named_by_version_txt_in_the_published_form() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("version.txt"), "1.51.3451\n").unwrap();
        assert_eq!(version(dir.path()).unwrap(), "1.51.3451");
        std::fs::write(dir.path().join("version.txt"), "20261117-120000-dc780c05\n").unwrap();
        assert!(version(dir.path())
            .unwrap_err()
            .contains("not the <major>.<minor>.<patch>"));
        std::fs::write(dir.path().join("version.txt"), "1.51\n").unwrap();
        assert!(version(dir.path())
            .unwrap_err()
            .contains("holds \"1.51\", not the <major>.<minor>.<patch>"));
        std::fs::remove_file(dir.path().join("version.txt")).unwrap();
        assert!(version(dir.path()).unwrap_err().contains("cannot read"));
    }

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A stand-in wsb-wezterm that carries `line` in its bytes, as a released one does, and says
    /// `version` for --version and `info` for --build-info.
    #[cfg(unix)]
    fn stand_in(dir: &Path, line: &str, version: &str, info: &str) -> Built {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("wsb-wezterm");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\n# {}\n[ \"$1\" = --build-info ] && {{ printf '%s\\n' '{}'; exit 0; }}\nprintf '%s\\n' '{}'\n",
                line, info, version
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Built {
            programs: vec![("wsb-wezterm", program)],
            machine_paths: vec![],
            glibc: None,
        }
    }

    /// The program is held to its line, its version and the commit it names.
    #[cfg(unix)]
    #[test]
    fn wsb_wezterm_is_held_to_its_line_its_version_and_its_commit() {
        let _processes = crate::processes();
        let dir = tempfile::tempdir().unwrap();
        let line = "https://r.example release prod a,b,c d,e,f";
        let info = expected_build_info("1.2.3", COMMIT, line).to_string();
        let built = stand_in(dir.path(), line, "wsb-wezterm 1.2.3", &info);
        check(&built, "1.2.3", line, COMMIT).unwrap();
        assert!(check(&built, "1.2.4", line, COMMIT)
            .unwrap_err()
            .contains("says \"wsb-wezterm 1.2.3\""));
        assert!(check(
            &built,
            "1.2.3",
            "https://r.example nightly prod a,b,c d,e,f",
            COMMIT
        )
        .unwrap_err()
        .contains("without the release line"));
        let other = "f".repeat(40);
        let error = check(&built, "1.2.3", line, &other).unwrap_err();
        assert!(
            error.contains("--build-info") && error.contains(COMMIT),
            "{}",
            error
        );
        let none = stand_in(
            dir.path(),
            line,
            "wsb-wezterm 1.2.3",
            &serde_json::json!({"program": "wsb-wezterm", "version": "1.2.3", "commit": null,
                                "release": {"channel": "release", "registry": "https://r.example",
                                            "environment": "prod"}})
            .to_string(),
        );
        assert!(check(&none, "1.2.3", line, COMMIT)
            .unwrap_err()
            .contains("--build-info"));
    }

    /// Each program that names a version is held to the release's: the GUI answering before it
    /// knows its version is refused.
    #[cfg(unix)]
    #[test]
    fn every_program_that_names_a_version_is_held_to_the_releases() {
        use std::os::unix::fs::PermissionsExt;
        let _processes = crate::processes();
        let dir = tempfile::tempdir().unwrap();
        let line = "https://r.example release prod a,b,c d,e,f";
        let info = expected_build_info("1.2.3", COMMIT, line).to_string();
        let mut built = stand_in(dir.path(), line, "wsb-wezterm 1.2.3", &info);
        let gui = dir.path().join("wsb-wezterm-gui");
        let says = |text: &str| {
            std::fs::write(&gui, format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", text)).unwrap();
            std::fs::set_permissions(&gui, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        built.programs.push(("wsb-wezterm-gui", gui.clone()));
        says("wsb-wezterm-gui 1.2.3");
        check(&built, "1.2.3", line, COMMIT).unwrap();
        says("wsb-wezterm-gui someone forgot to call assign_version_info");
        let error = check(&built, "1.2.3", line, COMMIT).unwrap_err();
        assert!(
            error.contains("the release is wsb-wezterm-gui 1.2.3"),
            "{}",
            error
        );
    }

    #[test]
    fn a_release_says_what_it_is_in_the_shape_every_published_program_does() {
        assert_eq!(
            expected_build_info(
                "1.2.3",
                COMMIT,
                "https://r.example nightly staging a,b,c d,e,f"
            ),
            serde_json::json!({
                "program": "wsb-wezterm",
                "version": "1.2.3",
                "commit": COMMIT,
                "release": {"channel": "nightly", "registry": "https://r.example", "environment": "staging"},
            })
        );
    }

    /// Runs git in `dir` with nothing of the machine's configuration.
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.join(".no-global-config"))
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?}: {:?}", args, out);
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A release is built from exactly a commit: its checkout's own, clean, or the one its build
    /// is given for a tree with no git metadata of its own, as a release guest's is; never none,
    /// a commit of another shape, or a commit the checkout is not.
    #[test]
    fn a_release_is_built_from_exactly_a_commit() {
        let _processes = crate::processes();
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            source_commit(plain.path(), &|_| Some(COMMIT.to_string())).unwrap(),
            COMMIT
        );
        let error = source_commit(plain.path(), &|_| None).unwrap_err();
        assert!(
            error.contains("no git metadata") && error.contains("WSB_WEZTERM_SOURCE_COMMIT"),
            "{}",
            error
        );
        let error = source_commit(plain.path(), &|_| Some("abc".to_string())).unwrap_err();
        assert!(
            error.contains("WSB_WEZTERM_SOURCE_COMMIT") && error.contains("abc"),
            "{}",
            error
        );

        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q"]);
        std::fs::write(repo.path().join("tracked"), "one").unwrap();
        git(repo.path(), &["add", "tracked"]);
        git(repo.path(), &["commit", "-q", "-m", "one"]);
        let head = git(repo.path(), &["rev-parse", "HEAD"]);
        assert_eq!(source_commit(repo.path(), &|_| None).unwrap(), head);
        assert_eq!(
            source_commit(repo.path(), &|_| Some(head.clone())).unwrap(),
            head
        );
        let error = source_commit(repo.path(), &|_| Some(COMMIT.to_string())).unwrap_err();
        assert!(error.contains(COMMIT) && error.contains(&head), "{}", error);
        std::fs::write(repo.path().join("new"), "").unwrap();
        let error = source_commit(repo.path(), &|_| None).unwrap_err();
        assert!(
            error.contains("exactly a commit") && error.contains("new"),
            "{}",
            error
        );
    }
}
