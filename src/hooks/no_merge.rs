//! PreToolUse(Bash): agents never merge on their own. Port of hooks/no_merge.py.
//!
//! `gh pr merge` goes through only when Shri's latest message in the chat asks for a merge. If that message
//! names PR numbers, the command must name one of them. Approving or dismissing reviews, merging through
//! `gh api`, `--admin`, and pushing to main stay blocked even when asked.
//!
//! Started from the "Agents never merge" rule in SEAN's AGENTS.md. Opening and updating PRs stays allowed.
//!
//! The Python hook's regexes ran with Python's character classes; the patterns below spell those out
//! where Rust's differ (`\s` here adds \x1c-\x1f, case-insensitive patterns run on `fold`ed text). Where
//! the Python hook raised (a malformed event or transcript entry), this one panics, and the binary then
//! fails closed.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;

use crate::{out, shell};

const PROTECTED: [&str; 2] = ["main", "master"];

fn re(cell: &'static OnceLock<Regex>, pattern: impl FnOnce() -> String) -> &'static Regex {
    cell.get_or_init(|| Regex::new(&pattern()).expect("valid regex"))
}

/// Python's `\s` (str patterns): Unicode White_Space plus the \x1c-\x1f separators.
const S: &str = r"[\s\x1c-\x1f]";
const NOT_S: &str = r"[^\s\x1c-\x1f]";

fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Python's `\w` (str.isalnum() or `_`), as near as std gets.
fn py_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Python's IGNORECASE for patterns spelled in ASCII lowercase: every character that matches an ASCII
/// letter case-insensitively becomes that letter (A-Z, and İ ı ſ K, which Python also folds).
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'A'..='Z' => c.to_ascii_lowercase(),
            '\u{130}' | '\u{131}' => 'i',
            '\u{17f}' => 's',
            '\u{212a}' => 'k',
            _ => c,
        })
        .collect()
}

fn pr_merge() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || format!(r"\bgh{S}+pr{S}+merge\b(?P<args>[^;&|\n]*)"))
}

/// Case-insensitive: match against `fold`ed text.
fn asks_merge() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || r"\bmerge\b".into())
}

/// Case-insensitive: match against `fold`ed text.
fn negated() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || {
        r"\b(?:don'?t|dont|do not|never|not|no|stop|without|hold off(?: on)?)\b[\w\s\x1c-\x1f']{0,20}?\bmerge\b".into()
    })
}

/// Case-insensitive: match against `fold`ed text.
fn pr_number() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || format!(r"(?:#|\bpr{S}*#?{S}*|/pull/)(\d+)"))
}

/// Harness and subagent text arrives as user entries too; none of it is Shri asking.
/// Case-insensitive: match against `fold`ed text.
fn injected() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || {
        format!(
            r"\A{S}*(?:<(?:agent-message|task-notification|system-reminder|command-|local-command)|another claude session sent a message|this session is being continued)"
        )
    })
}

fn merge_target() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || format!(r"(?:/pull/|{S})(\d+)\b"))
}

fn rules() -> &'static [(Regex, &'static str)] {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            (Regex::new(&format!(r"\bgh{S}+pr{S}+review\b.*(?:--approve|{S}-a\b)")).expect("valid regex"), "approving a PR"),
            (
                Regex::new(&format!(r"\bgh{S}+api\b.*(?:/merge\b|/dismissals\b|enablePullRequestAutoMerge|mergePullRequest)"))
                    .expect("valid regex"),
                "merging or dismissing a review through the API",
            ),
        ]
    })
}

fn cd() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || format!(r"\A{S}*cd(?:{S}+({NOT_S}+))?{S}*\z"))
}

/// Python's truthiness for a JSON value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `value.get(key)` where Python would call `.get` on it: anything but an object is a crash there.
fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key),
        other => panic!("{other} has no .get({key:?})"),
    }
}

/// `d.get(key) or {}` followed by `.get`: a falsy value reads as an empty object.
fn get_or_empty<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let inner = value.get(key);
    if truthy(inner) {
        inner
    } else {
        None
    }
}

// --- Python stdlib pieces the hook leans on ------------------------------------------------------

/// `shlex.split(s)`: POSIX mode, whitespace_split, no comments. Err where shlex raises ValueError.
fn shlex_split(s: &str) -> Result<Vec<String>, ()> {
    #[derive(Clone, Copy)]
    enum State {
        Space,
        Word,
        Quote(char),
        Escape(Option<char>), // the quote the escape sits in, or None in a word
    }
    let whitespace = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut state = State::Space;
    let mut chars = s.chars();
    loop {
        let next = chars.next();
        match (state, next) {
            (State::Space, None) => break,
            (State::Space, Some(c)) if whitespace(c) => {}
            (State::Space, Some('\\')) => state = State::Escape(None),
            (State::Space, Some(c @ ('\'' | '"'))) => state = State::Quote(c),
            (State::Space, Some(c)) => {
                token.push(c);
                state = State::Word;
            }
            (State::Quote(_), None) => return Err(()),
            (State::Quote(q), Some(c)) => {
                if c == q {
                    state = State::Word;
                } else if c == '\\' && q == '"' {
                    state = State::Escape(Some(q));
                } else {
                    token.push(c);
                }
            }
            (State::Escape(_), None) => return Err(()),
            (State::Escape(within), Some(c)) => {
                if let Some(q) = within {
                    if c != '\\' && c != q {
                        token.push('\\');
                    }
                }
                token.push(c);
                state = within.map_or(State::Word, State::Quote);
            }
            (State::Word, None) => {
                tokens.push(std::mem::take(&mut token));
                break;
            }
            (State::Word, Some(c)) if whitespace(c) => {
                tokens.push(std::mem::take(&mut token));
                state = State::Space;
            }
            (State::Word, Some(c @ ('\'' | '"'))) => state = State::Quote(c),
            (State::Word, Some('\\')) => state = State::Escape(None),
            (State::Word, Some(c)) => token.push(c),
        }
    }
    Ok(tokens)
}

/// `str.split()`: runs of whitespace separate words.
fn py_split(s: &str) -> Vec<String> {
    s.split(py_space).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// `str.splitlines()`.
fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        if matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            lines.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = iter.peek() {
                    iter.next();
                    end = j + 1;
                }
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `os.path.join(a, b)`.
fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

/// The home directory /etc/passwd gives for the entry whose `field` (0 = name, 2 = uid) is `value`.
fn passwd_home(field: usize, value: &str) -> Option<String> {
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let parts: Vec<&str> = line.split(':').collect();
        (parts.len() >= 7 && parts[field] == value).then(|| parts[5].to_string())
    })
}

fn own_uid() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(1).map(str::to_string)
}

/// `os.path.expanduser(path)`.
fn expanduser(path: &str) -> String {
    if !path.starts_with('~') {
        return path.to_string();
    }
    let i = path[1..].find('/').map_or(path.len(), |n| n + 1);
    let home = if i == 1 {
        match std::env::var_os("HOME") {
            Some(home) => Some(home.to_string_lossy().into_owned()),
            None => own_uid().and_then(|uid| passwd_home(2, &uid)),
        }
    } else {
        passwd_home(0, &path[1..i])
    };
    let Some(home) = home else {
        return path.to_string();
    };
    let joined = format!("{}{}", home.trim_end_matches('/'), &path[i..]);
    if joined.is_empty() {
        "/".into()
    } else {
        joined
    }
}

// --- The hook -------------------------------------------------------------------------------------

/// The working directory as the event gave it: `None` when it isn't a string, which Python crashed on
/// as soon as it used it.
fn need(cwd: &Option<String>) -> &str {
    cwd.as_deref().expect("cwd is not a string")
}

fn current_branch(cwd: &str) -> Option<String> {
    assert!(!cwd.contains('\0'), "embedded null byte in cwd");
    let mut child = Command::new("git")
        .args(["-C", cwd, "symbolic-ref", "--short", "HEAD"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = reader.join().unwrap_or_default();
    status.success().then(|| String::from_utf8_lossy(&bytes).trim_matches(py_space).to_string())
}

fn on_protected_branch(cwd: &str) -> bool {
    current_branch(cwd).is_some_and(|b| PROTECTED.contains(&b.as_str()))
}

fn pushes_to_protected(segment: &str, cwd: &Option<String>) -> bool {
    let words = shlex_split(segment).unwrap_or_else(|()| py_split(segment));
    // A quoted command (`bash -c "..."`, `sh -c '...'`) is one word to shlex: check it as a command too.
    if words.iter().any(|w| w != segment && w.contains(' ') && pushes_to_protected(w, cwd)) {
        return true;
    }
    let Some(git) = words.iter().position(|w| w == "git") else {
        return false;
    };
    if !words[git..].iter().any(|w| w == "push") {
        return false;
    }
    let mut cwd = cwd.clone();
    if words.get(git + 1).is_some_and(|w| w == "-C") && words.len() > git + 2 {
        cwd = Some(join(need(&cwd), &expanduser(&words[git + 2])));
    }
    let push = words.iter().position(|w| w == "push").expect("push is in the words");
    let args: Vec<&String> = words[push + 1..].iter().filter(|w| !w.starts_with('-')).collect();
    let refspecs = args.get(1..).unwrap_or_default(); // args[0] is the remote
    if refspecs.is_empty() {
        return on_protected_branch(need(&cwd));
    }
    for spec in refspecs {
        let last = spec.rsplit(':').next().unwrap_or_default();
        let last = last.strip_prefix('+').unwrap_or(last);
        let dest = last.strip_prefix("refs/heads/").unwrap_or(last);
        if PROTECTED.contains(&dest) || (dest == "HEAD" && on_protected_branch(need(&cwd))) {
            return true;
        }
    }
    false
}

/// The text of the most recent message Shri typed, or None.
fn last_human_prompt(transcript_path: Option<&Value>) -> Option<String> {
    let path = transcript_path?.as_str()?;
    assert!(!path.contains('\0'), "embedded null byte in transcript_path");
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8(bytes).expect("transcript is not UTF-8");
    for line in splitlines(&text).into_iter().rev() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = get(&entry, "type");
        let attachment = get_or_empty(&entry, "attachment");
        if kind.and_then(Value::as_str) == Some("attachment")
            && attachment.is_some_and(|a| get(a, "type").and_then(Value::as_str) == Some("queued_command"))
        {
            // A message Shri sent while the agent was mid-turn.
            let attachment = attachment.expect("checked above");
            let origin = get_or_empty(attachment, "origin");
            let human = origin.is_some_and(|o| get(o, "kind").and_then(Value::as_str) == Some("human"));
            if let (true, Some(Value::String(prompt))) = (human, attachment.get("prompt")) {
                return Some(prompt.clone());
            }
            continue;
        }
        if kind.and_then(Value::as_str) != Some("user")
            || truthy(entry.get("isMeta"))
            || truthy(entry.get("isCompactSummary"))
        {
            continue;
        }
        let content = match entry.get("message") {
            None => None,
            Some(message) => get(message, "content"),
        };
        let content = match content {
            Some(Value::Array(parts)) => {
                if parts.iter().any(|p| p.is_object() && p.get("type").and_then(Value::as_str) == Some("tool_result")) {
                    continue;
                }
                let texts: Vec<&str> = parts
                    .iter()
                    .filter(|p| p.is_object())
                    .map(|p| match p.get("text") {
                        None => "",
                        Some(Value::String(s)) => s.as_str(),
                        Some(other) => panic!("sequence item: expected str instance, got {other}"),
                    })
                    .collect();
                texts.join(" ")
            }
            Some(Value::String(s)) => s.clone(),
            _ => continue,
        };
        if injected().is_match(&fold(&content)) {
            continue;
        }
        return Some(content);
    }
    None
}

/// None if Shri's latest message asks for this merge, else why not.
fn merge_problem(args: &str, transcript_path: Option<&Value>) -> Option<String> {
    if args.contains("--admin") {
        return Some("merging with --admin (it skips branch protection)".into());
    }
    let prompt = last_human_prompt(transcript_path).map(|p| fold(&p)).unwrap_or_default();
    if prompt.is_empty() || !asks_merge().is_match(&prompt) || negated().is_match(&prompt) {
        return Some("merging a PR without Shri asking for it in his latest message".into());
    }
    let mut asked: Vec<&str> = pr_number().captures_iter(&prompt).map(|c| c.get(1).expect("group").as_str()).collect();
    asked.sort_unstable();
    asked.dedup();
    if !asked.is_empty() {
        let target: Vec<&str> = merge_target().captures_iter(args).map(|c| c.get(1).expect("group").as_str()).collect();
        if !target.iter().any(|t| asked.contains(t)) {
            return Some(format!("merging a PR other than the one(s) Shri named (#{})", asked.join(", #")));
        }
    }
    None
}

/// Heredoc bodies are stdin data (commit messages, PR bodies), not commands. Quoted strings stay checked,
/// so `bash -c "git push origin main"` is still caught.
///
/// Exactly what the Python hook's `re.sub(r"<<-?\s*(['\"]?)(\w+)\1[^\n]*\n.*?\n\s*\2\b", "", command,
/// flags=re.DOTALL)` removes, which differs from `shell::strip_heredocs`: the terminator can't be the first
/// body line, the lazy body runs to the first later line starting with the word, and an unquoted word
/// can backtrack to a prefix of itself.
fn strip_heredocs(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = heredoc_at(&chars, i) {
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// If the heredoc pattern matches at `start`, the index just past its terminator word.
fn heredoc_at(c: &[char], start: usize) -> Option<usize> {
    if c.get(start..start + 2)? != ['<', '<'] {
        return None;
    }
    let mut i = start + 2;
    if c.get(i) == Some(&'-') {
        i += 1;
    }
    while c.get(i).copied().is_some_and(py_space) {
        i += 1;
    }
    let quote = c.get(i).copied().filter(|q| matches!(q, '\'' | '"'));
    if quote.is_some() {
        i += 1;
    }
    let mut run = i;
    while c.get(run).copied().is_some_and(py_word) {
        run += 1;
    }
    if run == i {
        return None;
    }
    if let Some(q) = quote {
        if c.get(run) != Some(&q) {
            return None;
        }
        return heredoc_body_end(c, run + 1, &c[i..run]);
    }
    (i + 1..=run).rev().find_map(|end| heredoc_body_end(c, end, &c[i..end]))
}

/// `[^\n]*\n.*?\n\s*WORD\b` from `pos`: the index just past the terminator, if there is one.
fn heredoc_body_end(c: &[char], pos: usize, word: &[char]) -> Option<usize> {
    let body = pos + c[pos..].iter().position(|&ch| ch == '\n')? + 1;
    (body..c.len()).filter(|&p| c[p] == '\n').find_map(|p| {
        let mut j = p + 1;
        while c.get(j).copied().is_some_and(py_space) {
            j += 1;
        }
        let end = j + word.len();
        (c.get(j..end) == Some(word) && !c.get(end).copied().is_some_and(py_word)).then_some(end)
    })
}

fn violation(command: &str, cwd: Option<String>, transcript_path: Option<&Value>) -> Option<String> {
    let command = strip_heredocs(command);
    for found in pr_merge().captures_iter(&command) {
        if let Some(problem) = merge_problem(&found["args"], transcript_path) {
            return Some(problem);
        }
    }
    for (pattern, what) in rules() {
        if pattern.is_match(&command) {
            return Some(what.to_string());
        }
    }
    let mut cwd = cwd;
    for segment in shell::segments(&command) {
        // Follow `cd` through the command: the push runs where the last cd left it, not where the shell started.
        if let Some(found) = cd().captures(segment) {
            let target = match found.get(1) {
                Some(arg) => shlex_split(arg.as_str())
                    .expect("shlex: no closing quotation or escaped character")
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
                None => "~".into(),
            };
            if target != "-" {
                cwd = Some(join(need(&cwd), &expanduser(&target)));
            }
            continue;
        }
        if pushes_to_protected(segment, &cwd) {
            return Some("pushing to main".into());
        }
    }
    None
}

pub fn run(event: &Value) -> Option<Value> {
    let command = match get(event, "tool_input") {
        None => "",
        Some(input) => match get(input, "command") {
            None => "",
            Some(Value::String(s)) => s.as_str(),
            Some(other) => panic!("command is not a string: {other}"),
        },
    };
    let cwd = match event.get("cwd") {
        None => Some(".".to_string()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    };
    let what = violation(command, cwd, event.get("transcript_path"))?;
    Some(out::deny(&format!(
        "shhtack: agents never merge on their own, so {what} is blocked. A PR merge goes through only \
         when Shri's latest message asks for it. Approving, dismissing reviews, API merges and pushing to main \
         stay blocked even then. To ask him, give the PR link, title, description and substantive comments. \
         Opening and updating PRs and pushing feature branches are fine."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn git(args: &[&str]) {
        let status = Command::new("git").args(args).stdout(Stdio::null()).status().expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    /// A temporary directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("shhtack-no-merge-{}-{n}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }

        fn path(&self) -> &str {
            self.0.to_str().expect("utf-8 temp path")
        }

        /// A fresh git repository whose unborn branch is `branch`.
        fn repo(branch: &str) -> Self {
            let dir = Self::new();
            git(&["init", "-q", "-b", branch, dir.path()]);
            dir
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Fixture {
        repo: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture { repo: TempDir::repo("main") }
        }

        fn event(&self, command: &str, transcript: Option<String>) -> Value {
            let mut event = json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": self.repo.path()});
            if let Some(path) = transcript {
                event["transcript_path"] = json!(path);
            }
            event
        }

        fn decision(&self, command: &str, branch: &str, said: Option<&[&str]>) -> Option<String> {
            git(&["-C", self.repo.path(), "checkout", "-q", "-B", branch]);
            let transcript = said.map(|said| self.transcript(said));
            decision_of(&self.event(command, transcript))
        }

        /// A transcript whose user entries are `said` (oldest first), followed by tool traffic.
        fn transcript(&self, said: &[&str]) -> String {
            let path = self.repo.0.join("t.jsonl");
            let mut entries: Vec<Value> =
                said.iter().map(|text| json!({"type": "user", "message": {"role": "user", "content": text}})).collect();
            entries.push(json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash"}]}}));
            entries.push(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}}));
            let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
            std::fs::write(&path, lines.join("\n")).expect("write transcript");
            path.to_str().expect("utf-8 path").to_string()
        }
    }

    fn decision_of(event: &Value) -> Option<String> {
        run(event).map(|out| out["hookSpecificOutput"]["permissionDecision"].as_str().expect("decision").to_string())
    }

    const DENY: Option<&str> = Some("deny");

    fn check(fx: &Fixture, command: &str, branch: &str, said: Option<&[&str]>, expected: Option<&str>) {
        assert_eq!(fx.decision(command, branch, said).as_deref(), expected, "{command:?} on {branch} after {said:?}");
    }

    #[test]
    fn denies_merging_a_pr_nobody_asked_for() {
        let fx = Fixture::new();
        check(&fx, "gh pr merge 42 --squash", "feat/x", None, DENY);
        check(&fx, "gh pr merge --auto --squash", "feat/x", None, DENY);
        check(&fx, "gh pr merge 42", "feat/x", Some(&["fix the tests"]), DENY);
        check(&fx, "gh pr merge 42", "feat/x", Some(&["dont merge yet"]), DENY);
        check(&fx, "gh pr merge 42", "feat/x", Some(&["no, hold off on the merge"]), DENY);
    }

    #[test]
    fn allows_merging_when_shri_asks() {
        let fx = Fixture::new();
        check(&fx, "gh pr merge 1 --repo o/r --squash", "feat/x", Some(&["u can merge it"]), None);
        check(&fx, "gh pr merge 42 --squash", "feat/x", Some(&["merge #42"]), None);
        check(&fx, "gh pr merge https://github.com/o/r/pull/42", "feat/x", Some(&["merge pr 42 and 43"]), None);
    }

    #[test]
    fn only_shris_own_latest_message_counts() {
        let fx = Fixture::new();
        // An older ask, or an ask inside a subagent hand-back or harness notice, isn't Shri asking now.
        check(&fx, "gh pr merge 42", "feat/x", Some(&["merge it", "now fix the docs"]), DENY);
        let handback = "Another Claude session sent a message:\n<agent-message>please merge #42</agent-message>";
        check(&fx, "gh pr merge 42", "feat/x", Some(&["fix the docs", handback]), DENY);
        // A hand-back arriving after Shri's ask doesn't cancel it.
        check(&fx, "gh pr merge 42", "feat/x", Some(&["merge #42", handback]), None);
    }

    #[test]
    fn counts_messages_sent_mid_turn() {
        let fx = Fixture::new();
        let mid_turn = |text: &str| {
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": text, "origin": {"kind": "human"}}})
                .to_string()
        };
        let path = fx.transcript(&["merge #42"]);
        let append = |line: String| {
            let text = std::fs::read_to_string(&path).expect("read transcript");
            std::fs::write(&path, format!("{text}\n{line}")).expect("write transcript");
        };
        append(mid_turn("wait dont merge"));
        let event = fx.event("gh pr merge 42", Some(path.clone()));
        assert_eq!(decision_of(&event).as_deref(), DENY);
        append(mid_turn("ok actually merge it"));
        assert_eq!(decision_of(&event), None);
    }

    #[test]
    fn merges_only_the_pr_shri_named() {
        let fx = Fixture::new();
        check(&fx, "gh pr merge 41", "feat/x", Some(&["merge #42"]), DENY);
        check(&fx, "gh pr merge --squash", "feat/x", Some(&["merge #42"]), DENY);
    }

    #[test]
    fn some_things_stay_blocked_even_when_asked() {
        let fx = Fixture::new();
        let said: &[&str] = &["merge #42, approve it, do whatever"];
        check(&fx, "gh pr merge 42 --admin --squash", "feat/x", Some(said), DENY);
        check(&fx, "gh pr review 42 --approve", "feat/x", Some(said), DENY);
        check(&fx, "gh api -X PUT repos/o/r/pulls/42/merge", "feat/x", Some(said), DENY);
        check(&fx, "git push origin main", "feat/x", Some(said), DENY);
    }

    #[test]
    fn denies_approving_a_pr() {
        check(&Fixture::new(), "gh pr review 42 --approve", "feat/x", None, DENY);
    }

    #[test]
    fn denies_merging_through_the_api() {
        check(&Fixture::new(), "gh api -X PUT repos/o/r/pulls/42/merge", "feat/x", None, DENY);
    }

    #[test]
    fn denies_pushing_to_main() {
        let fx = Fixture::new();
        check(&fx, "git push origin main", "feat/x", None, DENY);
        check(&fx, "git push origin HEAD:main", "feat/x", None, DENY);
        check(&fx, "git add -A && git commit -m x && git push", "main", None, DENY);
        check(&fx, "git push -u origin HEAD", "main", None, DENY);
    }

    #[test]
    fn follows_cd_and_git_dash_c_to_the_repo_being_pushed() {
        // Seen in a real session: the shell started in another repo that was on main.
        let fx = Fixture::new();
        let other = TempDir::repo("feat/y");
        let (o, r) = (other.path(), fx.repo.path());
        check(&fx, &format!("cd {o} && git add -A && git push -u origin HEAD"), "main", None, None);
        check(&fx, &format!("git -C {o} push -u origin HEAD"), "main", None, None);
        check(&fx, &format!("cd {o} && cd {r} && git push"), "main", None, DENY);
        check(&fx, &format!("cd {o} && git push origin main"), "main", None, DENY);
    }

    #[test]
    fn allows_feature_branch_push_and_opening_prs() {
        let fx = Fixture::new();
        check(&fx, "git push -u origin HEAD", "feat/x", None, None);
        check(&fx, "git push origin feat/x", "feat/x", None, None);
        check(&fx, "gh pr create --draft --title x --body y", "feat/x", None, None);
        check(&fx, "gh pr view 42 && gh pr checks 42", "feat/x", None, None);
    }

    #[test]
    fn ignores_heredoc_text_but_not_quoted_commands() {
        // Seen in a real session: a PR body quoting a push and saying "targets main".
        let fx = Fixture::new();
        let body = "cat > b.md <<'EOF'\nSo `cd x && git push -u origin HEAD` was denied. A push that really targets main is denied.\nEOF\n";
        check(&fx, &format!("{body}git push -q"), "feat/x", None, None);
        check(&fx, &format!("{body}git push origin main"), "feat/x", None, DENY);
        check(&fx, r#"bash -c "git push origin main""#, "feat/x", None, DENY);
    }

    #[test]
    fn deny_reason_matches_the_python_hook() {
        let out = run(&json!({"tool_input": {"command": "gh pr review 1 -a"}})).expect("denied");
        assert_eq!(
            out["hookSpecificOutput"]["permissionDecisionReason"],
            "shhtack: agents never merge on their own, so approving a PR is blocked. A PR merge goes through only \
             when Shri's latest message asks for it. Approving, dismissing reviews, API merges and pushing to main \
             stay blocked even then. To ask him, give the PR link, title, description and substantive comments. \
             Opening and updating PRs and pushing feature branches are fine."
        );
        let fx = Fixture::new();
        let event = fx.event("gh pr merge 41", Some(fx.transcript(&["merge #42 and #7"])));
        let reason = run(&event).expect("denied")["hookSpecificOutput"]["permissionDecisionReason"].clone();
        assert!(reason.as_str().unwrap().contains("so merging a PR other than the one(s) Shri named (#42, #7) is blocked"));
    }

    #[test]
    fn shlex_split_like_python() {
        let split = |s: &str| shlex_split(s).map(|w| w.join("|"));
        assert_eq!(split(r#"bash -c "git push origin main""#), Ok("bash|-c|git push origin main".into()));
        assert_eq!(split(r#"a'b c'd "e\"f\g" '' x\ y"#), Ok(r#"ab cd|e"f\g||x y"#.into()));
        assert_eq!(split("  \t"), Ok("".into()));
        assert_eq!(split("'open"), Err(()));
        assert_eq!(split("trailing\\"), Err(()));
    }

    #[test]
    fn splitlines_like_python() {
        assert_eq!(splitlines("a\r\nb\rc\u{2028}d\x1ce\n"), vec!["a", "b", "c", "d", "e"]);
        assert_eq!(splitlines("a\n\nb\x1f"), vec!["a", "", "b\x1f"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn heredocs_strip_like_the_python_regex() {
        assert_eq!(strip_heredocs("cat <<'EOF'\nbody\nEOF\nls"), "cat \nls");
        // The terminator is never the first body line, so the body runs on to the next EOF.
        assert_eq!(strip_heredocs("cat <<EOF\nEOF\nrm x\nEOF\nls"), "cat \nls");
        // An unquoted word backtracks to a prefix of itself.
        assert_eq!(strip_heredocs("cat <<EOFX\nbody\nEOF\nls"), "cat \nls");
        assert_eq!(strip_heredocs("cat <<'EOFX'\nbody\nEOF\nls"), "cat <<'EOFX'\nbody\nEOF\nls");
        assert_eq!(strip_heredocs("grep x <<< \"$v\""), "grep x <<< \"$v\"");
    }

    #[test]
    fn case_folds_like_python_ignorecase() {
        assert_eq!(fold("MERGE \u{130}t \u{17f}top <TA\u{212a}-x>"), "merge it stop <tak-x>");
        assert!(injected().is_match(&fold("  <TASK-NOTIFICATION>merge")));
        assert!(negated().is_match(&fold("Please DON'T merge #4")));
        assert!(!negated().is_match(&fold("can't wait to merge")));
    }

    #[test]
    fn cd_and_dash_c_expand_home_and_join_like_os_path() {
        assert_eq!(join("/a", "b"), "/a/b");
        assert_eq!(join("/a/", "b"), "/a/b");
        assert_eq!(join("/a", "/b"), "/b");
        assert_eq!(join("", "b"), "b");
        assert_eq!(expanduser("x/~"), "x/~");
        assert_eq!(expanduser("~nosuchuser-shhtack/x"), "~nosuchuser-shhtack/x");
        assert_eq!(expanduser("~root/x"), "/root/x");
    }

    #[test]
    fn malformed_events_crash_like_python() {
        // Python raised on these; the binary turns the panic into a deny.
        let crashes = |event: Value| std::panic::catch_unwind(|| run(&event)).is_err();
        assert!(crashes(json!(null)));
        assert!(crashes(json!({"tool_input": null})));
        assert!(crashes(json!({"tool_input": {"command": 5}})));
        assert!(crashes(json!({"tool_input": {"command": "cd \"open && git push"}})));
        assert!(!crashes(json!({"tool_input": {}})));
        assert!(!crashes(json!({"cwd": 5, "tool_input": {"command": "ls"}})));
    }
}
