//! Programs that run another command: `sudo make`, `timeout 60 cargo test`, `bash -c '...'`. The shell
//! walk peels them off a simple command to find what it runs.

use std::collections::BTreeMap;

use crate::shell::Word;

/// A program that runs the command given after its options (`sudo -u bob make`).
struct Runner {
    names: &'static [&'static str],
    short_with_value: &'static str,
    long_with_value: &'static [&'static str],
    operands: usize,
}

const RUNNERS: &[Runner] = &[
    Runner { names: &["nohup", "setsid", "exec", "builtin"], short_with_value: "a", long_with_value: &[], operands: 0 },
    Runner { names: &["time"], short_with_value: "fo", long_with_value: &["format", "output"], operands: 0 },
    Runner {
        names: &["sudo", "doas"],
        short_with_value: "ughpCDrtTUR",
        long_with_value: &["user", "group", "host", "prompt", "close-from", "chdir", "role", "type", "command-timeout", "other-user", "chroot"],
        operands: 0,
    },
    Runner { names: &["env"], short_with_value: "uCSP", long_with_value: &["unset", "chdir", "split-string"], operands: 0 },
    Runner { names: &["stdbuf"], short_with_value: "ioe", long_with_value: &["input", "output", "error"], operands: 0 },
    Runner { names: &["ionice"], short_with_value: "cnpPu", long_with_value: &["class", "classdata", "pid", "pgid", "uid"], operands: 0 },
    Runner { names: &["nice"], short_with_value: "n", long_with_value: &["adjustment"], operands: 0 },
    Runner { names: &["timeout"], short_with_value: "sk", long_with_value: &["signal", "kill-after"], operands: 1 },
    Runner {
        names: &["xargs"],
        short_with_value: "adEILnPs",
        long_with_value: &["arg-file", "delimiter", "eof", "replace", "max-lines", "max-args", "max-procs", "max-chars"],
        operands: 0,
    },
    Runner { names: &["command"], short_with_value: "", long_with_value: &[], operands: 0 },
    // `taskset 0x3 make`, `taskset -c 0-3 make`: the CPU mask or list is the operand.
    Runner { names: &["taskset"], short_with_value: "", long_with_value: &[], operands: 1 },
    // `flock /tmp/lock make`, and `flock /tmp/lock -c 'make'` (read in `peel`).
    Runner { names: &["flock"], short_with_value: "wE", long_with_value: &["timeout", "conflict-exit-code"], operands: 1 },
    Runner { names: &["shhtack-run"], short_with_value: "", long_with_value: &[], operands: 0 },
];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh"];

/// What a simple command runs once the runners in front of it are peeled off.
pub enum Runs {
    /// A program and its arguments.
    Program(Vec<Word>),
    /// A script another shell reads: `bash -c '...'`.
    Script(String),
    /// A script this shell reads, so what it sets stays set: `eval '...'`.
    Eval(String),
    /// Commands it runs, each with runners of its own to peel: `find . -exec sh -c '...' {} +`.
    Commands(Vec<Vec<Word>>),
    /// Nothing known: `command -v make`, or a variable that may be empty.
    Unknown,
}

/// `words`, run in a shell whose known variables are `vars`: the runners peeled off it (their file names,
/// outermost first) and what it runs.
/// `stdin` is the text fed to it, when that's known.
pub fn peel(words: &[Word], vars: &BTreeMap<String, String>, stdin: Option<&str>) -> (Vec<String>, Runs) {
    let mut runners = Vec::new();
    let mut words = words;
    loop {
        let Some(first) = words.first() else { return (runners, Runs::Unknown) };
        if let Some(var) = &first.lone_var {
            if vars.get(var).is_some_and(|text| file_name(text) == "shhtack-run") {
                runners.push("shhtack-run".into());
                words = &words[1..];
                continue;
            }
            // `c=cargo; $c test` runs what the variable was set to, when that's text with no expansions.
            // The words after it are still read on their own: `W=/x/bin/foo; $W cargo test` may run them.
            if let Some(text) = vars.get(var).filter(|text| !text.contains(['$', '`'])) {
                let named: Vec<Word> = if first.has_quotes {
                    vec![Word { text: text.clone(), ..Word::default() }]
                } else {
                    text.split_whitespace().map(|t| Word { text: t.to_string(), ..Word::default() }).collect()
                };
                let mut commands = vec![[named, words[1..].to_vec()].concat()];
                if words.get(1).is_some_and(|next| !next.has_quotes) {
                    commands.push(words[1..].to_vec());
                }
                return (runners, Runs::Commands(commands));
            }
            // `$X make` runs make when X is empty; a quoted word after it may be an argument.
            words = &words[1..];
            match words.first() {
                Some(next) if !next.has_quotes => continue,
                _ => return (runners, Runs::Unknown),
            }
        }
        let name = file_name(&first.text);
        if let Some(runs) = runs_a_script(name, &words[1..]) {
            runners.push(name.to_string());
            return (runners, runs);
        }
        if let Some(runner) = RUNNERS.iter().find(|r| r.names.contains(&name)) {
            if name == "command" && words[1..].iter().take_while(|w| w.text.starts_with('-')).any(|w| w.text.contains(['v', 'V'])) {
                return (runners, Runs::Unknown);
            }
            if name == "taskset" && words[1..].iter().take_while(|w| w.text.starts_with('-')).any(|w| w.text == "--pid" || (!w.text.starts_with("--") && w.text.contains('p'))) {
                return (runners, Runs::Unknown);
            }
            runners.push(name.to_string());
            let mut rest = after_options(&words[1..], runner);
            if name == "flock" && rest.first().is_some_and(|w| w.text == "-c" || w.text == "--command") {
                return (runners, rest.get(1).map_or(Runs::Unknown, |w| Runs::Script(w.text.clone())));
            }
            if name == "env" {
                while rest.first().is_some_and(|w| w.lone_var.is_none() && is_assignment(&w.text)) {
                    rest = &rest[1..];
                }
            }
            words = rest;
            continue;
        }
        if name == "eval" {
            runners.push(name.to_string());
            let args: Vec<&str> = words[1..].iter().map(|w| w.text.as_str()).collect();
            return (runners, Runs::Eval(args.join(" ")));
        }
        if matches!(name, "source" | ".") {
            if let Some(text) = words.get(1).and_then(|w| w.file_text.clone()) {
                runners.push(name.to_string());
                return (runners, Runs::Eval(text));
            }
        }
        if SHELLS.contains(&name) {
            let script = match shell_script(&words[1..]) {
                ShellScript::Command(word) => Some(word.text.clone()),
                ShellScript::File(word) => word.file_text.clone(),
                ShellScript::Stdin => stdin.map(str::to_string),
            };
            if let Some(script) = script {
                runners.push(name.to_string());
                return (runners, Runs::Script(script));
            }
        }
        return (runners, Runs::Program(words.to_vec()));
    }
}

/// The programs that hand their arguments to a shell, or run several commands: `watch 'make'`,
/// `script -c 'make'`, `nix-shell --run 'make'`, `env -S 'make -j8'`, `parallel 'make' ::: a`,
/// `find . -exec make {} +`, `flock -c 'make' /tmp/lock`, `ssh host 'make'`, `su -c 'make'`.
fn runs_a_script(name: &str, args: &[Word]) -> Option<Runs> {
    let text = |words: &[Word]| words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    match name {
        // watch runs `sh -c` on its arguments joined.
        "watch" => {
            let runner = Runner { names: &[], short_with_value: "nq", long_with_value: &["interval", "equexit"], operands: 0 };
            Some(Runs::Script(text(after_options(args, &runner))))
        }
        "parallel" => {
            let runner = Runner {
                names: &[],
                short_with_value: "adEIjPLnNsCSJ",
                long_with_value: &[
                    "arg-file", "arg-file-sep", "arg-sep", "basefile", "bf", "bin", "block", "block-size", "block-timeout", "bt",
                    "colsep", "delay", "delimiter", "env", "filter", "group-by", "halt-on-error", "halt", "header", "jobs",
                    "max-procs", "jl", "joblog", "limit", "load", "max-args", "max-replace-args", "max-chars", "memfree",
                    "memsuspend", "nice", "profile", "results", "res", "retries", "return", "sshlogin", "workdir", "wd",
                ],
                operands: 0,
            };
            let command = after_options(args, &runner);
            let end = command.iter().position(|w| w.text.starts_with(":::")).unwrap_or(command.len());
            Some(Runs::Script(text(&command[..end])))
        }
        "find" => {
            let mut commands = Vec::new();
            let mut rest = args;
            while let Some(at) = rest.iter().position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")) {
                rest = &rest[at + 1..];
                let end = rest.iter().position(|w| w.text == ";" || w.text == "+").unwrap_or(rest.len());
                commands.push(rest[..end].to_vec());
                rest = &rest[end..];
            }
            Some(Runs::Commands(commands))
        }
        "script" | "nix-shell" | "flock" => {
            let flags: &[&str] = match name {
                "script" => &["-c", "--command"],
                "nix-shell" => &["--run", "--command"],
                _ => &["-c", "--command"],
            };
            // flock's own options come before its lock file; what follows the file is the command's.
            let options = if name == "flock" { args.iter().take_while(|w| w.text.starts_with('-')).count() } else { args.len() };
            let at = args[..options]
                .iter()
                .position(|w| flags.contains(&w.text.as_str()) || (name == "script" && w.text.starts_with('-') && !w.text.starts_with("--") && w.text.ends_with('c')))?;
            Some(args.get(at + 1).map_or(Runs::Unknown, |w| Runs::Script(w.text.clone())))
        }
        // The remote shell runs ssh's command words joined, and su's `-c` string.
        "ssh" => {
            let runner = Runner { names: &[], short_with_value: "BbcDEeFIiJLlmOoPpQRSWw", long_with_value: &[], operands: 1 };
            Some(Runs::Script(text(after_options(args, &runner))))
        }
        "su" | "runuser" => {
            let at = args.iter().position(|w| w.text == "-c" || w.text == "--command")?;
            Some(args.get(at + 1).map_or(Runs::Unknown, |w| Runs::Script(w.text.clone())))
        }
        "env" => {
            let at = args.iter().take_while(|w| w.text.starts_with('-')).position(|w| w.text.starts_with("-S") || w.text.starts_with("--split-string"))?;
            let option = args[at].text.as_str();
            let (split, rest) = match option.strip_prefix("--split-string=").or_else(|| option.strip_prefix("-S").filter(|s| !s.is_empty())) {
                Some(value) => (value.to_string(), &args[at + 1..]),
                None => (args.get(at + 1).map_or(String::new(), |w| w.text.clone()), args.get(at + 2..).unwrap_or_default()),
            };
            Some(Runs::Script(format!("{split} {}", text(rest))))
        }
        _ => None,
    }
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The words after a runner's options and operands.
fn after_options<'a>(words: &'a [Word], runner: &Runner) -> &'a [Word] {
    let mut i = 0;
    while let Some(word) = words.get(i) {
        let text = word.text.as_str();
        if word.lone_var.is_some() || !text.starts_with('-') || text == "-" {
            break;
        }
        if text == "--" {
            i += 1;
            break;
        }
        i += if takes_next_word(text, runner) { 2 } else { 1 };
    }
    words.get(i + runner.operands..).unwrap_or_default()
}

/// `-u bob` and `--user bob`, not `-ubob` or `--user=bob`.
fn takes_next_word(option: &str, runner: &Runner) -> bool {
    match option.strip_prefix("--") {
        Some(long) => runner.long_with_value.contains(&long),
        None => option[1..].char_indices().find(|(_, c)| runner.short_with_value.contains(*c)).is_some_and(|(at, c)| 1 + at + c.len_utf8() == option.len()),
    }
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// Where a shell reads its script from.
enum ShellScript<'a> {
    /// `bash -c 'make'`
    Command(&'a Word),
    /// `bash script.sh`, `bash <(echo make)`
    File(&'a Word),
    /// `bash`, `bash -s`
    Stdin,
}

fn shell_script(args: &[Word]) -> ShellScript<'_> {
    let (mut has_c, mut has_s) = (false, false);
    let mut i = 0;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()) {
        if text == "--" {
            i += 1;
            break;
        } else if text.starts_with("--") {
            i += if text == "--rcfile" || text == "--init-file" { 2 } else { 1 };
        } else if text.len() > 1 && (text.starts_with('-') || text.starts_with('+')) {
            has_c |= text.contains('c');
            has_s |= text.contains('s');
            i += if text.ends_with(['o', 'O']) { 2 } else { 1 };
        } else {
            break;
        }
    }
    match args.get(i) {
        Some(word) if has_c => ShellScript::Command(word),
        Some(word) if !has_s => ShellScript::File(word),
        _ => ShellScript::Stdin,
    }
}

/// What a program prints, when that's fixed text: `echo make`, `printf 'cargo test\n'`, `cat <<EOF`.
pub fn printed(words: &[Word], stdin: Option<&str>) -> Option<String> {
    let args = || words[1..].iter().map(|w| w.text.as_str());
    match file_name(&words[0].text) {
        "echo" => Some(args().filter(|a| !matches!(*a, "-n" | "-e" | "-E" | "-ne" | "-en")).collect::<Vec<_>>().join(" ")),
        "printf" => Some(args().collect::<Vec<_>>().join(" ").replace("\\n", "\n")),
        "cat" if words.len() == 1 => stdin.map(str::to_string),
        _ => None,
    }
}
