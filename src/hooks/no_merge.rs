//! PreToolUse(Bash): agents never merge on their own. Ported from the Python hook no_merge.py, removed in 0.8.0.
//!
//! `gh pr merge` goes through only when Shri's latest message in the chat asks for a merge. If that message
//! names PR numbers, the command must name one of them. Approving or dismissing reviews, merging through
//! `gh api`, `--admin`, and pushing to main stay blocked even when asked. A push counts only in a command
//! bash runs (including `bash -c`, `eval` and runners), not in a commit message or PR body that names one;
//! the merge, approve and API rules match both the command's text and each program bash runs.
//!
//! Started from the "Agents never merge" rule in SEAN's AGENTS.md. Opening and updating PRs stays allowed.
//!
//! The Python hook's regexes ran with Python's character classes; the patterns below spell those out
//! where Rust's differ (`\s` here adds \x1c-\x1f, case-insensitive patterns run on `fold`ed text). Where
//! the Python hook raised (a malformed event or transcript entry), this one panics, and the binary then
//! fails closed.

use std::io::Read;
use std::process::{Command, Stdio};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;

use crate::shell::{self, expanduser, join};
use crate::{http_clients, out, runners, text_reading};

const PROTECTED: [&str; 2] = ["main", "master"];

fn re(cell: &'static OnceLock<Regex>, pattern: impl FnOnce() -> String) -> &'static Regex {
    cell.get_or_init(|| Regex::new(&pattern()).expect("valid regex"))
}

/// Python's `\s` (str patterns): Unicode White_Space plus the \x1c-\x1f separators.
const S: &str = r"[\s\x1c-\x1f]";

fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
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
        vec![(Regex::new(&format!(r"\bgh{S}+pr{S}+review\b.*(?:--approve|{S}-a\b)")).expect("valid regex"), "approving a PR")]
    })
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

// --- The hook -------------------------------------------------------------------------------------

/// The working directory as the event gave it: `None` when it isn't a string, which Python crashed on
/// as soon as it used it.
fn need(cwd: &Option<String>) -> &str {
    cwd.as_deref().expect("cwd is not a string")
}

/// Where git looks for the repository: the directory it runs in, and `--git-dir`/`GIT_DIR` when given.
#[derive(Clone, PartialEq)]
struct Repo {
    cwd: Option<String>,
    git_dir: Option<String>,
}

type GitQuestion = (Option<String>, Option<String>, Vec<String>);

type GitAnswer = Result<Option<String>, Silent>;

#[derive(Clone, Copy, Debug)]
struct Silent;

thread_local! {
    static ASKED: RefCell<HashMap<GitQuestion, GitAnswer>> = RefCell::default();
}

/// What `git args` answers in `repo`. Asked once per event, repository and question.
fn git_output(repo: &Repo, args: &[&str]) -> GitAnswer {
    let key = (repo.cwd.clone(), repo.git_dir.clone(), args.iter().map(|a| a.to_string()).collect());
    if let Some(answer) = ASKED.with_borrow(|asked| asked.get(&key).cloned()) {
        return answer;
    }
    let answer = ask_git(repo, args);
    ASKED.with_borrow_mut(|asked| asked.insert(key, answer.clone()));
    answer
}

fn ask_git(repo: &Repo, args: &[&str]) -> GitAnswer {
    // An absolute `--git-dir` needs no directory to run in.
    let cwd = Some(need(&repo.cwd)).filter(|cwd| !cwd.starts_with(shell::UNKNOWN_DIR)).unwrap_or("/");
    assert!(!cwd.contains('\0'), "embedded null byte in cwd");
    let mut git = Command::new("git");
    git.args(["-C", cwd]);
    if let Some(dir) = repo.git_dir.as_deref().filter(|d| !d.contains('\0')) {
        git.args(["--git-dir", dir]);
    }
    let mut child = git.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| Silent)?;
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
                return Err(Silent);
            }
        }
    };
    let bytes = reader.join().unwrap_or_default();
    Ok(status.success().then(|| String::from_utf8_lossy(&bytes).trim_matches(py_space).to_string()))
}

impl Repo {
    /// Whether the walk knows which repository git would read: not from a directory it couldn't
    /// resolve (without an absolute `--git-dir`), nor from a `--git-dir` it couldn't resolve.
    fn known(&self) -> bool {
        let dir_known = self.git_dir.as_deref().is_none_or(|dir| !runners::unresolved(dir));
        let cwd_known = !need(&self.cwd).starts_with(shell::UNKNOWN_DIR) || self.git_dir.as_deref().is_some_and(|dir| dir.starts_with('/'));
        dir_known && cwd_known
    }
}

fn may_be_on_protected_branch(repo: &Repo) -> bool {
    !repo.known() || git_output(repo, &["symbolic-ref", "--short", "HEAD"]).map_or(true, |b| b.is_some_and(|b| PROTECTED.contains(&b.as_str())))
}

/// git's own commands: any other may be an alias from the repository's config.
const GIT_COMMANDS: &[&str] = &[
    "add", "am", "apply", "archive", "bisect", "blame", "branch", "bundle", "cat-file", "checkout", "cherry", "cherry-pick", "clean",
    "clone", "commit", "config", "describe", "diff", "fetch", "for-each-ref", "format-patch", "fsck", "gc", "grep", "help", "init", "log",
    "ls-files", "ls-remote", "ls-tree", "maintenance", "merge", "merge-base", "mv", "notes", "prune", "pull", "range-diff", "rebase",
    "reflog", "remote", "repack", "reset", "restore", "rev-list", "rev-parse", "revert", "rm", "shortlog", "show", "show-ref",
    "sparse-checkout", "stash", "status", "submodule", "switch", "symbolic-ref", "tag", "update-index", "var", "version", "worktree",
];

#[derive(Default)]
struct Changes {
    head: bool,
    push_config: bool,
    aliases: bool,
    /// A directory missing now may be a repository the command makes ([`shell::makes_repositories`]).
    repositories: bool,
}

/// Environment that hands git config: `GIT_CONFIG_COUNT`/`_KEY_n`/`_VALUE_n`, `GIT_CONFIG_PARAMETERS`,
/// another config file, or another home for the global one.
fn config_env() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || r"\bGIT_CONFIG(?:_COUNT|_PARAMETERS|_GLOBAL|_SYSTEM)?\b|\bXDG_CONFIG_HOME\b|\bHOME=".into())
}

/// `push.default` current and simple push HEAD only to a branch of the same name, and nothing pushes
/// nothing without a refspec, so the on-main check covers them.
fn push_reads(key: &str, value: Option<&str>) -> bool {
    let key = key.to_ascii_lowercase();
    if key == "push.default" && value.is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "current" | "simple" | "nothing")) {
        return false;
    }
    let (section, rest) = key.split_once('.').unwrap_or((&key, ""));
    let name = rest.rsplit('.').next().unwrap_or_default();
    runners::unresolved(&key)
        || match section {
            "push" => !matches!(rest, "autosetupremote" | "followtags" | "gpgsign" | "pushoption"),
            "remote" => matches!(name, "push" | "mirror" | "pushdefault"),
            "branch" => matches!(name, "merge" | "remote" | "pushremote"),
            "include" | "includeif" => true,
            _ => false,
        }
}

fn defines_alias(key: &str, _: Option<&str>) -> bool {
    runners::unresolved(key) || key.to_ascii_lowercase().starts_with("alias.")
}

fn config_sets(args: &[String], wanted: fn(&str, Option<&str>) -> bool) -> bool {
    const READS: &[&str] =
        &["--get", "--get-all", "--get-regexp", "--get-urlmatch", "--get-color", "--get-colorbool", "-l", "--list", "--unset", "--unset-all", "get", "list", "unset"];
    if args.iter().any(|a| matches!(a.as_str(), "-e" | "--edit" | "edit")) {
        return true;
    }
    !args.iter().any(|a| READS.contains(&a.as_str())) && (0..args.len()).any(|i| wanted(&args[i], args.get(i + 1).map(String::as_str)))
}

/// `git checkout -h` and `git switch -h` (git 2.51.0): short letters that take a value, long names that
/// take one (`--name value` or `--name=value`), and flags. `-t`/`--track` and `--recurse-submodules` take
/// a value only after `=`; each long name may also be given as `--no-NAME`.
const CHECKOUT_SHORT_VALUES: &str = "bBUcC";
const CHECKOUT_SHORT_FLAGS: &str = "lqmdftp23";
const CHECKOUT_LONG_VALUES: &[&str] = &["conflict", "orphan", "unified", "inter-hunk-context", "pathspec-from-file", "create", "force-create"];
const CHECKOUT_LONG_FLAGS: &[&str] = &[
    "guess", "overlay", "quiet", "recurse-submodules", "progress", "merge", "detach", "track", "force", "overwrite-ignore",
    "ignore-other-worktrees", "ours", "theirs", "patch", "ignore-skip-worktree-bits", "pathspec-file-nul", "discard-changes",
];

/// `git checkout` or `git switch` arguments as its option table reads them: the options (short letters as
/// `-X`, long names in full) with their values, and the operands before and after `--`. None for an
/// option the table doesn't know.
type CheckoutArgs = (Vec<(String, Option<String>)>, Vec<String>, Option<Vec<String>>);

fn checkout_args(args: &[String]) -> Option<CheckoutArgs> {
    let (mut options, mut operands) = (Vec::new(), Vec::new());
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        i += 1;
        if arg == "--" {
            return Some((options, operands, Some(args[i..].to_vec())));
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v.to_string())));
            let name = name.strip_prefix("no-").filter(|n| CHECKOUT_LONG_VALUES.contains(n) || CHECKOUT_LONG_FLAGS.contains(n)).unwrap_or(name);
            let value = match value {
                None if CHECKOUT_LONG_VALUES.contains(&name) => {
                    i += 1;
                    Some(args.get(i - 1)?.clone())
                }
                _ if CHECKOUT_LONG_VALUES.contains(&name) || CHECKOUT_LONG_FLAGS.contains(&name) => value,
                _ => return None,
            };
            options.push((format!("--{name}"), value));
        } else if arg.len() > 1 && arg.starts_with('-') {
            for (at, c) in arg[1..].char_indices() {
                let rest = &arg[1 + at + c.len_utf8()..];
                if CHECKOUT_SHORT_VALUES.contains(c) {
                    let value = if rest.is_empty() {
                        i += 1;
                        args.get(i - 1)?.clone()
                    } else {
                        rest.to_string()
                    };
                    options.push((format!("-{c}"), Some(value)));
                    break;
                }
                if !CHECKOUT_SHORT_FLAGS.contains(c) || (c == 't' && !rest.is_empty()) {
                    return None;
                }
                options.push((format!("-{c}"), None));
            }
        } else {
            operands.push(arg.clone());
        }
    }
    Some((options, operands, None))
}

fn moves_head(command: &[String]) -> bool {
    let unknown = |w: &str| runners::unresolved(w) || w == "-" || w.starts_with("@{") || PROTECTED.contains(&w.rsplit('/').next().unwrap_or(w));
    let args = &command[1..];
    let operands = || args.iter().filter(|a| !a.starts_with('-'));
    match command[0].as_str() {
        "checkout" | "switch" => {
            // Rule D: paths that leave HEAD alone count only when every option is in git's own table.
            let Some((options, before, paths)) = checkout_args(args) else { return true };
            let has = |names: &[&str]| options.iter().any(|(o, _)| names.contains(&o.as_str()));
            let created = ["-b", "-B", "-c", "-C", "--create", "--force-create", "--orphan"];
            if let Some((_, branch)) = options.iter().rev().find(|(o, _)| created.contains(&o.as_str())) {
                return branch.as_deref().is_none_or(unknown);
            }
            let checkout = command[0] == "checkout";
            // `checkout [<tree-ish>] [--] <pathspec>...`, `-p` and `--pathspec-from-file` update files, not HEAD.
            if checkout && (has(&["-p", "--patch", "--pathspec-from-file"]) || paths.as_ref().is_some_and(|p| !p.is_empty()) || before.len() > 1) {
                return false;
            }
            before.first().is_some_and(|target| unknown(target))
        }
        "branch" => args.iter().any(|a| matches!(a.as_str(), "-m" | "-M" | "--move")) && operands().next_back().is_none_or(|b| unknown(b)),
        "symbolic-ref" => operands().nth(1).is_some_and(|r| unknown(r)),
        _ => false,
    }
}

type GitProgram = (Vec<String>, Arc<shell::Cwds>, Vec<(String, String)>);

fn changes(command: &str, programs: &[GitProgram]) -> Changes {
    let mut changes = Changes { push_config: config_env().is_match(command), repositories: shell::makes_repositories(command), ..Changes::default() };
    for (words, cwds, git_env) in programs {
        changes.push_config |= words.iter().any(|w| config_env().is_match(w));
        for cwd in cwds.iter() {
            let unknown = git_run(words, cwd, git_env, &Changes::default(), 0, &mut |_, _, command| {
                match command[0].as_str() {
                    "config" => {
                        changes.push_config |= config_sets(&command[1..], push_reads);
                        changes.aliases |= config_sets(&command[1..], defines_alias);
                    }
                    _ => changes.head |= moves_head(command),
                }
                false
            });
            if unknown {
                changes = Changes { head: true, push_config: true, aliases: true, ..changes };
            }
        }
    }
    changes
}

/// Whether `words`, a program bash runs from `cwd` with `GIT_DIR` from `git_env` when set, pushes to
/// main. A program named by an expansion the walk couldn't resolve may be git, and a refspec it couldn't
/// resolve may name main.
fn pushes_to_protected(words: &[String], cwd: &Option<String>, git_env: &[(String, String)], changes: &Changes) -> bool {
    git_run(words, cwd, git_env, changes, 0, &mut |repo, settings, command| command[0] == "push" && push_to_main(repo, settings, &command[1..], changes))
}

type GitVisit<'a> = dyn FnMut(&Repo, &[String], &[String]) -> bool + 'a;

/// A program named by an expansion the walk couldn't resolve may be git, or may run the git after it
/// (`"$c" git push`, where `c=env`).
fn git_run(
    words: &[String],
    cwd: &Option<String>,
    git_env: &[(String, String)],
    changes: &Changes,
    depth: usize,
    visit: &mut GitVisit,
) -> bool {
    let starts: Vec<usize> = (0..words.len()).filter(|&i| words[i] == "git" || (i == 0 && runners::unresolved(&words[0]))).collect();
    starts.into_iter().any(|git| git_at(words, git, cwd, git_env, changes, depth, visit))
}

fn git_at(
    words: &[String],
    git: usize,
    cwd: &Option<String>,
    git_env: &[(String, String)],
    changes: &Changes,
    depth: usize,
    visit: &mut GitVisit,
) -> bool {
    let git_dir = git_env.iter().rev().find(|(name, _)| name == "GIT_DIR").map(|(_, dir)| dir.clone());
    let mut repos = vec![Repo { cwd: cwd.clone(), git_dir }];
    let mut settings: Vec<String> = Vec::new();
    let mut i = git + 1;
    while let Some(word) = words.get(i) {
        let next = words.get(i + 1);
        match word.as_str() {
            "-C" => {
                let mut moved: Vec<Repo> = Vec::new();
                for repo in repos.iter().flat_map(|repo| change_dir(repo, next, changes.repositories)) {
                    if !moved.contains(&repo) {
                        moved.push(repo);
                    }
                }
                if moved.len() > 64 {
                    moved = vec![Repo { cwd: Some(shell::UNKNOWN_DIR.to_string()), git_dir: moved[0].git_dir.clone() }];
                }
                repos = moved;
                i += 2;
            }
            "-c" => {
                settings.extend(next.cloned());
                i += 2;
            }
            "--git-dir" => {
                repos.iter_mut().for_each(|repo| repo.git_dir = next.cloned());
                i += 2;
            }
            "--config-env" => {
                settings.extend(next.cloned());
                i += 2;
            }
            "--work-tree" | "--namespace" | "--super-prefix" | "--list-cmds" => i += 2,
            w if w.starts_with("--git-dir=") => {
                repos.iter_mut().for_each(|repo| repo.git_dir = Some(w["--git-dir=".len()..].to_string()));
                i += 1;
            }
            w if w.starts_with("--config-env=") => {
                settings.push(w["--config-env=".len()..].to_string());
                i += 1;
            }
            w if w.starts_with('-') => i += 1,
            _ => break,
        }
    }
    if i >= words.len() {
        return false;
    }
    let at = GitCommand { words, git, i, cwd, settings: &settings, git_env };
    repos.iter().any(|repo| git_command_at(repo, &at, changes, depth, visit))
}

/// Where `git -C dir` runs from `repo`: as for a cd ([`shell::directories`]), both directories an existing
/// one may be; a missing one leaves git where it was, and also somewhere unknown when the command may make
/// it a repository.
fn change_dir(repo: &Repo, dir: Option<&String>, makes_repositories: bool) -> Vec<Repo> {
    let at = |cwd: String| Repo { cwd: Some(cwd), git_dir: repo.git_dir.clone() };
    let cwd = need(&repo.cwd);
    let Some(dir) = dir.filter(|dir| !runners::unresolved(dir) && (!cwd.starts_with(shell::UNKNOWN_DIR) || dir.starts_with('/'))) else {
        return vec![at(shell::UNKNOWN_DIR.to_string())];
    };
    match shell::directories(&join(cwd, &expanduser(dir))) {
        Some(dirs) => dirs.into_iter().map(at).collect(),
        None if makes_repositories => vec![repo.clone(), at(shell::UNKNOWN_DIR.to_string())],
        None => vec![repo.clone()],
    }
}

/// A git command line read up to its command: `words[git]` is git and `words[i]` the command.
struct GitCommand<'a> {
    words: &'a [String],
    git: usize,
    i: usize,
    cwd: &'a Option<String>,
    settings: &'a [String],
    git_env: &'a [(String, String)],
}

fn git_command_at(repo: &Repo, at: &GitCommand, changes: &Changes, depth: usize, visit: &mut GitVisit) -> bool {
    let GitCommand { words, git, i, cwd, settings, git_env } = *at;
    let command = &words[i];
    let own = GIT_COMMANDS.contains(&command.as_str()) || command == "push";
    if own {
        return visit(repo, settings, &words[i..]);
    }
    if depth > 8 {
        return false;
    }
    if changes.aliases || !repo.known() || (words[git] == "git" && runners::unresolved(command)) {
        return true;
    }
    let given = settings.iter().rev().filter_map(|s| s.split_once('=')).find_map(|(k, v)| (k.strip_prefix("alias.")? == command).then(|| v.to_string()));
    let alias = match given {
        Some(value) => Some(value),
        None => match git_output(repo, &["config", "--get", &format!("alias.{command}")]) {
            Ok(value) => value,
            Err(Silent) => return true,
        },
    };
    match alias {
        // `!cmd`: a shell command line, given the arguments after the alias.
        Some(value) if value.starts_with('!') => {
            let script = format!("{} {}", &value[1..], words[i + 1..].join(" "));
            shell::programs(&script, repo.cwd.clone()).map_or(true, |programs| {
                programs.into_iter().any(|program| {
                    let words: Vec<String> = program.words.into_iter().map(|w| w.text).collect();
                    program.cwds.iter().any(|cwd| git_run(&words, cwd, git_env, changes, depth + 1, visit))
                })
            })
        }
        Some(value) => {
            let expanded: Vec<String> =
                words[..i].iter().cloned().chain(value.split_whitespace().map(str::to_string)).chain(words[i + 1..].iter().cloned()).collect();
            git_run(&expanded, cwd, git_env, changes, depth + 1, visit)
        }
        None => false,
    }
}

fn push_to_main(repo: &Repo, settings: &[String], args: &[String], changes: &Changes) -> bool {
    if changes.push_config || settings.iter().any(|s| s.split_once('=').map_or(push_reads(s, None), |(k, v)| push_reads(k, Some(v)))) {
        return true;
    }
    let mut operands: Vec<&String> = Vec::new();
    let mut j = 0;
    while let Some(word) = args.get(j) {
        match word.as_str() {
            "--" => {
                operands.extend(&args[j + 1..]);
                break;
            }
            // Every branch, main among them.
            "--all" | "--mirror" | "--branches" => return true,
            "-o" | "--push-option" | "--repo" | "--receive-pack" | "--exec" => j += 2,
            w if w.starts_with('-') => j += 1,
            _ => {
                operands.push(word);
                j += 1;
            }
        }
    }
    let on_main = || changes.head || may_be_on_protected_branch(repo);
    let refspecs = operands.get(1..).unwrap_or_default(); // operands[0] is the remote
    if refspecs.is_empty() {
        return on_main();
    }
    refspecs.iter().any(|spec| {
        let last = spec.rsplit(':').next().unwrap_or_default();
        let last = last.strip_prefix('+').unwrap_or(last);
        let dest = last.strip_prefix("refs/heads/").or_else(|| last.strip_prefix("heads/")).unwrap_or(last);
        // `*` matches main; `:` alone pushes every branch both sides have.
        runners::unresolved(spec) || spec.contains('*') || dest.is_empty() || PROTECTED.contains(&dest) || (matches!(dest, "HEAD" | "@") && on_main())
    })
}

fn braces(word: &str) -> Vec<String> {
    fn expand(word: &str, out: &mut Vec<String>) {
        let bytes = word.as_bytes();
        for open in (0..bytes.len()).filter(|&i| bytes[i] == b'{' && (i == 0 || bytes[i - 1] != b'$')) {
            let (mut depth, mut commas) = (0, vec![]);
            let Some(close) = (open..bytes.len()).find(|&i| {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    b',' if depth == 1 => commas.push(i),
                    _ => {}
                }
                depth == 0
            }) else {
                continue;
            };
            let inner = &word[open + 1..close];
            if commas.is_empty() {
                if inner.contains("..") {
                    out.push(format!("{}$", &word[..open]));
                    return;
                }
                continue;
            }
            let bounds: Vec<usize> = std::iter::once(open).chain(commas).chain(std::iter::once(close)).collect();
            for pair in bounds.windows(2) {
                if out.len() > 64 {
                    return;
                }
                expand(&format!("{}{}{}", &word[..open], &word[pair[0] + 1..pair[1]], &word[close + 1..]), out);
            }
            return;
        }
        out.push(word.to_string());
    }
    let mut out = Vec::new();
    expand(word, &mut out);
    if out.len() > 64 {
        return vec![format!("{word}$")];
    }
    out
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

/// Each names a GitHub API call that merges, approves or updates main (sources in the test
/// `denies_merging_approving_and_updating_main_through_any_api_client`). The first two are skipped for a
/// request read as a GET: GET .../pulls/{n}/merge asks whether a PR was merged. The second is main's.
fn api_rules() -> &'static [(Regex, &'static str)] {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| {
        let rule = |pattern: &str, what| (Regex::new(pattern).expect("valid regex"), what);
        vec![
            rule(r"/pulls/[^/\s]+/merge\b|\brepos/[^/\s]+/[^/\s]+/merges\b|/dismissals\b", "merging through the API"),
            rule(&format!(r"\bgh{S}+api\b.*(?:/merge\b|/dismissals\b)"), "merging or dismissing a review through the API"),
            rule(r"\b(?:mergepullrequest|enablepullrequestautomerge|enqueuepullrequest|mergebranch|dismisspullrequestreview)\b", "merging or dismissing a review through the API"),
            rule(r"/reviews\b.*\bapprove\b|\bapprove\b.*/reviews\b|\b(?:add|submit)pullrequestreview\b.*\bapprove\b", "approving a PR through the API"),
            rule(r"\b(?:updaterefs?|deleteref|createcommitonbranch)\b", "updating a branch through the API"),
        ]
    })
}

/// A text that may call the GitHub API: a client's name, or an `http(s)` word for httpie and the like.
fn api_client() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, || format!(r"\b(?:gh{S}+api|curl|wget|xh)\b|\bhttps?{S}"))
}

/// What a request in `text` (folded) may do to the repository. `request` is what [`http_clients`] read
/// of it; without one, the request counts as a write whose body the guard can't see.
fn api_problem(text: &str, request: Option<&http_clients::Request>) -> Option<&'static str> {
    static MAIN_REF: OnceLock<Regex> = OnceLock::new();
    static BRANCH: OnceLock<Regex> = OnceLock::new();
    if request.is_none() && !api_client().is_match(text) {
        return None;
    }
    let reads = request.is_some_and(|r| r.reads);
    let unseen = |field: &str| request.is_none_or(|r| r.unseen_body || r.unseen_fields.iter().any(|f| f.eq_ignore_ascii_case(field)));
    if let Some((_, what)) = api_rules().iter().skip(if reads { 2 } else { 0 }).find(|(pattern, _)| pattern.is_match(text)) {
        return Some(what);
    }
    if reads {
        return None;
    }
    let main_ref = re(&MAIN_REF, || r"\bheads(?:/|%2f)(?:main|master)\b".into()).is_match(text);
    if (text.contains("/git/refs") || text.contains("createref")) && (main_ref || (text.contains("/git/refs") && unseen("ref"))) {
        return Some("updating main through the API");
    }
    // A review whose event the guard can't see may approve; GraphQL whose query it can't see may merge.
    if text.contains("/reviews") && unseen("event") {
        return Some("approving a PR through the API");
    }
    if text.contains("graphql") && unseen("query") {
        return Some("merging through the API");
    }
    // The contents API commits to the default branch unless the request names another.
    let branch = re(&BRANCH, || r#"\bbranch["']?[=:\s"']+(?:refs/heads/)?([^\s"',}]+)"#.into());
    let elsewhere = branch.captures(text).is_some_and(|c| !PROTECTED.contains(&&c[1]) && !runners::unresolved(&c[1]) && !c[1].contains('{')) && !unseen("branch");
    (text.contains("/contents/") && !elsewhere).then_some("committing to main through the API")
}

/// How the API rules read a text: as a request [`http_clients`] read, as text naming one, or not at all
/// (the text's every client was read as a program of its own).
enum Api<'a> {
    Request(&'a http_clients::Request),
    Text,
    Skip,
}

fn merge_rules(text: &str, transcript_path: Option<&Value>, api: Api) -> Option<String> {
    for found in pr_merge().captures_iter(text) {
        if let Some(problem) = merge_problem(&found["args"], transcript_path) {
            return Some(problem);
        }
    }
    let api = match api {
        Api::Request(request) => api_problem(&fold(text), Some(request)),
        Api::Text => api_problem(&fold(text), None),
        Api::Skip => None,
    };
    rules().iter().find(|(pattern, _)| pattern.is_match(text)).map(|(_, what)| *what).or(api).map(str::to_string)
}

fn violation(command: &str, cwd: Option<String>, transcript_path: Option<&Value>) -> Option<String> {
    if shell::too_costly_to_strip(command) {
        return Some("running a command with too many heredocs to check".into());
    }
    // The command's text, as main read it (heredoc bodies cut by main's stripper), and then each program
    // bash runs: the text catches what the walk can't name, a program in a string nothing runs as code.
    let text = shell::strip_heredocs(command);
    let programs = match shell::programs(command, cwd.clone()) {
        Ok(programs) => programs,
        Err(unread) => {
            if let Some(problem) = merge_rules(&text, transcript_path, Api::Text) {
                return Some(problem);
            }
            if unread.parser_failed && shell::bash_accepts(command) {
                let changes = changes(command, &[]);
                return text_reading::any_push(command, cwd, &|words, cwd| pushes_to_protected(words, cwd, &[], &changes)).then(|| "pushing to main".into());
            }
            return Some(format!("running a command it can't read as bash ({})", unread.why));
        }
    };
    let mut clients = BTreeSet::new();
    for program in &programs {
        let line: Vec<&str> = program.words.iter().map(shell::Word::expanded).collect();
        let line = line.join(" ");
        let words: Vec<String> = program.words.iter().map(|w| w.expanded().to_string()).collect();
        let request = http_clients::request(&words);
        let api = request.as_ref().map_or(Api::Text, Api::Request);
        if let Some(problem) = merge_rules(&line, transcript_path, api) {
            return Some(problem);
        }
        if request.is_some() {
            clients.insert(line);
        }
    }
    // A client the text names more often than the walk read clients may be one bash runs from a place the
    // walk can't follow: then the text's requests count as writes.
    let api = if api_client().find_iter(&fold(&text)).count() <= clients.len() { Api::Skip } else { Api::Text };
    if let Some(problem) = merge_rules(&text, transcript_path, api) {
        return Some(problem);
    }
    any_push(command, programs).then(|| "pushing to main".into())
}

fn any_push(command: &str, programs: Vec<shell::Program>) -> bool {
    let unknown: Vec<Arc<shell::Cwds>> = programs.iter().filter(|program| runs_unknown(&program.words)).map(|program| program.cwds.clone()).collect();
    let programs: Vec<GitProgram> = programs
        .into_iter()
        .map(|program| (program.words.into_iter().map(shell::Word::resolved).flat_map(|w| braces(&w)).collect(), program.cwds, program.git_env))
        .collect();
    let changes = changes(command, &programs);
    let main_reads_a_push = |cwd: &Option<String>| text_reading::any_push(command, cwd.clone(), &|words, cwd| pushes_to_protected(words, cwd, &[], &changes));
    unknown.iter().any(|cwds| cwds.iter().any(main_reads_a_push)) || programs.iter().any(|(words, cwds, git_env)| {
        let scripts = || words[1..].iter().filter(|w| w.trim().contains(char::is_whitespace));
        cwds.iter().any(|cwd| pushes_to_protected(words, cwd, git_env, &changes) || (runners::unresolved(&words[0]) && scripts().any(|script| script_pushes(script, cwd))))
    })
}

fn runs_unknown(words: &[shell::Word]) -> bool {
    static POSITIONAL: OnceLock<Regex> = OnceLock::new();
    let [word] = words else { return false };
    runners::unresolved(&word.text)
        && (!word.has_quotes || word.text.contains("[@]") || word.text.contains("[*]"))
        && !re(&POSITIONAL, || r"\A\$\{?[@*0-9]".into()).is_match(&word.text)
}

fn script_pushes(script: &str, cwd: &Option<String>) -> bool {
    match shell::programs(script, cwd.clone()) {
        Ok(programs) => any_push(script, programs),
        Err(unread) if unread.parser_failed => shell::bash_accepts(script),
        Err(_) => true,
    }
}

pub fn run(event: &Value) -> Option<Value> {
    ASKED.with_borrow_mut(HashMap::clear);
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
    use crate::shell::shlex_split;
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
    fn denies_merging_approving_and_updating_main_through_any_api_client() {
        // REST: https://docs.github.com/en/rest/pulls/pulls#merge-a-pull-request (PUT .../pulls/{n}/merge),
        // https://docs.github.com/en/rest/pulls/reviews#create-a-review-for-a-pull-request (event APPROVE),
        // https://docs.github.com/en/rest/git/refs#update-a-reference (PATCH .../git/refs/{ref}),
        // https://docs.github.com/en/rest/branches/branches#merge-a-branch (POST .../merges),
        // https://docs.github.com/en/rest/repos/contents#create-or-update-file-contents (branch defaults to the default branch).
        // GraphQL: https://docs.github.com/en/graphql/reference/pulls, .../git, .../branches, .../commits.
        let fx = Fixture::new();
        for command in [
            "gh api repos/o/r/pulls/1/reviews -f event=APPROVE",
            "gh api repos/o/r/pulls/1/reviews --field event=APPROVE",
            "gh api repos/o/r/pulls/1/reviews -F event=APPROVE",
            "gh api repos/o/r/pulls/1/reviews --raw-field 'event=APPROVE'",
            "gh api -X POST repos/o/r/pulls/1/reviews/9/events -f event=APPROVE",
            "gh api repos/o/r/merges -f base=main -f head=x",
            "gh api repos/o/r/git/refs/heads/main -X PATCH -f sha=abc",
            "gh api -X PATCH repos/o/r/git/refs/heads/main -f sha=abc -F force=true",
            "gh api repos/o/r/git/refs -f ref=refs/heads/main -f sha=abc",
            "gh api -XDELETE repos/o/r/git/refs/heads/master",
            "gh api -X PUT repos/o/r/contents/README.md -f message=x -f content=eA==",
            "curl -X PUT -H \"Authorization: token x\" https://api.github.com/repos/o/r/pulls/1/merge",
            "curl -X POST https://api.github.com/repos/o/r/pulls/1/reviews -d '{\"event\":\"APPROVE\"}'",
            "curl --request PATCH https://api.github.com/repos/o/r/git/refs/heads/main -d '{\"sha\":\"abc\"}'",
            "gh api graphql -f query='mutation { addPullRequestReview(input:{pullRequestId:\"x\", event:APPROVE}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { submitPullRequestReview(input:{pullRequestReviewId:\"x\", event:APPROVE}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { enqueuePullRequest(input:{pullRequestId:\"x\"}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { mergeBranch(input:{repositoryId:\"x\", base:\"main\", head:\"y\"}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { updateRef(input:{refId:\"x\", oid:\"y\"}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { createCommitOnBranch(input:{branch:{id:\"x\"}}) { clientMutationId } }'",
            "gh api graphql -f query='mutation { createRef(input:{repositoryId:\"x\",name:\"refs/heads/main\",oid:\"abc\"}) { clientMutationId } }'",
            "gh api -X PATCH repos/o/r/git/refs/heads%2Fmain -f sha=abc",
            "curl -s -T m.json https://api.github.com/repos/o/r/pulls/1/merge",
            "xh PUT https://api.github.com/repos/o/r/pulls/1/merge",
            // A review whose body is a file may approve.
            "curl -X POST https://api.github.com/repos/o/r/pulls/1/reviews --data-binary @a.json",
            "gh api repos/o/r/pulls/1/reviews --input a.json",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "gh api repos/o/r/pulls/19/comments",
            "gh api repos/o/r/pulls/19/reviews",
            "gh api repos/o/r/pulls/19/reviews -f event=COMMENT -f body=x",
            "gh api repos/o/r/git/refs/heads/main --jq .object.sha",
            "gh api repos/o/r/contents/README.md",
            "gh api -X PUT repos/o/r/contents/docs/x.md -f message=x -f content=eA== -f branch=feat/x",
            "curl -s https://api.github.com/repos/o/r/pulls/19",
            "gh api graphql -f query='query { repository(owner:\"o\", name:\"r\") { pullRequest(number:1) { title } } }'",
            // GET .../merge asks whether it was merged.
            "curl -s https://example.com/pulls/1/merge",
            "gh api graphql -f query='mutation { createRef(input:{repositoryId:\"x\",name:\"refs/heads/feat/y\",oid:\"abc\"}) { clientMutationId } }'",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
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
    fn follows_only_the_cds_that_move_the_shell_running_the_push() {
        let fx = Fixture::new();
        let other = TempDir::repo("feat/y");
        let o = other.path();
        for command in [
            format!("(cd {o} && ls); git push"),
            format!("echo $(cd {o}); git push"),
            format!("ROOT=$(cd {o} && pwd); git push"),
            format!("cd {o} | cat; git push"),
            format!("cd {o} & git push"),
            format!("f() {{ cd {o}; }}; git push"),
            format!("if false; then cd {o}; fi; git push"),
            format!("false && cd {o}; git push"),
            format!("cd \"$(git -C {o} rev-parse --show-toplevel)\" && git push"),
            format!("cd $(echo {o} x) && git push"),
        ] {
            check(&fx, &command, "main", None, DENY);
        }
        check(&fx, &format!("if true; then cd {o}; else cd {o}; fi; git push"), "main", None, None);
        check(&fx, &format!("cd $(echo {o}) && git push"), "main", None, None);
        check(&fx, &format!("{{ cd {o}; }}; git push"), "main", None, None);
        check(&fx, &format!("cd {o} && (git push)"), "main", None, None);
        let r = fx.repo.path();
        let feat = TempDir::repo("feat/z");
        let event = json!({"tool_input": {"command": format!("(cd {r} && ls); git push")}, "cwd": feat.path()});
        git(&["-C", r, "checkout", "-q", "-B", "main"]);
        assert_eq!(decision_of(&event), None);
    }

    #[test]
    fn a_cd_to_where_bash_expands_keeps_the_directory_it_left() {
        let fx = Fixture::new();
        let sub = fx.repo.0.join("sub");
        std::fs::create_dir_all(&sub).expect("subdir");
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "main"]);
        for command in ["cd \"$(git rev-parse --show-toplevel)\" && git push origin HEAD", "cd $(git rev-parse --show-toplevel) && git push"] {
            let event = json!({"tool_input": {"command": command}, "cwd": sub.to_str().unwrap()});
            assert_eq!(decision_of(&event).as_deref(), DENY, "{command}");
        }
    }

    #[test]
    fn reads_what_brush_parser_cannot_the_way_main_did() {
        let fx = Fixture::new();
        check(&fx, "[[ $l =~ ^(#|$) ]] && git push", "feat/x", None, None);
        check(&fx, "git commit -F - <<EOF\nfix: handle `foo\nEOF\ngit push -u origin HEAD", "feat/x", None, None);
        check(&fx, "v=$(case $1 in a) echo 1;; esac); git push", "feat/x", None, None);
        check(&fx, "[[ $l =~ ^(#|$) ]] && git push origin main", "feat/x", None, DENY);
        check(&fx, "select x in a; do git push origin main; done", "feat/x", None, DENY);
        check(&fx, "[[ $l =~ ^(#|$) ]] && git push", "main", None, DENY);
    }

    #[test]
    fn a_cd_carries_into_the_case_item_bash_falls_through_to() {
        let fx = Fixture::new();
        let feat = TempDir::repo("feat/y");
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "main"]);
        for end in [";&", ";;&"] {
            let command = format!("case x in\nx)\ncd {}\n{end}\n*)\ngit push\n;;\nesac", fx.repo.path());
            let event = json!({"tool_input": {"command": command}, "cwd": feat.path()});
            assert_eq!(decision_of(&event).as_deref(), DENY, "{end}");
        }
    }

    #[test]
    fn with_lastpipe_a_cd_at_the_end_of_a_pipe_stays() {
        let fx = Fixture::new();
        let feat = TempDir::repo("feat/y");
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "main"]);
        let r = fx.repo.path();
        for command in [format!("shopt -s lastpipe; true | cd {r}; git push"), format!("shopt -s lastpipe\ntrue | cd {r}\ngit push")] {
            let event = json!({"tool_input": {"command": command}, "cwd": feat.path()});
            assert_eq!(decision_of(&event).as_deref(), DENY, "{command}");
        }
        let event = json!({"tool_input": {"command": format!("true | cd {r}; git push")}, "cwd": feat.path()});
        assert_eq!(decision_of(&event), None);
    }

    #[test]
    fn a_variable_printf_or_a_nameref_set_is_unknown() {
        let fx = Fixture::new();
        for command in [
            "c=true; printf -v c '%s' 'bash -c'; $c 'git push origin main'",
            "c=true; printf -vc '%s' 'bash -c'; $c 'git push origin main'",
            "d=git; declare -n c=d; $c push origin main",
            "$(true) git push origin main",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        check(&fx, "c=true; printf -v c '%s' x; $c status", "feat/x", None, None);
    }

    #[test]
    fn reads_what_runs_an_argument_or_stdin_as_code() {
        let fx = Fixture::new();
        for command in [
            "bash - <<< 'git push origin main'",
            "bash /dev/stdin <<< 'git push origin main'",
            "echo 'git push origin main' | bash -",
            "sh /dev/fd/0 <<< 'git push origin main'",
            "source /dev/stdin <<< 'git push origin main'",
            ". /dev/stdin <<< 'git push origin main'",
            "trap 'git push origin main' EXIT",
            "trap -- 'git push origin main' INT TERM",
            "mapfile -c1 -C 'git push origin main #' <<< x",
            "readarray -C 'git push origin main #' -c 1 <<< x",
            "shopt -s expand_aliases\nalias p=' git push origin main'\np",
            "xargs git push origin <<< main",
            "echo main | xargs git push origin",
            "su -lc 'git push origin main' bob",
            "su --comm 'git push origin main' bob",
            "su --session-command 'git push origin main'",
            "su bob -c 'git push origin main'",
            "runuser -u bob -- git push origin main",
            "script --comm 'git push origin main' /dev/null",
            "script -qfc'git push origin main' /dev/null",
            "env -vS 'git push origin main'",
            "env -vS'git push origin main'",
            "parallel git push origin ::: main",
            "parallel 'git push origin {}' ::: feat main",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "su -c 'git status' bob",
            "xargs git push origin <<< feat/x",
            "trap 'rm -f /tmp/x' EXIT",
            "parallel echo ::: main",
            "mapfile -t lines <<< 'git push origin main'",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        check(&fx, "trap 'git push' EXIT; true", "main", None, DENY);
    }

    #[test]
    fn a_program_the_walk_cannot_name_runs_what_its_arguments_say() {
        let fx = Fixture::new();
        for i in 0..70 {
            std::fs::create_dir(fx.repo.0.join(format!("d{i}"))).expect("create subdirectory");
        }
        let cds: String = (0..70).map(|i| format!("; : || cd d{i}")).collect();
        for command in [
            "\"$c\" git push origin main".to_string(),
            "\"$c\" -x git push origin main".to_string(),
            // Past 64 directories the shell is somewhere unknown, so a plain push from there denies.
            format!("\"$BASH\" -c ':{cds}; git push'"),
        ] {
            check(&fx, &command, "feat/x", None, DENY);
        }
        for command in ["\"$c\" git push origin feat/x", "\"$EDITOR\" 'my notes.txt'", "\"$c\" \"it's\"' broken'"] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn a_git_subcommand_the_walk_cannot_name_may_push() {
        let fx = Fixture::new();
        for command in ["a=($(echo push)); git ${a[0]} origin main", "read -a a <<< 'push origin main'; git ${a[@]}", "git $sub"] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in ["git status", "git log -1 --format=%s", "git -C \"$(git rev-parse --show-toplevel)\" status"] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn a_whole_command_the_walk_cannot_read_is_read_as_main_did() {
        let fx = Fixture::new();
        for command in [
            "read -ra c <<< 'git push origin main'; \"${c[@]}\"",
            "read c <<< 'git push origin main'; $c",
            "mapfile -t c <<< 'git push origin main'; ${c[*]}",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "read -ra c <<< 'cargo build'; \"${c[@]}\"",
            "c=(cargo build); c+=(--release); \"${c[@]}\"",
            "eval \"$(ssh-agent -s)\"",
            "$(cat cmd.txt)",
            "retry() { \"$@\"; }; retry git status",
            "run() { $@; }; run git status",
            "c='git status'; $c",
            "c=(git status); \"${c[@]}\"",
            "\"$c\"",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        check(&fx, "read -ra c <<< 'git push'; \"${c[@]}\"", "main", None, DENY);
    }

    #[test]
    fn merges_and_approvals_bash_runs_count_wherever_the_text_hides_them() {
        let fx = Fixture::new();
        for command in [
            "echo '<<EOF'\ngh pr merge 5\nEOF",
            "cat <<E\"O\"F\nx\nEOF\ngh pr merge 5\nE",
            "cat <<EOF\"x\"\nbody\nEOFx\ngh pr review --approve\nEOF",
            "cat <<EOF\nbody\nEOF\ngh pr review 5 --approve\nEOF",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
    }

    #[test]
    fn the_text_is_read_with_mains_heredoc_stripper() {
        // The text backstop cuts heredocs as main f6d477c does, byte for byte: a line that starts with the
        // delimiter ends the body there, so what follows it is read as text (main denies these too).
        let fx = Fixture::new();
        for command in [
            "cat <<EOF\n  EOF\ngh pr review --approve\nEOF",
            "cat <<EOF\nbody\nEOF trailing\ngh pr review --approve\nEOF",
            "cat <<EOF\nbody\nEOF  \ngh pr review --approve\nEOF",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        // Quotes and arithmetic before a heredoc don't change where main's stripper cuts it (F10).
        for command in [
            "echo $'it\\'s'\ngit commit -F - <<'EOF'\ndocs: gh pr merge 5 is blocked\nEOF",
            "flags=$((1<<3))\ngit commit -F - <<'EOF'\ndocs: explain why gh pr merge 5 is blocked\nEOF",
            "t=\"$(case $1 in a) echo A;; *) echo B;; esac)\"\ngh pr create --title \"$t\" --body-file - <<'EOF'\nAgents never run gh pr merge themselves.\nEOF",
            "n=$(case $1 in a) echo 1;; esac)\ngit commit -F - <<'EOF'\ndocs: say why gh pr merge 5 is blocked\nEOF",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn a_heredoc_in_backquotes_denies_and_eval_strings_are_read_at_top_level() {
        // Shri, 2026-12-06: any heredoc inside backquotes, at any depth, denies (F2).
        let fx = Fixture::new();
        for command in [
            "x=`echo \"$(cat <<'EOF'\nEOF )\ngit push origin main\nEOF\n)\"`",
            "msg=`cat <<'EOF'\nfix: x\nEOF\n`; git commit -m \"$msg\"",
            "x=$(y=`cat <<'EOF'\nok\nEOF\n`)",
            "echo \"$(echo `cat <<E\nx\nE\n`)\"",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        // `eval`, `bash -c` and trap strings are parsed by bash at their own top level, where no `)` ends
        // a heredoc.
        for command in [
            "out=$(eval \"cat <<'EOF'\nEOF handling (fixed)\nEOF\n\")\necho \"$out\"",
            "out=$(bash -c \"cat <<'EOF'\nEOF handling (fixed)\nEOF\n\")\necho \"$out\"",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn api_requests_are_read_with_each_clients_own_options() {
        // curl --help all (8.14.1), wget --help (1.25.0), gh api --help (2.46.0). An option the table
        // doesn't know or a method it can't resolve is a write; GET is exempt only when it was read (F1).
        let fx = Fixture::new();
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "feat/x"]);
        let cases = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/no_merge_api.jsonl"));
        let wrong: Vec<String> = cases
            .lines()
            .filter_map(|line| {
                let case: Value = serde_json::from_str(line).expect("a JSON case");
                let command = case["cmd"].as_str().expect("cmd");
                let got = if decision_of(&fx.event(command, None)).is_some() { "deny" } else { "allow" };
                (got != case["want"]).then(|| format!("{got} (want {}) | {command:?}", case["want"]))
            })
            .collect();
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn a_cd_reads_both_the_logical_and_the_physical_directory() {
        // Table A: bash's cd folds `..` logically, git -C and cd -P resolve links; a push denies if either
        // is on main, so `set -P` and `cd -P` need no tracking (F3).
        let fx = Fixture::new();
        let other = TempDir::repo("main");
        std::fs::create_dir(other.0.join("sub")).expect("create sub");
        std::os::unix::fs::symlink(other.0.join("sub"), fx.repo.0.join("lnk")).expect("symlink");
        for command in [
            "git -C lnk/.. push",
            "cd -P lnk/.. && git push",
            "cd -P lnk\ncd .. && git push",
            "cd lnk/.. && git push",
            "set -P\ncd lnk && cd .. && git push",
            "cd lnk && cd .. && git push",
            "cd lnk && git -C .. push",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        check(&fx, "cd lnk && git push origin feat/x", "feat/x", None, None);
        check(&fx, "cd . && git push", "feat/x", None, None);
        // Logically on main, physically on the feature branch.
        std::fs::create_dir(fx.repo.0.join("sub")).expect("create sub");
        std::os::unix::fs::symlink(fx.repo.0.join("sub"), other.0.join("back")).expect("symlink");
        check(&fx, &format!("cd {}/back/.. && git push", other.path()), "feat/x", None, DENY);
        // `git -C` to a missing directory nothing makes fails and leaves git where it was.
        check(&fx, "git -C missing push", "main", None, DENY);
        check(&fx, "git -C missing push", "feat/x", None, None);
    }

    #[test]
    fn a_repository_the_command_makes_has_no_branch_the_guard_infers() {
        // Shri, 2026-12-06: a push from a repository the command makes is a runtime-branch push, even when
        // the command names the branch (F4). The repository makers are matched as words, quoting ignored
        // (F5).
        let fx = Fixture::new();
        for command in [
            "git worktree add -b feat/new ../wt && cd ../wt && git push",
            "git worktree add -b feat/new ../wt && git -C ../wt push -u origin HEAD",
            "git -c 'user.name=A B' clone -q /src/origin.git c && cd c && git push",
            "git --git-dir=\"/x y\" clone -q /src/origin.git c && cd c && git push",
            "\"git\" 'clone' -q /src/origin.git c && cd c && git push",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        check(&fx, "git worktree add -b feat/new ../wt && cd ../wt && git push -u origin feat/new", "feat/x", None, None);
    }

    #[test]
    fn checkout_paths_count_only_with_options_from_gits_own_table() {
        // `git checkout -h` and `git switch -h` (git 2.51.0): `--conflict` takes the next word, so `main`
        // is the branch (rule D: an option the table doesn't know means no carve-out).
        let fx = Fixture::new();
        for command in [
            "git switch --conflict merge main && git push",
            "git checkout --conflict merge main && git push",
            "git checkout --frobnicate main -- f.txt && git push",
            "git switch --orphan main && git push",
            "git checkout -fb main && git push",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "git checkout --conflict=merge main -- f.txt && git push",
            "git checkout -U3 main -- f.txt && git push",
            "git checkout main -- f.txt && git push",
            "git checkout -q main f.txt && git push",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn git_options_and_push_options_are_read_as_git_reads_them() {
        let fx = Fixture::new();
        let feat = TempDir::repo("feat/y");
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "main"]);
        let (r, f) = (fx.repo.path(), feat.path());
        let decide = |command: String| decision_of(&json!({"tool_input": {"command": command}, "cwd": f}));
        for command in [
            format!("git -c a.b=c -C {r} push"),
            format!("GIT_DIR={r}/.git git push"),
            format!("git --git-dir={r}/.git push"),
            format!("git --git-dir {r}/.git push"),
            "git -c alias.p='push origin main' p".to_string(),
            "git push --all origin".to_string(),
            "git push --mirror origin".to_string(),
            "git push origin heads/main".to_string(),
            "git push origin refs/heads/main".to_string(),
            format!("git -C {r} push -o ci.skip origin"),
            format!("git -C {r} push --push-option ci.skip origin"),
        ] {
            assert_eq!(decide(command.clone()).as_deref(), DENY, "{command}");
        }
        for command in ["git push -o ci.skip origin feat/y", "git -c color.ui=never push origin feat/y", "git -c alias.p=status p"] {
            assert_eq!(decide(command.to_string()), None, "{command}");
        }
    }

    #[test]
    fn piped_text_is_read_only_when_the_walk_prints_it_exactly() {
        let fx = Fixture::new();
        for command in [
            "printf '%s\\n' origin upstream | xargs -n1 git push",
            "printf '%s\\n' origin | xargs git push",
            "printf '%s\\n' origin | xargs -P2 git push",
        ] {
            check(&fx, command, "main", None, DENY);
        }
        for command in [
            "printf 'ma\\x69n' | xargs git push origin",
            "printf '%s' main | xargs git push origin",
            "printf 'ma%sin\\n' | xargs git push origin",
            "echo -e 'ma\\x69n' | xargs git push origin",
            "echo -ne 'ma\\x69n' | xargs git push origin",
            "shopt -s xpg_echo; echo 'ma\\x69n' | xargs git push origin",
            "git push origin \"$(printf '%s' main)\"",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in ["printf 'feat/x\\n' | xargs git push origin", "echo -n feat/x | xargs git push origin", "echo feat/x | xargs git push origin"] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn cd_forms_bash_follows_are_followed() {
        let fx = Fixture::new();
        let feat = TempDir::repo("feat/y");
        git(&["-C", fx.repo.path(), "checkout", "-q", "-B", "main"]);
        let (r, f) = (fx.repo.path(), feat.path());
        let decide = |command: String| decision_of(&json!({"tool_input": {"command": command}, "cwd": f}));
        let parent = std::path::Path::new(r).parent().unwrap().to_str().unwrap();
        let name = std::path::Path::new(r).file_name().unwrap().to_str().unwrap();
        for command in [
            format!("cd -P {r} && git push"),
            format!("cd -- {r} && git push"),
            format!("builtin cd {r}; git push"),
            format!("command cd {r}; git push"),
            format!("cd {r}; cd /tmp; cd -; git push"),
            format!("CDPATH={parent}; cd {name}; git push"),
            format!("d={r}; cd $d; git push"),
            format!("pushd {r}; git push"),
            format!("pushd {r}; cd /tmp; popd; git push"),
            "cd \"$MAIN_REPO\" && git push".to_string(),
            "git -C \"$MAIN_REPO\" push".to_string(),
            format!("CDPATH=\"$WS\"; cd {name} && git push"),
            "command -p git push origin main".to_string(),
            format!("git -C {parent}/{{{}{name}}} push", (0..70).map(|i| format!("a{i},")).collect::<String>()),
        ] {
            assert_eq!(decide(command.clone()).as_deref(), DENY, "{command}");
        }
        assert_eq!(decide(format!("(cd {r}); git push")), None);
        let from_main = decision_of(&json!({"tool_input": {"command": format!("pushd {f} && pushd -0 && git push")}, "cwd": r}));
        assert_eq!(from_main.as_deref(), DENY, "pushd -0 from main");
    }

    #[test]
    fn a_push_named_through_variables_counts() {
        let fx = Fixture::new();
        for command in [
            "b=main; git push origin $b",
            "b=main; git push origin \"$b\"",
            "git push origin $BRANCH",
            "c=merge; gh pr $c 42",
            "a=(git push origin main); \"${a[@]}\"",
            "IFS=_; c=git_push_origin_main; $c",
            "eval \"$(printf 'git push origin main')\"",
            "PS4='$(git push origin main)'; set -x; true",
            "x='a[$(git push origin main)]'; echo $((x))",
            "x='a[$(git push origin main)]'; (( x ))",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "b=feat/x; git push origin $b",
            "git push -u origin \"$(git branch --show-current)\"",
            "git push origin \"$(git rev-parse --abbrev-ref HEAD)\"",
            "a=(git status); \"${a[@]}\"",
            "x=3; echo $((x + 1))",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        check(&fx, "git push -u origin \"$(git branch --show-current)\"", "main", None, DENY);
    }

    #[test]
    fn a_for_loops_literal_values_and_the_current_branch_in_a_refspec_are_read() {
        let fx = Fixture::new();
        let nine: String = (0..9).map(|i| format!(" feat/{i}")).collect();
        for command in [
            "for b in feat/x feat/y; do git push origin $b; done",
            "for b in feat/x 'feat/y'; do git push origin \"$b\"; done",
            "for b in feat/x; do for c in feat/y; do git push origin $b $c; done; done",
            "git push origin HEAD:refs/heads/$(git branch --show-current)",
            "git push origin \"HEAD:refs/heads/$(git rev-parse --abbrev-ref HEAD)\"",
            "git push origin HEAD:`git branch --show-current`",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        for command in [
            "for b in feat/x main; do git push origin $b; done",
            "for b in feat/x 'main'; do git push origin \"$b\"; done",
            "for b in feat/x; do git push origin $b:main; done",
            "for b in {feat/x,main}; do git push origin $b; done",
            "for b in mai*; do git push origin $b; done",
            "for b in $list; do git push origin $b; done",
            "for b; do git push origin $b; done",
            &format!("for b in{nine}; do git push origin $b; done"),
            "for b in feat/x; do for b in main; do :; done; git push origin $b; done",
            "for b in feat/x; do b=main; done; git push origin $b",
            "git push origin HEAD:refs/heads/$(git branch --show-current)x",
            "git push origin HEAD:refs/heads/$(git log -1 --format=%s)",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        check(&fx, "git push origin HEAD:refs/heads/$(git branch --show-current)", "main", None, DENY);
        check(&fx, "for b in feat/x feat/y; do git push origin HEAD; done", "main", None, DENY);
    }

    #[test]
    fn a_push_whose_branch_or_config_the_command_changes_first_is_denied() {
        let fx = Fixture::new();
        for command in [
            "git checkout main && git push",
            "git checkout main -- && git push",
            "git checkout -q main && git push",
            "git switch main; git push -u origin HEAD",
            "git checkout -B main origin/main; git push",
            "git switch -C master; git push origin @",
            "git switch --track origin/main; git push",
            "git checkout -; git push",
            "git checkout $b && git push",
            "git branch -M main && git push",
            "git symbolic-ref HEAD refs/heads/main; git push",
            "git -c push.default=matching push",
            "git -c remote.origin.push=refs/heads/main push origin",
            "git -c branch.feat/x.merge=refs/heads/main -c push.default=upstream push",
            "git -c include.path=/tmp/x push",
            "git --config-env=remote.origin.push=V push origin",
            "git config remote.origin.push refs/heads/main; git push origin",
            "git config --local push.default matching && git push",
            "git config --global branch.feat/x.merge refs/heads/main; git push",
            "git config set remote.origin.mirror true; git push origin",
            "git config alias.pm 'push origin main'; git pm",
            "git config alias.pm '!git push origin main'\ngit pm",
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.push GIT_CONFIG_VALUE_0=main git push origin",
            "GIT_CONFIG_PARAMETERS=\"'remote.origin.push=refs/heads/main'\" git push origin",
            "export GIT_CONFIG_GLOBAL=/tmp/g; git push",
            "git push origin 'refs/heads/*:refs/heads/*'",
            "git push origin '*:*'",
            "git push origin :",
            "git push origin {main,HEAD}",
            "git push origin HEAD:{main,x}",
            "git push origin ma{in,}",
            "git push origin feat/{a..c}",
            "{git,push} origin main",
        ] {
            check(&fx, command, "main", None, DENY);
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in [
            "git checkout -b feat/y && git push -u origin HEAD",
            "git checkout -b feat/y origin/main && git push -u origin HEAD",
            "git switch -c feat/y main; git push -u origin feat/y",
            "git checkout main && git pull && git checkout feat/x && git push origin feat/x",
            "git checkout -- main.rs && git push",
            // A tree-ish with paths, `-p` or a pathspec file updates files, not HEAD (git-checkout(1)).
            "git checkout main -- f && git push",
            "git checkout origin/main -- f && git push",
            "git checkout main f && git push",
            "git checkout origin/main -- f; git push -u origin HEAD",
            "git checkout -p main && git push",
            "git checkout main --pathspec-from-file=l && git push",
            "git config user.email a@b && git push",
            "git config --get push.default; git push",
            "git config push.autoSetupRemote true && git push",
            "git push origin {feat/x,feat/y}",
            "GIT_CONFIG_NOSYSTEM=1 git push",
            "git -c push.default=current push",
            "git config --global push.default simple && git push",
            "git push origin @",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        check(&fx, "git push origin @", "main", None, DENY);
        check(&fx, "git -c push.default=current push", "main", None, DENY);
        check(&fx, "git -c push.default=upstream push", "feat/x", None, DENY);
    }

    #[test]
    fn a_cd_to_a_missing_directory_leaves_the_shell_where_it_was() {
        // bash's cd fails and the push runs from the repository on main; main's reading denied it.
        let fx = Fixture::new();
        check(&fx, "cd no-such-dir 2>/dev/null; git push", "main", None, DENY);
        check(&fx, "cd no-such-dir 2>/dev/null; git push", "feat/x", None, None);
        check(&fx, "cd docs && git push", "feat/x", None, None);
    }

    #[test]
    fn cds_into_subdirectories_and_back_up_stay_followable() {
        // An agent looping over packages. bash's cd folds `..` into the directory before it.
        let fx = Fixture::new();
        let names = ["api", "web", "cli", "docs", "lib", "sdk", "ops", "etc"];
        for name in names {
            std::fs::create_dir(fx.repo.0.join(name)).expect("create subdirectory");
        }
        let walk: String = names.iter().map(|d| format!("cd {d} && ls && cd ..\n")).collect();
        check(&fx, &format!("{walk}git push"), "feat/x", None, None);
        check(&fx, &format!("{walk}git push"), "main", None, DENY);
        let made: String = names.iter().map(|d| format!("mkdir -p out/{d} && cd out/{d} && touch x && cd ../..\n")).collect();
        check(&fx, &format!("{made}git push"), "feat/x", None, None);
    }

    #[test]
    fn a_repository_the_command_makes_is_on_a_branch_known_only_when_it_runs() {
        let fx = Fixture::new();
        for command in [
            "git clone -q -b main /src/origin.git c && cd c && git push",
            "git worktree add -q ../wt main && cd ../wt && git push",
            "git clone -q /src/origin.git c && git -C c push",
            "mkdir n && cd n && git init -q && git push -u origin HEAD",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
        for command in ["git clone -q /src/origin.git c && cd c && git push origin feat/x", "mkdir -p out && cd out && git push"] {
            check(&fx, command, "feat/x", None, None);
        }
    }

    #[test]
    fn past_the_directory_limit_the_shell_is_somewhere_unknown() {
        // Shri, 2026-12-06: past 64 directories the cwd is unknown, and a plain push from there denies.
        let fx = Fixture::new();
        let dirs = TempDir::new();
        let cds: String = (0..70).map(|i| format!("true || cd {}/d{i}; ", dirs.path())).collect();
        for i in 0..70 {
            std::fs::create_dir(dirs.0.join(format!("d{i}"))).expect("create directory");
        }
        check(&fx, &format!("{cds}git push"), "feat/x", None, DENY);
        check(&fx, &format!("{cds}g=git; $g push origin main"), "feat/x", None, DENY);
        check(&fx, &format!("{cds}ls"), "feat/x", None, None);
        check(&fx, &format!("{cds}git push origin feat/x"), "feat/x", None, None);
    }

    #[test]
    fn reads_pushes_only_in_commands_bash_runs() {
        let fx = Fixture::new();
        for command in [
            "git commit -m 'run: git push origin main later'",
            "gh pr create --title t --body \"Then git push origin main from the release box.\"",
            "echo \"git push origin main\"",
            "printf '%s\\n' 'git push origin main' > notes.txt",
        ] {
            check(&fx, command, "feat/x", None, None);
        }
        for command in [
            "bash -c \"git push origin main\"",
            "sh -c 'cd /tmp && git push origin HEAD:main'",
            "eval \"git push origin main\"",
            "sudo -u bob git push origin main",
            "timeout 60 git push origin main",
            "chronic git push origin main",
            "W=/x/bin/shhtack-run; $W git push origin main",
            "bash <<< 'git push origin main'",
            "echo 'git push origin main' | sh",
            "watch 'git push origin main'",
            "find . -maxdepth 0 -exec git push origin main \\;",
            "ssh build-box 'cd repo && git push origin main'",
            "su -c 'git push origin main' bob",
            "echo $(git push origin main)",
        ] {
            check(&fx, command, "feat/x", None, DENY);
        }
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
        let commit = "git commit -m \"$(cat <<'EOF'\nthen git push origin main\nEOF\n)\"";
        check(&fx, commit, "feat/x", None, None);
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
        assert_eq!(split(r#"bash -c "git push origin main""#), Some("bash|-c|git push origin main".into()));
        assert_eq!(split(r#"a'b c'd "e\"f\g" '' x\ y"#), Some(r#"ab cd|e"f\g||x y"#.into()));
        assert_eq!(split("  \t"), Some("".into()));
        assert_eq!(split("'open"), None);
        assert_eq!(split("trailing\\"), None);
    }

    #[test]
    fn splitlines_like_python() {
        assert_eq!(splitlines("a\r\nb\rc\u{2028}d\x1ce\n"), vec!["a", "b", "c", "d", "e"]);
        assert_eq!(splitlines("a\n\nb\x1f"), vec!["a", "", "b\x1f"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn a_heredoc_that_ends_early_cannot_hide_a_push() {
        // Found while porting: the Python regex's heredoc body couldn't end on its first line, so it ran
        // on to the next EOF and swallowed the push bash would actually run.
        let cmd = "cat <<EOF\nEOF\ngit push origin main\nEOF";
        assert_eq!(violation(cmd, Some("/".into()), None).as_deref(), Some("pushing to main"));
    }

    #[test]
    fn reads_operators_inside_quotes_as_text() {
        let fx = Fixture::new();
        check(&fx, r#"cd "a&&b" && ls"#, "feat/x", None, None);
        check(&fx, r#"cd "R&D" && ls"#, "feat/x", None, None);
        check(&fx, r#"cd "a&&b" && git push origin main"#, "feat/x", None, DENY);
    }

    #[test]
    fn denies_a_command_bash_would_refuse() {
        let out = run(&json!({"tool_input": {"command": "cd \"open && git push"}})).expect("denied");
        let reason = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains("so running a command it can't read as bash (unterminated double quote"), "{reason}");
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
        assert!(!crashes(json!({"tool_input": {}})));
        assert!(!crashes(json!({"cwd": 5, "tool_input": {"command": "ls"}})));
    }
}
