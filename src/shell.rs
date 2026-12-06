//! Shell reading for the guards: the simple commands bash would run for a command line (read with
//! brush-parser, a bash-compatible parser) and the directory and variables each runs with, heredoc bodies
//! dropped from the text, and Python's shlex.split.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use brush_parser::ast;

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
}

/// A command substitution's text in a word: its output is unknown, and its source isn't the word.
const SUBSTITUTION_OUTPUT: &str = "$(…)";

/// What the guards follow through a command line: where it runs and the variables it set. Where bash
/// may take more than one path (a branch, `a || cd x`), it holds what every path could leave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// Every directory the command may be in. `None` stands for a working directory the event didn't
    /// give as text.
    pub cwds: BTreeSet<Option<String>>,
    /// Variables every path assigned the same text, unexpanded (`$HOME/bin/shhtack-run`). A variable
    /// bash may not have set this way is missing.
    pub vars: BTreeMap<String, String>,
}

impl State {
    pub fn at(cwd: Option<String>) -> Self {
        State { cwds: BTreeSet::from([cwd]), vars: BTreeMap::new() }
    }

    /// What either of two paths may leave.
    fn or(mut self, other: &State) -> State {
        self.cwds.extend(other.cwds.iter().cloned());
        self.vars.retain(|name, text| other.vars.get(name) == Some(text));
        self
    }
}

/// A program bash may run, with the runners in front of it (`sudo`, `timeout 60`, `bash -c`) peeled off.
#[derive(Debug)]
pub struct Program {
    /// Its name and arguments.
    pub words: Vec<Word>,
    /// The file names of the runners it runs under, outermost first.
    pub runners: Vec<String>,
    pub state: State,
}

/// How long reading may take: brush-parser backtracks exponentially on some malformed input (30 unclosed
/// `(` take about half a minute), and a guard that doesn't answer lets the command through.
const READ_TIME: Duration = Duration::from_secs(2);
/// Stack for each bracket, compound keyword or `[[ ]]` operator. brush-parser recurses once per nesting
/// level (and per `!`, `&&` and `||` in `[[ ]]`), so input nested past the default 8 MiB stack would
/// overflow it. A release build needs under 6 KiB a level (measured at 20,000 levels of each compound
/// command); test builds need more.
const STACK_PER_OPENER: usize = 16 << 10;
const MAX_STACK: usize = 1 << 30;
/// Directories to follow at most: each is a git call for no_merge.
const MAX_CWDS: usize = 64;
/// Scripts inside scripts (`eval`, `bash -c`) to follow at most. Each reads the rest of the command
/// again, so thousands of `eval eval ...` would run the reading out of time.
const MAX_NESTED_SCRIPTS: usize = 32;

/// Why a command couldn't be read.
pub struct Unread {
    pub why: String,
    /// Whether bash may read it after all: brush-parser rejected it or ran out of time or room. False
    /// when it was read but nests scripts deeper than the walk follows.
    pub parser_failed: bool,
}

/// Every program bash would run for `script`, in order, starting in `start`.
pub fn programs(script: &str, start: State) -> Result<Vec<Program>, Unread> {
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
    thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut walk = Walk::default();
            let read = walk.script(&script, start);
            let parser_failed = !walk.too_deep;
            let _ = send.send(read.map(|_| walk.out).map_err(|why| Unread { why, parser_failed }));
        })
        .map_err(|e| unread(&format!("it couldn't start reading it ({e})")))?;
    receive.recv_timeout(READ_TIME).unwrap_or_else(|_| Err(unread("it took too long to read")))
}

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

/// Walks the parsed command the way bash runs it: each method takes the state its part starts in and
/// returns the state it leaves, which is the one it started in where bash runs the part in a subshell.
#[derive(Default)]
struct Walk {
    out: Vec<Program>,
    /// The runners of the script being walked: `bash` in `sudo bash -c '...'`.
    runners: Vec<String>,
    /// What the command before this one in a pipeline prints, when that's known.
    piped: Option<String>,
    /// What the simple command just walked prints, when that's known.
    printed: Option<String>,
    nested: usize,
    too_deep: bool,
}

impl Walk {
    fn script(&mut self, script: &str, state: State) -> Result<State, String> {
        let program = match brush_parser::Parser::new(script.as_bytes(), &options()).parse_program() {
            // bash reads an unterminated heredoc to the end of the input (with a warning): end it there.
            Err(ParseError::Tokenizing { inner: TokenizerError::UnterminatedHereDocuments(tags, _), .. }) => {
                let ends: Vec<String> = tags.split(", ").map(|t| t.replace(['`', '\'', '"', '\\'], "")).collect();
                brush_parser::Parser::new(format!("{script}\n{}\n", ends.join("\n")).as_bytes(), &options())
                    .parse_program()
            }
            parsed => parsed,
        }
        .map_err(|e| e.to_string())?;
        program.complete_commands.iter().try_fold(state, |state, list| self.list(list, state))
    }

    /// A subshell, `$(...)` or `<(...)`: what runs in it can't change the caller's state.
    fn subshell(&mut self, script: &str, state: &State) -> Result<(), String> {
        self.script(script, state.clone()).map(drop)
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

    /// `a && b || c`: each part runs only where the status before it lets it.
    fn and_or(&mut self, and_or: &ast::AndOrList, state: State) -> Result<State, String> {
        let first = self.pipeline(&and_or.first, state)?;
        let (mut succeeded, mut failed) = (first.clone(), first);
        for next in &and_or.additional {
            match next {
                ast::AndOr::And(p) => {
                    let ran = self.pipeline(p, succeeded)?;
                    failed = failed.or(&ran);
                    succeeded = ran;
                }
                ast::AndOr::Or(p) => {
                    let ran = self.pipeline(p, failed)?;
                    succeeded = succeeded.or(&ran);
                    failed = ran;
                }
            }
        }
        let state = succeeded.or(&failed);
        if state.cwds.len() > MAX_CWDS {
            return Err("it changes directory too many ways to follow".into());
        }
        Ok(state)
    }

    /// Each command of `a | b` runs in a subshell.
    fn pipeline(&mut self, p: &ast::Pipeline, state: State) -> Result<State, String> {
        match p.seq.as_slice() {
            [c] => self.command(c, state),
            seq => {
                for c in seq {
                    self.command(c, state.clone())?;
                    self.piped = self.printed.take();
                }
                self.piped = None;
                Ok(state)
            }
        }
    }

    /// What `list` prints, when it's one simple command whose output is known (`echo make`).
    fn printed_by(&mut self, list: &ast::CompoundList, state: &State) -> Result<Option<String>, String> {
        self.printed = None;
        self.list(list, state.clone())?;
        let simple = matches!(list.0.as_slice(), [ast::CompoundListItem(and_or, _)]
            if and_or.additional.is_empty() && matches!(and_or.first.seq.as_slice(), [ast::Command::Simple(_)]));
        Ok(self.printed.take().filter(|_| simple))
    }

    fn command(&mut self, c: &ast::Command, state: State) -> Result<State, String> {
        self.printed = None;
        let piped = self.piped.take();
        let after = match c {
            ast::Command::Simple(s) => return self.simple(s, state, piped),
            ast::Command::Compound(cc, redirects) => {
                for io in redirects.iter().flat_map(|r| &r.0) {
                    self.redirect(io, &state)?;
                }
                self.compound(cc, state)
            }
            // The body runs when the function is called, which the walk doesn't follow.
            ast::Command::Function(f) => {
                for io in f.body.1.iter().flat_map(|r| &r.0) {
                    self.redirect(io, &state)?;
                }
                self.compound(&f.body.0, state.clone())?;
                Ok(state)
            }
        };
        // What a compound command prints isn't followed.
        self.printed = None;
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
                for w in f.values.iter().flatten() {
                    self.word(w, &state)?;
                }
                let mut state = state;
                state.vars.remove(&f.variable_name);
                self.repeat(&f.body.list, state)
            }
            C::CaseClause(c) => {
                self.word(&c.value, &state)?;
                let mut after = state.clone();
                for item in &c.cases {
                    for p in &item.patterns {
                        self.word(p, &state)?;
                    }
                    if let Some(cmd) = &item.cmd {
                        after = after.or(&self.list(cmd, state.clone())?);
                    }
                }
                Ok(after)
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
                    after = after.or(&self.list(&e.body, tested.clone())?);
                }
                Ok(if has_else { after } else { after.or(&tested) })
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

    /// A loop body runs zero or more times.
    fn repeat(&mut self, body: &ast::CompoundList, state: State) -> Result<State, String> {
        let after = self.list(body, state.clone())?;
        Ok(state.or(&after))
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

    /// Walk a redirect. When it feeds stdin text that's known (a heredoc, `<<< word`, `< <(echo x)`), that
    /// text; else None.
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
                if doc.requires_expansion {
                    let pieces = brush_parser::word::parse_heredoc(&doc.doc.value, &options()).map_err(|e| e.to_string())?;
                    self.pieces(&pieces, &doc.doc.value, &mut Word::default(), state)?;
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

    fn simple(&mut self, s: &ast::SimpleCommand, state: State, piped: Option<String>) -> Result<State, String> {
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
        let assigned = match words.first().filter(|w| w.lone_var.is_none()).map(|w| w.text.as_str()) {
            None => prefix_assigned,
            Some("export" | "declare" | "typeset" | "local" | "readonly") => assigned,
            _ => Vec::new(),
        };
        match words.first().filter(|w| w.lone_var.is_none()).map(|w| w.text.as_str()) {
            Some("cd") if words.len() <= 2 => {
                let target = words.get(1).map_or("~", |w| w.text.as_str());
                // `cd -` and a target bash expands (`cd "$(git rev-parse --show-toplevel)"`) aren't followed.
                if target != "-" && !target.contains(['$', '`']) {
                    after.cwds = after.cwds.into_iter().map(|cwd| cwd.map(|cwd| join(&cwd, &expanduser(target)))).collect();
                }
            }
            Some("unset" | "read" | "mapfile" | "readarray") => {
                for w in &words[1..] {
                    after.vars.remove(&w.text);
                }
            }
            _ => {}
        }
        for (name, value) in assigned {
            match value {
                Some(text) => after.vars.insert(name, text),
                None => after.vars.remove(&name),
            };
        }
        Ok(self.run(&words, &state, stdin.as_deref())?.unwrap_or(after))
    }

    /// Record what `words` runs; the state it leaves when it reads a script in this shell (`eval`).
    fn run(&mut self, words: &[Word], state: &State, stdin: Option<&str>) -> Result<Option<State>, String> {
        let (peeled, runs) = runners::peel(words, &state.vars, stdin);
        let runners: Vec<String> = self.runners.iter().cloned().chain(peeled).collect();
        let (text, same_shell) = match runs {
            Runs::Program(words) => {
                self.printed = runners::printed(&words, stdin);
                self.out.push(Program { words, runners, state: state.clone() });
                return Ok(None);
            }
            Runs::Unknown => return Ok(None),
            Runs::Commands(commands) => {
                let outer = std::mem::replace(&mut self.runners, runners);
                let walked = commands.iter().try_for_each(|words| self.run(words, state, None).map(drop));
                self.runners = outer;
                return walked.map(|()| None);
            }
            Runs::Script(text) => (text, false),
            Runs::Eval(text) => (text, true),
        };
        if self.nested == MAX_NESTED_SCRIPTS {
            self.too_deep = true;
            return Err(format!("it runs scripts inside scripts more than {MAX_NESTED_SCRIPTS} deep"));
        }
        self.nested += 1;
        let outer = std::mem::replace(&mut self.runners, runners);
        let walked = self.script(&text, state.clone());
        self.runners = outer;
        self.nested -= 1;
        let after = walked?;
        Ok(same_shell.then_some(after))
    }

    /// One prefix or suffix item: a word, a redirect, a process substitution, or an assignment (its
    /// text, or None for an array).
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
                let value = match &a.value {
                    ast::AssignmentValue::Scalar(v) => Some(self.word(v, state)?.text),
                    ast::AssignmentValue::Array(items) => {
                        for (k, v) in items {
                            if let Some(k) = k {
                                self.word(k, state)?;
                            }
                            self.word(v, state)?;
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
                assigned.push((name.clone(), value));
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
        self.pieces(&pieces, &w.value, &mut word, state)?;
        let inner = match pieces.as_slice() {
            [p] => match &p.piece {
                WordPiece::DoubleQuotedSequence(inner) => inner.as_slice(),
                _ => pieces.as_slice(),
            },
            _ => &[],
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

    fn pieces(&mut self, pieces: &[WordPieceWithSource], src: &str, word: &mut Word, state: &State) -> Result<(), String> {
        for p in pieces {
            let source = src.get(p.start_index..p.end_index).unwrap_or("");
            match &p.piece {
                WordPiece::Text(t) => word.text.push_str(t),
                WordPiece::SingleQuotedText(t) | WordPiece::AnsiCQuotedText(t) => {
                    word.has_quotes = true;
                    word.text.push_str(t);
                }
                WordPiece::DoubleQuotedSequence(inner) | WordPiece::GettextDoubleQuotedSequence(inner) => {
                    word.has_quotes = true;
                    self.pieces(inner, src, word, state)?;
                }
                WordPiece::EscapeSequence(e) => word.text.push_str(e.strip_prefix('\\').unwrap_or(e)),
                WordPiece::CommandSubstitution(s) | WordPiece::BackquotedCommandSubstitution(s) => {
                    word.text.push_str(SUBSTITUTION_OUTPUT);
                    self.subshell(s, state)?;
                }
                WordPiece::ParameterExpansion(e) => {
                    word.text.push_str(source);
                    self.expansion(e, state)?;
                }
                WordPiece::ArithmeticExpression(e) => {
                    word.text.push_str(source);
                    self.arithmetic(e, state)?;
                }
                WordPiece::TildeExpansion(_) => word.text.push_str(source),
            }
        }
        Ok(())
    }

    /// Arithmetic is data (`$((make+1))`), except the substitutions in it.
    fn arithmetic(&mut self, e: &ast::UnexpandedArithmeticExpr, state: &State) -> Result<(), String> {
        self.index(&e.value, state)
    }

    /// An array index or arithmetic: only its substitutions run.
    fn index(&mut self, text: &str, state: &State) -> Result<(), String> {
        let pieces = brush_parser::word::parse_heredoc(text, &options()).map_err(|e| e.to_string())?;
        self.pieces(&pieces, text, &mut Word::default(), state)
    }

    /// The parts of `${...}` bash expands: `${x:-$(cmd)}`, `${x#$(cmd)}`, `${x:$(cmd)}`, `${a[$(cmd)]}`.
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
            self.pieces(&pieces, text, &mut Word::default(), state)?;
        }
        arithmetic.into_iter().try_for_each(|e| self.arithmetic(e, state))
    }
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

/// Remove heredocs: from `<<WORD` (or `<<-WORD`, `<<'WORD'`, `<<"WORD"`) through the line where WORD
/// ends the body. The body is stdin data (a commit message, a PR description), not commands. A heredoc
/// with no terminator is left alone.
pub fn strip_heredocs(command: &str) -> String {
    if !command.contains("<<") {
        return command.to_string();
    }
    let lines = Lines::new(command);
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    while i < command.len() {
        if let Some(end) = heredoc_end(command, i, &lines) {
            i = end;
            continue;
        }
        let ch = command[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Where each line starts, and where each word that starts a line (after indentation) is: a heredoc's
/// terminator is found by lookup, not by rescanning the rest of the command for every `<<`.
struct Lines<'a> {
    newlines: Vec<usize>,
    leading_words: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Lines<'a> {
    fn new(command: &'a str) -> Self {
        let newlines: Vec<usize> = command.match_indices('\n').map(|(i, _)| i).collect();
        let mut leading_words: HashMap<&str, Vec<usize>> = HashMap::new();
        for start in std::iter::once(0).chain(newlines.iter().map(|n| n + 1)) {
            let line = &command[start..command[start..].find('\n').map_or(command.len(), |n| start + n)];
            let trimmed = line.trim_start();
            let word_len = trimmed.bytes().take_while(|&b| is_word(b)).count();
            if word_len > 0 {
                let at = start + (line.len() - trimmed.len());
                leading_words.entry(&trimmed[..word_len]).or_default().push(at);
            }
        }
        Lines { newlines, leading_words }
    }

    /// The start of the line after the one holding byte `i`.
    fn next_line(&self, i: usize) -> Option<usize> {
        let n = self.newlines.partition_point(|&n| n < i);
        self.newlines.get(n).map(|n| n + 1)
    }

    /// The first line from byte `from` on that starts with `word`, as the byte index just past it.
    fn terminator(&self, word: &str, from: usize) -> Option<usize> {
        let starts = self.leading_words.get(word)?;
        starts.get(starts.partition_point(|&at| at < from)).map(|at| at + word.len())
    }
}

/// If a heredoc starts at byte `start`, the byte index just past its terminator word.
fn heredoc_end(command: &str, start: usize, lines: &Lines) -> Option<usize> {
    let b = command.as_bytes();
    if !command[start..].starts_with("<<") || command[start + 2..].starts_with('<') {
        return None;
    }
    let mut i = start + 2;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    while matches!(b.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    let quote = match b.get(i) {
        Some(q @ (b'\'' | b'"')) => {
            i += 1;
            Some(*q)
        }
        _ => None,
    };
    let word_start = i;
    while b.get(i).copied().is_some_and(is_word) {
        i += 1;
    }
    if i == word_start {
        return None;
    }
    let word = &command[word_start..i];
    if let Some(q) = quote {
        if b.get(i) != Some(&q) {
            return None;
        }
        i += 1;
    }
    // The body starts on the next line; the terminator is the first later line that is WORD.
    lines.terminator(word, lines.next_line(i)?)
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
        assert_eq!(strip_heredocs("cat <<-END > f\n\tx && y\n\tEND\nls"), "cat \nls");
        assert_eq!(strip_heredocs("cat <<\"X\"\nbody\nX"), "cat ");
    }

    #[test]
    fn leaves_unterminated_heredocs_and_here_strings() {
        assert_eq!(strip_heredocs("cat <<EOF\nno end"), "cat <<EOF\nno end");
        assert_eq!(strip_heredocs("grep x <<< \"$v\""), "grep x <<< \"$v\"");
    }

    #[test]
    fn terminator_must_be_the_whole_word() {
        assert_eq!(strip_heredocs("cat <<EOF\nEOFX\nEOF\nls"), "cat \nls");
    }
}
