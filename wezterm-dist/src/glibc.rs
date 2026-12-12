//! The oldest glibc a Linux release runs on: building the programs for it, and checking that
//! they ask for no newer one.
//!
//! A Linux program asks for the glibc it was compiled and linked against, not the one it was
//! meant for. Each symbol it takes from the C library is bound, when it is linked, to the newest
//! version of that symbol the linked library defines: `atan2f` linked against glibc 2.43 needs
//! `GLIBC_2.43`, and Rust code is bound so too. Compiled C is bound earlier, by the headers:
//! glibc 2.38's headers turn `strtol` into `__isoc23_strtol` in C23 and with `_GNU_SOURCE`. The
//! dynamic loader of an older glibc refuses to start a program that needs a version it lacks.
//!
//! So a release is compiled and linked by zig for the glibc of its floor
//! (`x86_64-linux-gnu.2.34`): zig carries that glibc's headers, and links against stand-ins of
//! its libraries that define only the symbol versions it has, with lld. C++ is linked with
//! zig's own libc++, statically, so a release needs no newer libstdc++ than the machine's
//! either; OpenSSL is built from its source and linked statically (the build says why). The
//! system's other libraries (X11, xcb, xkbcommon, Wayland, fontconfig, zlib) are linked by their
//! names, as they are found on the building machine, and are the running machine's own.
//!
//! Their headers are the building machine's, in `/usr/include` among its glibc's, which C
//! compiled for the floor must never see: a build script names that folder when pkg-config says
//! a library's headers are there, and searched as named it would come ahead of zig's, so that
//! the machine's glibc headers were compiled against in place of 2.34's. The compilers search it
//! less every header of a name zig's own folders hold, after those ([`SystemHeaders`]). zig hands
//! a call that compiles and links nothing (`--version`) to clang as it is, and clang takes no
//! glibc in a target, so such a call is run for the target without it.
//!
//! What the loader checks is the version needs of the program (`.gnu.version_r`): for each
//! library, the versions the program cannot start without. A need the linker marked weak does not
//! stop it. Every other `GLIBC_*` need must be no newer than the floor; a `GLIBC_*` name that is
//! not a release of glibc (`GLIBC_PRIVATE`) is refused, as a need no floor covers.

use crate::Result;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A glibc release, as `2.34` or `2.2.5`, compared number by number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Release(Vec<u32>);

impl Release {
    pub fn parse(text: &str) -> Option<Release> {
        let numbers: Option<Vec<u32>> = text
            .split('.')
            .map(|n| {
                (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| n.parse().ok())
                    .flatten()
            })
            .collect();
        numbers.filter(|n| (2..=3).contains(&n.len())).map(Release)
    }
}

impl std::fmt::Display for Release {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u32::to_string).collect();
        f.write_str(&parts.join("."))
    }
}

/// The glibc release a `GLIBC_*` version name stands for: its number, or for the ABI marker
/// glibc names as a version, the release that introduced it. None for any other name.
fn release_of(name: &str) -> Option<Release> {
    match name.strip_prefix("GLIBC_")? {
        "ABI_DT_RELR" => Release::parse("2.36"),
        number => Release::parse(number),
    }
}

/// One version of a library that a program needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub library: String,
    pub version: String,
    /// Marked weak by the linker: the loader starts the program without it.
    pub weak: bool,
}

/// The version needs of the ELF program at `path`, as `readelf` reads them.
pub fn needs(path: &Path) -> Result<Vec<Need>> {
    let out = Command::new("readelf")
        .args(["--version-info", "--wide"])
        .arg(path)
        .output()
        .map_err(|e| {
            format!(
                "cannot run readelf, which reads the glibc versions {} needs: {}",
                path.display(),
                e
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "readelf --version-info {} failed ({}): {}",
            path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_needs(&String::from_utf8_lossy(&out.stdout)))
}

/// The needs in `readelf --version-info --wide`'s output: none when it has no version needs
/// section.
fn parse_needs(text: &str) -> Vec<Need> {
    let Some(section) = text.split("Version needs section").nth(1) else {
        return Vec::new();
    };
    let mut library = String::new();
    let mut needs = Vec::new();
    for line in section.lines().skip(1) {
        if line.trim().is_empty() {
            break;
        }
        let field = |name: &str| {
            line.split(name)
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .map(str::to_owned)
        };
        if let Some(file) = field("File: ") {
            library = file;
        } else if let (Some(version), Some(flags)) = (field("Name: "), field("Flags: ")) {
            needs.push(Need {
                library: library.clone(),
                version,
                weak: flags.split('|').any(|f| f.trim() == "WEAK"),
            });
        }
    }
    needs
}

/// The needs that stop a machine with glibc `floor` from starting the program: each `GLIBC_*`
/// need that is not weak and is newer than the floor, or is no glibc release at all.
pub fn above(needs: &[Need], floor: &Release) -> Vec<Need> {
    needs
        .iter()
        .filter(|n| !n.weak && n.version.starts_with("GLIBC_"))
        .filter(|n| release_of(&n.version).is_none_or(|r| r > *floor))
        .cloned()
        .collect()
}

/// Holds the program `name` at `path` to `floor`, naming every need above it.
pub fn check(name: &str, path: &Path, floor: &Release) -> Result<()> {
    let above = above(&needs(path)?, floor);
    if above.is_empty() {
        return Ok(());
    }
    let listed: Vec<String> = above
        .iter()
        .map(|n| format!("{} {}", n.library, n.version))
        .collect();
    Err(format!(
        "{} ({}) needs more than glibc {}, the oldest glibc a release runs on: {}; \
         the dynamic loader of a machine with glibc {} would refuse to start it",
        name,
        path.display(),
        floor,
        listed.join(", "),
        floor
    ))
}

/// zig, set up to compile and link for one glibc: the programs the build runs as its C and C++
/// compilers and its linker.
///
/// They, zig's cache and the copies of the machine's headers ([`SystemHeaders`]) are made in a
/// temporary folder of their own, outside the build folder, which is removed when this is
/// dropped. Both hold symbolic links: the copies are made of links, and zig keeps, beside each
/// library it links with lld and caches (the stand-ins of glibc's libraries), a link named
/// `lld.id` whose target is the digest of that link (`std.Build.Cache.writeSmallFile`). A build
/// folder holds no link ([`crate::build::links`]): it is kept from one build to the next, in a
/// cache a release machine is given and hands back, which takes no link. zig builds its
/// stand-ins and libc++ again for each release.
pub struct Zig {
    /// The folder zig is in, which holds its headers and libraries.
    pub home: PathBuf,
    /// The folder of the compilers and the linker, which the build finds on PATH by their names
    /// ([`CC`], [`CXX`], [`LINKER`]).
    pub bin: PathBuf,
    /// Where zig keeps what it builds for itself (the stand-in libraries, libc++).
    pub cache: PathBuf,
    /// The temporary folder `bin`, `cache` and the header copies are in, removed with this.
    folder: tempfile::TempDir,
}

/// The names of the C compiler, the C++ compiler and the linker zig is run as. The build is given
/// them by name, not by path: OpenSSL keeps the command line it was compiled with in the
/// programs (`OpenSSL_version(OPENSSL_CFLAGS)`), which would otherwise carry the build folder.
pub const CC: &str = "zig-glibc-cc";
pub const CXX: &str = "zig-glibc-c++";
pub const LINKER: &str = "zig-glibc-linker";

/// A zig target with the glibc it is built for, as zig names it: `x86_64-linux-gnu.2.34`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZigTarget {
    /// The target without its glibc, `x86_64-linux-gnu`: also the name of the folder Debian
    /// keeps a machine's headers for that target in (`/usr/include/x86_64-linux-gnu`).
    pub base: String,
    pub glibc: Release,
}

impl std::fmt::Display for ZigTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.base, self.glibc)
    }
}

/// The zig target of the Rust target `host` with glibc `floor`: `x86_64-linux-gnu.2.34` for
/// `x86_64-unknown-linux-gnu`.
pub fn zig_target(host: &str, floor: &Release) -> Result<ZigTarget> {
    let arch = host
        .strip_suffix("-unknown-linux-gnu")
        .filter(|a| !a.is_empty() && !a.contains('-'))
        .ok_or_else(|| {
            format!(
                "{} is not a glibc Linux target, which zig builds for a glibc floor",
                host
            )
        })?;
    Ok(ZigTarget {
        base: format!("{}-linux-gnu", arch),
        glibc: floor.clone(),
    })
}

/// The folder a Linux machine keeps its headers in: its C library's, and the libraries' a build
/// takes from the machine (X11, xcb, fontconfig and the rest).
pub const SYSTEM_HEADERS: &str = "/usr/include";

/// The zig on `path`, the value of PATH.
pub fn find_zig(path: &std::ffi::OsStr) -> Result<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join("zig"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            format!(
                "a Linux release is compiled and linked by zig, for the glibc it runs on, and \
                 PATH ({}) holds no zig",
                PathBuf::from(path).display()
            )
        })
}

/// A shell word that is `text` exactly.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The arguments with which a build asks a compiler about itself and compiles nothing:
/// `--version` and `-v` (cc-rs runs `--version` to tell zig from clang), `-###`, `-dump*`, and
/// `-?` (cc-rs runs it to tell cl from the others, which fail it).
const QUESTIONS: &str = "--version|-v|'-###'|-dumpmachine|-dumpversion|-dumpfullversion|'-?'";

/// The flags that name a folder of headers, as `-I <folder>` or `-I<folder>`.
const HEADER_FLAGS: [&str; 4] = ["-I", "-isystem", "-idirafter", "-iquote"];

/// A wrapper `name` that runs `zig <command>` for `target` with the arguments it is given, less
/// its caller's target, and each as `cases` (more arms of the shell `case` on `$arg`) has it.
/// A call that asks only questions of the compiler is run for the target without its glibc,
/// the one form of it clang takes; a call asking where a toolchain's files are is refused. A
/// folder of `headers.named` a caller names is searched as `headers.searched`.
fn wrapper(
    zig: &Path,
    name: &str,
    command: &str,
    target: &ZigTarget,
    headers: &SystemHeaders,
    cases: &str,
) -> String {
    let named: Vec<String> = headers
        .named
        .iter()
        .flat_map(|folder| {
            let folder = folder.display().to_string();
            [folder.clone(), format!("{}/", folder)]
        })
        .collect();
    let alone = named
        .iter()
        .map(|f| quoted(f))
        .collect::<Vec<_>>()
        .join("|");
    let joined = HEADER_FLAGS
        .iter()
        .flat_map(|flag| named.iter().map(move |f| quoted(&format!("{}{}", flag, f))))
        .collect::<Vec<_>>()
        .join("|");
    let searched: String = headers
        .searched
        .iter()
        .map(|folder| format!(" -idirafter {}", quoted(&folder.display().to_string())))
        .collect();
    format!(
        "#!/bin/sh\n\
         # Written by wsb-wezterm-dist: zig {command} for {target}.\n\
         skip=\n\
         header_flag=\n\
         system=\n\
         questions=1\n\
         for arg do\n\
         \x20   shift\n\
         \x20   if [ -n \"$skip\" ]; then skip=; continue; fi\n\
         \x20   if [ -n \"$header_flag\" ]; then\n\
         \x20       case $arg in\n\
         \x20           {alone}) system=1 ;;\n\
         \x20           *) set -- \"$@\" \"$header_flag\" \"$arg\" ;;\n\
         \x20       esac\n\
         \x20       header_flag=\n\
         \x20       continue\n\
         \x20   fi\n\
         \x20   case $arg in\n\
         \x20       -target) skip=1; continue ;;\n\
         \x20       --target=*) continue ;;\n\
         \x20       -print-*|--print-*)\n\
         \x20           printf '%s: refuses %s: clang would answer it about the files of this \
         machine'\\''s own toolchain, not of the glibc {glibc} zig compiles and links for\\n' \
         {name} \"$arg\" >&2\n\
         \x20           exit 2 ;;\n\
         \x20       {questions}) ;;\n\
         \x20       *) questions= ;;\n\
         \x20   esac\n\
         \x20   case $arg in\n\
         \x20       {flags}) header_flag=$arg; continue ;;\n\
         \x20       {joined}) system=1; continue ;;\n\
         {cases}\
         \x20   esac\n\
         \x20   set -- \"$@\" \"$arg\"\n\
         done\n\
         if [ -n \"$questions\" ]; then\n\
         \x20   exec {zig} {command} -target {base} \"$@\"\n\
         fi\n\
         if [ -n \"$system\" ]; then\n\
         \x20   set -- \"$@\"{searched}\n\
         fi\n\
         exec {zig} {command} -target {target} \"$@\"\n",
        command = command,
        target = target,
        base = target.base,
        glibc = target.glibc,
        name = quoted(name),
        questions = QUESTIONS,
        flags = HEADER_FLAGS.join("|"),
        alone = alone,
        joined = joined,
        searched = searched,
        cases = cases,
        zig = quoted(&zig.display().to_string()),
    )
}

/// The folders zig's `command` searches for headers when it compiles `language` for `target`,
/// as `zig <command> -E -v` lists them.
fn search_dirs(
    zig: &Path,
    command: &str,
    language: &str,
    target: &ZigTarget,
    cache: &Path,
) -> Result<Vec<PathBuf>> {
    let mut cmd = Command::new(zig);
    cmd.args([
        command,
        "-target",
        &target.to_string(),
        "-E",
        "-v",
        "-x",
        language,
    ])
    .arg("/dev/null")
    .env("ZIG_GLOBAL_CACHE_DIR", cache)
    .env("ZIG_LOCAL_CACHE_DIR", cache);
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {:?}: {}", cmd, e))?;
    let text = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!(
            "{:?} failed ({}): {}",
            cmd,
            out.status,
            text.trim()
        ));
    }
    let dirs = parse_search_dirs(&text);
    if dirs.is_empty() {
        return Err(format!(
            "{:?} names no folder it searches for headers: {}",
            cmd,
            text.trim()
        ));
    }
    Ok(dirs)
}

/// The folders in a compiler's `-v` account of where it searches for `#include <...>`.
fn parse_search_dirs(text: &str) -> Vec<PathBuf> {
    text.lines()
        .skip_while(|line| !line.starts_with("#include <...> search starts here:"))
        .skip(1)
        .take_while(|line| !line.starts_with("End of search list."))
        .map(|line| PathBuf::from(line.trim()))
        .collect()
}

/// This machine's headers less its C library's, which C compiled for the glibc floor sees when
/// it names this machine's header folder. A build script names it when pkg-config says a
/// library's headers are there (the pkg-config crate asks for system folders too), as for xcb:
/// searched as named, ahead of zig's, the machine's own glibc headers would be compiled against
/// in place of glibc 2.34's, binding newer symbols or asking for headers 2.34 has not.
struct SystemHeaders {
    /// The folders a caller names: `/usr/include`, and the folder of the target's own headers
    /// in it, `/usr/include/x86_64-linux-gnu`.
    named: Vec<PathBuf>,
    /// What is searched in their place, after zig's own folders, in the order GCC searches
    /// those: a copy, by links, of each, holding nothing of a name zig's folders hold.
    searched: Vec<PathBuf>,
}

impl SystemHeaders {
    /// Makes the copies in `dir`, a folder not there yet, of the headers in `system`, for zig at
    /// `zig` compiling for `target`. A header or folder of headers whose name zig's own folders
    /// hold, for C or C++ (`stdlib.h`, `sys`, `bits`, `linux`), is glibc's, the kernel's or the
    /// compiler's, and is left out, as is the target's folder in `system`, which is copied in its
    /// own right.
    fn mirror(
        zig: &Path,
        target: &ZigTarget,
        system: &Path,
        cache: &Path,
        dir: &Path,
    ) -> Result<Self> {
        let mut carried = std::collections::BTreeSet::new();
        for (command, language) in [("cc", "c"), ("c++", "c++")] {
            for folder in search_dirs(zig, command, language, target, cache)? {
                let entries = match std::fs::read_dir(&folder) {
                    Ok(entries) => entries,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("cannot read {}: {}", folder.display(), e)),
                };
                for entry in entries {
                    let entry =
                        entry.map_err(|e| format!("cannot read {}: {}", folder.display(), e))?;
                    carried.insert(entry.file_name());
                }
            }
        }
        let own = system.join(&target.base);
        let copies = [
            (own.clone(), dir.join(&target.base)),
            (system.to_path_buf(), dir.join("include")),
        ];
        for (from, to) in &copies {
            std::fs::create_dir_all(to)
                .map_err(|e| format!("cannot create {}: {}", to.display(), e))?;
            let entries = match std::fs::read_dir(from) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("cannot read {}: {}", from.display(), e)),
            };
            for entry in entries {
                let name = entry
                    .map_err(|e| format!("cannot read {}: {}", from.display(), e))?
                    .file_name();
                if carried.contains(&name) || from.join(&name) == own {
                    continue;
                }
                std::os::unix::fs::symlink(from.join(&name), to.join(&name)).map_err(|e| {
                    format!(
                        "cannot link {} to {}: {}",
                        to.join(&name).display(),
                        from.join(&name).display(),
                        e
                    )
                })?;
            }
        }
        Ok(SystemHeaders {
            named: vec![system.to_path_buf(), own],
            searched: copies.into_iter().map(|(_, to)| to).collect(),
        })
    }
}

impl Zig {
    /// Writes the compilers and the linker into the `bin` of a temporary folder of their own, in
    /// the system's folder for temporary files (`TMPDIR`), for the zig at `zig` and the zig
    /// target `target`, with `system` the machine's header folder. The linker's name is one
    /// rustc infers no linker flavor from, so it calls it as it calls cc. Each drops the target
    /// its caller names (cc-rs names Rust's, `--target=x86_64-unknown-linux-gnu`), which would
    /// replace zig's, and with it the glibc. zig hands a call that compiles and links nothing to
    /// clang as it is, and clang takes no glibc in a target: a call that only asks the compiler
    /// about itself (`--version`) is run for the target without its glibc. A call that names
    /// `system` searches this machine's headers less its C library's ([`SystemHeaders`]) after
    /// glibc 2.34's, in its place.
    /// The linker also drops `-Wl,-O1`, an optimization level zig's linker warns it ignores, and
    /// passes `-Wl,-Bdynamic` as `-Wl,-search_paths_first`: rustc gives a library a crate links
    /// without naming its kind after `-Bdynamic`, which to GNU ld means a shared library or else
    /// a static one (a crate's `-lssl` finds the static OpenSSL built from source that way), and
    /// to zig a shared library alone; `-search_paths_first` is zig's GNU `-Bdynamic`.
    pub fn prepare(zig: &Path, target: &ZigTarget, system: &Path) -> Result<Zig> {
        let home = zig
            .canonicalize()
            .map_err(|e| format!("cannot resolve {}: {}", zig.display(), e))?
            .parent()
            .ok_or_else(|| format!("{} is in no folder", zig.display()))?
            .to_path_buf();
        let zig = home.join("zig");
        let folder = tempfile::Builder::new()
            .prefix("wsb-wezterm-dist-zig-")
            .tempdir()
            .map_err(|e| {
                format!(
                    "cannot make a temporary folder in {} for zig's compilers, cache and \
                     header copies: {}",
                    std::env::temp_dir().display(),
                    e
                )
            })?;
        let dir = folder.path();
        let cache = dir.join("cache");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin)
            .map_err(|e| format!("cannot create {}: {}", bin.display(), e))?;
        let headers =
            SystemHeaders::mirror(&zig, target, system, &cache, &dir.join("system-headers"))?;
        let write = |name: &str, text: String| -> Result<()> {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join(name);
            std::fs::write(&path, text)
                .map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("cannot make {} executable: {}", path.display(), e))
        };
        let linking = "\x20       -Wl,-O1) continue ;;\n\
                       \x20       -Wl,-Bdynamic) set -- \"$@\" -Wl,-search_paths_first; continue ;;\n";
        write(CC, wrapper(&zig, CC, "cc", target, &headers, ""))?;
        write(CXX, wrapper(&zig, CXX, "c++", target, &headers, ""))?;
        write(
            LINKER,
            wrapper(&zig, LINKER, "cc", target, &headers, linking),
        )?;
        Ok(Zig {
            cache,
            bin,
            home,
            folder,
        })
    }

    /// The temporary folder the compilers, zig's cache and the header copies are in, which no
    /// program may carry the path of: it is gone once the build ends.
    pub fn folder(&self) -> &Path {
        self.folder.path()
    }

    /// Has `cmd`, a cargo build for the Rust target `host` run with `path` as its PATH, compile
    /// its C and C++ and link with these, found on PATH by name, the C++ against zig's libc++.
    pub fn apply(&self, cmd: &mut Command, host: &str, path: &std::ffi::OsStr) -> Result<()> {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone()).chain(std::env::split_paths(path)),
        )
        .map_err(|e| format!("cannot put {} on PATH: {}", self.bin.display(), e))?;
        let var = host.replace('-', "_");
        cmd.env("PATH", path)
            .env(format!("CC_{}", var), CC)
            .env(format!("CXX_{}", var), CXX)
            .env(format!("CXXSTDLIB_{}", var), "c++")
            .env(
                format!("CARGO_TARGET_{}_LINKER", var.to_uppercase()),
                LINKER,
            )
            .env("ZIG_GLOBAL_CACHE_DIR", &self.cache)
            .env("ZIG_LOCAL_CACHE_DIR", &self.cache);
        Ok(())
    }

    /// What `zig version` says.
    pub fn version(&self) -> Result<String> {
        let zig = self.home.join("zig");
        let out = Command::new(&zig)
            .arg("version")
            .output()
            .map_err(|e| format!("cannot run {}: {}", zig.display(), e))?;
        if !out.status.success() {
            return Err(format!("{} version failed ({})", zig.display(), out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(library: &str, version: &str, weak: bool) -> Need {
        Need {
            library: library.into(),
            version: version.into(),
            weak,
        }
    }

    #[test]
    fn glibc_releases_compare_number_by_number() {
        let r = |t: &str| Release::parse(t).unwrap();
        assert!(r("2.4") < r("2.34"));
        assert!(r("2.2.5") < r("2.3"));
        assert!(r("2.35") > r("2.34"));
        assert_eq!(r("2.34").to_string(), "2.34");
        for bad in ["2", "2.", "2.x", "2.3.4.5", "", "v2.34"] {
            assert_eq!(Release::parse(bad), None, "{:?}", bad);
        }
    }

    #[test]
    fn readelfs_version_needs_are_read_with_their_library_and_weakness() {
        let text = "\
Version symbols section '.gnu.version' contains 3 entries:
 Addr: 0x0000000000000500  Offset: 0x000500  Link: 6 (.dynsym)
  000:   0 (*local*)       2 (GLIBC_2.2.5)   3 (GLIBC_2.34)

Version needs section '.gnu.version_r' contains 2 entries:
 Addr: 0x0000000000000520  Offset: 0x000520  Link: 7 (.dynstr)
  000000: Version: 1  File: libm.so.6  Cnt: 1
  0x0010:   Name: GLIBC_2.43  Flags: none  Version: 4
  0x0020: Version: 1  File: libc.so.6  Cnt: 2
  0x0030:   Name: GLIBC_2.39  Flags: WEAK  Version: 5
  0x0040:   Name: GLIBC_2.2.5  Flags: none  Version: 2
";
        assert_eq!(
            parse_needs(text),
            vec![
                need("libm.so.6", "GLIBC_2.43", false),
                need("libc.so.6", "GLIBC_2.39", true),
                need("libc.so.6", "GLIBC_2.2.5", false),
            ]
        );
        assert_eq!(
            parse_needs("There are no version information sections.\n"),
            vec![]
        );
    }

    #[test]
    fn only_hard_glibc_needs_newer_than_the_floor_or_unplaceable_stop_a_release() {
        let floor = Release::parse("2.34").unwrap();
        let needs = [
            need("libc.so.6", "GLIBC_2.2.5", false),
            need("libc.so.6", "GLIBC_2.34", false),
            need("libc.so.6", "GLIBC_2.4", false),
            need("libc.so.6", "GLIBC_2.39", true),
            need("libgcc_s.so.1", "GCC_14.0", false),
            need("libxkbcommon.so.0", "V_0.5.0", false),
            need("libm.so.6", "GLIBC_2.35", false),
            need("libc.so.6", "GLIBC_PRIVATE", false),
            need("libc.so.6", "GLIBC_ABI_DT_RELR", false),
        ];
        assert_eq!(
            above(&needs, &floor),
            vec![
                need("libm.so.6", "GLIBC_2.35", false),
                need("libc.so.6", "GLIBC_PRIVATE", false),
                need("libc.so.6", "GLIBC_ABI_DT_RELR", false),
            ]
        );
        assert!(above(&needs, &Release::parse("2.36").unwrap())
            .iter()
            .all(|n| n.version == "GLIBC_PRIVATE"));
    }

    #[test]
    fn zig_targets_name_the_glibc() {
        let floor = Release::parse("2.34").unwrap();
        let target = zig_target("x86_64-unknown-linux-gnu", &floor).unwrap();
        assert_eq!(target.to_string(), "x86_64-linux-gnu.2.34");
        assert_eq!(target.base, "x86_64-linux-gnu");
        assert!(zig_target("x86_64-unknown-linux-musl", &floor).is_err());
        assert!(zig_target("aarch64-apple-darwin", &floor).is_err());
    }

    #[test]
    fn a_missing_zig_is_named_with_the_path_searched() {
        let dir = tempfile::tempdir().unwrap();
        let e = find_zig(dir.path().as_os_str()).unwrap_err();
        assert!(
            e.contains("holds no zig") && e.contains(&dir.path().display().to_string()),
            "{}",
            e
        );
    }

    /// The program `name` on `PATH`, which a test needs for `why`. Its absence fails the test,
    /// naming the program: a test that needs one never passes or skips without it.
    #[cfg(target_os = "linux")]
    fn needed(name: &str, why: &str) -> PathBuf {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "this test needs `{}` on PATH, {}, and PATH ({}) holds none",
                    name,
                    why,
                    PathBuf::from(&path).display()
                )
            })
    }

    #[cfg(target_os = "linux")]
    fn run(cmd: &mut Command) -> String {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{:?} failed ({}): {}",
            cmd,
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// The check names each need of a newer glibc in a real program. A library of the test's own
    /// stands for glibc, so the test holds on any machine whatever its glibc: it defines one
    /// symbol at GLIBC_2.30 and one at GLIBC_2.40.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_needing_a_newer_glibc_is_refused_naming_the_version() {
        let _processes = crate::processes();
        let cc = needed(
            "cc",
            "to build a stand-in glibc and a program that needs it",
        );
        needed("readelf", "to read which versions the program needs");
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let source = write(
            "lib.c",
            "int old_one(void) { return 1; }\nint new_one(void) { return 2; }\n",
        );
        let script = write(
            "lib.map",
            "GLIBC_2.30 { global: old_one; local: *; };\n\
             GLIBC_2.40 { global: new_one; } GLIBC_2.30;\n",
        );
        let library = dir.path().join("libstandin.so");
        run(Command::new(&cc)
            .args(["-shared", "-fPIC", "-Wl,-soname,libstandin.so", "-o"])
            .arg(&library)
            .arg(&source)
            .arg(format!("-Wl,--version-script={}", script.display())));
        let program = |name: &str, calls: &str| {
            let source = write(&format!("{}.c", name), calls);
            let program = dir.path().join(name);
            run(Command::new(&cc)
                .arg("-o")
                .arg(&program)
                .arg(&source)
                .arg(format!("-L{}", dir.path().display()))
                .arg("-lstandin"));
            program
        };
        let floor = Release::parse("2.34").unwrap();

        let newer = program(
            "newer",
            "int old_one(void); int new_one(void);\n\
             int main(void) { return old_one() + new_one(); }\n",
        );
        let e = check("newer", &newer, &floor).unwrap_err();
        assert!(
            e.contains("libstandin.so GLIBC_2.40")
                && !e.contains("GLIBC_2.30")
                && e.contains("needs more than glibc 2.34"),
            "{}",
            e
        );

        let older = program(
            "older",
            "int old_one(void);\nint main(void) { return old_one(); }\n",
        );
        check("older", &older, &floor).unwrap();
        assert!(needs(&older)
            .unwrap()
            .iter()
            .any(|n| n.version == "GLIBC_2.30"));
    }

    /// The build is given the compilers and the linker by names that carry no path, as OpenSSL
    /// keeps them in the programs, and those names find the wrappers first on its PATH.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_build_finds_the_compilers_and_the_linker_by_name_on_its_path() {
        let _processes = crate::processes();
        let zig = prepared();
        let mut cmd = Command::new("cargo");
        zig.apply(
            &mut cmd,
            "x86_64-unknown-linux-gnu",
            "/usr/bin:/bin".as_ref(),
        )
        .unwrap();
        let env: std::collections::HashMap<String, String> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.unwrap().to_string_lossy().into_owned(),
                )
            })
            .collect();
        let path: Vec<PathBuf> = std::env::split_paths(&env["PATH"]).collect();
        assert_eq!(
            path,
            [zig.bin.clone(), "/usr/bin".into(), "/bin".into()],
            "{:?}",
            env
        );
        for (var, name) in [
            ("CC_x86_64_unknown_linux_gnu", CC),
            ("CXX_x86_64_unknown_linux_gnu", CXX),
            ("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", LINKER),
        ] {
            assert_eq!(env[var], name);
            assert!(!name.contains('/'));
            let script = std::fs::read_to_string(path[0].join(name)).unwrap();
            assert!(
                script.contains(&format!("exec '{}'", zig.home.join("zig").display())),
                "{}",
                script
            );
        }
    }

    /// zig, set up for this machine's Rust target and glibc 2.34.
    #[cfg(target_os = "linux")]
    fn prepared() -> Zig {
        prepared_with(Path::new(SYSTEM_HEADERS))
    }

    /// zig, set up for this machine's Rust target and glibc 2.34, with `system` the machine's
    /// header folder.
    #[cfg(target_os = "linux")]
    fn prepared_with(system: &Path) -> Zig {
        needed(
            "zig",
            "which compiles and links a Linux release for its glibc floor",
        );
        let path = std::env::var_os("PATH").unwrap_or_default();
        let floor = Release::parse("2.34").unwrap();
        let host = crate::build::rustc_host().unwrap();
        Zig::prepare(
            &find_zig(&path).unwrap(),
            &zig_target(&host, &floor).unwrap(),
            system,
        )
        .unwrap()
    }

    /// Runs `program` with `args` in zig's cache, as the build runs it: its status, its standard
    /// output and its standard error.
    #[cfg(target_os = "linux")]
    fn ask(zig: &Zig, program: &str, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(zig.bin.join(program))
            .args(args)
            .env("ZIG_GLOBAL_CACHE_DIR", &zig.cache)
            .env("ZIG_LOCAL_CACHE_DIR", &zig.cache)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// A build asks its compiler about itself before it compiles anything: cc-rs runs
    /// `--version` to tell zig from clang, and `-?` to tell cl from the others. zig hands a call
    /// that compiles and links nothing to clang as it is, target and all, and clang takes no
    /// glibc version in a target (`x86_64-linux-gnu.2.34`), so each compiler answers such a
    /// call for the target without its glibc. A question about the files of a toolchain
    /// (`-print-file-name=libc.so`) is answered by clang about this machine's own, not the glibc
    /// the release is built for, and is refused, naming it.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_compilers_answer_questions_about_themselves_with_a_target_zig_accepts() {
        let _processes = crate::processes();
        let zig = prepared();
        for program in [CC, CXX, LINKER] {
            for question in [
                &["--version"][..],
                &["-v"],
                &["-dumpmachine"],
                &["-dumpversion"],
                &["--target=x86_64-unknown-linux-gnu", "--version"],
            ] {
                let (ok, out, err) = ask(&zig, program, question);
                assert!(
                    ok && !err.contains("error"),
                    "{} {:?} failed: {}{}",
                    program,
                    question,
                    out,
                    err
                );
            }
            let (_, out, _) = ask(&zig, program, &["--version"]);
            assert!(out.contains("ziglang"), "{} --version: {}", program, out);
            let (_, out, _) = ask(&zig, program, &["-dumpmachine"]);
            assert_eq!(out.trim(), "x86_64-unknown-linux-gnu", "{}", program);
            // cc-rs counts a compiler that fails `-?` as one that takes no cl flags: it fails,
            // for that flag alone.
            let (ok, _, err) = ask(&zig, program, &["-?"]);
            assert!(
                !ok && err.contains("'-?'") && !err.contains("target triple"),
                "{} -?: {}",
                program,
                err
            );
            let (ok, _, err) = ask(&zig, program, &["-print-file-name=libc.so"]);
            assert!(
                !ok && err.contains("-print-file-name=libc.so") && err.contains("glibc 2.34"),
                "{} -print-file-name=libc.so: {}",
                program,
                err
            );
        }
    }

    /// A build script names this machine's header folder, `/usr/include`, when pkg-config says
    /// a library's headers are there (the pkg-config crate asks for system folders too). C
    /// compiled for the glibc floor still sees glibc 2.34's headers alone, never this
    /// machine's glibc's, however the folder is named; on a machine with any other glibc,
    /// compiled against its headers, `__GLIBC_MINOR__` is not 34, or its `stdlib.h` asks for a
    /// header glibc 2.34 has not (glibc 2.43's `bits/types/once_flag.h`).
    #[cfg(target_os = "linux")]
    #[test]
    fn c_naming_this_machines_header_folder_compiles_against_the_floors_glibc_alone() {
        let _processes = crate::processes();
        let system = Path::new("/usr/include");
        assert!(
            system.join("stdlib.h").is_file(),
            "this test needs this machine's C library headers in {}, and it holds no stdlib.h",
            system.display()
        );
        let dir = tempfile::tempdir().unwrap();
        let zig = prepared();
        let source = dir.path().join("floor.c");
        std::fs::write(
            &source,
            "#define _GNU_SOURCE\n#include <stdlib.h>\n#include <stdio.h>\n#include <math.h>\n\
             #if __GLIBC__ != 2 || __GLIBC_MINOR__ != 34\n\
             #error compiled against the headers of a glibc other than 2.34\n#endif\n\
             long floor_strtol(const char *s) { return strtol(s, 0, 10); }\n",
        )
        .unwrap();
        let object = dir.path().join("floor.o");
        let object = object.to_str().unwrap();
        let source = source.to_str().unwrap();
        for naming in [
            &["-I", "/usr/include"][..],
            &["-I/usr/include"],
            &["-I", "/usr/include/"],
            &["-isystem", "/usr/include"],
            &["-isystem/usr/include"],
            &["-I", "/usr/include", "-I", "/usr/include"],
        ] {
            let mut args = vec!["--target=x86_64-unknown-linux-gnu", "-std=c99", "-c"];
            args.extend_from_slice(naming);
            args.extend_from_slice(&["-o", object, source]);
            let (ok, out, err) = ask(&zig, CC, &args);
            assert!(ok, "{} {:?} failed: {}{}", CC, args, out, err);
        }
    }

    /// A library's headers in the machine's header folder, at its top or in its target's folder
    /// (`/usr/include/x86_64-linux-gnu`), are found when C or C++ names either, however it is
    /// named, and its C library's never are: a header of a name zig's glibc has is glibc 2.34's,
    /// one of a name it has not is not found. A stand-in folder holds a library's headers, and C
    /// library headers that stop a compile that reaches them.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_library_s_headers_are_found_in_the_machine_s_folder_and_its_c_library_s_never() {
        let _processes = crate::processes();
        let dir = tempfile::tempdir().unwrap();
        let system = dir.path().join("usr-include");
        let host = crate::build::rustc_host().unwrap();
        let own = system.join(
            zig_target(&host, &Release::parse("2.34").unwrap())
                .unwrap()
                .base,
        );
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let stop = "#error the machine's own C library header\n";
        write(system.join("stdlib.h"), stop);
        write(system.join("features.h"), stop);
        write(system.join("sys").join("types.h"), stop);
        write(own.join("bits").join("types").join("once_flag.h"), stop);
        write(own.join("sys").join("cdefs.h"), stop);
        write(
            system.join("widget").join("widget.h"),
            "#include <stdlib.h>\n#include <widgetconf.h>\n\
             static inline long widget(void) { return strtol(\"7\", 0, 10) + WIDGET_ARCH; }\n",
        );
        write(own.join("widgetconf.h"), "#define WIDGET_ARCH 1\n");
        let zig = prepared_with(&system);

        let source = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let c = source(
            "widget.c",
            "#define _GNU_SOURCE\n#include <stdlib.h>\n#include <sys/types.h>\n\
             #include <widget/widget.h>\n\
             #if __GLIBC_MINOR__ != 34\n#error not glibc 2.34's headers\n#endif\n\
             long use_widget(void) { return widget(); }\n",
        );
        let cxx = source(
            "widget.cc",
            "#include <cstdlib>\n#include <vector>\nextern \"C\" {\n#include <widget/widget.h>\n}\n\
             long use_widget_cxx() { std::vector<long> v(2, widget()); return v[0] + v[1]; }\n",
        );
        let missing = source("missing.c", "#include <bits/types/once_flag.h>\n");
        let object = dir.path().join("out.o");
        let object = object.to_str().unwrap();
        let system = system.to_str().unwrap();
        let own = own.to_str().unwrap();
        let joined = |flag: &str, folder: &str| format!("{}{}", flag, folder);
        let namings: Vec<Vec<String>> = vec![
            vec!["-I".into(), system.into()],
            vec![joined("-I", system)],
            vec!["-I".into(), format!("{}/", system)],
            vec!["-isystem".into(), system.into()],
            vec![joined("-isystem", system)],
            vec![joined("-idirafter", system)],
            vec!["-I".into(), system.into(), "-I".into(), own.into()],
            vec![joined("-I", own), "-iquote".into(), system.into()],
        ];
        for naming in &namings {
            for (program, file) in [(CC, &c), (CXX, &cxx)] {
                let mut args = vec!["--target=x86_64-unknown-linux-gnu", "-c"];
                args.extend(naming.iter().map(String::as_str));
                args.extend_from_slice(&["-o", object, file]);
                let (ok, out, err) = ask(&zig, program, &args);
                assert!(ok, "{} {:?} failed: {}{}", program, args, out, err);
            }
            let mut args = vec!["-c"];
            args.extend(naming.iter().map(String::as_str));
            args.extend_from_slice(&["-o", object, &missing]);
            let (ok, _, err) = ask(&zig, CC, &args);
            assert!(
                !ok && err.contains("'bits/types/once_flag.h' file not found"),
                "{} {:?}: {}",
                CC,
                args,
                err
            );
        }
        // A crate's own folder is searched as named, ahead of zig's.
        let vendored = dir.path().join("vendored");
        write(vendored.join("stdlib.h"), "#define VENDORED_STDLIB 1\n");
        let ours = source(
            "ours.c",
            "#include <stdlib.h>\n#ifndef VENDORED_STDLIB\n#error not the crate's own\n#endif\n",
        );
        let (ok, out, err) = ask(
            &zig,
            CC,
            &["-c", "-I", vendored.to_str().unwrap(), "-o", object, &ours],
        );
        assert!(ok, "{}{}", out, err);
    }

    /// What zig makes as a release is built leaves no symbolic link in the build folder, and
    /// nothing once the build ends. zig's folder holds links while it is used: the copies of the
    /// machine's headers, and the `lld.id` zig keeps beside each stand-in glibc library it links;
    /// it is outside the build folder, and removed when zig is dropped.
    #[cfg(target_os = "linux")]
    #[test]
    fn zig_leaves_no_symbolic_link_in_the_build_folder_or_after_the_build() {
        let _processes = crate::processes();
        let dir = tempfile::tempdir().unwrap();
        let system = dir.path().join("usr-include");
        std::fs::create_dir_all(system.join("widget")).unwrap();
        std::fs::write(system.join("widget").join("widget.h"), "#define WIDGET 7\n").unwrap();
        let build = dir.path().join("build");
        std::fs::create_dir(&build).unwrap();
        let source = build.join("main.c");
        std::fs::write(
            &source,
            "#include <stdlib.h>\n#include <widget/widget.h>\n\
             int main(void) { return abs(WIDGET) - 7; }\n",
        )
        .unwrap();
        let program = build.join("main");
        let zig = prepared_with(&system);
        let folder = zig.folder().to_path_buf();
        // As cargo runs the linker: by name, on PATH, with zig's cache in the environment.
        let mut cmd = Command::new(LINKER);
        zig.apply(
            &mut cmd,
            "x86_64-unknown-linux-gnu",
            &std::env::var_os("PATH").unwrap_or_default(),
        )
        .unwrap();
        run(cmd
            .arg("--target=x86_64-unknown-linux-gnu")
            .arg("-I")
            .arg(&system)
            .arg("-o")
            .arg(&program)
            .arg(&source));
        run(&mut Command::new(&program));

        let made = crate::build::links(&folder).unwrap();
        let named = |name: &str| made.iter().any(|link| link.file_name().unwrap() == name);
        assert!(
            named("widget") && named("lld.id"),
            "zig's folder holds no copy of the header folder or no lld.id: {:?}",
            made
        );
        assert!(!folder.starts_with(&build) && !build.starts_with(&folder));
        assert_eq!(crate::build::links(&build).unwrap(), Vec::<PathBuf>::new());
        drop(zig);
        assert!(!folder.exists(), "{} is left", folder.display());
    }

    #[test]
    fn the_folders_a_compiler_searches_are_read_from_its_account() {
        let text = "\
clang version 19.1.7\n\
#include \"...\" search starts here:\n\
#include <...> search starts here:\n\
 /zig/lib/include\n\
 /zig/lib/libc/include/x86_64-linux-gnu\n\
End of search list.\n";
        assert_eq!(
            parse_search_dirs(text),
            vec![
                PathBuf::from("/zig/lib/include"),
                PathBuf::from("/zig/lib/libc/include/x86_64-linux-gnu"),
            ]
        );
        assert_eq!(
            parse_search_dirs("zig: error: no input files\n"),
            Vec::<PathBuf>::new()
        );
    }

    /// What the Linux release links, built as the release builds it, needs no glibc newer than
    /// its floor: C compiled as C23 with `_GNU_SOURCE` (where glibc 2.38's headers turn `strtol`
    /// into `__isoc23_strtol`) calling functions whose newest versions are newer than 2.34
    /// (`hypot`, 2.35; `cfgetispeed`, 2.42; `atan2f` and `coshf`, 2.43), C++, and Rust calling
    /// the same functions through std, linked together; and the program runs. Built with this
    /// machine's own compiler and linker, it needs what this machine's glibc has, which on a
    /// machine with glibc 2.35 or newer is more than 2.34. A library of which there is only a
    /// static archive, which a crate links without naming its kind, as libssh-rs-sys links the
    /// OpenSSL built from source, is linked from that archive, as GNU ld links it.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_linux_release_links_needs_no_glibc_newer_than_its_floor() {
        let _processes = crate::processes();
        needed("readelf", "to read which versions the program needs");
        let floor = Release::parse("2.34").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let zig = prepared();
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let c = write(
            "probe.c",
            "#define _GNU_SOURCE\n#include <stdlib.h>\n#include <math.h>\n#include <termios.h>\n\
             double probe_c(const char *text) {\n\
             \x20   struct termios t = {0};\n\
             \x20   return strtol(text, 0, 10) + strtoul(text, 0, 10) + cfgetispeed(&t)\n\
             \x20       + cfgetospeed(&t) + atan2f(1.0f, 2.0f) + coshf(0.5f) + hypot(3.0, 4.0);\n\
             }\n",
        );
        let cxx = write(
            "probe-cxx.cc",
            "#include <vector>\nextern \"C\" int probe_cxx(int n) {\n\
             \x20   std::vector<int> v(n, 1); int s = 0; for (int x : v) s += x; return s;\n}\n",
        );
        let object = |compiler: &Path, source: &Path, extra: &[&str]| {
            let object = source.with_extension("o");
            // As cc-rs compiles for Rust's target, naming it.
            run(Command::new(compiler)
                .args(["--target=x86_64-unknown-linux-gnu", "-c", "-fPIC", "-O2"])
                .args(extra)
                .arg("-o")
                .arg(&object)
                .arg(source)
                .env("ZIG_GLOBAL_CACHE_DIR", &zig.cache)
                .env("ZIG_LOCAL_CACHE_DIR", &zig.cache));
            object
        };
        let c = object(&zig.bin.join(CC), &c, &["-std=gnu23"]);
        let cxx = object(&zig.bin.join(CXX), &cxx, &["-fno-exceptions"]);
        let archived = write("archived.c", "int probe_archived(void) { return 4; }\n");
        let archived = object(&zig.bin.join(CC), &archived, &[]);
        let archives = dir.path().join("archives");
        std::fs::create_dir(&archives).unwrap();
        run(Command::new(zig.home.join("zig"))
            .args(["ar", "rcs"])
            .arg(archives.join("libprobearchived.a"))
            .arg(&archived)
            .env("ZIG_GLOBAL_CACHE_DIR", &zig.cache)
            .env("ZIG_LOCAL_CACHE_DIR", &zig.cache));
        let rust = write(
            "probe.rs",
            "extern \"C\" {\n\
             \x20   fn probe_c(text: *const u8) -> f64;\n\
             \x20   fn probe_cxx(n: i32) -> i32;\n\
             \x20   fn probe_archived() -> i32;\n\
             }\n\
             fn main() {\n\
             \x20   let n = std::env::args().count() as f64;\n\
             \x20   let rust = (n as f32).atan2(2.0) as f64 + (n as f32).cosh() as f64 + n.hypot(4.0);\n\
             \x20   let c = unsafe { probe_c(b\"7\\0\".as_ptr()) };\n\
             \x20   let (cxx, archived) = unsafe { (probe_cxx(3), probe_archived()) };\n\
             \x20   println!(\"{} {} {}\", (rust + c) > 0.0, cxx, archived);\n\
             }\n",
        );
        let probe = dir.path().join("probe");
        run(Command::new("rustc")
            .args(["--edition", "2021", "-O"])
            .arg(&rust)
            .arg("-o")
            .arg(&probe)
            .arg(format!("-Clinker={}", zig.bin.join(LINKER).display()))
            .arg(format!("-Clink-arg={}", c.display()))
            .arg(format!("-Clink-arg={}", cxx.display()))
            .arg("-Clink-arg=-lc++")
            .arg("-Clink-arg=-lm")
            // As a build script names a library: no kind, which rustc gives after -Bdynamic.
            .arg(format!("-Lnative={}", archives.display()))
            .args(["-l", "probearchived"])
            .env("ZIG_GLOBAL_CACHE_DIR", &zig.cache)
            .env("ZIG_LOCAL_CACHE_DIR", &zig.cache));

        let needs = needs(&probe).unwrap();
        assert!(
            needs.iter().any(|n| n.library == "libc.so.6"),
            "the probe needs nothing of libc.so.6: {:?}",
            needs
        );
        check("probe", &probe, &floor).unwrap();
        assert!(
            !needs.iter().any(|n| n.library.starts_with("libstdc++")),
            "the probe needs libstdc++, which zig's libc++ stands in for: {:?}",
            needs
        );
        assert_eq!(run(&mut Command::new(&probe)), "true 3 4\n");
    }
}
