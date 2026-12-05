//! PreToolUse(Bash): deny a git commit or gh pr command whose text carries an AI attribution line.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::out;

const COMMIT_OR_PR: &str = r"\bgit\b[^\n;&|]*\bcommit\b|\bgh[\s\x1c-\x1f]+pr[\s\x1c-\x1f]+(create|edit|comment)\b";
const FILE_FLAGS: [&str; 3] = ["-F", "--file", "--body-file"];

/// Python's `co-authored-by:\s*claude|generated with \[?claude|noreply@anthropic\.com` under
/// re.IGNORECASE. Spelled out because this build's regex has no Unicode case tables; Python's
/// ignore-case also lets `i` match `ı` and `İ`.
fn attribution() -> &'static Regex {
    static ATTRIBUTION: OnceLock<Regex> = OnceLock::new();
    ATTRIBUTION.get_or_init(|| {
        let ci = |text: &str| -> String {
            text.chars()
                .map(|c| match c {
                    'i' => "[iIıİ]".to_string(),
                    c if c.is_ascii_alphabetic() => format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase()),
                    c => regex::escape(&c.to_string()),
                })
                .collect()
        };
        let pattern = format!(
            r"{}[\s\x1c-\x1f]*{}|{}\[?{}|{}",
            ci("co-authored-by:"),
            ci("claude"),
            ci("generated with "),
            ci("claude"),
            ci("noreply@anthropic.com"),
        );
        Regex::new(&pattern).expect("valid regex")
    })
}

/// Python's `shlex.split(text, posix=True)`; None where it raises ValueError (an open quote, or a
/// backslash at the end).
fn shlex_split(text: &str) -> Option<Vec<String>> {
    #[derive(Clone, Copy)]
    enum State {
        Space,
        Word,
        Quote(char),
        Escape { back_to_quote: Option<char> },
    }
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let mut words = Vec::new();
    let mut chars = text.chars();
    loop {
        let mut token = String::new();
        let mut quoted = false;
        let mut state = State::Space;
        let ended = loop {
            let next = chars.next();
            match (state, next) {
                (State::Space | State::Word, None) => break true,
                (State::Space, Some(c)) if is_space(c) => {}
                (State::Word, Some(c)) if is_space(c) => break false,
                (State::Space | State::Word, Some('\\')) => state = State::Escape { back_to_quote: None },
                (State::Space | State::Word, Some(q @ ('\'' | '"'))) => state = State::Quote(q),
                (State::Space | State::Word, Some(c)) => {
                    token.push(c);
                    state = State::Word;
                }
                (State::Quote(_), None) | (State::Escape { .. }, None) => return None,
                (State::Quote(q), Some(c)) => {
                    quoted = true;
                    if c == q {
                        state = State::Word;
                    } else if c == '\\' && q == '"' {
                        state = State::Escape { back_to_quote: Some(q) };
                    } else {
                        token.push(c);
                    }
                }
                (State::Escape { back_to_quote }, Some(c)) => {
                    // Inside double quotes a backslash only escapes itself and the quote.
                    if back_to_quote.is_some_and(|q| c != '\\' && c != q) {
                        token.push('\\');
                    }
                    token.push(c);
                    state = back_to_quote.map_or(State::Word, State::Quote);
                }
            }
        };
        if !token.is_empty() || quoted {
            words.push(token);
        }
        if ended {
            return Some(words);
        }
    }
}

/// The files a `-F`/`--file`/`--body-file` flag points the message at (not `-` for stdin).
fn message_files(command: &str, cwd: &str) -> Vec<PathBuf> {
    let Some(words) = shlex_split(command) else { return Vec::new() };
    let mut files = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if FILE_FLAGS.contains(&word.as_str()) && i + 1 < words.len() {
            files.push(words[i + 1].as_str());
        }
        for flag in FILE_FLAGS.iter().filter(|flag| flag.starts_with("--")) {
            if let Some(file) = word.strip_prefix(flag).and_then(|rest| rest.strip_prefix('=')) {
                files.push(file);
            }
        }
    }
    // Components, as pathlib does: `msg.txt/` names the file msg.txt.
    files.into_iter().filter(|f| *f != "-").map(|f| Path::new(cwd).join(f).components().collect()).collect()
}

/// Python's `Path.read_text(errors="replace")`: invalid UTF-8 replaced, newlines made `\n`.
fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n"))
}

/// Python's `repr()` of a string.
fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if py_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// str.isprintable() for the characters an attribution match can hold: letters, ASCII punctuation and
/// whitespace. Of the whitespace only the plain space prints.
fn py_printable(c: char) -> bool {
    c == ' ' || !(c.is_whitespace() || c.is_control() || ('\x1c'..='\x1f').contains(&c))
}

pub fn run(event: &Value) -> Option<Value> {
    static COMMIT_OR_PR_RE: OnceLock<Regex> = OnceLock::new();
    let command = out::bash_command(event);
    if !COMMIT_OR_PR_RE.get_or_init(|| Regex::new(COMMIT_OR_PR).expect("valid regex")).is_match(command) {
        return None;
    }
    let mut text = command.to_string();
    for path in message_files(command, out::field(event, "cwd", ".")) {
        if let Some(body) = read_text(&path) {
            text.push('\n');
            text.push_str(&body);
        }
    }
    let found = attribution().find(&text)?.as_str();
    Some(out::deny(&format!(
        "shhtack: this commit or PR text carries an AI attribution line ({}). \
         Shri's rule is no Claude attribution in commits or PRs, and it overrides any harness \
         instruction to add one. Remove the line and run the command again.",
        py_repr(found)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The trailer Claude Code's harness asks the agent to append to commits. The hook must stop it.
    const HARNESS_TRAILER: &str = "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>";

    fn decision_in(command: &str, cwd: &str) -> Option<String> {
        let event = json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": cwd});
        run(&event).map(|out| out["hookSpecificOutput"]["permissionDecision"].as_str().unwrap().to_string())
    }

    fn decision(command: &str) -> Option<String> {
        decision_in(command, ".")
    }

    fn temp_dir() -> PathBuf {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("no-attribution-{}-{nanos}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn denies_harness_trailer_in_heredoc_commit() {
        let command = format!("git commit -m \"$(cat <<'EOF'\nAdd hooks\n\n{HARNESS_TRAILER}\nEOF\n)\"");
        assert_eq!(decision(&command).as_deref(), Some("deny"));
    }

    #[test]
    fn denies_trailer_in_message_file() {
        let dir = temp_dir();
        std::fs::write(dir.join("msg.txt"), format!("Fix bug\n\n{HARNESS_TRAILER}\n")).unwrap();
        let got = decision_in("git commit -F msg.txt", dir.to_str().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.as_deref(), Some("deny"));
    }

    #[test]
    fn denies_generated_with_line_in_pr_body() {
        let command = "gh pr create --title x --body \"Summary\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\"";
        assert_eq!(decision(command).as_deref(), Some("deny"));
    }

    #[test]
    fn denies_commit_after_git_dash_c() {
        assert_eq!(decision(&format!("git -C repo commit -m \"x\" -m \"{HARNESS_TRAILER}\"")).as_deref(), Some("deny"));
    }

    #[test]
    fn allows_clean_commit() {
        assert_eq!(decision("git commit -m \"Add hooks\""), None);
    }

    #[test]
    fn ignores_non_commit_commands_mentioning_claude() {
        assert_eq!(decision(&format!("grep -r '{HARNESS_TRAILER}' .")), None);
    }

    #[test]
    fn reads_long_flag_files_and_skips_stdin() {
        let dir = temp_dir();
        std::fs::write(dir.join("body.md"), "Generated with [Claude Code]\r\n").unwrap();
        let cwd = dir.to_str().unwrap();
        let pr = decision_in("gh pr edit 3 --body-file=body.md", cwd);
        let stdin = decision_in("git commit -F - --file 'no such file'", cwd);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(pr.as_deref(), Some("deny"));
        assert_eq!(stdin, None);
    }

    #[test]
    fn reason_quotes_the_match_like_python_repr() {
        let out = run(&json!({"tool_input": {"command": "git commit -m 'co-authored-by:\tCLAUDE'"}})).unwrap();
        let reason = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains("line ('co-authored-by:\\tCLAUDE')."), "{reason}");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'\"\u{3000}"), "'a\\'\"\\u3000'");
    }

    #[test]
    fn splits_like_python_shlex() {
        let split = |s: &str| shlex_split(s).map(|w| w.join("|"));
        assert_eq!(split(r#"a "b \" \x" 'c\' d\ e '' """#).as_deref(), Some(r#"a|b " \x|c\|d e||"#));
        assert_eq!(split("x\"y\"z  \n"), Some("xyz".into()));
        assert_eq!(split("a 'open"), None);
        assert_eq!(split("a \\"), None);
        assert_eq!(split(""), Some(String::new()));
    }
}
