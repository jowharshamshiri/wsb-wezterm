// Suppress warnings about `anyhow` going unused; the uses are target-specific.
use anyhow as _;

/// The folder cargo puts this profile's programs in, wherever the target directory is: in the
/// checkout's `target`, or wherever `CARGO_TARGET_DIR`, `build.target-dir` or a cargo wrapper put
/// it, with or without `--target`. Cargo gives the build script `OUT_DIR` inside that folder's
/// `build` directory (cargo's `build-dir`, which is the target directory unless configured apart):
/// `<that folder>/build/<package>-<hash>/out`, or `<that folder>/build/<package>/<hash>/out` in the
/// layout newer cargo uses. The folder is the parent of the nearest `build` above `OUT_DIR`, so it
/// holds for either layout.
#[cfg(any(windows, target_os = "macos"))]
fn profile_output_dir() -> std::path::PathBuf {
    let out_dir =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    out_dir
        .ancestors()
        .skip(1)
        .find(|dir| dir.file_name().map_or(false, |name| name == "build"))
        .and_then(|build| build.parent())
        .unwrap_or_else(|| {
            panic!(
                "OUT_DIR {} is not inside a build directory: <profile>/build/.../out",
                out_dir.display()
            )
        })
        .to_path_buf()
}

// The version every program names itself by, which the Windows resource gives too.
#[cfg(windows)]
#[path = "../wezterm-version/version_file.rs"]
mod version_file;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        use anyhow::Context as _;
        use std::io::Write;
        use std::path::Path;
        let repo_dir = std::env::current_dir()
            .ok()
            .and_then(|cwd| cwd.parent().map(|p| p.to_path_buf()))
            .unwrap();
        // Beside the programs, which load them from their own folder.
        let exe_output_dir = profile_output_dir();
        let windows_dir = repo_dir.join("assets").join("windows");

        let conhost_dir = windows_dir.join("conhost");
        for name in &["conpty.dll", "OpenConsole.exe"] {
            let dest_name = exe_output_dir.join(name);
            let src_name = conhost_dir.join(name);

            if !dest_name.exists() {
                std::fs::copy(&src_name, &dest_name)
                    .context(format!(
                        "copy {} -> {}",
                        src_name.display(),
                        dest_name.display()
                    ))
                    .unwrap();
            }
        }

        let angle_dir = windows_dir.join("angle");
        for name in &["libEGL.dll", "libGLESv2.dll"] {
            let dest_name = exe_output_dir.join(name);
            let src_name = angle_dir.join(name);

            if !dest_name.exists() {
                std::fs::copy(&src_name, &dest_name)
                    .context(format!(
                        "copy {} -> {}",
                        src_name.display(),
                        dest_name.display()
                    ))
                    .unwrap();
            }
        }

        {
            let dest_mesa = exe_output_dir.join("mesa");
            let _ = std::fs::create_dir(&dest_mesa);
            let dest_name = dest_mesa.join("opengl32.dll");
            let src_name = windows_dir.join("mesa").join("opengl32.dll");
            if !dest_name.exists() {
                std::fs::copy(&src_name, &dest_name)
                    .context(format!(
                        "copy {} -> {}",
                        src_name.display(),
                        dest_name.display()
                    ))
                    .unwrap();
            }
        }

        // The version every program names itself by, version.txt (wezterm-version's build
        // script), which the program's file version gives too.
        println!("cargo:rerun-if-changed=../version.txt");
        println!("cargo:rerun-if-changed=../wezterm-version/version_file.rs");
        let version = version_file::read(&repo_dir.join("version.txt"))
            .unwrap_or_else(|e| panic!("wsb-wezterm is named by its version.txt: {}", e));

        let rcfile_name = Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("resource.rc");
        let mut rcfile = std::fs::File::create(&rcfile_name).unwrap();
        println!("cargo:rerun-if-changed=../assets/windows/terminal.ico");
        write!(
            rcfile,
            r#"
#include <winres.h>
// This ID is coupled with code in window/src/os/windows/window.rs
#define IDI_ICON 0x101
1 RT_MANIFEST "{win}\\manifest.manifest"
IDI_ICON ICON "{win}\\terminal.ico"
VS_VERSION_INFO VERSIONINFO
FILEVERSION     1,0,0,0
PRODUCTVERSION  1,0,0,0
FILEFLAGSMASK   VS_FFI_FILEFLAGSMASK
FILEFLAGS       0
FILEOS          VOS__WINDOWS32
FILETYPE        VFT_APP
FILESUBTYPE     VFT2_UNKNOWN
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904E4"
        BEGIN
            VALUE "CompanyName",      "Bahram Joharshamshiri\0"
            VALUE "FileDescription",  "wsb-wezterm, a fork of WezTerm\0"
            VALUE "FileVersion",      "{version}\0"
            VALUE "LegalCopyright",   "Wez Furlong, MIT licensed\0"
            VALUE "InternalName",     "\0"
            VALUE "OriginalFilename", "\0"
            VALUE "ProductName",      "wsb-wezterm\0"
            VALUE "ProductVersion",   "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1252
    END
END
"#,
            win = windows_dir.display().to_string().replace("\\", "\\\\"),
            version = version,
        )
        .unwrap();
        drop(rcfile);

        // Obtain MSVC environment so that the rc compiler can find the right headers.
        // https://github.com/nabijaczleweli/rust-embed-resource/issues/11#issuecomment-603655972
        let target = std::env::var("TARGET").unwrap();
        if let Some(tool) = cc::windows_registry::find_tool(target.as_str(), "cl.exe") {
            for (key, value) in tool.env() {
                std::env::set_var(key, value);
            }
        }
        embed_resource::compile(rcfile_name);
    }

    #[cfg(target_os = "macos")]
    {
        use anyhow::Context as _;
        let repo_dir = std::env::current_dir()
            .ok()
            .and_then(|cwd| cwd.parent().map(|p| p.to_path_buf()))
            .unwrap();

        // We need to copy the plist to avoid the UNUserNotificationCenter asserting
        // due to not finding the application bundle
        let src_plist = repo_dir
            .join("assets")
            .join("macos")
            .join("wsb-wezterm.app")
            .join("Contents")
            .join("Info.plist");
        // Beside the program, as a bundle has it beside its executable.
        let dest_plist = profile_output_dir().join("Info.plist");
        println!("cargo:rerun-if-changed=assets/macos/wsb-wezterm.app/Contents/Info.plist");

        std::fs::copy(&src_plist, &dest_plist)
            .context(format!(
                "copy {} -> {}",
                src_plist.display(),
                dest_plist.display()
            ))
            .unwrap();
    }
}
