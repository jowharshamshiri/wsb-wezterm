#[path = "source_commit.rs"]
mod source_commit;
#[path = "version_file.rs"]
mod version_file;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=source_commit.rs");
    println!("cargo:rerun-if-changed=version_file.rs");
    println!(
        "cargo:rerun-if-env-changed={}",
        source_commit::SOURCE_COMMIT
    );
    match source_commit::given(&|name| std::env::var(name).ok()) {
        Ok(Some(commit)) => println!("cargo:rustc-env={}={}", source_commit::BAKED, commit),
        Ok(None) => {}
        Err(e) => panic!("{}", e),
    }

    // Every program names itself by the version wsb gives the project, version.txt, which
    // `wsb-wezterm upgrade` also compares with the newest published one. A source whose
    // version.txt names no version is refused rather than built without one.
    println!("cargo:rerun-if-changed=../version.txt");
    let version = version_file::read(std::path::Path::new("../version.txt"))
        .unwrap_or_else(|e| panic!("wsb-wezterm is named by its version.txt: {}", e));

    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());

    println!("cargo:rustc-env=WSB_WEZTERM_TARGET_TRIPLE={}", target);
    println!("cargo:rustc-env=WSB_WEZTERM_VERSION={}", version);
}
