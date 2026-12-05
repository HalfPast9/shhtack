//! SessionStart: put shhri-mode in context on startup, resume, clear and compact.
//! Ported from the Python hook session_start.py, removed in 0.8.0.

use serde_json::Value;
use std::path::{Component, Path, PathBuf};

use super::prompt_nudges::py;
use crate::out;

pub fn run(event: &Value) -> Option<Value> {
    // Python reads unparseable stdin as {} but crashes (prints nothing) on JSON that isn't an object.
    let source = match event {
        Value::Null => "startup".to_string(),
        Value::Object(map) => map.get("source").map_or_else(|| "startup".to_string(), py::str),
        _ => return None,
    };
    let root = plugin_root()?;
    let mode = root.join("skills").join("shhri-mode").join("SKILL.md");
    let poteto = poteto_mode_path();
    let header = format!(
        "shhri-mode is loaded (shhtack SessionStart hook, source: {source}). \
         Follow it for this whole session.\n\
         pstack poteto-mode: {}\n\
         shhtack-run (capped wrapper for heavy commands): {}\n\
         shhtack playbooks: {}\n",
        poteto.as_deref().map_or_else(|| "not installed".to_string(), |p| p.display().to_string()),
        root.join("bin").join("shhtack-run").display(),
        mode.parent().expect("SKILL.md has a parent").join("playbooks").display(),
    );
    // Python's read_text() translates \r\n and \r to \n; a missing SKILL.md crashes it (no output).
    let text = std::fs::read_to_string(&mode).ok()?.replace("\r\n", "\n").replace('\r', "\n");
    Some(out::context("SessionStart", &(header + strip_frontmatter(&text))))
}

fn strip_frontmatter(text: &str) -> &str {
    if text.starts_with("---\n") {
        if let Some(end) = text[4..].find("\n---\n") {
            return &text[4 + end + 5..];
        }
    }
    text
}

/// CLAUDE_PLUGIN_ROOT if set, else the nearest ancestor of the executable's directory that holds
/// `.claude-plugin/plugin.json`. Resolved like Python's `Path(__file__).resolve()`.
pub(crate) fn plugin_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("CLAUDE_PLUGIN_ROOT").filter(|r| !r.is_empty()) {
        let root = PathBuf::from(root);
        return Some(std::fs::canonicalize(&root).unwrap_or(root));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.ancestors().find(|a| a.join(".claude-plugin").join("plugin.json").is_file()).map(Path::to_path_buf)
}

fn poteto_mode_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir)?;
    let installed = home.join(".claude").join("plugins").join("installed_plugins.json");
    let raw = std::fs::read_to_string(installed).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let install = parsed.get("plugins")?.get("pstack@cursor-plugins")?.get(0)?.get("installPath")?.as_str()?;
    // Path(...) drops "." components and trailing slashes.
    let base: PathBuf = Path::new(install).components().filter(|c| *c != Component::CurDir).collect();
    let path = base.join("skills").join("poteto-mode").join("SKILL.md");
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_frontmatter_only_when_closed() {
        assert_eq!(strip_frontmatter("---\nname: x\n---\n# body\n"), "# body\n");
        assert_eq!(strip_frontmatter("---\nname: x\n# body\n"), "---\nname: x\n# body\n");
        assert_eq!(strip_frontmatter("# body\n---\nx\n---\n"), "# body\n---\nx\n---\n");
        assert_eq!(strip_frontmatter("---\n---\nbody"), "---\n---\nbody");
        assert_eq!(strip_frontmatter("---\n\n---\nbody"), "body");
    }
}
