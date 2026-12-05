//! Just enough shell reading for the guards: split a command line into segments, and drop the text
//! that is data rather than commands (heredoc bodies, quoted strings).

use regex::Regex;
use std::sync::OnceLock;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// Split on `&&`, `||`, `;`, `|` and newlines, the way the guards read a command: each piece is one
/// simple command. Not a shell parser: quotes aren't respected, so number them first (`number_quotes`)
/// when that matters.
pub fn segments(command: &str) -> Vec<&str> {
    static SEGMENT: OnceLock<Regex> = OnceLock::new();
    re(&SEGMENT, r"&&|\|\||;|\||\n").split(command).collect()
}

/// `segments`, also split at a lone `&`. Not written yet: the tests come first.
pub fn segments_and_jobs(command: &str) -> Vec<&str> {
    segments(command)
}

/// Replace the Nth quoted string ('...' or "..." with backslash escapes) with `'N'`, and return its
/// text, unquoted the way the shell would, as the Nth item of the list.
pub fn number_quotes(command: &str) -> (String, Vec<String>) {
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    static ESCAPE: OnceLock<Regex> = OnceLock::new();
    let mut texts = Vec::new();
    let stripped = re(&QUOTED, r#"(?s)'[^']*'|"(?:[^"\\]|\\.)*""#).replace_all(command, |caps: &regex::Captures| {
        let inner = &caps[0][1..caps[0].len() - 1];
        texts.push(if caps[0].starts_with('"') {
            re(&ESCAPE, r#"\\([\\"$`])"#).replace_all(inner, "$1").into_owned()
        } else {
            inner.to_string()
        });
        format!("'{}'", texts.len() - 1)
    });
    (stripped.into_owned(), texts)
}

/// The commands the shell runs in `$(...)` and backticks. Not written yet: the tests come first.
pub fn substitutions(_command: &str) -> Vec<&str> {
    Vec::new()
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
    fn splits_on_shell_operators() {
        assert_eq!(segments("a && b || c; d | e\nf"), vec!["a ", " b ", " c", " d ", " e", "f"]);
    }

    #[test]
    fn splits_background_jobs_only_when_asked() {
        // no_merge reads segments with the quotes still in: an `&` in a quoted path mustn't split it.
        assert_eq!(segments("cd 'R&D' & b"), vec!["cd 'R&D' & b"]);
        assert_eq!(segments_and_jobs("a && b & c 2>&1 &>> f <&3 & d"), vec!["a ", " b ", " c 2>&1 &>> f <&3 ", " d"]);
    }

    #[test]
    fn finds_the_commands_the_shell_substitutes() {
        assert_eq!(substitutions("x=$(a b) && echo \"$(c)\" `d`"), vec!["a b", "c", "d"]);
        assert_eq!(substitutions("x=$(a $(b) \"$(c)\")"), vec!["a $(b) \"$(c)\""]);
        assert_eq!(substitutions("echo '$(a)' \"\\$(b) \\`c\\`\" \\$(d)"), Vec::<&str>::new());
        assert_eq!(substitutions("x=$(echo \")\" ')' (a))"), vec!["echo \")\" ')' (a)"]);
    }

    #[test]
    fn finds_substitutions_in_heredocs_with_an_unquoted_delimiter_only() {
        assert_eq!(substitutions("cat <<EOF\n$(a) `b`\nEOF"), vec!["a", "b"]);
        assert_eq!(substitutions("cat <<'EOF'\n$(a)\nEOF\ncat <<\"E\"\n$(b)\nE\ncat <<\\E\n$(c)\nE"), Vec::<&str>::new());
        let message = "echo \"$(cat <<'EOF'\nit's $(a) (b\nEOF\n)\" && $(c)";
        assert_eq!(substitutions(message), vec!["cat <<'EOF'\nit's $(a) (b\nEOF\n", "c"]);
    }

    #[test]
    fn numbers_quoted_strings() {
        let (stripped, texts) = number_quotes(r#"git commit -m "fix \"x\" \$y" && echo 'a "b"'"#);
        assert_eq!(stripped, "git commit -m '0' && echo '1'");
        assert_eq!(texts, vec![r#"fix "x" $y"#, r#"a "b""#]);
    }

    #[test]
    fn strips_heredoc_bodies() {
        let cmd = "git commit -F - <<'EOF'\nmake the build pass\nEOF\ngit push";
        assert_eq!(strip_heredocs(cmd), "git commit -F - \ngit push");
        assert_eq!(strip_heredocs("cat <<-END > f\n\tx && y\n\tEND\nls"), "cat  > f\nls");
        assert_eq!(strip_heredocs("cat <<\"X\"\nbody\nX"), "cat ");
    }

    #[test]
    fn leaves_unterminated_heredocs_and_here_strings() {
        assert_eq!(strip_heredocs("cat <<EOF\nno end"), "cat <<EOF\nno end");
        assert_eq!(strip_heredocs("grep x <<< \"$v\""), "grep x <<< \"$v\"");
        assert_eq!(strip_heredocs("grep x <<< \"v\"\nv"), "grep x <<< \"v\"\nv");
    }

    #[test]
    fn terminator_must_be_the_whole_word() {
        assert_eq!(strip_heredocs("cat <<EOF\nEOFX\nEOF\nls"), "cat \nls");
    }
}
