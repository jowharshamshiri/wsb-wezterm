/// The version wsb gives the project, its version.txt, as the build read it (see build.rs): every
/// program names itself by it, from the moment it starts.
pub fn wezterm_version() -> &'static str {
    env!("WSB_WEZTERM_VERSION")
}

pub fn wezterm_target_triple() -> &'static str {
    // See build.rs
    env!("WSB_WEZTERM_TARGET_TRIPLE")
}

/// The commit of the fork's source this build was given as the one it is built from (see
/// `source_commit.rs`): a release names it; a build given none names none.
pub fn wezterm_source_commit() -> Option<&'static str> {
    option_env!("WSB_WEZTERM_BAKED_SOURCE_COMMIT")
}
