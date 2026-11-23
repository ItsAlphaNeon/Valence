//! Maintains a marked block inside `<library>/.stignore`. `.stignore` is per-device (not synced),
//! so every desktop writes its own copy. User lines outside the block are preserved.

use std::path::Path;

use crate::error::{IoContext, Result};

const BEGIN: &str = "// BEGIN Valence (managed \u{2014} edits inside this block are overwritten)";
const END: &str = "// END Valence";

pub const STIGNORE_LINES: [&str; 14] = [
    "*.valence-tmp",
    "(?d).DS_Store",
    "(?d)._*",
    "(?d)Thumbs.db",
    "(?d)desktop.ini",
    "(?d).thumbnails",
    "(?d).Trashes",
    "(?d).Spotlight-V100",
    "(?d).fseventsd",
    // Apple Music / GarageBand / Logic data that macOS keeps in ~/Music.
    "/Music",
    "/iTunes",
    "/GarageBand",
    "/Audio Music Apps",
    "/Logic",
];

pub fn render_stignore(existing: &str, lines: &[&str]) -> String {
    let mut block = vec![BEGIN];
    block.extend_from_slice(lines);
    block.push(END);
    let block = block.join("\n");
    if let (Some(start), Some(end)) = (existing.find(BEGIN), existing.find(END))
        && end > start
    {
        return format!("{}{}{}", &existing[..start], block, &existing[end + END.len()..]);
    }
    let sep = if !existing.is_empty() && !existing.ends_with('\n') { "\n" } else { "" };
    let gap = if existing.is_empty() { "" } else { "\n" };
    format!("{existing}{sep}{gap}{block}\n")
}

/// Ensures the managed block is present and current. Returns true if the file changed.
pub fn ensure_stignore(library_root: &Path) -> Result<bool> {
    let file = library_root.join(".stignore");
    let before = std::fs::read(&file).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let after = render_stignore(&before, &STIGNORE_LINES);
    if after == before {
        return Ok(false);
    }
    std::fs::write(&file, after).at(&file)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_user_lines_and_replaces_block() {
        let first = render_stignore("", &["a"]);
        assert_eq!(first, format!("{BEGIN}\na\n{END}\n"));
        let user = format!("mine\n{first}after\n");
        let next = render_stignore(&user, &["b"]);
        assert_eq!(next, format!("mine\n{BEGIN}\nb\n{END}\nafter\n"));
        assert_eq!(render_stignore("x", &["a"]), format!("x\n\n{BEGIN}\na\n{END}\n"));
    }
}
