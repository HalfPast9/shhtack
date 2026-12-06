//! Shell reading for the guards: the simple commands bash would run for a command line (read with
//! brush-parser, a bash-compatible parser), heredoc bodies dropped from the text, and Python's shlex.split.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use brush_parser::ast;
use brush_parser::word::{Parameter, ParameterExpr, WordPiece, WordPieceWithSource};
use brush_parser::{ParseError, ParserOptions, TokenizerError};

/// One word of a simple command after quote removal. Expansions keep their source text (`$W`), except
/// that a command substitution reads `$(…)`.
#[derive(Debug, Default)]
pub struct Word {
    pub text: String,
    /// The variable, when the whole word is one (`$W`, `${W}`, `"$W"`).
    pub var: Option<String>,
    /// Some part of the word was quoted.
    pub quoted: bool,
}

/// A simple command bash may run: its `NAME=value` assignments and its words.
#[derive(Debug, Default)]
pub struct SimpleCommand {
    pub assignments: Vec<(String, Word)>,
    pub words: Vec<Word>,
}

/// How long reading may take: brush-parser backtracks exponentially on some malformed input (30 unclosed
/// `(` take seconds), and a guard that doesn't answer lets the command through.
const READ_TIME: Duration = Duration::from_secs(2);
/// Stack for each bracket or compound keyword. brush-parser recurses once per nesting level, so input
/// nested past the default 8 MiB stack would overflow it and abort, letting the command through. A
/// release build needs under 6 KiB a level (measured at 20,000 levels of each compound command); test
/// builds need more.
const STACK_PER_OPENER: usize = 16 << 10;
const MAX_STACK: usize = 1 << 30;

/// Every simple command bash would run for `script`, in order, including those in `$(...)`, backticks,
/// `<(...)`, unquoted heredoc bodies, compound commands and function bodies. Comments, single-quoted text,
/// quoted-delimiter heredoc bodies and arithmetic are data. Err says why the script couldn't be read:
/// bash refuses it too, or it's too deeply nested or too slow to read.
pub fn commands(script: &str) -> Result<Vec<SimpleCommand>, String> {
    let openers = script.bytes().filter(|b| b"({[`".contains(b)).count()
        + script
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| matches!(*w, "if" | "while" | "until" | "for" | "case" | "select" | "coproc" | "function"))
            .count();
    let stack = (8 << 20) + openers.saturating_mul(STACK_PER_OPENER);
    if stack > MAX_STACK {
        return Err("it's too large to check".into());
    }
    let (send, receive) = mpsc::channel();
    let script = script.to_string();
    thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut walk = Walk::default();
            let _ = send.send(walk.script(&script).map(|()| walk.out));
        })
        .map_err(|e| format!("it couldn't start reading it ({e})"))?;
    receive.recv_timeout(READ_TIME).unwrap_or_else(|_| Err("it took too long to read".into()))
}

fn options() -> ParserOptions {
    ParserOptions::default()
}

#[derive(Default)]
struct Walk {
    out: Vec<SimpleCommand>,
}

impl Walk {
    fn script(&mut self, script: &str) -> Result<(), String> {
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
        program.complete_commands.iter().try_for_each(|list| self.list(list))
    }

    fn list(&mut self, list: &ast::CompoundList) -> Result<(), String> {
        for ast::CompoundListItem(and_or, _) in &list.0 {
            self.pipeline(&and_or.first)?;
            for next in &and_or.additional {
                let (ast::AndOr::And(p) | ast::AndOr::Or(p)) = next;
                self.pipeline(p)?;
            }
        }
        Ok(())
    }

    fn pipeline(&mut self, p: &ast::Pipeline) -> Result<(), String> {
        p.seq.iter().try_for_each(|c| self.command(c))
    }

    fn command(&mut self, c: &ast::Command) -> Result<(), String> {
        match c {
            ast::Command::Simple(s) => self.simple(s),
            ast::Command::Compound(cc, redirects) => {
                redirects.iter().flat_map(|r| &r.0).try_for_each(|io| self.redirect(io))?;
                self.compound(cc)
            }
            ast::Command::Function(f) => {
                f.body.1.iter().flat_map(|r| &r.0).try_for_each(|io| self.redirect(io))?;
                self.compound(&f.body.0)
            }
        }
    }

    fn compound(&mut self, cc: &ast::CompoundCommand) -> Result<(), String> {
        use ast::CompoundCommand as C;
        match cc {
            C::Arithmetic(a) => self.arithmetic(&a.expr),
            C::ArithmeticForClause(f) => {
                for e in [&f.initializer, &f.condition, &f.updater].into_iter().flatten() {
                    self.arithmetic(e)?;
                }
                self.list(&f.body.list)
            }
            C::BraceGroup(b) => self.list(&b.list),
            C::Subshell(s) => self.list(&s.list),
            C::ForClause(f) => {
                for w in f.values.iter().flatten() {
                    self.word(w)?;
                }
                self.list(&f.body.list)
            }
            C::CaseClause(c) => {
                self.word(&c.value)?;
                for item in &c.cases {
                    for p in &item.patterns {
                        self.word(p)?;
                    }
                    if let Some(cmd) = &item.cmd {
                        self.list(cmd)?;
                    }
                }
                Ok(())
            }
            C::IfClause(i) => {
                self.list(&i.condition)?;
                self.list(&i.then)?;
                for e in i.elses.iter().flatten() {
                    if let Some(c) = &e.condition {
                        self.list(c)?;
                    }
                    self.list(&e.body)?;
                }
                Ok(())
            }
            C::WhileClause(w) | C::UntilClause(w) => {
                self.list(&w.0)?;
                self.list(&w.1.list)
            }
            C::Coprocess(c) => self.command(&c.body),
            C::ExtendedTest(t) => self.test(&t.expr),
        }
    }

    fn test(&mut self, e: &ast::ExtendedTestExpr) -> Result<(), String> {
        use ast::ExtendedTestExpr as E;
        match e {
            E::And(a, b) | E::Or(a, b) => {
                self.test(a)?;
                self.test(b)
            }
            E::Not(a) | E::Parenthesized(a) => self.test(a),
            E::UnaryTest(_, w) => self.word(w).map(drop),
            E::BinaryTest(_, a, b) => {
                self.word(a)?;
                self.word(b).map(drop)
            }
        }
    }

    fn redirect(&mut self, io: &ast::IoRedirect) -> Result<(), String> {
        match io {
            ast::IoRedirect::File(_, _, target) => match target {
                ast::IoFileRedirectTarget::Filename(w) | ast::IoFileRedirectTarget::Duplicate(w) => self.word(w).map(drop),
                ast::IoFileRedirectTarget::ProcessSubstitution(_, s) => self.list(&s.list),
                ast::IoFileRedirectTarget::Fd(_) => Ok(()),
            },
            // A body whose delimiter was quoted is data; otherwise its expansions run.
            ast::IoRedirect::HereDocument(_, doc) if doc.requires_expansion => {
                let pieces = brush_parser::word::parse_heredoc(&doc.doc.value, &options()).map_err(|e| e.to_string())?;
                self.pieces(&pieces, &doc.doc.value, &mut Word::default())
            }
            ast::IoRedirect::HereDocument(..) => Ok(()),
            ast::IoRedirect::HereString(_, w) | ast::IoRedirect::OutputAndError(w, _) => self.word(w).map(drop),
        }
    }

    fn simple(&mut self, s: &ast::SimpleCommand) -> Result<(), String> {
        let mut simple = SimpleCommand::default();
        for item in s.prefix.iter().flat_map(|p| &p.0) {
            self.item(item, &mut simple, true)?;
        }
        if let Some(w) = &s.word_or_name {
            let word = self.word(w)?;
            simple.words.push(word);
        }
        for item in s.suffix.iter().flat_map(|p| &p.0) {
            self.item(item, &mut simple, false)?;
        }
        self.out.push(simple);
        Ok(())
    }

    /// An assignment before the command name sets a variable; after it (`export W=...`) it's also an
    /// argument.
    fn item(&mut self, item: &ast::CommandPrefixOrSuffixItem, simple: &mut SimpleCommand, before_name: bool) -> Result<(), String> {
        use ast::CommandPrefixOrSuffixItem as I;
        match item {
            I::IoRedirect(io) => self.redirect(io),
            I::Word(w) => {
                let word = self.word(w)?;
                simple.words.push(word);
                Ok(())
            }
            I::AssignmentWord(a, w) => {
                let value = match &a.value {
                    ast::AssignmentValue::Scalar(v) => self.word(v)?,
                    ast::AssignmentValue::Array(items) => {
                        for (k, v) in items {
                            if let Some(k) = k {
                                self.word(k)?;
                            }
                            self.word(v)?;
                        }
                        Word::default()
                    }
                };
                let (ast::AssignmentName::VariableName(name) | ast::AssignmentName::ArrayElementName(name, _)) = &a.name;
                if !before_name {
                    let arg = self.word(w)?;
                    simple.words.push(Word { var: None, ..arg });
                }
                simple.assignments.push((name.clone(), value));
                Ok(())
            }
            I::ProcessSubstitution(_, sub) => self.list(&sub.list),
        }
    }

    fn word(&mut self, w: &ast::Word) -> Result<Word, String> {
        let pieces = brush_parser::word::parse(&w.value, &options()).map_err(|e| e.to_string())?;
        let mut word = Word::default();
        self.pieces(&pieces, &w.value, &mut word)?;
        let inner = match pieces.as_slice() {
            [p] => match &p.piece {
                WordPiece::DoubleQuotedSequence(inner) => inner.as_slice(),
                _ => pieces.as_slice(),
            },
            _ => &[],
        };
        word.var = match inner {
            [p] => match &p.piece {
                WordPiece::ParameterExpansion(ParameterExpr::Parameter { parameter: Parameter::Named(n), indirect: false }) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        };
        Ok(word)
    }

    /// Append the pieces' text to `word`, and read the commands in their substitutions.
    fn pieces(&mut self, pieces: &[WordPieceWithSource], src: &str, word: &mut Word) -> Result<(), String> {
        for p in pieces {
            let source = src.get(p.start_index..p.end_index).unwrap_or("");
            match &p.piece {
                WordPiece::Text(t) => word.text.push_str(t),
                WordPiece::SingleQuotedText(t) | WordPiece::AnsiCQuotedText(t) => {
                    word.quoted = true;
                    word.text.push_str(t);
                }
                WordPiece::DoubleQuotedSequence(inner) | WordPiece::GettextDoubleQuotedSequence(inner) => {
                    word.quoted = true;
                    self.pieces(inner, src, word)?;
                }
                WordPiece::EscapeSequence(e) => word.text.push_str(e.strip_prefix('\\').unwrap_or(e)),
                // Its output isn't known, and its source isn't the word's text: a commit message read
                // from a heredoc there would read as commands.
                WordPiece::CommandSubstitution(s) | WordPiece::BackquotedCommandSubstitution(s) => {
                    word.text.push_str("$(…)");
                    self.script(s)?;
                }
                WordPiece::ParameterExpansion(e) => {
                    word.text.push_str(source);
                    // `${x:-$(cmd)}`: the default can run a command.
                    let inner = match e {
                        ParameterExpr::UseDefaultValues { default_value: v, .. }
                        | ParameterExpr::AssignDefaultValues { default_value: v, .. }
                        | ParameterExpr::UseAlternativeValue { alternative_value: v, .. } => v.as_deref(),
                        _ => None,
                    };
                    if let Some(v) = inner {
                        let pieces = brush_parser::word::parse(v, &options()).map_err(|e| e.to_string())?;
                        self.pieces(&pieces, v, &mut Word::default())?;
                    }
                }
                WordPiece::ArithmeticExpression(e) => {
                    word.text.push_str(source);
                    self.arithmetic(e)?;
                }
                WordPiece::TildeExpansion(_) => word.text.push_str(source),
            }
        }
        Ok(())
    }

    /// Arithmetic is data (`$((make+1))`), except the substitutions in it.
    fn arithmetic(&mut self, e: &ast::UnexpandedArithmeticExpr) -> Result<(), String> {
        let pieces = brush_parser::word::parse_heredoc(&e.value, &options()).map_err(|e| e.to_string())?;
        self.pieces(&pieces, &e.value, &mut Word::default())
    }
}

/// Remove heredocs: from `<<WORD` (or `<<-WORD`, `<<'WORD'`, `<<"WORD"`) through the line where WORD
/// ends the body. The body is stdin data (a commit message, a PR description), not commands. A heredoc
/// with no terminator is left alone.
pub fn strip_heredocs(command: &str) -> String {
    let bytes = command.as_bytes();
    let mut out = String::with_capacity(command.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = heredoc_end(command, i) {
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

/// If a heredoc starts at byte `start`, the byte index just past its terminator word.
fn heredoc_end(command: &str, start: usize) -> Option<usize> {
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
    let mut line_start = command[i..].find('\n')? + i + 1;
    loop {
        let line_end = command[line_start..].find('\n').map_or(command.len(), |n| line_start + n);
        let line = &command[line_start..line_end];
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix(word) {
            if !rest.bytes().next().is_some_and(is_word) {
                return Some(line_start + (line.len() - trimmed.len()) + word.len());
            }
        }
        if line_end >= command.len() {
            return None;
        }
        line_start = line_end + 1;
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
