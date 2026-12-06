//! How the guards read a command before brush-parser (0.11's regexes over text), kept for a command
//! bash accepts but brush-parser 0.5 can't read (`[[ $l =~ ^(#|$) ]]`, `$(case ... esac)`, `select`).
//! Deciding those the way 0.11 did is never weaker than 0.11, and doesn't deny all of them.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use crate::shell::{expanduser, join, shlex_split, strip_heredocs};

/// Compile a pattern written in Python's re syntax, with Python's `\s` (Rust's plus \x1c-\x1f).
fn py_regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| {
        let pattern = pattern.replace(r"\s", r"[\s\x1c-\x1f]").replace(r"\S", r"[^\s\x1c-\x1f]");
        Regex::new(&pattern).expect("valid regex")
    })
}

/// Split on `&&`, `||`, `;`, `|` and newlines: each piece is one simple command. Quotes aren't
/// respected, so number them first (`number_quotes`) when that matters.
fn segments(command: &str) -> Vec<&str> {
    static SEGMENT: OnceLock<Regex> = OnceLock::new();
    SEGMENT.get_or_init(|| Regex::new(r"&&|\|\||;|\||\n").expect("valid regex")).split(command).collect()
}

/// Replace the Nth quoted string ('...' or "..." with backslash escapes) with `'N'`, and return its
/// text, unquoted the way the shell would, as the Nth item of the list.
fn number_quotes(command: &str) -> (String, Vec<String>) {
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static ESCAPE: OnceLock<Regex> = OnceLock::new();
    let quoted = QUOTED.get_or_init(|| Regex::new(r#"(?s)'[^']*'|"(?:[^"\\]|\\.)*""#).expect("valid regex"));
    let escape = ESCAPE.get_or_init(|| Regex::new(r#"\\([\\"$`])"#).expect("valid regex"));
    let mut texts = Vec::new();
    let stripped = quoted.replace_all(command, |caps: &regex::Captures| {
        let inner = &caps[0][1..caps[0].len() - 1];
        texts.push(if caps[0].starts_with('"') { escape.replace_all(inner, "$1").into_owned() } else { inner.to_string() });
        format!("'{}'", texts.len() - 1)
    });
    (stripped.into_owned(), texts)
}

// --- heavy_commands -------------------------------------------------------------------------------

/// What can stand before the command's name: `(`, `{`, `!`, the keywords that open a branch or loop
/// body, variable assignments, `time`, `nice`, `timeout`, `xargs` and its flags, and `$VAR` (the wrapper
/// when VAR holds its path, else skipped).
const PREFIX: &str = r"^\s*(?:\(\s*|(?:[{!]|do|then|else|elif|if|while|until|time)\s+|(?:env\s+)?[A-Za-z_][A-Za-z0-9_]*=\S*\s+|nice\s+(?:-n\s*-?\d+\s+)?|timeout\s+\S+\s+|xargs\s+(?:-[0-9A-Za-z]*[adEILnPs]\s+\S+\s+|-\S+\s+)*|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?\s+)*";
const HEAVY: &str = r"(
    (npx\s+|pnpm\s+(exec\s+)?)?nx\s+(run|run-many|affected|build|test|lint|check|e2e|serve|dev)\b
  | pnpm\s+(install|i|add|build|test|run|dlx|-r|--recursive|--filter)\b
  | (corepack\s+)?pnpm\s+install\b
  | npm\s+(install|ci|i|run|test)\b
  | yarn(\s+(install|build|test))?\s*$
  | colcon\s+(build|test)\b
  | west\s+(build|twister)\b | twister\b
  | cmake\s+--build\b | make\b | ninja\b
  | cargo\s+(build|test|run|bench|clippy)\b
  | go\s+(build|test)\b
  | ((\S*/)?python3?(\.\d+)?\s+-m\s+|uv\s+run\s+|\S*/)?pytest\b
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+compose|-compose)?\s+(build|run|create|up)\b | docker\s+buildx\s+build\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc\b | gradle\b | mvn\b
)";
/// Heavy work launched through another runner (uv run, poetry run, xargs), matched anywhere in a segment.
const ANYWHERE: &str = r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b";
const LIGHT: &str = r"\s--(version|help)\b|\s-h\s*$";
/// `W=/path/bin/shhtack-run; $W docker run ...`: the wrapper behind a shell variable set in the same
/// command.
const WRAPPER_VAR: &str = r#"\b([A-Za-z_][A-Za-z0-9_]*)=["']?\S*shhtack-run["']?(?:\s|;|&|$)"#;
const VAR: &str = r"\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?";
/// `"$W"` and `"${W}"`: one variable in double quotes, the same command word as `$W`.
const QUOTED_VAR: &str = r#""\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?""#;
/// `bash -c '<N>'` once `number_quotes` has run: N numbers the command string.
const SHELL_C: &str = r"(?:\S*/)?(?:ba|z)?sh\s+(?:-\S+\s+)*-[A-Za-z]*c[A-Za-z]*\s+'(\d+)'";

/// The first segment of `command` that is heavy work not run through the wrapper, stripped.
pub fn unwrapped_heavy(command: &str) -> Option<String> {
    static WRAPPER_VAR_RE: OnceLock<Regex> = OnceLock::new();
    static NUMBERED_RE: OnceLock<Regex> = OnceLock::new();

    let wrappers: HashSet<&str> =
        py_regex(&WRAPPER_VAR_RE, WRAPPER_VAR).captures_iter(command).map(|c| c.get(1).expect("group 1").as_str()).collect();
    let segment = first_unwrapped(command, &wrappers)?;
    Some(py_regex(&NUMBERED_RE, r"'\d+'").replace_all(&segment, "''").into_owned())
}

/// The first segment of `command`, or of a `bash -c` command string in it, that is heavy work not run
/// through the wrapper. `wrappers` are the variables that hold the wrapper's path.
fn first_unwrapped(command: &str, wrappers: &HashSet<&str>) -> Option<String> {
    static QUOTED_VAR_RE: OnceLock<Regex> = OnceLock::new();
    static PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static VAR_RE: OnceLock<Regex> = OnceLock::new();
    static LIGHT_RE: OnceLock<Regex> = OnceLock::new();
    static SHELL_C_RE: OnceLock<Regex> = OnceLock::new();
    static HEAVY_RE: OnceLock<Regex> = OnceLock::new();
    static ANYWHERE_RE: OnceLock<Regex> = OnceLock::new();

    let command = strip_heredocs(command);
    let command = py_regex(&QUOTED_VAR_RE, QUOTED_VAR).replace_all(&command, "$${${1}}");
    // Text inside heredocs and quotes is data, except the command string of `bash -c`.
    let (command, quoted) = number_quotes(&command);
    let heavy = py_regex(&HEAVY_RE, &format!("(?x){PREFIX}{HEAVY}"));
    for segment in segments(&command) {
        let prefix = py_regex(&PREFIX_RE, PREFIX).find(segment).map_or("", |m| m.as_str());
        let wrapped = segment.contains("shhtack-run") || py_regex(&VAR_RE, VAR).captures_iter(prefix).any(|c| wrappers.contains(&c[1]));
        if wrapped || py_regex(&LIGHT_RE, LIGHT).is_match(segment) {
            continue;
        }
        if let Some(c) = py_regex(&SHELL_C_RE, &format!("{PREFIX}{SHELL_C}")).captures(segment) {
            if let Some(found) = first_unwrapped(&quoted[c[1].parse::<usize>().expect("a number")], wrappers) {
                return Some(found);
            }
        }
        if heavy.is_match(segment) || py_regex(&ANYWHERE_RE, ANYWHERE).is_match(segment) {
            return Some(segment.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)).to_string());
        }
    }
    None
}

// --- no_merge -------------------------------------------------------------------------------------

/// Whether a segment of `command` pushes, by `pushes(words, cwd)`, from the directory the cds before it
/// left. A quoted word with a space (`bash -c "..."`) is read as a command too.
pub fn any_push(command: &str, cwd: Option<String>, pushes: &dyn Fn(&[String], &Option<String>) -> bool) -> bool {
    static CD: OnceLock<Regex> = OnceLock::new();
    let cd = py_regex(&CD, r"\A\s*cd(?:\s+(\S+))?\s*\z");
    let mut cwd = cwd;
    for segment in segments(&strip_heredocs(command)) {
        if let Some(found) = cd.captures(segment) {
            let target = match found.get(1) {
                Some(arg) => shlex_split(arg.as_str())
                    .expect("shlex: no closing quotation or escaped character")
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
                None => "~".into(),
            };
            if target != "-" {
                cwd = Some(join(cwd.as_deref().expect("cwd is not a string"), &expanduser(&target)));
            }
            continue;
        }
        if segment_pushes(segment, &cwd, pushes) {
            return true;
        }
    }
    false
}

fn segment_pushes(segment: &str, cwd: &Option<String>, pushes: &dyn Fn(&[String], &Option<String>) -> bool) -> bool {
    let py_space = |c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c);
    let words = shlex_split(segment).unwrap_or_else(|| segment.split(py_space).filter(|w| !w.is_empty()).map(str::to_string).collect());
    words.iter().any(|w| w != segment && w.contains(' ') && segment_pushes(w, cwd, pushes)) || pushes(&words, cwd)
}
