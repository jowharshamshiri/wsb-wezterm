//! The commit of the fork's source a build names, which `wsb-wezterm --build-info` says.
//!
//! A build is given it in [`SOURCE_COMMIT`] by whoever knows its tree is exactly that commit: a
//! release build, of the commit it is released from, whose tree may carry no git metadata of its
//! own. A build given none names none: its tree may hold anything. The build script bakes it;
//! wsb-wezterm-dist reads it the same way.

/// The variable a build is given its commit in, as forty lower-case hexadecimal digits.
pub const SOURCE_COMMIT: &str = "WSB_WEZTERM_SOURCE_COMMIT";

/// The variable the build bakes the commit it was given into.
pub const BAKED: &str = "WSB_WEZTERM_BAKED_SOURCE_COMMIT";

/// The commit `get` gives in [`SOURCE_COMMIT`], or `None` when it gives none; one of another
/// shape is an error naming the variable, since a build that named a commit it was not given
/// exactly would be installed as that commit.
pub fn given(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<String>, String> {
    let given = get(SOURCE_COMMIT).unwrap_or_default();
    if given.is_empty() {
        return Ok(None);
    }
    if !is_commit(&given) {
        return Err(format!(
            "{} must be a commit as forty lower-case hexadecimal digits, got {:?}",
            SOURCE_COMMIT, given
        ));
    }
    Ok(Some(given))
}

/// Whether `text` is a commit as forty lower-case hexadecimal digits.
pub fn is_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
