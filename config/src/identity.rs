//! The names this program is known by: its programs, its application id,
//! its configuration file and Lua module, and the folders it keeps state in.
//!
//! wsb-wezterm is a fork of WezTerm, by Wez Furlong, and goes by its own
//! names so that it never takes the place of a WezTerm installed beside it.

/// The program's name: the command line program, the folder under each of the
/// configuration, data, cache and runtime directories, the Lua module a
/// configuration requires, `TERM_PROGRAM`, and the title of a window or pane
/// that has none of its own.
pub const NAME: &str = "wsb-wezterm";

/// The application id: the X11 window class, the Wayland app id, the desktop
/// entry, the macOS bundle identifier, the Windows AppUserModelID, and the
/// id notifications are sent under.
pub const APP_ID: &str = "com.bahramj.wsb-wezterm";

/// The file name of the configuration file.
pub const CONFIG_FILE_NAME: &str = "wsb-wezterm.lua";

/// The GUI program, beside the command line program.
pub const GUI_PROGRAM: &str = if cfg!(windows) {
    "wsb-wezterm-gui.exe"
} else {
    "wsb-wezterm-gui"
};

/// The multiplexer server program, beside the command line program.
pub const MUX_SERVER_PROGRAM: &str = if cfg!(windows) {
    "wsb-wezterm-mux-server.exe"
} else {
    "wsb-wezterm-mux-server"
};

/// The path of `program`, one of this program's own (such as [`GUI_PROGRAM`]),
/// beside the running program: [`program_beside`] the path
/// `std::env::current_exe` gives.
pub fn own_program(program: &str) -> std::io::Result<std::path::PathBuf> {
    program_beside(&std::env::current_exe()?, program)
}

/// The path of `program` beside `exe`, a program of this one's, followed
/// through every link to where it really is: the programs are installed side
/// by side, and a link to one, such as `~/.local/bin/wsb-wezterm` to the
/// program in `/Applications/wsb-wezterm.app/Contents/MacOS`, has no others
/// beside it. `std::env::current_exe` gives the path a program was started by
/// on macOS and Windows, a link's own, and the real path on Linux.
///
/// A link whose target is relative is followed from the link's folder, as
/// the system follows it. A program that is no longer at `exe`, as one
/// replaced by an upgrade while it runs (Linux names it `<exe> (deleted)`), is
/// no link, and its folder is where it was started from.
pub fn program_beside(exe: &std::path::Path, program: &str) -> std::io::Result<std::path::PathBuf> {
    // As many links as Linux follows before it gives up with ELOOP.
    const MOST_LINKS: usize = 40;
    let mut path = exe.to_path_buf();
    let mut links = 0;
    loop {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                links += 1;
                if links > MOST_LINKS {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!(
                            "{} leads through more than {MOST_LINKS} links",
                            exe.display()
                        ),
                    ));
                }
                let target = std::fs::read_link(&path)?;
                path = match path.parent() {
                    Some(folder) => folder.join(target),
                    None => target,
                };
            }
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && links == 0 => break,
            Err(error) => {
                return Err(std::io::Error::new(
                    error.kind(),
                    format!("{} leads to {}: {error}", exe.display(), path.display()),
                ))
            }
        }
    }
    let folder = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is in no folder", path.display()),
        )
    })?;
    Ok(folder.join(program))
}

#[cfg(test)]
mod test {
    use super::*;
    use std::path::Path;

    #[cfg(unix)]
    fn link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(windows)]
    fn link(target: &Path, link: &Path) {
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }

    /// An installation: the command line program and the GUI side by side,
    /// as in an application bundle, and nothing else.
    fn installed(root: &Path) -> std::path::PathBuf {
        let folder = root.join("app").join("Contents").join("MacOS");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(NAME), "").unwrap();
        std::fs::write(folder.join(GUI_PROGRAM), "").unwrap();
        folder
    }

    #[test]
    fn the_gui_is_beside_the_program_itself() {
        let root = tempfile::tempdir().unwrap();
        let folder = installed(root.path());
        assert_eq!(
            program_beside(&folder.join(NAME), GUI_PROGRAM).unwrap(),
            folder.join(GUI_PROGRAM)
        );
    }

    #[test]
    fn the_gui_is_beside_the_program_a_link_in_another_folder_leads_to() {
        let root = tempfile::tempdir().unwrap();
        let folder = installed(root.path());
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        link(&folder.join(NAME), &bin.join(NAME));

        let gui = program_beside(&bin.join(NAME), GUI_PROGRAM).unwrap();
        assert!(gui.is_file(), "{} is not the GUI", gui.display());
        assert_eq!(
            gui.canonicalize().unwrap(),
            folder.join(GUI_PROGRAM).canonicalize().unwrap()
        );
    }

    #[test]
    fn a_relative_link_and_a_link_to_a_link_are_followed_from_their_folders() {
        let root = tempfile::tempdir().unwrap();
        let folder = installed(root.path());
        let bin = root.path().join("bin");
        let opt = root.path().join("opt");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&opt).unwrap();
        // opt/wsb-wezterm -> ../app/Contents/MacOS/wsb-wezterm
        link(
            &Path::new("..")
                .join("app")
                .join("Contents")
                .join("MacOS")
                .join(NAME),
            &opt.join(NAME),
        );
        // bin/wsb-wezterm -> <root>/opt/wsb-wezterm
        link(&opt.join(NAME), &bin.join(NAME));

        let gui = program_beside(&bin.join(NAME), GUI_PROGRAM).unwrap();
        assert_eq!(
            gui.canonicalize().unwrap(),
            folder.join(GUI_PROGRAM).canonicalize().unwrap()
        );
    }

    #[test]
    fn a_program_no_longer_where_it_started_is_found_in_its_folder() {
        let root = tempfile::tempdir().unwrap();
        let folder = installed(root.path());
        let gone = folder.join(format!("{NAME} (deleted)"));
        assert_eq!(
            program_beside(&gone, GUI_PROGRAM).unwrap(),
            folder.join(GUI_PROGRAM)
        );
    }

    #[test]
    fn a_link_to_nothing_is_an_error_naming_it() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        link(&root.path().join("nowhere").join(NAME), &bin.join(NAME));

        let error = program_beside(&bin.join(NAME), GUI_PROGRAM).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&bin.join(NAME).display().to_string()),
            "{}",
            error
        );
    }

    #[test]
    fn a_loop_of_links_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (root.path().join("a"), root.path().join("b"));
        link(&b, &a);
        link(&a, &b);
        let error = program_beside(&a, GUI_PROGRAM).unwrap_err();
        assert!(
            error.to_string().contains("more than 40 links"),
            "{}",
            error
        );
    }
}
