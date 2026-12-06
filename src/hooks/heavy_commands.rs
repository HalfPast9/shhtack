//! PreToolUse(Bash): heavy commands (builds, tests, installs, sims, docker) must run through
//! bin/shhtack-run.
//!
//! The wrapper caps all agent work in one systemd slice and waits for room before starting, so parallel
//! agents can't run the laptop out of memory. Generalized from the hackathon's "RESOURCES FIRST" rule.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::out;
use crate::shell::{self, SimpleCommand, Word};

/// Heavy work, matched against a simple command with its program's path cut to the file name.
const HEAVY: &str = r"^(?x)(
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
  | (python3?(\.\d+)?\s+-m\s+|uv\s+run\s+)?pytest\b
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+compose|-compose)?\s+(build|run|create|up)\b | docker\s+buildx\s+build\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc\b | gradle\b | mvn\b
)";
/// The programs HEAVY starts with: a helper merely named like one (`./scripts/make-release`) isn't heavy.
const PROGRAMS: &str = r"^(npx|pnpm|nx|corepack|npm|yarn|colcon|west|twister|cmake|make|ninja|cargo|go|python3?(\.\d+)?|uv|pip3?|pytest|docker|docker-compose|podman|ros2|gz|next|tsc|gradle|mvn)$";
/// Heavy work launched through another runner (uv run, poetry run), matched anywhere in the command.
const ANYWHERE: &str = r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b";
const LIGHT: &str = r"\s--(version|help)\b|\s-h\s*$";

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// A program that runs the command given after its options (`sudo -u bob make`), and the options that
/// take a separate argument.
struct Runner {
    names: &'static [&'static str],
    short_args: &'static str,
    long_args: &'static [&'static str],
}

const RUNNERS: &[Runner] = &[
    Runner { names: &["nohup", "setsid", "exec", "builtin"], short_args: "a", long_args: &[] },
    Runner { names: &["time"], short_args: "fo", long_args: &["format", "output"] },
    Runner {
        names: &["sudo", "doas"],
        short_args: "ughpCDrtTUR",
        long_args: &["user", "group", "host", "prompt", "close-from", "chdir", "role", "type", "command-timeout", "other-user", "chroot"],
    },
    Runner { names: &["env"], short_args: "uCSP", long_args: &["unset", "chdir", "split-string"] },
    Runner { names: &["stdbuf"], short_args: "ioe", long_args: &["input", "output", "error"] },
    Runner { names: &["ionice"], short_args: "cnpPu", long_args: &["class", "classdata", "pid", "pgid", "uid"] },
    Runner { names: &["nice"], short_args: "n", long_args: &["adjustment"] },
    Runner { names: &["timeout"], short_args: "sk", long_args: &["signal", "kill-after"] },
    Runner {
        names: &["xargs"],
        short_args: "adEILnPs",
        long_args: &["arg-file", "delimiter", "eof", "replace", "max-lines", "max-args", "max-procs", "max-chars"],
    },
    Runner { names: &["command"], short_args: "", long_args: &[] },
];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh"];

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Skip a runner's options: the words after them, and the option words.
fn skip_options<'a>(words: &'a [Word], runner: &Runner) -> (&'a [Word], Vec<&'a str>) {
    let mut options = Vec::new();
    let mut i = 0;
    while let Some(word) = words.get(i) {
        let text = word.text.as_str();
        if word.var.is_some() || !text.starts_with('-') || text == "-" {
            break;
        }
        if text == "--" {
            return (&words[i + 1..], options);
        }
        options.push(text);
        i += match text.strip_prefix("--") {
            Some(long) if !long.contains('=') && runner.long_args.contains(&long) => 2,
            Some(_) => 1,
            // `-u bob` takes the next word; `-ubob` holds its argument.
            None => match text[1..].char_indices().find(|(_, c)| runner.short_args.contains(*c)) {
                Some((at, c)) if 1 + at + c.len_utf8() == text.len() => 2,
                _ => 1,
            },
        };
    }
    (&words[i.min(words.len())..], options)
}

/// The first heavy command `script` runs outside the wrapper, or why it couldn't be read.
fn unwrapped_heavy(script: &str) -> Result<Option<String>, String> {
    check_script(script, &HashSet::new())
}

/// `wrappers` are the variables that hold the wrapper's path, from the scripts this one runs inside.
fn check_script(script: &str, wrappers: &HashSet<String>) -> Result<Option<String>, String> {
    let commands = shell::commands(script)?;
    let mut wrappers = wrappers.clone();
    for (name, value) in commands.iter().flat_map(|c| &c.assignments) {
        if file_name(&value.text) == "shhtack-run" {
            wrappers.insert(name.clone());
        }
    }
    for command in &commands {
        if let Some(found) = check_command(command, &wrappers)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn check_command(command: &SimpleCommand, wrappers: &HashSet<String>) -> Result<Option<String>, String> {
    static HEAVY_RE: OnceLock<Regex> = OnceLock::new();
    static PROGRAMS_RE: OnceLock<Regex> = OnceLock::new();
    static ANYWHERE_RE: OnceLock<Regex> = OnceLock::new();
    static LIGHT_RE: OnceLock<Regex> = OnceLock::new();

    let mut words: &[Word] = &command.words;
    loop {
        let Some(first) = words.first() else { return Ok(None) };
        // `$W cargo test`: the wrapper when W holds its path; else the command is the next word, unless
        // that's quoted (`$PROBE 'cargo test'` passes text to whatever PROBE is).
        if let Some(var) = &first.var {
            if wrappers.contains(var) {
                return Ok(None);
            }
            words = &words[1..];
            match words.first() {
                Some(next) if !next.quoted => continue,
                _ => return Ok(None),
            }
        }
        let name = file_name(&first.text);
        if name == "shhtack-run" {
            return Ok(None);
        }
        if let Some(runner) = RUNNERS.iter().find(|r| r.names.contains(&name)) {
            let (mut rest, options) = skip_options(&words[1..], runner);
            if name == "command" && options.iter().any(|o| o.contains(['v', 'V'])) {
                return Ok(None);
            }
            if name == "env" {
                while rest.first().is_some_and(|w| w.var.is_none() && is_assignment(&w.text)) {
                    rest = &rest[1..];
                }
            }
            if name == "timeout" && !rest.is_empty() {
                rest = &rest[1..]; // the duration
            }
            words = rest;
            continue;
        }
        if SHELLS.contains(&name) {
            return match shell_command_string(&words[1..]) {
                Some(script) => check_script(&script.text, wrappers),
                None => Ok(None),
            };
        }
        break;
    }
    let line: Vec<&str> = std::iter::once(file_name(&words[0].text)).chain(words[1..].iter().map(|w| w.text.as_str())).collect();
    let line = line.join(" ");
    if regex(&LIGHT_RE, LIGHT).is_match(&line) {
        return Ok(None);
    }
    let heavy = regex(&PROGRAMS_RE, PROGRAMS).is_match(file_name(&words[0].text)) && regex(&HEAVY_RE, HEAVY).is_match(&line);
    Ok((heavy || regex(&ANYWHERE_RE, ANYWHERE).is_match(&line)).then_some(line))
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The command string of `bash -c '...'`, given the words after the shell's name.
fn shell_command_string(args: &[Word]) -> Option<&Word> {
    let mut has_c = false;
    let mut i = 0;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()) {
        if text.starts_with("--") {
            i += if text == "--rcfile" || text == "--init-file" { 2 } else { 1 };
        } else if text.len() > 1 && (text.starts_with('-') || text.starts_with('+')) {
            has_c |= text.contains('c');
            i += if text.ends_with(['o', 'O']) { 2 } else { 1 };
        } else {
            break;
        }
    }
    args.get(i).filter(|_| has_c)
}

/// The wrapper's path: under $CLAUDE_PLUGIN_ROOT, else under the nearest ancestor of this binary that
/// holds .claude-plugin/plugin.json, else relative.
fn wrapper_path() -> String {
    let wrapper = |root: &Path| root.join("bin").join("shhtack-run").display().to_string();
    if let Some(root) = std::env::var_os("CLAUDE_PLUGIN_ROOT").filter(|root| !root.is_empty()) {
        return wrapper(&PathBuf::from(root));
    }
    let exe = std::env::current_exe().ok();
    let plugin_root = exe
        .as_deref()
        .and_then(Path::parent)
        .into_iter()
        .flat_map(Path::ancestors)
        .find(|dir| dir.join(".claude-plugin").join("plugin.json").is_file());
    match plugin_root {
        Some(root) => wrapper(root),
        None => "bin/shhtack-run".into(),
    }
}

pub fn run(event: &Value) -> Option<Value> {
    let run = wrapper_path();
    let found = match unwrapped_heavy(out::bash_command(event)) {
        Ok(found) => found?,
        Err(why) => {
            return Some(out::deny(&format!(
                "shhtack: heavy_commands couldn't read this command as bash ({why}), and guards fail closed. \
                 Fix the quoting or split it into simpler commands; heavy work still goes through {run}."
            )))
        }
    };
    let shown: String = found.chars().take(120).collect();
    Some(out::deny(&format!(
        "shhtack: `{shown}` is heavy work, so it runs through the capped wrapper: prefix that command \
         with {run} (for example `cd ros && {run} npx nx test ros`). The wrapper caps all agent work at 85% of \
         RAM and CPU and waits for room before starting. Run one heavy job at a time. If a job is Killed \
         (exit 137), rerun it smaller (fewer workers, seeds or targets); never remove the cap."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decision(command: &str) -> Option<String> {
        let event = json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "."});
        run(&event).map(|out| out["hookSpecificOutput"]["permissionDecision"].as_str().unwrap().to_string())
    }

    fn denied(command: &str) -> bool {
        decision(command).as_deref() == Some("deny")
    }

    #[test]
    fn denies_unwrapped_heavy_work_from_the_trial() {
        // Commands the phase 1 trial agents ran in parallel before the machine ran out of memory.
        assert!(denied("corepack pnpm install --frozen-lockfile > /tmp/x.log 2>&1"));
        assert!(denied("cd ros && npx nx test ros"));
        assert!(denied("docker run --rm -v $PWD:/work arc-dev colcon build"));
        assert!(denied("PYTHONPATH=src .venv/bin/python -m pytest -q"));
        // Missed in the first real-session check: pytest behind uv run's own flags.
        assert!(denied("cd /tmp/x && uv run --no-project --with pytest python3 -m pytest -q -s"));
    }

    #[test]
    fn allows_wrapped_and_light_commands() {
        assert_eq!(decision("cd ros && /x/bin/shhtack-run npx nx test ros"), None);
        assert_eq!(decision("npx nx show projects && git status"), None);
        assert_eq!(decision("pytest --version"), None);
    }

    #[test]
    fn allows_the_wrapper_behind_a_variable() {
        // Seen in a real session: the wrapper's path in a variable, then used by name.
        assert_eq!(decision("W=/x/bin/shhtack-run; $W docker run --rm img python3 -m pytest /t"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run && cd sim && ${W} docker build -t img ."), None);
        assert_eq!(decision(r#"RUN="$HOME/s/bin/shhtack-run"; $RUN npx nx test ros"#), None);
    }

    #[test]
    fn other_variables_do_not_count_as_the_wrapper() {
        assert!(denied("D=docker; $D run --rm img python3 -m pytest /t"));
        assert!(denied("$W docker run --rm img python3 -m pytest /t"));
        assert!(denied("W=/x/bin/shhtack-run; $V npx nx test ros && docker build ."));
    }

    #[test]
    fn ignores_commit_message_text() {
        assert_eq!(decision("git commit -F - <<'EOF'\nmake the build pass\nEOF"), None);
        assert_eq!(decision("git commit -m \"fix\n\nmake tests pass\""), None);
    }

    #[test]
    fn names_the_heavy_segment_and_the_wrapper() {
        let out = run(&json!({"tool_input": {"command": "cd ros && npx nx test ros "}})).unwrap();
        let reason = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.starts_with("shhtack: `npx nx test ros` is heavy work"));
        assert!(reason.contains("bin/shhtack-run npx nx test ros`"));
    }

    #[test]
    fn prefixes_and_runners() {
        assert!(denied("FOO=1 env BAR=2 time nice -n 5 timeout 60 make -j8"));
        assert!(denied("( cargo test"));
        assert!(denied("ls | xargs uv run pytest"));
        assert!(denied("docker compose up -d"));
        assert!(denied("yarn"));
        assert_eq!(decision("yarn add x"), None);
        assert_eq!(decision("make -h"), None);
        assert_eq!(decision("echo 'make all'"), None);
    }

    #[test]
    fn denies_heavy_work_after_a_variable_that_is_not_the_wrapper() {
        assert!(denied("$W cargo test"));
        assert!(denied("W=/x/bin/foo; $W cargo test"));
        assert!(denied("W=/x/bin/foo; \"$W\" cargo test"));
        assert!(denied("W=/x/bin/foo; ${W} cargo test"));
    }

    #[test]
    fn denies_heavy_work_inside_loops_branches_and_groups() {
        assert!(denied("for t in a b; do cargo test $t; done"));
        assert!(denied("if true; then cargo test; fi"));
        assert!(denied("if false; then :; else cargo test; fi"));
        assert!(denied("while true; do npx nx test ros; done"));
        assert!(denied("cd a && { cargo test; }"));
        assert!(denied("! cargo test"));
        assert!(denied("(cargo test)"));
        assert!(denied("time cargo test"));
    }

    #[test]
    fn denies_heavy_work_in_a_shell_command_string() {
        assert!(denied("bash -c \"cargo test\""));
        assert!(denied("sh -c 'cd a && make -j8'"));
        assert!(denied("zsh -lc \"npx nx test ros\""));
    }

    #[test]
    fn denies_heavy_work_behind_xargs() {
        assert!(denied("echo x | xargs cargo test"));
        assert!(denied("ls | xargs -n1 -P 4 cargo test"));
        assert!(denied("ls | xargs -I{} sh -c 'cargo test {}'"));
    }

    #[test]
    fn allows_the_wrapper_variable_in_every_form() {
        assert_eq!(decision("W=/x/bin/shhtack-run; $W cargo test"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; \"$W\" cargo test"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; ${W} cargo test"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; \"${W}\" cargo test"), None);
        assert_eq!(decision("export W=/x/bin/shhtack-run; $W cargo test"), None);
        assert_eq!(decision("W=$HOME/s/bin/shhtack-run; $W cargo test"), None);
        assert_eq!(decision("R=/x/bin/shhtack-run; for t in a b; do $R cargo test $t; done"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; time $W cargo test"), None);
    }

    #[test]
    fn allows_a_wrapped_shell_command_string() {
        assert_eq!(decision("/x/bin/shhtack-run bash -c \"cargo test\""), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; $W bash -c 'cargo test'"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; bash -c \"$W cargo test\""), None);
        assert_eq!(decision("bash -c \"git status\""), None);
    }

    #[test]
    fn keywords_and_shell_strings_in_quoted_text_stay_data() {
        assert_eq!(decision("cargo --version"), None);
        assert_eq!(decision("git commit -m \"run cargo test\""), None);
        assert_eq!(decision("echo \"do cargo test\""), None);
        assert_eq!(decision("git commit -m \"bash -c 'cargo test'\""), None);
        assert_eq!(decision("git commit -F - <<'EOF'\nthen cargo test\nEOF"), None);
        assert_eq!(decision("gh pr create --title x --body \"for t in a; do cargo test; done\""), None);
    }

    #[test]
    fn names_the_heavy_command_as_bash_reads_it() {
        let reason = |command: &str| {
            let out = run(&json!({"tool_input": {"command": command}})).unwrap();
            out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string()
        };
        assert!(reason("bash -c 'cd a && cargo test'").starts_with("shhtack: `cargo test` is heavy work"));
        assert!(reason("cargo test -p 'x'").starts_with("shhtack: `cargo test -p x` is heavy work"));
        assert!(reason("/usr/bin/make -j8").starts_with("shhtack: `make -j8` is heavy work"));
    }

    #[test]
    fn wrapper_variable_needs_a_delimiter_after_it() {
        assert!(denied("W=/x/bin/shhtack-runner; $W python3 -m pytest"));
        assert_eq!(decision("W='/x/bin/shhtack-run'\n$W python3 -m pytest"), None);
    }

    /// Every case in tests/cases/heavy_commands.jsonl: #12's and #15's tables, #15's probes, the
    /// interrogate repros against #15, and cases for the parser.
    #[test]
    fn case_table() {
        let cases = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/heavy_commands.jsonl"));
        let wrong: Vec<String> = cases
            .lines()
            .filter_map(|line| {
                let case: Value = serde_json::from_str(line).expect("a JSON case");
                let command = case["cmd"].as_str().expect("cmd");
                let got = if denied(command) { "deny" } else { "allow" };
                (got != case["want"]).then(|| format!("{got} (want {}) | {command:?}", case["want"]))
            })
            .collect();
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn deep_or_slow_input_is_denied_not_a_crash() {
        assert!(denied(&"$(".repeat(15_004)));
        assert!(denied(&format!("x={}echo hi{}", "$(".repeat(2000), ")".repeat(2000))));
        assert!(denied(&format!("{}cargo test; {}", "if true; then ".repeat(3000), "fi; ".repeat(3000))));
        assert!(denied(&format!("{}cargo test; {}", "{ ".repeat(20_000), "}; ".repeat(20_000))));
        // brush-parser backtracks exponentially on unclosed parentheses.
        assert!(denied(&"(".repeat(40)));
    }

    #[test]
    fn deep_nesting_without_heavy_work_is_allowed() {
        assert_eq!(decision(&format!("{}echo hi; {}", "if true; then ".repeat(3000), "fi; ".repeat(3000))), None);
    }
}
