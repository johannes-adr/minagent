//! The `.env` file: the one place for secrets (provider API keys, `AGENT_SECRET_<NAME>`).
//! The program reads it with `dotenvy`; editing here changes single lines and keeps comments,
//! the order and every other line as they are.

use crate::config::write_private;
use std::collections::HashMap;
use std::path::Path;

/// The entries of the file; a missing file has none.
pub fn read(path: &Path) -> Result<HashMap<String, String>, String> {
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let items = dotenvy::from_path_iter(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut entries = HashMap::new();
    for item in items {
        let (name, value) = item.map_err(|e| format!("{}: {e}", path.display()))?;
        entries.insert(name, value);
    }
    Ok(entries)
}

/// `NAME=value` as a line dotenvy reads back unchanged: single quotes keep everything
/// literal; a value with a single quote gets double quotes and escapes instead.
fn line(name: &str, value: &str) -> String {
    if value.contains('\'') {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$");
        format!("{name}=\"{escaped}\"")
    } else {
        format!("{name}='{value}'")
    }
}

/// The variable a line sets (`NAME=...` or `export NAME=...`), if it is not a comment.
fn name_of(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (name, _) = line.split_once('=')?;
    let name = name.trim();
    (!name.starts_with('#') && !name.is_empty()).then_some(name)
}

/// Sets `name` to `value`: replaces its line, or appends one.
pub fn set(path: &Path, name: &str, value: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let new = line(name, value);
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| {
            if name_of(l) == Some(name) {
                found = true;
                new.clone()
            } else {
                l.to_owned()
            }
        })
        .collect();
    if !found {
        lines.push(new);
    }
    write_private(path, (lines.join("\n") + "\n").as_bytes())
}

/// Appends `NAME=value` lines (with a comment above them); nothing else changes.
pub fn append(path: &Path, comment: &str, entries: &[(String, String)]) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut text = std::fs::read_to_string(path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text += &format!("# {comment}\n");
    for (name, value) in entries {
        text += &line(name, value);
        text.push('\n');
    }
    write_private(path, text.as_bytes())
}

/// Removes the line of `name`; whether there was one.
pub fn remove(path: &Path, name: &str) -> Result<bool, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let kept: Vec<&str> = text.lines().filter(|l| name_of(l) != Some(name)).collect();
    if kept.len() == text.lines().count() {
        return Ok(false);
    }
    write_private(path, (kept.join("\n") + "\n").as_bytes())?;
    Ok(true)
}

/// Comments out the lines of the `names` (`# <why>: <line>`), keeping everything else; the
/// names that had a line.
pub fn comment_out(path: &Path, names: &[&str], why: &str) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut done = Vec::new();
    let lines: Vec<String> = text
        .lines()
        .map(|l| match name_of(l).filter(|n| names.contains(n)) {
            Some(name) => {
                done.push(name.to_owned());
                format!("# {why}: {}", l.trim())
            }
            None => l.to_owned(),
        })
        .collect();
    if !done.is_empty() {
        write_private(path, (lines.join("\n") + "\n").as_bytes())?;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_envfile_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(".env")
    }

    #[test]
    fn single_lines_change_and_the_rest_stays() {
        let path = temp("edit");
        std::fs::write(&path, "# my keys\nOPENAI_API_KEY=old\n\nOTHER=1\n").unwrap();
        set(&path, "OPENAI_API_KEY", "sk-new").unwrap();
        set(&path, "GEMINI_API_KEY", "it's \"g\" $x").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# my keys\nOPENAI_API_KEY='sk-new'\n\nOTHER=1\n"), "{text}");
        // What was written reads back unchanged, quotes and `$` included.
        let entries = read(&path).unwrap();
        assert_eq!(entries["OPENAI_API_KEY"], "sk-new");
        assert_eq!(entries["GEMINI_API_KEY"], "it's \"g\" $x");
        assert!(remove(&path, "OTHER").unwrap() && !remove(&path, "OTHER").unwrap());
        assert!(!read(&path).unwrap().contains_key("OTHER"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn lines_are_appended_and_commented_out() {
        let path = temp("append");
        std::fs::write(&path, "A=1\nLLM_MODEL=x\n# LLM_BACKEND=old\nB=2").unwrap();
        append(&path, "migrated", &[("NEW".into(), "v w".into())]).unwrap();
        let done = comment_out(&path, &["LLM_MODEL", "LLM_BACKEND", "NOPE"], "moved").unwrap();
        assert_eq!(done, ["LLM_MODEL"]); // a comment is not a setting
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "A=1\n# moved: LLM_MODEL=x\n# LLM_BACKEND=old\nB=2\n\n# migrated\nNEW='v w'\n");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
