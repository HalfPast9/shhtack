//! Shell reading for the guards: the simple commands bash would run for a command line (read with
//! brush-parser, a bash-compatible parser) and the directory and variables each runs with, heredoc bodies
//! dropped from the text, and Python's shlex.split.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::iter::Peekable;
use std::str::Chars;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use brush_parser::ast;
use regex::Regex;

use crate::runners::{self, Runs};
use brush_parser::word::{Parameter, ParameterExpr, WordPiece, WordPieceWithSource};
use brush_parser::{ParseError, ParserOptions, TokenizerError};

/// One word of a simple command after quote removal, with its expansions unexpanded.
#[derive(Clone, Debug, Default)]
pub struct Word {
    pub text: String,
    /// `$W`, `${W}`, `"$W"`
    pub lone_var: Option<String>,
    pub has_quotes: bool,
    /// What reading the file it names gives, when that's known: `<(echo make)` names a file holding
    /// `make`.
    pub file_text: Option<String>,
    /// `$(cmd)`, `"$(cmd)"`: the command it substitutes, trimmed.
    pub substitution: Option<String>,
    /// The command of each `$(…)` left in the text, in order, trimmed.
    pub substitutions: Vec<String>,
    /// The text with the variables and `$(echo ...)` the walk knows put in, when that differs.
    pub expanded: Option<String>,
}

impl Word {
    fn push(&mut self, text: &str, expanded: &str) {
        self.text.push_str(text);
        self.expanded.get_or_insert_default().push_str(expanded);
    }

    pub fn expanded(&self) -> &str {
        self.expanded.as_deref().unwrap_or(&self.text)
    }

    /// The word as git reads it: `$(git rev-parse --show-toplevel)` is the top of the repository it's
    /// run in, on the same branch, so it reads as `.`, and the current branch's name, as a whole
    /// branch name (`$(git branch --show-current)`, `HEAD:refs/heads/$(...)`), as `HEAD`.
    pub fn resolved(self) -> String {
        let words = |c: &str| c.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        if self.substitution.as_deref().map(words).is_some_and(|c| c == ["git", "rev-parse", "--show-toplevel"]) {
            return ".".to_string();
        }
        let current_branch = self.substitutions.last().map(|c| words(c)).is_some_and(|c| {
            c == ["git", "branch", "--show-current"] || c == ["git", "rev-parse", "--abbrev-ref", "HEAD"] || c == ["git", "symbolic-ref", "--short", "HEAD"]
        });
        let text = self.expanded.unwrap_or(self.text);
        match text.strip_suffix(SUBSTITUTION_OUTPUT) {
            Some(before) if current_branch && !runners::unresolved(before) && {
                let rest = before.strip_suffix("refs/heads/").or_else(|| before.strip_suffix("heads/")).unwrap_or(before);
                rest.is_empty() || rest.ends_with([':', '+'])
            } => format!("{before}HEAD"),
            _ => text,
        }
    }
}

/// A directory the walk can't know (`cd -` with no earlier cd, `cd "$dir"` from outside, `popd`). No
/// real path holds a NUL.
pub const UNKNOWN_DIR: &str = "\0an unknown directory";

/// A command substitution's text in a word: its output is unknown, and its source isn't the word.
const SUBSTITUTION_OUTPUT: &str = "$(…)";

/// Every directory a command may be in. `None` stands for a working directory the event didn't give as
/// text.
pub type Cwds = BTreeSet<Option<String>>;
type Vars = BTreeMap<String, String>;

/// What the guards follow through a command line: where it runs and the variables it set. Where bash
/// may take more than one path (a branch, `a || cd x`), it holds what every path could leave. Copies
/// share both parts until one changes.
#[derive(Clone, Debug, Default)]
struct State {
    cwds: Arc<Cwds>,
    /// Variables every path assigned the same text, unexpanded (`$HOME/bin/shhtack-run`). A variable
    /// bash may not have set this way is missing.
    vars: Arc<Vars>,
}

/// A program bash may run, with the runners in front of it (`sudo`, `timeout 60`, `bash -c`) peeled off.
#[derive(Debug)]
pub struct Program {
    pub words: Vec<Word>,
    /// The file names of the runners it runs under, outermost first.
    pub runners: Vec<String>,
    pub cwds: Arc<Cwds>,
    /// `GIT_DIR` and `GIT_WORK_TREE` as set for it (unexpanded), last one winning.
    pub git_env: Vec<(String, String)>,
}

/// Variables a program keeps with it: they move git to another repository.
const GIT_ENV: [&str; 2] = ["GIT_DIR", "GIT_WORK_TREE"];

/// How long reading may take: brush-parser backtracks exponentially on some malformed input (30 unclosed
/// `(` take about half a minute), and a guard that doesn't answer lets the command through.
const READ_TIME: Duration = Duration::from_secs(2);
/// Stack for each bracket, compound keyword or `[[ ]]` operator. brush-parser recurses once per nesting
/// level (and per `!`, `&&` and `||` in `[[ ]]`), so input nested past the default 8 MiB stack would
/// overflow it. A release build needs under 6 KiB a level (measured at 20,000 levels of each compound
/// command); test builds need more.
const STACK_PER_OPENER: usize = 16 << 10;
const MAX_STACK: usize = 1 << 30;
const MAX_CWDS: usize = 64;
const MAX_FOR_VALUES: usize = 8;
/// What the walk may keep or copy beyond the input's own size: programs, directories, variables and the
/// scripts it reads again (`eval`, `bash -c`). Past it the command is denied rather than read with
/// memory that grows faster than the input.
const SPARE_BYTES: usize = 16 << 20;
const BYTES_PER_INPUT_BYTE: usize = 64;
const MAX_NESTED_SCRIPTS: usize = 32;
/// brush-parser 0.5's error for `$(`, `${` or `$((` nested past 32: bash reads deeper nesting, but main's
/// text reading would miss what runs inside, so it's a deny rather than a fallback.
const BRUSH_NESTING_LIMIT: &str = "expansions nested too deeply";

/// Why a command couldn't be read.
pub struct Unread {
    pub why: String,
    /// Whether bash may read it after all: brush-parser rejected it or ran out of time or room. False
    /// when it was read but goes past one of the walk's own limits (scripts nested too deep, too much
    /// to keep).
    pub parser_failed: bool,
}

/// Every program bash would run for `script`, in order, starting in `cwd`.
pub fn programs(script: &str, cwd: Option<String>) -> Result<Vec<Program>, Unread> {
    let unread = |why: &str| Unread { why: why.into(), parser_failed: true };
    if script.contains('\0') {
        return Err(unread("it has a NUL byte, which no shell can be handed"));
    }
    let openers = script.bytes().filter(|b| b"({[`!".contains(b)).count()
        + script.matches("&&").count()
        + script.matches("||").count()
        + script
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| matches!(*w, "if" | "while" | "until" | "for" | "case" | "select" | "coproc" | "function"))
            .count();
    let stack = (8 << 20) + openers.saturating_mul(STACK_PER_OPENER);
    if stack > MAX_STACK {
        return Err(unread("it's too large to check"));
    }
    let (send, receive) = mpsc::channel();
    let script = script.to_string();
    let budget = SPARE_BYTES.saturating_add(script.len().saturating_mul(BYTES_PER_INPUT_BYTE));
    let deadline = Instant::now() + READ_TIME;
    let parsing = Arc::new(AtomicBool::new(false));
    let parsing_now = Arc::clone(&parsing);
    thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let makes_repositories = makes_repositories(&script);
            let mut walk = Walk { bytes_left: budget, deadline, parsing_top_level: parsing, makes_repositories, ..Walk::default() };
            let start = State { cwds: Arc::new(BTreeSet::from([cwd])), vars: Arc::default() };
            let read = walk.script(&script, start, true);
            let parser_failed = !walk.past_limit && !matches!(&read, Err(why) if why.contains(BRUSH_NESTING_LIMIT));
            let _ = send.send(read.map(|_| walk.out).map_err(|why| Unread { why, parser_failed }));
        })
        .map_err(|e| unread(&format!("it couldn't start reading it ({e})")))?;
    // A walk past its deadline stops within its next step; brush-parser can't be stopped mid-parse.
    receive.recv_timeout(READ_TIME + PARSE_GRACE).unwrap_or_else(|_| {
        Err(Unread { why: "it took too long to read".into(), parser_failed: parsing_now.load(Ordering::SeqCst) })
    })
}

/// How long past READ_TIME a parse already under way may finish before the command counts as unread.
const PARSE_GRACE: Duration = Duration::from_millis(500);

/// Whether bash itself reads `script` as commands: `bash -n` parses it without running anything.
pub fn bash_accepts(script: &str) -> bool {
    if script.contains('\0') {
        return false;
    }
    let bash = Command::new("bash")
        .args(["--norc", "--noprofile", "-O", "extglob", "-n"])
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut bash) = bash else {
        return false;
    };
    let mut stdin = bash.stdin.take().expect("piped stdin");
    let script = script.as_bytes().to_vec();
    thread::spawn(move || stdin.write_all(&script));
    let deadline = Instant::now() + READ_TIME;
    loop {
        match bash.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = bash.kill();
                let _ = bash.wait();
                return false;
            }
        }
    }
}

fn options() -> ParserOptions {
    ParserOptions::default()
}

/// brush-parser's syntax tree takes about 300 bytes per byte of short commands (`echo a` lines), so a
/// long script is read a piece at a time, the way bash reads it: one tree at a time stays in memory.
const PIECE: usize = 64 << 10;

/// The commands at the start of `script` and the bytes they span: the first piece of at least PIECE
/// bytes, then twice that and so on, that ends a line and parses whole on its own (so nothing in it, a
/// quote, a heredoc, a compound command or a `\` line join, carries on past it), else all of it.
fn parse_piece(script: &str) -> Result<(ast::Program, usize), String> {
    let mut size = PIECE;
    while size < script.len() {
        let line_end = script.as_bytes()[size..].iter().position(|&b| b == b'\n').map(|n| size + n + 1);
        if let Some(end) = line_end.filter(|&end| !script[..end - 1].ends_with('\\')) {
            if let Ok(program) = brush_parser::Parser::new(&script.as_bytes()[..end], &options()).parse_program() {
                return Ok((program, end));
            }
        }
        size = size.saturating_mul(2);
    }
    let program = match brush_parser::Parser::new(script.as_bytes(), &options()).parse_program() {
        // bash reads an unterminated heredoc to the end of the input (with a warning): end it there.
        Err(ParseError::Tokenizing { inner: TokenizerError::UnterminatedHereDocuments(tags, _), .. }) => {
            let ends: Vec<String> = tags.split(", ").map(|t| t.replace(['`', '\'', '"', '\\'], "")).collect();
            brush_parser::Parser::new(format!("{script}\n{}\n", ends.join("\n")).as_bytes(), &options()).parse_program()
        }
        parsed => parsed,
    };
    program.map(|program| (program, script.len())).map_err(|e| e.to_string())
}

struct Walk {
    out: Vec<Program>,
    enclosing_runners: Vec<String>,
    piped_stdin: Option<String>,
    last_printed: Option<String>,
    /// What the last simple command printed, when the walk knows it exactly: `echo WORDS`, `printf TEXT`.
    echoed: Option<String>,
    nested: usize,
    /// It stopped at one of its own limits, not brush-parser's.
    past_limit: bool,
    /// `shopt -s lastpipe` may have run: the last command of a pipe may run in this shell.
    lastpipe: bool,
    /// Aliases defined so far (whether or not `expand_aliases` is on: reading one that bash wouldn't
    /// expand only adds programs).
    aliases: BTreeMap<String, String>,
    /// Trap actions set so far: each may run in whatever directory the shell is in later.
    traps: Vec<String>,
    /// `NAME=value` in front of the simple command being read: set for it alone.
    command_env: Vec<(String, String)>,
    bytes_left: usize,
    deadline: Instant,
    parsing_top_level: Arc<AtomicBool>,
    arithmetic_seen: Option<Vec<String>>,
    /// Reading a `$(...)`, `<(...)` or `>(...)` with no backquotes nearer.
    in_substitution: bool,
    vars_follow_attributes: bool,
    /// The command may make a repository (`git clone`, `git worktree add`, `git init`): a directory
    /// missing now may be one when a cd runs.
    makes_repositories: bool,
}

impl Default for Walk {
    fn default() -> Self {
        Walk {
            out: Vec::new(),
            enclosing_runners: Vec::new(),
            piped_stdin: None,
            last_printed: None,
            echoed: None,
            nested: 0,
            past_limit: false,
            lastpipe: false,
            aliases: BTreeMap::new(),
            traps: Vec::new(),
            command_env: Vec::new(),
            bytes_left: usize::MAX,
            deadline: Instant::now() + READ_TIME,
            parsing_top_level: Arc::default(),
            arithmetic_seen: None,
            in_substitution: false,
            vars_follow_attributes: false,
            makes_repositories: false,
        }
    }
}

fn vars_bytes(vars: &Vars) -> usize {
    vars.iter().map(|(name, text)| name.len() + text.len() + 2 * std::mem::size_of::<String>()).sum()
}

fn cwds_bytes(cwds: &Cwds) -> usize {
    cwds.iter().map(|cwd| cwd.as_ref().map_or(0, String::len) + std::mem::size_of::<Option<String>>()).sum()
}

impl Walk {
    fn past(&mut self, why: String) -> String {
        self.past_limit = true;
        why
    }

    fn on_time(&mut self) -> Result<(), String> {
        if Instant::now() > self.deadline {
            return Err(self.past("it took too long to read".into()));
        }
        Ok(())
    }

    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        match self.bytes_left.checked_sub(bytes) {
            Some(left) => {
                self.bytes_left = left;
                Ok(())
            }
            None => Err(self.past("it's too large to check".into())),
        }
    }

    /// `state`'s variables to change, copied first when another state shares them.
    fn vars_mut<'a>(&mut self, state: &'a mut State) -> Result<&'a mut Vars, String> {
        if Arc::strong_count(&state.vars) > 1 {
            self.charge(vars_bytes(&state.vars))?;
        }
        Ok(Arc::make_mut(&mut state.vars))
    }

    fn set_cwds(&mut self, state: &mut State, cwds: Cwds) -> Result<(), String> {
        self.charge(cwds_bytes(&cwds))?;
        state.cwds = Arc::new(cwds);
        Ok(())
    }

    /// What either of two paths bash may take leaves: every directory, and the variables both set alike.
    fn either(&mut self, mut a: State, b: &State) -> Result<State, String> {
        if !Arc::ptr_eq(&a.cwds, &b.cwds) && !b.cwds.is_subset(&a.cwds) {
            let both = a.cwds.union(&b.cwds).cloned().collect();
            self.set_cwds(&mut a, both)?;
        }
        if !Arc::ptr_eq(&a.vars, &b.vars) && a.vars.iter().any(|(name, text)| b.vars.get(name) != Some(text)) {
            self.vars_mut(&mut a)?.retain(|name, text| b.vars.get(name) == Some(text));
        }
        Ok(a)
    }

    fn either_of(&mut self, a: Option<State>, b: State) -> Result<State, String> {
        match a {
            Some(a) => self.either(a, &b),
            None => Ok(b),
        }
    }

    fn script(&mut self, script: &str, mut state: State, top: bool) -> Result<State, String> {
        if !top {
            self.charge(script.len())?;
        }
        let arithmetic_seen = self.arithmetic_seen.take();
        let mut rest = script;
        loop {
            self.parsing_top_level.store(top, Ordering::SeqCst);
            let parsed = parse_piece(rest);
            self.parsing_top_level.store(false, Ordering::SeqCst);
            let (program, used) = parsed?;
            state = program.complete_commands.iter().try_fold(state, |state, list| self.list(list, state))?;
            rest = &rest[used..];
            if rest.is_empty() {
                self.arithmetic_seen = arithmetic_seen;
                return Ok(state);
            }
        }
    }

    fn subshell(&mut self, script: &str, state: &State) -> Result<(), String> {
        self.script(script, state.clone(), false).map(drop)
    }

    fn list(&mut self, list: &ast::CompoundList, mut state: State) -> Result<State, String> {
        for ast::CompoundListItem(and_or, separator) in &list.0 {
            match separator {
                ast::SeparatorOperator::Async => drop(self.and_or(and_or, state.clone())?),
                ast::SeparatorOperator::Sequence => state = self.and_or(and_or, state)?,
            }
        }
        Ok(state)
    }

    fn and_or(&mut self, and_or: &ast::AndOrList, state: State) -> Result<State, String> {
        let first = self.pipeline(&and_or.first, state)?;
        let (mut succeeded, mut failed) = (first.clone(), first);
        for next in &and_or.additional {
            match next {
                ast::AndOr::And(p) => {
                    let ran = self.pipeline(p, succeeded)?;
                    failed = self.either(failed, &ran)?;
                    succeeded = ran;
                }
                ast::AndOr::Or(p) => {
                    let ran = self.pipeline(p, failed)?;
                    succeeded = self.either(succeeded, &ran)?;
                    failed = ran;
                }
            }
        }
        let state = self.either(succeeded, &failed)?;
        if state.cwds.len() > MAX_CWDS {
            return Err(self.past("it changes directory too many ways to follow".into()));
        }
        Ok(state)
    }

    /// Each command of `a | b` runs in a subshell, except the last with `lastpipe` on.
    fn pipeline(&mut self, p: &ast::Pipeline, state: State) -> Result<State, String> {
        match p.seq.as_slice() {
            [c] => self.command(c, state),
            seq => {
                let mut last = None;
                for c in seq {
                    last = Some(self.command(c, state.clone())?);
                    self.piped_stdin = self.last_printed.take();
                }
                self.piped_stdin = None;
                match last.filter(|_| self.lastpipe) {
                    Some(last) => self.either(state, &last),
                    None => Ok(state),
                }
            }
        }
    }

    fn printed_by(&mut self, list: &ast::CompoundList, state: &State) -> Result<Option<String>, String> {
        self.last_printed = None;
        let outer = std::mem::replace(&mut self.in_substitution, true);
        let walked = self.list(list, state.clone());
        self.in_substitution = outer;
        walked?;
        let simple = matches!(list.0.as_slice(), [ast::CompoundListItem(and_or, _)]
            if and_or.additional.is_empty() && matches!(and_or.first.seq.as_slice(), [ast::Command::Simple(_)]));
        Ok(self.last_printed.take().filter(|_| simple))
    }

    fn command(&mut self, c: &ast::Command, state: State) -> Result<State, String> {
        self.on_time()?;
        self.last_printed = None;
        let piped = self.piped_stdin.take();
        let after = match c {
            ast::Command::Simple(s) => return self.simple(s, state, piped),
            ast::Command::Compound(cc, redirects) => {
                for io in redirects.iter().flat_map(|r| &r.0) {
                    self.redirect(io, &state)?;
                }
                self.compound(cc, state)
            }
            ast::Command::Function(f) => {
                for io in f.body.1.iter().flat_map(|r| &r.0) {
                    self.redirect(io, &state)?;
                }
                self.compound(&f.body.0, state.clone())?;
                Ok(state)
            }
        };
        self.last_printed = None;
        after
    }

    fn compound(&mut self, cc: &ast::CompoundCommand, state: State) -> Result<State, String> {
        use ast::CompoundCommand as C;
        match cc {
            C::Arithmetic(a) => {
                self.arithmetic(&a.expr, &state)?;
                Ok(state)
            }
            C::ArithmeticForClause(f) => {
                for e in [&f.initializer, &f.condition, &f.updater].into_iter().flatten() {
                    self.arithmetic(e, &state)?;
                }
                self.repeat(&f.body.list, state)
            }
            C::BraceGroup(b) => self.list(&b.list, state),
            C::Subshell(s) => {
                self.list(&s.list, state.clone())?;
                Ok(state)
            }
            C::ForClause(f) => {
                let mut values = Some(Vec::new());
                for w in f.values.iter().flatten() {
                    let word = self.word(w, &state)?;
                    let literal = w.value.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:+@%=,^ '\"".contains(c));
                    values = values.filter(|v: &Vec<String>| literal && v.len() < MAX_FOR_VALUES).map(|mut v| {
                        v.push(word.text);
                        v
                    });
                }
                let mut state = state;
                if state.vars.contains_key(&f.variable_name) {
                    self.vars_mut(&mut state)?.remove(&f.variable_name);
                }
                match values.filter(|_| f.values.is_some()) {
                    None => self.repeat(&f.body.list, state),
                    Some(values) => values.into_iter().try_fold(state, |reached, value| {
                        self.charge(f.variable_name.len() + value.len())?;
                        let mut entered = reached.clone();
                        self.vars_mut(&mut entered)?.insert(f.variable_name.clone(), value);
                        let after = self.list(&f.body.list, entered)?;
                        self.either(reached, &after)
                    }),
                }
            }
            // `;&` runs the next item's body; `;;&` tests the next item's patterns after this body.
            C::CaseClause(c) => {
                use ast::CaseItemPostAction as Then;
                self.word(&c.value, &state)?;
                let (mut tested, mut fell_through, mut after) = (state.clone(), None::<State>, None::<State>);
                for item in &c.cases {
                    for p in &item.patterns {
                        self.word(p, &tested)?;
                    }
                    let entered = match fell_through.take() {
                        Some(fell) => self.either(tested.clone(), &fell)?,
                        None => tested.clone(),
                    };
                    let ran = match &item.cmd {
                        Some(cmd) => self.list(cmd, entered)?,
                        None => entered,
                    };
                    match item.post_action {
                        Then::ExitCase => after = Some(self.either_of(after, ran)?),
                        Then::UnconditionallyExecuteNextCaseItem => fell_through = Some(ran),
                        Then::ContinueEvaluatingCases => tested = self.either(tested, &ran)?,
                    }
                }
                let after = self.either_of(after, tested)?;
                match fell_through {
                    Some(fell) => self.either(after, &fell),
                    None => Ok(after),
                }
            }
            C::IfClause(i) => {
                let mut tested = self.list(&i.condition, state)?;
                let mut after = self.list(&i.then, tested.clone())?;
                let mut has_else = false;
                for e in i.elses.iter().flatten() {
                    match &e.condition {
                        Some(c) => tested = self.list(c, tested)?,
                        None => has_else = true,
                    }
                    let ran = self.list(&e.body, tested.clone())?;
                    after = self.either(after, &ran)?;
                }
                if has_else {
                    Ok(after)
                } else {
                    self.either(after, &tested)
                }
            }
            C::WhileClause(w) | C::UntilClause(w) => {
                let tested = self.list(&w.0, state)?;
                self.repeat(&w.1.list, tested)
            }
            C::Coprocess(c) => {
                self.command(&c.body, state.clone())?;
                Ok(state)
            }
            C::ExtendedTest(t) => {
                self.test(&t.expr, &state)?;
                Ok(state)
            }
        }
    }

    fn repeat(&mut self, body: &ast::CompoundList, state: State) -> Result<State, String> {
        let after = self.list(body, state.clone())?;
        self.either(state, &after)
    }

    fn test(&mut self, e: &ast::ExtendedTestExpr, state: &State) -> Result<(), String> {
        use ast::ExtendedTestExpr as E;
        match e {
            E::And(a, b) | E::Or(a, b) => {
                self.test(a, state)?;
                self.test(b, state)
            }
            E::Not(a) | E::Parenthesized(a) => self.test(a, state),
            E::UnaryTest(_, w) => self.word(w, state).map(drop),
            E::BinaryTest(_, a, b) => {
                self.word(a, state)?;
                self.word(b, state).map(drop)
            }
        }
    }

    fn redirect(&mut self, io: &ast::IoRedirect, state: &State) -> Result<Option<String>, String> {
        let stdin = |fd: &Option<ast::IoFd>| matches!(fd, None | Some(0));
        match io {
            ast::IoRedirect::File(fd, kind, target) => match target {
                ast::IoFileRedirectTarget::Filename(w) | ast::IoFileRedirectTarget::Duplicate(w) => self.word(w, state).map(|_| None),
                ast::IoFileRedirectTarget::ProcessSubstitution(_, s) => {
                    let printed = self.printed_by(&s.list, state)?;
                    Ok(printed.filter(|_| stdin(fd) && matches!(kind, ast::IoFileRedirectKind::Read)))
                }
                ast::IoFileRedirectTarget::Fd(_) => Ok(None),
            },
            // A body whose delimiter was quoted is data; otherwise its expansions run.
            ast::IoRedirect::HereDocument(fd, doc) => {
                let raw = doc.here_end.value.trim_end_matches('\n');
                let brush_end = if raw.contains(['\\', '\'', '"']) { brush_parser::unquote_str(raw) } else { raw.to_string() };
                if bash_delimiter(raw).as_deref() != Some(brush_end.as_str()) {
                    return Err(self.past(format!("brush-parser ends the heredoc <<{raw} somewhere other than bash does")));
                }
                if self.in_substitution && ends_early(&doc.doc.value, &brush_end, doc.remove_tabs) {
                    return Err(self.past(format!("bash ends the heredoc <<{raw} in a substitution where brush-parser doesn't")));
                }
                if doc.requires_expansion {
                    let pieces = brush_parser::word::parse_heredoc(&doc.doc.value, &options()).map_err(|e| e.to_string())?;
                    self.pieces(&pieces, &doc.doc.value, &mut Word::default(), state, true)?;
                }
                Ok(stdin(fd).then(|| doc.doc.value.clone()))
            }
            ast::IoRedirect::HereString(fd, w) => {
                let word = self.word(w, state)?;
                Ok(stdin(fd).then_some(word.text))
            }
            ast::IoRedirect::OutputAndError(w, _) => self.word(w, state).map(|_| None),
        }
    }

    fn simple(&mut self, s: &ast::SimpleCommand, mut state: State, piped: Option<String>) -> Result<State, String> {
        if self.vars_follow_attributes {
            state.vars = Arc::default();
        }
        let mut words = Vec::new();
        let mut stdin = piped;
        // `NAME=value` before a command name sets it for that command only; alone, or after `export` and
        // the other declaration builtins, it sets a shell variable.
        let (mut assigned, mut prefix_assigned) = (Vec::new(), Vec::new());
        for item in s.prefix.iter().flat_map(|p| &p.0) {
            self.item(item, &mut words, &mut prefix_assigned, &mut stdin, &state)?;
        }
        if let Some(w) = &s.word_or_name {
            words.push(self.word(w, &state)?);
        }
        for item in s.suffix.iter().flat_map(|p| &p.0) {
            self.item(item, &mut words, &mut assigned, &mut stdin, &state)?;
        }
        let mut after = state.clone();
        let command_env: Vec<(String, String)> = match words.is_empty() {
            true => Vec::new(),
            false => prefix_assigned.iter().map(|(name, value)| (name.clone(), value.clone().unwrap_or_else(|| SUBSTITUTION_OUTPUT.into()))).collect(),
        };
        let declares = builtin_words(&words).first().is_some_and(|w| w.lone_var.is_none() && DECLARATIONS.contains(&w.text.as_str()));
        let assigned = match words.first().filter(|w| w.lone_var.is_none()) {
            None => prefix_assigned,
            Some(_) if declares => assigned,
            Some(_) => Vec::new(),
        };
        if let Some(moved) = cd(&words, &after, self.makes_repositories) {
            self.set_cwds(&mut after, moved)?;
            for action in self.traps.clone() {
                self.nested_script(&action, &after)?;
            }
        }
        let unknown = set_unknowably(&words);
        if !assigned.is_empty() {
            self.charge(assigned.iter().map(|(name, value)| name.len() + value.as_ref().map_or(0, String::len)).sum())?;
            let vars = self.vars_mut(&mut after)?;
            for (name, value) in assigned {
                if !name.ends_with("[@]") {
                    vars.remove(&format!("{name}[@]"));
                }
                match value {
                    Some(text) => vars.insert(name, text),
                    None => vars.remove(&name),
                };
            }
        }
        match unknown {
            Unknowable::Names(names) if names.iter().any(|name| after.vars.contains_key(*name) || after.vars.contains_key(&format!("{name}[@]"))) => {
                let vars = self.vars_mut(&mut after)?;
                for name in names {
                    vars.remove(name);
                    vars.remove(&format!("{name}[@]"));
                }
            }
            Unknowable::Names(_) => {}
            Unknowable::Any { nameref } => {
                self.vars_follow_attributes |= nameref;
                after.vars = Arc::default();
            }
        }
        let outer = std::mem::replace(&mut self.command_env, command_env);
        let ran = self.run(&words, &state, stdin.as_deref());
        self.command_env = outer;
        Ok(ran?.unwrap_or(after))
    }

    fn run(&mut self, words: &[Word], state: &State, stdin: Option<&str>) -> Result<Option<State>, String> {
        self.on_time()?;
        let sets_options = words.iter().any(|w| w.text == "shopt" || (w.text.starts_with(['-', '+']) && w.text.ends_with('O')));
        if words.iter().any(|w| w.text.contains("lastpipe") || (sets_options && runners::unresolved(&w.text))) {
            self.lastpipe = true;
        }
        let alias = words.first().filter(|w| !w.has_quotes && w.lone_var.is_none()).and_then(|w| self.aliases.get(&w.text));
        let array = words.first().and_then(|w| {
            let name = w.text.strip_prefix("${")?.strip_suffix("[@]}").or_else(|| w.text.strip_prefix("${")?.strip_suffix("[*]}"))?;
            state.vars.get(&format!("{name}[@]"))
        });
        let alias = alias.or(array);
        let (peeled, runs) = match alias {
            Some(text) => (vec![], Runs::Eval(std::iter::once(text.clone()).chain(words[1..].iter().map(|w| quoted(&w.text))).collect::<Vec<_>>().join(" "))),
            None => runners::peel(words, &state.vars, stdin),
        };
        let runners: Vec<String> = self.enclosing_runners.iter().cloned().chain(peeled).collect();
        let outer = std::mem::replace(&mut self.enclosing_runners, runners);
        let walked = match runs {
            Runs::Program(words) => self.keep(words, state, stdin).map(|()| None),
            Runs::Unknown => Ok(None),
            Runs::Unnamed(words) => self.unnamed(words, state, stdin).map(|()| None),
            Runs::Commands(commands) => self
                .charge(commands.iter().flatten().map(word_bytes).sum())
                .and_then(|()| commands.iter().try_for_each(|words| self.run(words, state, None).map(drop)))
                .map(|()| None),
            Runs::Script(text) => self.nested_script(&text, state).map(|_| None),
            Runs::Eval(text) => self.nested_script(&text, state).map(Some),
            Runs::Trap { action, exit_only } => self.trap(action, exit_only, state).map(|()| None),
        };
        self.enclosing_runners = outer;
        walked
    }

    /// A trap's action runs later in this shell, wherever it is by then: it's read now and after every
    /// `cd`. One that can run before any later command (a signal's or DEBUG's) and changes directory or
    /// variables leaves nothing the walk knows for sure, so it's a deny.
    fn trap(&mut self, action: String, exit_only: bool, state: &State) -> Result<(), String> {
        let after = self.nested_script(&action, state)?;
        if !exit_only && (after.cwds != state.cwds || after.vars != state.vars) {
            return Err(self.past("it sets a trap that changes directory or variables, which the guard can't follow".into()));
        }
        self.charge(action.len())?;
        self.traps.push(action);
        Ok(())
    }

    fn keep(&mut self, words: Vec<Word>, state: &State, stdin: Option<&str>) -> Result<(), String> {
        if words[0].text == "alias" {
            for (name, text) in words[1..].iter().filter_map(|w| w.text.split_once('=')) {
                self.charge(name.len() + text.len())?;
                self.aliases.insert(name.into(), text.into());
            }
        }
        let runners = self.enclosing_runners.clone();
        let kept = std::mem::size_of::<Program>()
            + words.iter().map(word_bytes).sum::<usize>()
            + runners.iter().map(|r| r.len() + std::mem::size_of::<String>()).sum::<usize>();
        self.charge(kept)?;
        self.last_printed = runners::printed(&words, stdin);
        self.echoed = echoed(&words);
        let git_env = GIT_ENV
            .iter()
            .filter_map(|name| Some((name.to_string(), state.vars.get(*name)?.clone())))
            .chain(self.command_env.iter().filter(|(name, _)| GIT_ENV.contains(&name.as_str())).cloned())
            .collect();
        self.out.push(Program { words, runners, cwds: state.cwds.clone(), git_env });
        Ok(())
    }

    fn nested_script(&mut self, text: &str, state: &State) -> Result<State, String> {
        if self.nested == MAX_NESTED_SCRIPTS {
            return Err(self.past(format!("it runs scripts inside scripts more than {MAX_NESTED_SCRIPTS} deep")));
        }
        self.nested += 1;
        let walked = self.script(text, state.clone(), false);
        self.nested -= 1;
        walked
    }

    /// A program whose name isn't known: kept as written, and what follows it when the name may expand
    /// to nothing (`$empty make`).
    fn unnamed(&mut self, words: Vec<Word>, state: &State, stdin: Option<&str>) -> Result<(), String> {
        let rest = words[1..].to_vec();
        let may_vanish = !words[0].has_quotes;
        self.keep(words, state, stdin)?;
        if may_vanish && rest.first().is_some_and(|w| !w.has_quotes) {
            self.run(&rest, state, stdin)?;
        }
        Ok(())
    }

    fn item(
        &mut self,
        item: &ast::CommandPrefixOrSuffixItem,
        words: &mut Vec<Word>,
        assigned: &mut Vec<(String, Option<String>)>,
        stdin: &mut Option<String>,
        state: &State,
    ) -> Result<(), String> {
        use ast::CommandPrefixOrSuffixItem as I;
        match item {
            I::IoRedirect(io) => {
                if let Some(text) = self.redirect(io, state)? {
                    *stdin = Some(text);
                }
                Ok(())
            }
            I::Word(w) => {
                words.push(self.word(w, state)?);
                Ok(())
            }
            I::AssignmentWord(a, w) => {
                let mut array = None;
                let value = match &a.value {
                    ast::AssignmentValue::Scalar(v) => Some(self.word(v, state)?.text),
                    ast::AssignmentValue::Array(items) => {
                        // `a=(git push origin main)`: kept as `a[@]`, its items quoted, for `"${a[@]}"`.
                        let mut elements = Some(Vec::new());
                        for (k, v) in items {
                            if let Some(k) = k {
                                self.word(k, state)?;
                                elements = None;
                            }
                            let v = self.word(v, state)?;
                            elements = elements.filter(|_| !runners::unresolved(v.expanded())).map(|mut e| {
                                e.push(quoted(v.expanded()));
                                e
                            });
                        }
                        if let (ast::AssignmentName::VariableName(name), false, Some(elements)) = (&a.name, a.append, elements) {
                            array = Some((format!("{name}[@]"), Some(elements.join(" "))));
                        }
                        None
                    }
                };
                let name = match &a.name {
                    ast::AssignmentName::VariableName(name) => name,
                    ast::AssignmentName::ArrayElementName(name, index) => {
                        self.index(index, state)?;
                        name
                    }
                };
                if !words.is_empty() {
                    let arg = self.word(w, state)?;
                    words.push(Word { lone_var: None, ..arg });
                }
                let value = value.filter(|_| matches!(a.name, ast::AssignmentName::VariableName(_)) && !a.append);
                // With `set -x`, bash expands PS4 before each command it traces.
                if let Some(ps4) = value.as_ref().filter(|_| name == "PS4") {
                    self.index(ps4, state)?;
                }
                assigned.push((name.clone(), value));
                assigned.extend(array);
                Ok(())
            }
            I::ProcessSubstitution(_, sub) => {
                let file_text = self.printed_by(&sub.list, state)?;
                words.push(Word { text: "/dev/fd/63".into(), file_text, ..Word::default() });
                Ok(())
            }
        }
    }

    fn word(&mut self, w: &ast::Word, state: &State) -> Result<Word, String> {
        let pieces = brush_parser::word::parse(&w.value, &options()).map_err(|e| e.to_string())?;
        let mut word = Word::default();
        self.pieces(&pieces, &w.value, &mut word, state, false)?;
        word.expanded = word.expanded.filter(|expanded| *expanded != word.text);
        let inner = match pieces.as_slice() {
            [p] => match &p.piece {
                WordPiece::DoubleQuotedSequence(inner) => inner.as_slice(),
                _ => pieces.as_slice(),
            },
            _ => &[],
        };
        word.substitution = match inner {
            [p] => match &p.piece {
                WordPiece::CommandSubstitution(s) | WordPiece::BackquotedCommandSubstitution(s) => Some(s.trim().to_string()),
                _ => None,
            },
            _ => None,
        };
        word.lone_var = match inner {
            [p] => match &p.piece {
                WordPiece::ParameterExpansion(ParameterExpr::Parameter { parameter: Parameter::Named(n), indirect: false }) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        };
        Ok(word)
    }

    /// Read `pieces` into `word`. In its expanded text, a variable the walk knows, or the output of
    /// `echo`/`printf` in `$(...)`, is put in as its text when bash would keep it one word: `quoted` (in `"..."`), or holding no
    /// character `IFS` splits on or a glob reads.
    fn pieces(&mut self, pieces: &[WordPieceWithSource], src: &str, word: &mut Word, state: &State, quoted: bool) -> Result<(), String> {
        let one_word = |text: &str| {
            let ifs = state.vars.get("IFS").map_or(" \t\n", String::as_str);
            quoted || !text.contains(|c: char| ifs.contains(c) || matches!(c, '*' | '?' | '['))
        };
        for p in pieces {
            self.on_time()?;
            let source = src.get(p.start_index..p.end_index).unwrap_or("");
            match &p.piece {
                WordPiece::Text(t) => word.push(t, t),
                WordPiece::SingleQuotedText(t) | WordPiece::AnsiCQuotedText(t) => {
                    word.has_quotes = true;
                    word.push(t, t);
                }
                WordPiece::DoubleQuotedSequence(inner) | WordPiece::GettextDoubleQuotedSequence(inner) => {
                    word.has_quotes = true;
                    self.pieces(inner, src, word, state, true)?;
                }
                WordPiece::EscapeSequence(e) => {
                    let e = e.strip_prefix('\\').unwrap_or(e);
                    word.push(e, e);
                }
                WordPiece::CommandSubstitution(s) | WordPiece::BackquotedCommandSubstitution(s) => {
                    self.echoed = None;
                    // bash reads backquotes' text as a script of its own, with no `)` to end a heredoc at.
                    let parenthesized = matches!(p.piece, WordPiece::CommandSubstitution(_));
                    let outer = std::mem::replace(&mut self.in_substitution, parenthesized);
                    let walked = self.subshell(s, state);
                    self.in_substitution = outer;
                    walked?;
                    let output = self.echoed.take().filter(|_| !s.contains([';', '&', '|', '\n', '`', '$', '(', '<', '>']));
                    match output.as_deref().map(|o| o.trim_end_matches('\n')) {
                        Some(output) if one_word(output) => word.push(output, output),
                        _ => {
                            word.push(SUBSTITUTION_OUTPUT, SUBSTITUTION_OUTPUT);
                            word.substitutions.push(s.trim().to_string());
                        }
                    }
                }
                WordPiece::ParameterExpansion(e) => {
                    let known = match e {
                        ParameterExpr::Parameter { parameter: Parameter::Named(name), indirect: false } => {
                            state.vars.get(name).filter(|text| !runners::unresolved(text) && one_word(text))
                        }
                        _ => None,
                    };
                    word.push(source, known.map_or(source, String::as_str));
                    self.expansion(e, state)?;
                }
                WordPiece::ArithmeticExpression(e) => {
                    word.push(source, source);
                    self.arithmetic(e, state)?;
                }
                WordPiece::TildeExpansion(_) => word.push(source, source),
            }
        }
        Ok(())
    }

    /// Arithmetic is data (`$((make+1))`), except the substitutions in it, and in the variables it
    /// names: bash reads `x` in `$((x))` as arithmetic too, so `x='a[$(cmd)]'` runs cmd.
    fn arithmetic(&mut self, e: &ast::UnexpandedArithmeticExpr, state: &State) -> Result<(), String> {
        let outermost = self.arithmetic_seen.is_none();
        self.arithmetic_seen.get_or_insert_default();
        let read = self.arithmetic_text(&e.value, state);
        if outermost {
            self.arithmetic_seen = None;
        }
        read
    }

    fn arithmetic_text(&mut self, text: &str, state: &State) -> Result<(), String> {
        self.on_time()?;
        self.index(text, state)?;
        let names = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|n| n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'));
        for name in names {
            let seen = self.arithmetic_seen.get_or_insert_default();
            if let Some(value) = state.vars.get(name).filter(|_| !seen.iter().any(|s| s == name)) {
                seen.push(name.to_string());
                self.arithmetic_text(value, state)?;
            }
        }
        Ok(())
    }

    fn index(&mut self, text: &str, state: &State) -> Result<(), String> {
        let pieces = brush_parser::word::parse_heredoc(text, &options()).map_err(|e| e.to_string())?;
        self.pieces(&pieces, text, &mut Word::default(), state, true)
    }

    fn expansion(&mut self, e: &ParameterExpr, state: &State) -> Result<(), String> {
        use ParameterExpr as E;
        let (parameter, texts, arithmetic): (Option<&Parameter>, Vec<&String>, Vec<&ast::UnexpandedArithmeticExpr>) = match e {
            E::Parameter { parameter, .. } | E::ParameterLength { parameter, .. } | E::Transform { parameter, .. } => {
                (Some(parameter), vec![], vec![])
            }
            E::UseDefaultValues { parameter, default_value: text, .. }
            | E::AssignDefaultValues { parameter, default_value: text, .. }
            | E::IndicateErrorIfNullOrUnset { parameter, error_message: text, .. }
            | E::UseAlternativeValue { parameter, alternative_value: text, .. }
            | E::RemoveSmallestSuffixPattern { parameter, pattern: text, .. }
            | E::RemoveLargestSuffixPattern { parameter, pattern: text, .. }
            | E::RemoveSmallestPrefixPattern { parameter, pattern: text, .. }
            | E::RemoveLargestPrefixPattern { parameter, pattern: text, .. }
            | E::UppercaseFirstChar { parameter, pattern: text, .. }
            | E::UppercasePattern { parameter, pattern: text, .. }
            | E::LowercaseFirstChar { parameter, pattern: text, .. }
            | E::LowercasePattern { parameter, pattern: text, .. } => (Some(parameter), text.iter().collect(), vec![]),
            E::ReplaceSubstring { parameter, pattern, replacement, .. } => {
                (Some(parameter), std::iter::once(pattern).chain(replacement).collect(), vec![])
            }
            E::Substring { parameter, offset, length, .. } => (Some(parameter), vec![], std::iter::once(offset).chain(length).collect()),
            E::VariableNames { .. } | E::MemberKeys { .. } => (None, vec![], vec![]),
        };
        if let Some(Parameter::NamedWithIndex { index, .. }) = parameter {
            self.index(index, state)?;
        }
        for text in texts {
            let pieces = brush_parser::word::parse(text, &options()).map_err(|e| e.to_string())?;
            self.pieces(&pieces, text, &mut Word::default(), state, true)?;
        }
        arithmetic.into_iter().try_for_each(|e| self.arithmetic(e, state))
    }
}

fn word_bytes(w: &Word) -> usize {
    std::mem::size_of::<Word>()
        + [&w.file_text, &w.substitution, &w.expanded].iter().map(|t| t.as_ref().map_or(0, String::len)).sum::<usize>()
        + w.substitutions.iter().map(|s| s.len() + std::mem::size_of::<String>()).sum::<usize>()
        + w.text.len()
}

/// What `echo WORDS` (no options) or `printf TEXT` (no `%` or `\\`) prints, with its newline.
fn echoed(words: &[Word]) -> Option<String> {
    let args: Vec<&str> = words[1..].iter().map(|w| w.text.as_str()).collect();
    let printed = match (words[0].text.as_str(), args.as_slice()) {
        ("echo", args) if args.iter().all(|a| !a.starts_with('-') && !a.contains('\\')) => format!("{}\n", args.join(" ")),
        ("printf", [text]) if !text.contains(['%', '\\']) && !text.starts_with('-') => text.to_string(),
        _ => return None,
    };
    (!runners::unresolved(&printed) && !printed.contains(SUBSTITUTION_OUTPUT)).then_some(printed)
}

const DECLARATIONS: [&str; 5] = ["export", "declare", "typeset", "local", "readonly"];

/// `command -v` and `-V` only describe the command; they run nothing.
fn builtin_words(words: &[Word]) -> &[Word] {
    let mut rest = words;
    while let Some(first) = rest.first().filter(|w| w.lone_var.is_none() && matches!(w.text.as_str(), "builtin" | "command")) {
        rest = &rest[1..];
        while let Some(option) = rest.first().filter(|w| first.text == "command" && w.text.len() > 1 && w.text.starts_with('-')) {
            rest = &rest[1..];
            if option.text == "--" {
                break;
            }
            if option.text.contains(['v', 'V']) {
                return &[];
            }
        }
    }
    rest
}

enum Unknowable<'a> {
    Names(Vec<&'a str>),
    Any { nameref: bool },
}

fn set_unknowably(words: &[Word]) -> Unknowable<'_> {
    let words = builtin_words(words);
    let Some(name) = words.first().filter(|w| w.lone_var.is_none()) else { return Unknowable::Names(Vec::new()) };
    let args = || words[1..].iter().map(|w| w.text.as_str());
    let options = || args().take_while(|a| a.starts_with('-') && *a != "--");
    let names: Vec<&str> = match name.text.as_str() {
        "unset" | "read" | "mapfile" | "readarray" => args().collect(),
        "printf" => options().zip(args().skip(1).map(Some).chain([None])).filter_map(|(a, next)| a.strip_prefix("-v").map(|v| if v.is_empty() { next } else { Some(v) })).flatten().collect(),
        "declare" | "typeset" | "local" if options().any(|a| a.contains(['n', 'l', 'u', 'c'])) => return Unknowable::Any { nameref: true },
        n if DECLARATIONS.contains(&n) => args().filter(|a| !a.starts_with('-')).map(|a| a.split('=').next().unwrap_or(a)).filter(|n| runners::unresolved(n)).collect(),
        _ => Vec::new(),
    };
    match names.iter().any(|n| runners::unresolved(n)) {
        true => Unknowable::Any { nameref: false },
        false => Unknowable::Names(names),
    }
}

pub fn quoted(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Where `cd`, `pushd` or `popd` (also after `builtin` or `command`) moves the shell from `state`'s
/// directories, or None when it doesn't move it. A target the walk can't resolve, `cd -`, `popd` and a
/// `pushd` that rotates the stack move it to [`UNKNOWN_DIR`]; `$(git rev-parse --show-toplevel)` is the
/// top of the repository it's in, on the same branch, so it's read as staying. With `CDPATH` set, by
/// the command or else in the environment bash inherits with the hook, a relative target may be under
/// any of its entries. A target missing now fails the cd, unless the command may make it a repository
/// first (`makes_repositories`): then it's [`UNKNOWN_DIR`] too.
fn cd(words: &[Word], state: &State, makes_repositories: bool) -> Option<Cwds> {
    let (name, args) = builtin_words(words).split_first()?;
    if name.lone_var.is_some() || !matches!(name.text.as_str(), "cd" | "pushd" | "popd") {
        return None;
    }
    let unknown = || Some(Cwds::from([Some(UNKNOWN_DIR.to_string())]));
    // `pushd -2` rotates the stack, so a leading -N is not an option.
    let mut i = 0;
    let mut no_move = false;
    // `-P` resolves symbolic links as it goes; by default (`-L`) `..` drops the component before it.
    let mut physical = false;
    while let Some(w) = args.get(i).filter(|w| w.lone_var.is_none() && w.text.len() > 1 && w.text.starts_with('-')) {
        i += 1;
        if w.text == "--" {
            break;
        }
        if w.text[1..].bytes().all(|b| b.is_ascii_digit()) {
            return unknown();
        }
        no_move |= w.text.contains('n');
        for c in w.text.chars() {
            match c {
                'P' => physical = true,
                'L' => physical = false,
                _ => {}
            }
        }
    }
    let operands = &args[i..];
    let target = match (name.text.as_str(), operands) {
        // `popd -n` and `pushd -n DIR` change the stack, not the directory.
        ("popd" | "pushd", _) if no_move => return None,
        ("popd", _) | ("pushd", [] | [_, _, ..]) => return unknown(),
        ("pushd", [w]) if w.text.starts_with('+') => return unknown(),
        (_, [_, _, ..]) => return None, // "too many arguments"
        (_, []) => "~".to_string(),
        (_, [w]) => {
            let target = w.clone().resolved();
            if target == "." && w.substitution.is_some() {
                return None;
            }
            if target == "-" || runners::unresolved(&target) || target.contains(SUBSTITUTION_OUTPUT) {
                return unknown();
            }
            target
        }
    };
    // `~+` is $PWD, `~-` $OLDPWD, and `~N`, `~+N`, `~-N` entries of the directory stack.
    let user = target.split('/').next().and_then(|t| t.strip_prefix('~')).unwrap_or("x");
    let index = user.strip_prefix(['+', '-']).unwrap_or(user);
    if (index.len() < user.len() || !index.is_empty()) && index.bytes().all(|b| b.is_ascii_digit()) {
        return unknown();
    }
    let target = expanduser(&target);
    let relative = !target.starts_with('/') && !target.starts_with("./") && !target.starts_with("../") && target != "." && target != "..";
    let inherited = std::env::var("CDPATH").ok();
    let cdpath: Vec<String> = match state.vars.get("CDPATH").or(inherited.as_ref()) {
        Some(path) if relative && runners::unresolved(path) => return unknown(),
        Some(path) if relative => path.split(':').map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let mut moved = Cwds::new();
    for cwd in state.cwds.iter() {
        let Some(cwd) = cwd else {
            moved.insert(None);
            continue;
        };
        let here = |dir: &str| match () {
            _ if target.starts_with('/') => target.clone(),
            _ if dir.starts_with(UNKNOWN_DIR) => UNKNOWN_DIR.to_string(),
            _ => join(dir, &target),
        };
        let tried = std::iter::once(here(cwd)).chain(cdpath.iter().map(|entry| if entry.is_empty() { here(cwd) } else { here(&join(cwd, entry)) }));
        let mut found = false;
        for dir in tried {
            // A directory named other than by an absolute path can't be checked: it may be there.
            if !dir.starts_with('/') || std::path::Path::new(&dir).is_dir() {
                moved.insert(Some(if physical { dir } else { fold(&dir) }));
                found = true;
            } else if makes_repositories {
                moved.insert(Some(UNKNOWN_DIR.to_string()));
            }
        }
        // A cd that finds no directory fails, and the shell stays where it was.
        if !found {
            moved.insert(Some(cwd.clone()));
        }
    }
    Some(moved)
}

/// bash's logical path: `.` and empty components dropped, `..` folded into the component before it.
fn fold(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Whether `script` may make a repository whose branch only bash would know: `git clone`, `git
/// worktree add`, `git init`, `git submodule add`, `gh repo clone|fork|create`.
pub fn makes_repositories(script: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    // Building the pattern costs more than most commands take to read: only for a command that may match.
    if !["clone", "worktree", "init", "submodule", "fork", "create"].iter().any(|word| script.contains(word)) {
        return false;
    }
    let r = R.get_or_init(|| {
        Regex::new(r"\bgit(?:\s+-\S+(?:\s+[^-\s]\S*)?)*\s+(?:clone|worktree|init|submodule)\b|\bgh\s+repo\s+(?:clone|fork|create)\b").expect("valid regex")
    });
    r.is_match(script)
}

/// `os.path.join(a, b)`.
pub fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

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
pub fn expanduser(path: &str) -> String {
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

/// Remove heredocs as bash reads them: the `<<WORD` operator, and from the next line the body through
/// the line that is exactly WORD with its quotes removed (after leading tabs with `<<-`). Several on one
/// line take their bodies in turn. A `<<` in quotes or a comment starts none. The body is stdin data (a
/// commit message, a PR description), not commands. A heredoc with no terminator is left alone, with
/// the rest of the command.
pub fn strip_heredocs(command: &str) -> String {
    if !command.contains("<<") {
        return command.to_string();
    }
    let lines = Lines::new(command);
    let b = command.as_bytes();
    let mut out = String::with_capacity(command.len());
    let mut copied = 0;
    // Heredoc operators on the current line: their span, delimiter, and whether tabs are stripped.
    let mut pending: Vec<(usize, usize, String, bool, bool)> = Vec::new();
    // Open quotes, backquotes and parentheses, innermost last; `$` for the `(` of `$(`, `<(` or `>(`.
    let mut open: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match (open.last().copied(), b[i]) {
            (Some(b'\''), b'\'') | (Some(b'"'), b'"') | (Some(b'`'), b'`') | (Some(b'(' | b'$'), b')') => drop(open.pop()),
            (Some(b'\''), _) => {}
            (Some(b'"'), b'$') if b.get(i + 1) == Some(&b'(') => {
                open.push(b'$');
                i += 1;
            }
            (Some(b'"'), b'`') => open.push(b'`'),
            (Some(b'"'), b'\\') | (_, b'\\') => i += 1,
            (Some(b'"'), _) => {}
            (_, b'(') if i > 0 && b"$<>".contains(&b[i - 1]) => open.push(b'$'),
            (_, c @ (b'\'' | b'"' | b'`' | b'(')) => open.push(c),
            (_, b'#') if i == 0 || b" \t\n;&|()".contains(&b[i - 1]) => {
                i = b[i..].iter().position(|&c| c == b'\n').map_or(b.len(), |n| i + n);
                continue;
            }
            (_, b'<') if b[i..].starts_with(b"<<") && !b[i..].starts_with(b"<<<") => {
                if let Some((end, delimiter, tabs)) = heredoc_operator(command, i) {
                    pending.push((i, end, delimiter, tabs, open.iter().rev().find(|&&c| c == b'$' || c == b'`') == Some(&b'$')));
                    i = end;
                    continue;
                }
            }
            (_, b'\n') if !pending.is_empty() => {
                let mut body_end = i + 1;
                for (start, end, delimiter, tabs, nested) in std::mem::take(&mut pending) {
                    let after = lines.terminator(&delimiter, tabs, body_end);
                    let Some(after) = after.filter(|&after| !(nested && ends_early(&command[body_end..after], &delimiter, tabs))) else {
                        out.push_str(&command[copied..]);
                        return out;
                    };
                    out.push_str(&command[copied..start]);
                    copied = end;
                    body_end = after;
                }
                out.push_str(&command[copied..=i]);
                copied = body_end;
                i = body_end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&command[copied..]);
    out
}

/// The `<<WORD` or `<<-WORD` starting at `start`: where it ends, WORD with its quotes removed, and
/// whether the body's leading tabs are stripped.
fn heredoc_operator(command: &str, start: usize) -> Option<(usize, String, bool)> {
    let b = command.as_bytes();
    let mut i = start + 2;
    let tabs = b.get(i) == Some(&b'-');
    if tabs {
        i += 1;
    }
    while matches!(b.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    let word = i;
    let mut quote = None;
    while let Some(&c) = b.get(i) {
        match (quote, c) {
            (None | Some(b'"' | b'$'), b'\\') => i += 1,
            (Some(b'$'), b'\'') => quote = None,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'$') if b.get(i + 1) == Some(&b'\'') => {
                quote = Some(b'$');
                i += 1;
            }
            (None, b'\'' | b'"') => quote = Some(c),
            (None, b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')') => break,
            (None, _) => {}
        }
        i += 1;
    }
    let end = i.min(b.len());
    let delimiter = bash_delimiter(&command[word..end]).filter(|d| !d.is_empty())?;
    Some((end, delimiter, tabs))
}

/// The delimiter bash ends a heredoc at, from the word after `<<`: the word with its quotes removed,
/// `$'...'` decoded and `$"..."` read as `"..."`, and nothing expanded. None when it holds what no line
/// of the command can match (a NUL, `\c`, bytes that aren't UTF-8).
fn bash_delimiter(raw: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next().filter(|&c| c != '\n').map(utf8)),
            '\'' => out.extend(chars.by_ref().take_while(|&c| c != '\'').map(utf8)),
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                ansi_c(&mut chars, &mut out)?;
            }
            '$' if chars.peek() == Some(&'"') => {}
            '"' => {
                while let Some(c) = chars.next().filter(|&c| c != '"') {
                    match c {
                        '\\' if matches!(chars.peek(), Some('$' | '`' | '"' | '\\' | '\n')) => out.extend(chars.next().filter(|&c| c != '\n').map(utf8)),
                        c => out.push(utf8(c)),
                    }
                }
            }
            c => out.push(utf8(c)),
        }
    }
    String::from_utf8(out.concat()).ok().filter(|d| !d.contains('\0'))
}

fn utf8(c: char) -> Vec<u8> {
    c.to_string().into_bytes()
}

/// Decode the rest of a `$'...'`, through its closing quote, into `out`, as bash(1) (QUOTING) gives it.
fn ansi_c(chars: &mut Peekable<Chars>, out: &mut Vec<Vec<u8>>) -> Option<()> {
    while let Some(c) = chars.next() {
        let decoded = match c {
            '\'' => return Some(()),
            '\\' => match chars.next()? {
                'a' => utf8('\x07'),
                'b' => utf8('\x08'),
                'e' | 'E' => utf8('\x1b'),
                'f' => utf8('\x0c'),
                'n' => utf8('\n'),
                'r' => utf8('\r'),
                't' => utf8('\t'),
                'v' => utf8('\x0b'),
                c @ ('\\' | '\'' | '"' | '?') => utf8(c),
                c @ '0'..='7' => vec![digits(chars, 8, 2, c.to_digit(8)?).0 as u8],
                'x' => match digits(chars, 16, 2, 0) {
                    (_, 0) => b"\\x".to_vec(),
                    (value, _) => vec![value as u8],
                },
                u @ ('u' | 'U') => match digits(chars, 16, if u == 'u' { 4 } else { 8 }, 0) {
                    (_, 0) => utf8('\\').into_iter().chain(utf8(u)).collect(),
                    (value, _) => utf8(char::from_u32(value)?),
                },
                'c' => return None,
                c => utf8('\\').into_iter().chain(utf8(c)).collect(),
            },
            c => utf8(c),
        };
        out.push(decoded);
    }
    Some(())
}

fn digits(chars: &mut Peekable<Chars>, radix: u32, most: usize, mut value: u32) -> (u32, usize) {
    for n in 0..most {
        let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) else { return (value, n) };
        chars.next();
        value = value * radix + d;
    }
    (value, most)
}

/// Whether `body` has a line bash 5.2 ends a heredoc at in `$(...)`, `<(...)` or `>(...)`, though it
/// isn't `delimiter`: one that starts with it and holds the `)` that closes them (`EOF)`, `EOF a)`), as
/// make_cmd.c's make_here_document reads with PST_EOFTOKEN set.
fn ends_early(body: &str, delimiter: &str, tabs: bool) -> bool {
    body.lines().any(|line| {
        let line = if tabs { line.trim_start_matches('\t') } else { line };
        line.strip_prefix(delimiter).is_some_and(|rest| rest.contains(')'))
    })
}

struct Lines<'a> {
    command: &'a str,
    exact: HashMap<&'a str, Vec<usize>>,
    untabbed: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Lines<'a> {
    fn new(command: &'a str) -> Self {
        let (mut exact, mut untabbed) = (HashMap::<&str, Vec<usize>>::new(), HashMap::<&str, Vec<usize>>::new());
        let mut start = 0;
        for line in command.split('\n') {
            exact.entry(line).or_default().push(start);
            untabbed.entry(line.trim_start_matches('\t')).or_default().push(start);
            start += line.len() + 1;
        }
        Lines { command, exact, untabbed }
    }

    fn terminator(&self, delimiter: &str, tabs: bool, from: usize) -> Option<usize> {
        let starts = if tabs { &self.untabbed } else { &self.exact }.get(delimiter)?;
        let start = *starts.get(starts.partition_point(|&at| at < from))?;
        Some(self.command[start..].find('\n').map_or(self.command.len(), |n| start + n + 1))
    }
}

/// Python's `shlex.split(text, posix=True)`; None where it raises ValueError (an open quote, or a
/// backslash at the end).
pub fn shlex_split(text: &str) -> Option<Vec<String>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_heredoc_bodies() {
        let cmd = "git commit -F - <<'EOF'\nmake the build pass\nEOF\ngit push";
        assert_eq!(strip_heredocs(cmd), "git commit -F - \ngit push");
        assert_eq!(strip_heredocs("cat <<-END > f\n\tx && y\n\tEND\nls"), "cat  > f\nls");
        assert_eq!(strip_heredocs("cat <<\"X\"\nbody\nX"), "cat \n");
    }

    #[test]
    fn heredocs_end_where_bash_ends_them() {
        // The terminator is the whole line, tabs aside with `<<-`; quotes in the delimiter are removed.
        assert_eq!(strip_heredocs("cat <<EOF\n  EOF\nx\nEOF\nls"), "cat \nls");
        assert_eq!(strip_heredocs("cat <<EOF\nEOF x\nEOF \nEOF\nls"), "cat \nls");
        assert_eq!(strip_heredocs("cat <<E\"O\"F\nx\nEOF\nls\nE"), "cat \nls\nE");
        assert_eq!(strip_heredocs("cat <<EOF\"x\"\nbody\nEOFx\nls"), "cat \nls");
        assert_eq!(strip_heredocs("cat <<A <<B\nx\nA\ny\nB\nls"), "cat  \nls");
        // bash runs `$(...)` inside double quotes, so a heredoc there is real.
        assert_eq!(strip_heredocs("echo '<<EOF'\nls\nEOF"), "echo '<<EOF'\nls\nEOF");
        assert_eq!(strip_heredocs("# <<EOF\nls\nEOF"), "# <<EOF\nls\nEOF");
        assert_eq!(strip_heredocs("git commit -m \"$(cat <<'EOF'\nbody\nEOF\n)\""), "git commit -m \"$(cat \n)\"");
    }

    #[test]
    fn leaves_unterminated_heredocs_and_here_strings() {
        assert_eq!(strip_heredocs("cat <<EOF\nno end"), "cat <<EOF\nno end");
        assert_eq!(strip_heredocs("grep x <<< \"$v\""), "grep x <<< \"$v\"");
    }

    fn runs(script: &str, program: &str) -> bool {
        let Ok(programs) = programs(script, None) else { return false };
        programs.iter().any(|p| p.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ") == program)
    }

    #[test]
    fn a_long_script_is_read_in_pieces_bash_would_read_alike() {
        let pad = "echo padding padding padding\n".repeat(4000);
        // A heredoc body across the first piece's end: its text isn't commands, and a `<<X` in it doesn't
        // swallow what follows the real terminator.
        assert!(runs(&format!("cat <<'EOF'\n{pad}cat <<X\nEOF\ngit push origin main\n"), "git push origin main"));
        assert!(!runs(&format!("cat <<'EOF'\n{pad}git push origin main\nEOF\n"), "git push origin main"));
        assert!(!runs(&format!("echo '\n{pad}git push origin main\n'\n"), "git push origin main"));
        assert!(runs(&format!("if true; then\n{pad}git push origin main\nfi\n"), "git push origin main"));
        let joined = format!("echo {}\necho a \\\ngit push origin main\n", "p".repeat(PIECE - 10));
        assert!(runs(&joined, "echo a git push origin main"));
        assert!(runs(&format!("{pad}{pad}{pad}git push origin main"), "git push origin main"));
    }

    #[test]
    fn terminator_must_be_the_whole_word() {
        assert_eq!(strip_heredocs("cat <<EOF\nEOFX\nEOF\nls"), "cat \nls");
    }

    const DELIMITERS: [(&str, &str); 10] = [
        ("$'E'", "E"),
        ("$\"E\"", "E"),
        ("a$'E'b", "aEb"),
        ("$'E\\x46'", "EF"),
        ("$'E\\'F'", "E'F"),
        ("$'\\101\\u0042\\t'", "AB\t"),
        ("\\$'E'", "$E"),
        ("$E", "$E"),
        ("\"a\\$b\\c\"", "a$b\\c"),
        ("'a\\b'c\\d", "a\\bcd"),
    ];

    #[test]
    fn heredoc_delimiters_are_read_as_bash_reads_them() {
        for (raw, delimiter) in DELIMITERS {
            let body = format!("x\n{delimiter}\n");
            assert_eq!(strip_heredocs(&format!("cat <<{raw}\n{body}git push")), "cat \ngit push", "<<{raw}");
            assert_eq!(strip_heredocs(&format!("cat <<-{raw}\n\t{body}git push")), "cat \ngit push", "<<-{raw}");
        }
    }

    #[test]
    fn the_delimiters_bash_ends_heredocs_at() {
        for (raw, delimiter) in DELIMITERS {
            let script = format!("cat <<{raw}\nx\n{delimiter}\necho ended\n");
            let out = Command::new("bash").args(["--norc", "--noprofile", "-c", &script]).output().expect("bash");
            assert_eq!(String::from_utf8_lossy(&out.stdout), "x\nended\n", "<<{raw}");
        }
    }

    #[test]
    fn a_heredoc_brush_parser_ends_elsewhere_is_not_read() {
        // brush-parser keeps the `$` of `$'E'`: it reads on to the end, or to a `$E` line.
        for script in ["cat <<$'E'\nx\nE\ngit push origin main", "cat <<$'E'\nx\nE\ngit push origin main\n$E\n"] {
            assert!(programs(script, None).is_err(), "{script:?}");
        }
        assert!(runs("cat <<'E'\nx\nE\ngit push origin main", "git push origin main"));
    }

    #[test]
    fn a_heredoc_in_a_substitution_ends_where_bash_ends_it() {
        // In `$(...)`, backquotes and `<(...)`, bash 5.2 ends a heredoc at a line that starts with its
        // delimiter and holds `)` or a backquote; brush-parser reads on to the next `EOF` line.
        for script in [
            "y=$(cat <<EOF\nx\nEOF)\ngit push origin main\nEOF\n)",
            "y=$(cat <<-'EOF'\nx\n\tEOF );git push origin main\nEOF\n)",
            "git commit -m \"$(cat <<'EOF'\nfix: x\nEOF)\"\ngit push origin main\nEOF\n)\"",
            "cat <(cat <<EOF\nx\nEOF)\ngit push origin main\nEOF\n)",
        ] {
            assert!(programs(script, None).is_err(), "{script:?}");
            assert!(strip_heredocs(script).contains("git push"), "{script:?}");
        }
        let top = "cat <<EOF\nx\nEOF)\ngit push origin main\nEOF\nls";
        assert!(!runs(top, "git push origin main") && runs(top, "ls"));
        assert_eq!(strip_heredocs(top), "cat \nls");
        assert!(runs("y=$(cat <<EOF\nEOFabc\nEOF\n); ls", "ls"));
    }

    #[test]
    fn a_heredoc_ends_early_only_in_the_parentheses_bash_ends_it_in() {
        // bash 5.2.37 `-n` warns "delimited by end-of-file" where it ends one early: the innermost
        // `$(`, `<(` or `>(`, never backquotes, and only at a `)`. A backquote in a backquoted body
        // ends the backquotes themselves, which brush-parser reads alike.
        for (script, body) in [
            ("gh pr create --body \"$(cat <<'EOF'\nEOF handling in `reader.rs` returns None.\nEOF\n)\"", "handling"),
            ("msg=`cat <<'EOF'\nEOF handling in (x)\nEOF\n`; git commit -m \"$msg\"", "handling"),
            ("x=$(y=`cat <<'EOF'\nEOF a)\nls\nEOF\n`)", "EOF a)"),
        ] {
            assert!(programs(script, None).is_ok(), "{script:?}");
            assert!(!strip_heredocs(script).contains(body), "{script:?}");
        }
        let nested = "x=`y=$(cat <<'EOF'\nEOF a)\ngit push origin main\nEOF\n)`";
        assert!(programs(nested, None).is_err());
        assert!(strip_heredocs(nested).contains("git push"));
    }

    fn cwds_of(script: &str, program: &str) -> Vec<Option<String>> {
        let programs = programs(script, Some("/r".into())).unwrap_or_else(|e| panic!("{script:?}: {}", e.why));
        let found = programs.iter().find(|p| p.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ") == program);
        found.unwrap_or_else(|| panic!("{script:?} runs no {program}")).cwds.iter().cloned().collect()
    }

    #[test]
    fn a_cd_to_the_directory_stack_goes_somewhere_unknown() {
        for target in ["~-", "~+", "~1", "~+1", "~-2", "~-/x", "~+/x"] {
            for cd in ["cd", "pushd"] {
                assert_eq!(cwds_of(&format!("{cd} {target}; git push"), "git push"), [Some(UNKNOWN_DIR.into())], "{cd} {target}");
            }
        }
        assert_eq!(cwds_of("cd ~root; git push", "git push"), [Some(passwd_home(0, "root").unwrap())]);
    }
}
