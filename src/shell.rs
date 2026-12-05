//! Just enough shell reading for the guards: split a command line into segments, and drop the text
//! that is data rather than commands (heredoc bodies, quoted strings).

use regex::Regex;
use std::sync::OnceLock;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// Split on `&&`, `||`, `;`, `|` and newlines, the way the guards read a command: each piece is one
/// simple command. Not a shell parser: quotes aren't respected, so strip them first when that matters.
pub fn segments(command: &str) -> Vec<&str> {
    static SEGMENT: OnceLock<Regex> = OnceLock::new();
    re(&SEGMENT, r"&&|\|\||;|\||\n").split(command).collect()
}

/// Replace every quoted string ('...' or "..." with backslash escapes) with `''`.
pub fn strip_quotes(command: &str) -> String {
    static QUOTED: OnceLock<Regex> = OnceLock::new();
    re(&QUOTED, r#"(?s)'[^']*'|"(?:[^"\\]|\\.)*""#).replace_all(command, "''").into_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_shell_operators() {
        assert_eq!(segments("a && b || c; d | e\nf"), vec!["a ", " b ", " c", " d ", " e", "f"]);
    }

    #[test]
    fn strips_quoted_strings() {
        assert_eq!(strip_quotes(r#"git commit -m "fix \"x\"" && echo 'a b'"#), "git commit -m '' && echo ''");
    }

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
