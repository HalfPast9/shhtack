//! Programs and builtins that run another command or a command line: `sudo make`, `timeout 60 cargo
//! test`, `bash -c '...'`, `su -c '...'`, `trap '...' EXIT`. The shell walk peels them off a simple
//! command to find what it runs. Options are read as getopt reads them: clusters (`-lc`), a value in the
//! same word or the next (`-c'cmd'`, `-c cmd`), and long options by any unique prefix (`--comm`).

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::shell::Word;

/// What a runner's operands, once its options and the `operands` before them are read, are.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// A command and its arguments: `sudo make -j8`.
    Command,
    /// A command line a shell runs, the operands joined with spaces: `watch make -j8`, `ssh box make`.
    Joined,
    /// Nothing that can be read: `su bob` starts a shell reading the terminal.
    Nothing,
    /// A command line this shell runs, the operands joined: `eval`.
    Eval,
    /// A file this shell reads: `source f`, `. /dev/stdin`.
    Source,
    /// A shell: `bash -c '...'`, `bash file`, `bash` reading stdin.
    Shell,
    /// `trap 'action' SIGNAL...`.
    Trap,
    /// `mapfile -C callback`: the callback runs in this shell.
    Callback,
    /// `xargs cmd`: the command, with stdin's words after it.
    Xargs,
    /// `parallel cmd ::: args`: the command line once per argument.
    Parallel,
    /// `find ... -exec cmd {} +`.
    Find,
    /// tmux's command list: commands split at `;`, each read by its entry in TMUX_COMMANDS.
    Tmux,
    /// GNU screen, which reads its options its own way: `screen [-opts] [cmd [args]]`, `screen -X stuff text`.
    Screen,
    /// `tmux send-keys`: the keys typed into a pane, which its shell reads as a command line.
    Keys,
}

/// A program or builtin that runs something else, and how to read its options.
struct Runner {
    names: &'static [&'static str],
    /// getopt's optstring: a letter, `:` after one that takes a value, `::` after one whose value is
    /// only ever in the same word.
    short: &'static str,
    /// Long options: `name=` takes a value, `name?` only after `=`, `name` none.
    long: &'static [&'static str],
    /// GNU getopt's default: options may come after operands (`su bob -c cmd`).
    permute: bool,
    /// Operands before what it runs: `timeout 60`, `flock file`, `ssh host`.
    operands: usize,
    /// Options whose value is a command line a shell runs: `su -c`, `script --command`.
    script: &'static [&'static str],
    /// Options with which it runs nothing: `sudo -l`, `command -v`, `taskset -p`.
    nothing: &'static [&'static str],
    then: Then,
}

const SUDO_LONG: &[&str] = &[
    "askpass", "background", "bell", "close-from=", "chdir=", "preserve-env?", "edit", "group=", "set-home", "help", "host=",
    "login", "remove-timestamp", "reset-timestamp", "list", "non-interactive", "preserve-groups", "prompt=", "chroot=", "role=",
    "stdin", "shell", "type=", "command-timeout=", "other-user=", "user=", "version", "validate",
];
const SU_LONG: &[&str] = &[
    "command=", "session-command=", "fast", "group=", "supp-group=", "login", "preserve-environment", "pty", "no-pty", "shell=",
    "whitelist-environment=", "help", "version", "user=",
];
const PARALLEL_LONG: &[&str] = &[
    "arg-file=", "arg-file-sep=", "arg-sep=", "basefile=", "bf=", "bin=", "block=", "block-size=", "block-timeout=", "bt=", "colsep=",
    "delay=", "delimiter=", "env=", "filter=", "group-by=", "halt-on-error=", "halt=", "header=", "jobs=", "max-procs=", "jl=",
    "joblog=", "limit=", "load=", "max-args=", "max-replace-args=", "max-chars=", "memfree=", "memsuspend=", "nice=", "profile=",
    "results=", "res=", "retries=", "return=", "sshlogin=", "workdir=", "wd=", "tagstring=", "timeout=", "termseq=", "tmpdir=",
    "transfer-file=", "tf=", "sshloginfile=", "slf=", "dry-run", "keep-order", "line-buffer", "null", "pipe", "quote", "tag",
    "ungroup", "verbose", "xargs", "will-cite", "bar", "progress", "eta",
];

/// Sources: `--help` and the man pages of util-linux 2.39 (su, runuser, script, flock, ionice, taskset,
/// setsid), procps watch, uutils coreutils (env, timeout, nice, stdbuf, nohup), GNU findutils xargs,
/// sudo-rs 0.2.8, bash 5.2's builtins, GNU parallel's man page, tmux 3.8's tmux.c (its own non-permuting
/// getopt, per configure.ac) and GNU screen 4.9.1's screen.c.
const RUNNERS: &[Runner] = &[
    Runner { names: &["nohup"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["setsid"], short: "cfw", long: &["ctty", "fork", "wait"], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["exec"], short: "a:cl", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["builtin"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // bash's `time -p -- cmd`: brush-parser reads `time -p` and leaves the `--` as the first word.
    Runner { names: &["--"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["time"],
        short: "f:o:apqvV",
        long: &["format=", "output=", "append", "portability", "quiet", "verbose", "help", "version"],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["sudo", "doas"],
        short: "a:AbBC:D:Eeg:Hh::iKklLnPp:R:r:SsT:t:U:u:Vv",
        long: SUDO_LONG,
        permute: false,
        operands: 0,
        script: &[],
        // -k with a command runs it: sudo-rs's man page.
        nothing: &["-l", "--list", "-e", "--edit", "-v", "--validate", "-K", "--remove-timestamp"],
        then: Then::Command,
    },
    Runner {
        names: &["env"],
        short: "u:C:S:P:a:f:iv0",
        long: &[
            "unset=", "chdir=", "split-string=", "argv0=", "file=", "ignore-environment", "null", "debug", "block-signal?",
            "default-signal?", "ignore-signal?", "list-signal-handling", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["stdbuf"], short: "i:o:e:", long: &["input=", "output=", "error="], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["ionice"],
        short: "c:n:p:P:u:t",
        long: &["class=", "classdata=", "pid=", "pgid=", "uid=", "ignore"],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &["-p", "--pid", "-P", "--pgid", "-u", "--uid"],
        then: Then::Command,
    },
    Runner { names: &["nice"], short: "n:", long: &["adjustment="], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["timeout"],
        short: "fk:ps:v",
        long: &["foreground", "kill-after=", "preserve-status", "signal=", "verbose"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["xargs"],
        short: "0a:d:E:e::I:i::L:l::n:oP:prs:tx",
        long: &[
            "null", "arg-file=", "delimiter=", "eof?", "replace?", "max-lines=", "max-args=", "open-tty", "max-procs=", "interactive",
            "process-slot-var=", "no-run-if-empty", "max-chars=", "show-limits", "verbose", "exit", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &["--show-limits"],
        then: Then::Xargs,
    },
    Runner { names: &["command"], short: "pvV", long: &[], permute: false, operands: 0, script: &[], nothing: &["-v", "-V"], then: Then::Command },
    // `taskset 0x3 make`, `taskset -c 0-3 make`: the CPU mask or list is the operand.
    Runner {
        names: &["taskset"],
        short: "apc",
        long: &["all-tasks", "pid", "cpu-list"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &["-p", "--pid"],
        then: Then::Command,
    },
    // `flock [options] file command...` or `flock [options] file -c 'command line'`.
    Runner {
        names: &["flock"],
        short: "sexnoFuw:E:hV",
        long: &["shared", "exclusive", "unlock", "nonblock", "close", "no-fork", "wait=", "timeout=", "conflict-exit-code=", "fcntl", "verbose"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["shhtack-run"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // watch runs `sh -c` on its arguments joined.
    Runner {
        names: &["watch"],
        short: "bcCd::eghq:n:prtwxv",
        long: &[
            "beep", "color", "no-color", "differences?", "errexit", "chgexit", "equexit=", "interval=", "precise", "no-rerun", "no-title",
            "no-wrap", "exec", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Joined,
    },
    // The remote shell runs ssh's command words joined.
    Runner {
        names: &["ssh"],
        short: "46AaB:b:Cc:D:E:e:F:fGgI:i:J:KkL:l:m:MNnO:o:p:P:qQ:R:S:sTtVvW:w:XxYy",
        long: &[],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Joined,
    },
    // Without -c, su starts a shell reading the terminal; `runuser -u bob -- cmd` runs cmd itself.
    Runner {
        names: &["su", "runuser"],
        short: "c:fg:G:lmpPTs:hVw:u:",
        long: SU_LONG,
        permute: true,
        operands: 0,
        script: &["-c", "--command", "--session-command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["script"],
        short: "I:O:B:T:t::m:ac:efE:o:qhV",
        long: &[
            "log-in=", "log-out=", "log-io=", "log-timing=", "timing?", "logging-format=", "append", "command=", "return", "flush", "force",
            "echo=", "output-limit=", "quiet", "help", "version",
        ],
        permute: true,
        operands: 0,
        script: &["-c", "--command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["nix-shell"],
        short: "A:I:pi:",
        long: &["run=", "command=", "attr=", "include=", "packages", "pure", "keep=", "expr", "option="],
        permute: true,
        operands: 0,
        script: &["--run", "--command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["tmux"],
        short: "2c:CDdf:hlL:NqS:T:uUvV",
        long: &[],
        permute: false,
        operands: 0,
        script: &["-c"],
        nothing: &["-V"],
        then: Then::Tmux,
    },
    Runner { names: &["screen"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Screen },
    Runner { names: &["parallel"], short: "a:d:E:I:j:P:L:n:N:s:C:S:J:", long: PARALLEL_LONG, permute: false, operands: 0, script: &[], nothing: &[], then: Then::Parallel },
    Runner { names: &["find"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Find },
    Runner { names: &["eval"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Eval },
    Runner { names: &["source", "."], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Source },
    Runner { names: &["bash", "sh", "zsh", "dash", "ksh"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Shell },
    Runner { names: &["trap"], short: "lp", long: &[], permute: false, operands: 0, script: &[], nothing: &["-l", "-p"], then: Then::Trap },
    Runner {
        names: &["mapfile", "readarray"],
        short: "d:n:O:s:tu:C:c:",
        long: &[],
        permute: false,
        operands: 0,
        script: &["-C"],
        nothing: &[],
        then: Then::Callback,
    },
];

/// What a simple command runs once the runners in front of it are peeled off.
pub enum Runs {
    Program(Vec<Word>),
    /// A script another shell reads: `bash -c '...'`.
    Script(String),
    /// A script this shell reads, so what it sets stays set: `eval '...'`.
    Eval(String),
    /// Commands it runs, each with runners of its own to peel: `find . -exec sh -c '...' {} +`.
    Commands(Vec<Vec<Word>>),
    /// A program whose name the walk can't know (`$c push`, `$(pick) push`), with its words as written.
    /// What follows runs as its own command too when the name may expand to nothing.
    Unnamed(Vec<Word>),
    /// A trap's action: it runs in this shell later, on a signal or at exit.
    Trap { action: String, exit_only: bool },
    /// Nothing known: `command -v make`.
    Unknown,
}

pub fn unresolved(text: &str) -> bool {
    text.contains(['$', '`'])
}

/// The files that name stdin.
const STDIN_FILES: [&str; 3] = ["/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"];

/// What a word names as a file to read, when that's known: a process substitution's output, or stdin.
fn file_text(word: &Word, stdin: Option<&str>) -> Option<String> {
    word.file_text.clone().or_else(|| STDIN_FILES.contains(&word.text.as_str()).then(|| stdin.map(str::to_string)).flatten())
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
            if let Some(text) = vars.get(var).filter(|text| !unresolved(text)) {
                let named: Vec<Word> = if first.has_quotes {
                    vec![Word { text: text.clone(), ..Word::default() }]
                } else {
                    let ifs = vars.get("IFS").map_or(" \t\n", String::as_str);
                    text.split(|c| ifs.contains(c)).filter(|t| !t.is_empty()).map(|t| Word { text: t.to_string(), ..Word::default() }).collect()
                };
                let mut commands = vec![[named, words[1..].to_vec()].concat()];
                if words.get(1).is_some_and(|next| !next.has_quotes) {
                    commands.push(words[1..].to_vec());
                }
                return (runners, Runs::Commands(commands));
            }
            return (runners, Runs::Unnamed(words.to_vec()));
        }
        if unresolved(&first.text) {
            return (runners, Runs::Unnamed(words.to_vec()));
        }
        let name = file_name(&first.text);
        let Some(runner) = RUNNERS.iter().find(|r| r.names.contains(&name)) else {
            return (runners, Runs::Program(words.to_vec()));
        };
        let args = &words[1..];
        let read = getopt(args, runner);
        if read.options.iter().any(|(option, _)| runner.nothing.contains(&option.as_str())) {
            return (runners, Runs::Unknown);
        }
        let script = read.options.iter().rev().find(|(option, _)| runner.script.contains(&option.as_str()));
        let operands = read.operands.get(runner.operands..).unwrap_or_default();
        let has = |options: &[&str]| read.options.iter().any(|(option, _)| options.contains(&option.as_str()));
        let runs = match (runner.then, script) {
            (Then::Callback, Some((_, Some(callback)))) => Runs::Eval(callback.clone()),
            (Then::Callback, _) => return (runners, Runs::Program(words.to_vec())),
            (_, Some((_, code))) => Runs::Script(code.clone().unwrap_or_default()),
            (Then::Nothing, None) if name == "runuser" && has(&["-u", "--user"]) => {
                runners.push(name.into());
                words = operands_as_words(&read, args, runner.operands);
                continue;
            }
            (Then::Nothing, None) => Runs::Unknown,
            (Then::Command, None) => {
                runners.push(name.into());
                let mut rest = operands_as_words(&read, args, runner.operands);
                if name == "flock" && rest.first().is_some_and(|w| w.text == "-c" || w.text == "--command") {
                    return (runners, rest.get(1).map_or(Runs::Unknown, |w| Runs::Script(w.text.clone())));
                }
                if matches!(name, "env" | "sudo" | "doas") {
                    while rest.first().is_some_and(|w| w.lone_var.is_none() && is_assignment(&w.text)) {
                        rest = &rest[1..];
                    }
                }
                if name == "env" {
                    if let Some((_, Some(split))) = read.options.iter().rev().find(|(o, _)| o == "-S" || o == "--split-string") {
                        return (runners, Runs::Script(format!("{split} {}", joined(rest))));
                    }
                }
                if matches!(name, "sudo") && has(&["-s", "--shell", "-i", "--login"]) && !rest.is_empty() {
                    return (runners, Runs::Script(joined(rest)));
                }
                words = rest;
                continue;
            }
            (Then::Joined, None) => Runs::Script(joined(operands)),
            (Then::Eval, None) => Runs::Eval(joined(args)),
            (Then::Source, None) => match args.first().and_then(|w| file_text(w, stdin)) {
                Some(text) => Runs::Eval(text),
                None => return (runners, Runs::Program(words.to_vec())),
            },
            (Then::Shell, None) => match shell_script(args, stdin) {
                Some(text) => Runs::Script(text),
                None => return (runners, Runs::Program(words.to_vec())),
            },
            (Then::Trap, None) => match operands {
                [action, signals @ ..] if action.text != "-" && !action.text.is_empty() => Runs::Trap {
                    action: action.text.clone(),
                    exit_only: !signals.is_empty() && signals.iter().all(|s| matches!(s.text.as_str(), "EXIT" | "0" | "SIGEXIT")),
                },
                _ => Runs::Unknown,
            },
            (Then::Xargs, None) => {
                runners.push(name.into());
                let items: Vec<Word> = match stdin.filter(|_| !has(&["-a", "--arg-file"])) {
                    Some(text) => text.split_whitespace().map(|t| Word { text: t.into(), ..Word::default() }).collect(),
                    None => vec![Word { text: UNKNOWN_INPUT.into(), ..Word::default() }],
                };
                let replace = read.options.iter().find_map(|(o, v)| match o.as_str() {
                    "-I" => v.clone(),
                    "-i" | "--replace" => Some(v.clone().unwrap_or_else(|| "{}".into())),
                    _ => None,
                });
                let command: Vec<Word> = operands.to_vec();
                let command = if command.is_empty() { vec![Word { text: "echo".into(), ..Word::default() }] } else { command };
                let commands = match replace {
                    Some(r) => items
                        .iter()
                        .map(|item| command.iter().map(|w| Word { text: w.text.replace(&r, &item.text), ..w.clone() }).collect())
                        .collect(),
                    None => vec![[command, items].concat()],
                };
                return (runners, Runs::Commands(commands));
            }
            (Then::Parallel, None) => {
                let end = operands.iter().position(|w| w.text.starts_with(":::")).unwrap_or(operands.len());
                let command = joined(&operands[..end]);
                let mut lines: Vec<String> = operands[end..]
                    .iter()
                    .filter(|w| !w.text.starts_with(":::"))
                    .map(|arg| if command.contains("{}") { command.replace("{}", &arg.text) } else { format!("{command} {}", arg.text) })
                    .collect();
                if end == operands.len() {
                    lines.push(match stdin {
                        Some(text) => text.lines().map(|arg| format!("{command} {arg}")).collect::<Vec<_>>().join("\n"),
                        None => command,
                    });
                }
                Runs::Script(lines.join("\n"))
            }
            (Then::Tmux, None) => Runs::Script(tmux_script(operands)),
            (Then::Screen, None) => match screen(args) {
                Some(text) => Runs::Script(text),
                None => Runs::Unknown,
            },
            (Then::Keys, None) => Runs::Unknown,
            (Then::Find, None) => {
                let mut commands = Vec::new();
                let mut rest = args;
                while let Some(at) = rest.iter().position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")) {
                    rest = &rest[at + 1..];
                    let end = rest.iter().position(|w| w.text == ";" || w.text == "+").unwrap_or(rest.len());
                    commands.push(rest[..end].to_vec());
                    rest = &rest[end..];
                }
                Runs::Commands(commands)
            }
        };
        runners.push(name.into());
        return (runners, runs);
    }
}

/// tmux 3.8's commands that run something, with their option strings (`.args` in cmd-*.c). A command is
/// named in full, by its alias, or by a unique prefix (cmd.c's cmd_find).
const TMUX_COMMANDS: &[Runner] = &[Runner {
    names: &["send-keys", "send"],
    short: "c:FHKlMN:Rt:X",
    long: &[],
    permute: false,
    operands: 0,
    script: &[],
    nothing: &[],
    then: Then::Keys,
}];

/// What a tmux command list runs, as a script: each command's lines.
fn tmux_script(words: &[Word]) -> String {
    let mut lines = Vec::new();
    let mut command = Vec::new();
    for word in words {
        // A `;` word, or one ending in an unescaped `;`, ends a command.
        match word.text.strip_suffix(';').filter(|head| !head.ends_with('\\')) {
            Some(head) => {
                if !head.is_empty() {
                    command.push(Word { text: head.into(), ..word.clone() });
                }
                lines.extend(tmux_command(&command));
                command.clear();
            }
            None => command.push(word.clone()),
        }
    }
    lines.extend(tmux_command(&command));
    lines.join("\n")
}

fn tmux_command(words: &[Word]) -> Option<String> {
    let (name, args) = words.split_first()?;
    let name = name.text.as_str();
    let mut prefixed = TMUX_COMMANDS.iter().filter(|c| c.names[0].starts_with(name));
    let command = match TMUX_COMMANDS.iter().find(|c| c.names.contains(&name)) {
        Some(command) => command,
        None => prefixed.next().filter(|_| prefixed.next().is_none())?,
    };
    let read = getopt(args, command);
    let operands = operands_as_words(&read, args, 0);
    let has = |option: &str| read.options.iter().any(|(o, _)| o == option);
    match command.then {
        // -X runs a copy-mode command: `copy-pipe [-CP] [command]` and `pipe [command]` give theirs to a shell.
        Then::Keys if has("-X") => {
            let (mode_command, rest) = operands.split_first()?;
            mode_command.text.contains("pipe").then(|| rest.iter().find(|w| !w.text.starts_with('-')).map(|w| w.text.clone()))?
        }
        Then::Keys if has("-M") => None,
        Then::Keys => Some(operands.iter().map(|key| typed(&key.text, has("-l"), has("-H"))).collect()),
        _ => None,
    }
}

/// tmux 3.8's key names (key-string.c) that type no text: read as the end of a line.
const TMUX_KEYS: &[&str] = &[
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "ic", "insert", "dc", "delete", "home", "end", "npage",
    "pagedown", "pgdn", "ppage", "pageup", "pgup", "btab", "bspace", "escape", "up", "down", "left", "right", "kp0", "kp1", "kp2",
    "kp3", "kp4", "kp5", "kp6", "kp7", "kp8", "kp9", "any", "none",
];

/// What one `send-keys` argument types (key-string.c's key_string_lookup_string): a key name, matched
/// ignoring case, or `C-`, `M-`, `S-` and `^` before a key, types its character; anything else, or
/// every argument with -l, its text. -H gives each key as a hex code.
fn typed(key: &str, literal: bool, hex: bool) -> String {
    let code = |text: &str| u32::from_str_radix(text, 16).ok().and_then(char::from_u32).map(|c| if c < ' ' { '\n' } else { c });
    if hex {
        return code(key).map(String::from).unwrap_or_default();
    }
    let lower = key.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let modified = (bytes.len() > 1 && bytes[0] == b'^') || (bytes.len() > 2 && bytes[1] == b'-' && b"cms".contains(&bytes[0]));
    match lower.as_str() {
        _ if literal => key.into(),
        "enter" | "kpenter" | "c-m" | "^m" | "c-j" | "^j" => "\n".into(),
        "space" => " ".into(),
        "tab" | "c-i" | "^i" => "\t".into(),
        _ if lower.starts_with("0x") => code(&lower[2..]).map_or_else(|| key.into(), String::from),
        _ if modified || TMUX_KEYS.contains(&lower.as_str()) => "\n".into(),
        _ => key.into(),
    }
}

/// What GNU screen 4.9.1 runs (screen.c's own option loop): with -X, a command for a running session,
/// of which `stuff` types its text into a window; without it, its command and arguments.
fn screen(args: &[Word]) -> Option<String> {
    let mut i = 0;
    let mut command = false;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()).filter(|t| t.starts_with('-')) {
        i += 1;
        if text == "--" {
            break;
        }
        let flags = &text[1..];
        for (at, c) in flags.char_indices() {
            let rest = &flags[at + 1..];
            match c {
                // A value in the same word or the next.
                'p' | 'c' | 'e' => {
                    i += usize::from(rest.is_empty());
                    break;
                }
                // A value in the next word, and the letters after it read on.
                'h' | 't' | 'T' | 's' | 'S' => i += 1,
                // -Logfile file, -ls and -list [match], -wipe [match].
                'L' if rest == "ogfile" => {
                    i += 1;
                    break;
                }
                'l' if rest.starts_with('s') || rest.starts_with('i') => return None,
                'w' => return None,
                'f' | 'l' => break,
                'v' => return None,
                'X' | 'Q' => command = true,
                // A session to attach to or detach, when the next word isn't an option.
                'r' | 'R' | 'x' => i += usize::from(args.get(i).is_some_and(|w| !w.text.starts_with('-'))),
                'd' | 'D' => i += usize::from(args.len() == i + 1 && !args[i].text.starts_with('-')),
                _ => {}
            }
        }
    }
    let rest = args.get(i..).unwrap_or_default();
    if !command {
        return None;
    }
    match rest.split_first() {
        Some((name, text)) if name.text == "stuff" => Some(stuffed(&joined(text))),
        _ => None,
    }
}

/// The text `stuff` types: screen reads `^M`, `^J`, `\n`, `\r` and their octal codes as line ends.
fn stuffed(text: &str) -> String {
    ["^M", "^J", "\\n", "\\r", "\\015", "\\012"].iter().fold(text.to_string(), |text, end| text.replace(end, "\n"))
}

/// What xargs reads from a stdin the walk doesn't know: unresolved, as an expansion would be.
const UNKNOWN_INPUT: &str = "$(…)";

fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// The words a runner runs as a command: what follows its options and leading operands. When options
/// may follow operands, the command is the operands and everything after `--`, in order.
fn operands_as_words<'a>(read: &Getopt<'_>, args: &'a [Word], leading: usize) -> &'a [Word] {
    args.get(read.first_operand + leading..).unwrap_or_default()
}

/// A runner's options as getopt reads them: `-c`, `--command` (long names in full), with their values.
struct Getopt<'a> {
    options: Vec<(String, Option<String>)>,
    /// Borrowed unless options may follow operands: a runner chain (`env env ... make`) peels in
    /// linear time.
    operands: Cow<'a, [Word]>,
    /// Where the first operand is in the arguments: with permuting, options may follow it.
    first_operand: usize,
}

enum Takes {
    Nothing,
    Value,
    /// A value only in the same word: `-l5`, `--eof=x`.
    AttachedValue,
}

fn short_takes(runner: &Runner, c: char) -> Takes {
    let spec = runner.short.as_bytes();
    match runner.short.find(c).filter(|_| c != ':') {
        Some(at) if spec.get(at + 1..at + 3) == Some(b"::") => Takes::AttachedValue,
        Some(at) if spec.get(at + 1) == Some(&b':') => Takes::Value,
        _ => Takes::Nothing,
    }
}

/// A long option's full name, by exact match or unique prefix, and what it takes.
fn long_option(runner: &Runner, name: &str) -> Option<(&'static str, Takes)> {
    let split = |spec: &'static str| match spec.strip_suffix('=') {
        Some(n) => (n, Takes::Value),
        None => match spec.strip_suffix('?') {
            Some(n) => (n, Takes::AttachedValue),
            None => (spec, Takes::Nothing),
        },
    };
    if let Some(spec) = runner.long.iter().find(|spec| split(spec).0 == name) {
        return Some(split(spec));
    }
    let mut matches = runner.long.iter().filter(|spec| split(spec).0.starts_with(name));
    let only = matches.next()?;
    matches.next().is_none().then(|| split(only))
}

fn getopt<'a>(args: &'a [Word], runner: &Runner) -> Getopt<'a> {
    let mut read = Getopt { options: Vec::new(), operands: Cow::Borrowed(&[]), first_operand: args.len() };
    let mut i = 0;
    while let Some(word) = args.get(i) {
        let text = word.text.as_str();
        let operand = word.lone_var.is_some() || !text.starts_with('-') || (text == "-" && runner.short.is_empty());
        if text == "--" {
            read.first_operand = read.first_operand.min(i + 1);
            read.operands = match read.operands {
                Cow::Borrowed(_) => Cow::Borrowed(&args[i + 1..]),
                Cow::Owned(mut some) => {
                    some.extend(args[i + 1..].iter().cloned());
                    Cow::Owned(some)
                }
            };
            break;
        }
        if operand {
            read.first_operand = read.first_operand.min(i);
            if !runner.permute {
                read.operands = Cow::Borrowed(&args[i..]);
                break;
            }
            read.operands.to_mut().push(word.clone());
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(|w| w.text.clone());
        if text == "-" {
            // `su -`: a login shell.
            read.options.push(("-l".into(), None));
        } else if let Some(long) = text.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (long, None),
            };
            let (full, takes) = long_option(runner, name).unwrap_or((name, Takes::Nothing));
            let full = format!("--{full}");
            match (takes, value) {
                (Takes::Value, None) => {
                    read.options.push((full, next));
                    i += 1;
                }
                (_, value) => read.options.push((full, value)),
            }
        } else {
            for (at, c) in text.char_indices().skip(1) {
                let rest = &text[at + c.len_utf8()..];
                match short_takes(runner, c) {
                    Takes::Nothing => read.options.push((format!("-{c}"), None)),
                    Takes::AttachedValue => {
                        read.options.push((format!("-{c}"), (!rest.is_empty()).then(|| rest.to_string())));
                        break;
                    }
                    Takes::Value if rest.is_empty() => {
                        read.options.push((format!("-{c}"), next.clone()));
                        i += 1;
                        break;
                    }
                    Takes::Value => {
                        read.options.push((format!("-{c}"), Some(rest.to_string())));
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    read.first_operand = read.first_operand.min(args.len());
    read
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The script a shell runs: its `-c` string, the file it's given, or stdin; None when that isn't known.
fn shell_script(args: &[Word], stdin: Option<&str>) -> Option<String> {
    let (mut has_c, mut has_s) = (false, false);
    let mut i = 0;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()) {
        // `-` and `--` end the options.
        if text == "--" || text == "-" {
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
        Some(word) if has_c => Some(word.text.clone()),
        Some(word) if !has_s => file_text(word, stdin),
        _ => stdin.map(str::to_string),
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
