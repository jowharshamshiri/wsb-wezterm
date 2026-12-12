//! The version every wsb-wezterm program names itself by: the one wsb gives the project, which
//! its commit stamp writes to `version.txt` at the top of the source with every commit. The build
//! scripts read it; wsb-wezterm-dist names a release by it.

use std::path::Path;

/// The version `text`, a `version.txt`'s content, holds: `<major>.<minor>.<patch>`, each a
/// number, with nothing else but the whitespace around it; anything else is an error saying what
/// it holds.
pub fn parse(text: &str) -> Result<String, String> {
    let version = text.trim();
    let numbers: Vec<&str> = version.split('.').collect();
    if numbers.len() != 3
        || !numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "holds {:?}, not the <major>.<minor>.<patch> wsb-wezterm is named by",
            version
        ));
    }
    Ok(version.to_owned())
}

/// The version the `version.txt` at `file` holds; an error naming the file when it cannot be read
/// or holds no version.
pub fn read(file: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {}", file.display(), e))?;
    parse(&text).map_err(|e| format!("{} {}", file.display(), e))
}
