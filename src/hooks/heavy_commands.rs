//! PreToolUse(Bash): heavy commands (builds, tests, installs, sims, docker) must run through
//! bin/shhtack-run.
//!
//! The wrapper caps all agent work in one systemd slice and waits for room before starting, so parallel
//! agents can't run the laptop out of memory. Generalized from the hackathon's "RESOURCES FIRST" rule.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::shell::{self, SimpleCommand, State, Word};
use crate::{out, text_reading};

const HEAVY: &str = r"^(?x)(
    (npx\s+|pnpm\s+(exec\s+)?)?nx\s+(run|run-many|affected|build|test|lint|check|e2e|serve|dev)\b
  | pnpm\s+(install|i|add|build|test|run|dlx|-r|--recursive|--filter)\b
  | (corepack\s+)?pnpm\s+install\b
  | npm\s+(install|ci|i|run|test)\b
  | yarn(\s+(install|build|test))?\s*$
  | colcon\s+(build|test)\b
  | west\s+(build|twister)\b | twister(\s|$)
  | cmake\s+--build\b | make(\s|$) | ninja(\s|$)
  | cargo\s+(build|test|run|bench|clippy)\b
  | go\s+(build|test)\b
  | (python3?(\.\d+)?\s+-m\s+|uv\s+run\s+)?pytest(\s|$)
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+compose|-compose)?\s+(build|run|create|up)\b | docker\s+buildx\s+build\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc(\s|$) | gradle(\s|$) | mvn(\s|$)
)";
const ANYWHERE: &str = r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b";
const LIGHT: &str = r"\s--(version|help)\b|\s-h\s*$";

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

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
];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh"];

fn file_name(path: &str) -> &str {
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

fn unwrapped_heavy(script: &str) -> Result<Option<String>, String> {
    check_script(script, State::at(None))
}

fn check_script(script: &str, start: State) -> Result<Option<String>, String> {
    for command in shell::commands(script, start)? {
        if let Some(found) = check_command(&command)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn check_command(command: &SimpleCommand) -> Result<Option<String>, String> {
    static HEAVY_RE: OnceLock<Regex> = OnceLock::new();
    static ANYWHERE_RE: OnceLock<Regex> = OnceLock::new();
    static LIGHT_RE: OnceLock<Regex> = OnceLock::new();

    let mut words: &[Word] = &command.words;
    loop {
        let Some(first) = words.first() else { return Ok(None) };
        if let Some(var) = &first.lone_var {
            if command.state.vars.get(var).is_some_and(|text| file_name(text) == "shhtack-run") {
                return Ok(None);
            }
            words = &words[1..];
            match words.first() {
                Some(next) if !next.has_quotes => continue,
                _ => return Ok(None),
            }
        }
        let name = file_name(&first.text);
        if name == "shhtack-run" {
            return Ok(None);
        }
        if let Some(runner) = RUNNERS.iter().find(|r| r.names.contains(&name)) {
            if name == "command" && words[1..].iter().take_while(|w| w.text.starts_with('-')).any(|w| w.text.contains(['v', 'V'])) {
                return Ok(None);
            }
            let mut rest = after_options(&words[1..], runner);
            if name == "env" {
                while rest.first().is_some_and(|w| w.lone_var.is_none() && is_assignment(&w.text)) {
                    rest = &rest[1..];
                }
            }
            words = rest;
            continue;
        }
        if SHELLS.contains(&name) {
            return match shell_command_string(&words[1..]) {
                Some(script) => check_script(&script.text, command.state.clone()),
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
    Ok((regex(&HEAVY_RE, HEAVY).is_match(&line) || regex(&ANYWHERE_RE, ANYWHERE).is_match(&line)).then_some(line))
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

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
    let command = out::bash_command(event);
    let found = match unwrapped_heavy(command) {
        Ok(found) => found?,
        Err(_) if shell::bash_accepts(command) => text_reading::unwrapped_heavy(command)?,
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
    fn reads_what_brush_parser_cannot_the_way_main_did() {
        // bash -n accepts each of these; brush-parser 0.5 rejects them or takes past the time limit.
        let deep = format!("{}echo hi; {}", "( ".repeat(28), "); ".repeat(28));
        for command in [
            "v=$(case $1 in a) echo 1;; *) echo 2;; esac)",
            "( case x in x) echo y;; esac )",
            "echo \"$(case x in x) echo y;; esac)\"",
            "[[ $line =~ ^(#|$) ]] && echo skip",
            "git commit -F - <<EOF\nfix: handle `foo\nEOF",
            "git commit -F - <<EOF\nfix: handle $(foo\nEOF",
            "git commit -F - <<EOF\nfix: handle $((1+\nEOF",
            "for f in *.txt; { echo $f; }",
            "select x in a b; do echo $x; done",
            &deep,
        ] {
            assert_eq!(decision(command), None, "{command}");
        }
        assert!(denied("[[ $line =~ ^(#|$) ]] && make"));
        assert!(denied("select x in a b; do cargo test; done"));
        assert!(denied("echo \"open && make"));
    }

    #[test]
    fn denies_heavy_work_in_every_part_of_an_expansion() {
        // bash runs each of these substitutions (checked with a stub make on PATH).
        for command in [
            "echo ${x#$(make)}",
            "echo ${x%%$(make)}",
            "echo ${x:?$(make)}",
            "echo ${x/$(make)/y}",
            "echo ${x/y/$(make)}",
            "echo ${x:$(make):1}",
            "echo ${x:1:$(make)}",
            "echo ${x^^$(make)}",
            "echo ${x,$(make)}",
            "echo ${a[$(make)]}",
            "a[$(cargo test)]=1",
            "declare a[$(cargo test)]=1",
        ] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("echo ${x#'$(make)'} ${x@Q} ${#x}"), None);
    }

    #[test]
    fn the_wrapper_variable_counts_only_where_bash_keeps_it() {
        // Set in a subshell, a substitution, a branch that may not run, or for one command's environment.
        assert!(denied("(W=/x/bin/shhtack-run); $W cargo test"));
        assert!(denied("echo $(W=/x/bin/shhtack-run); $W cargo test"));
        assert!(denied("if false; then W=/x/bin/shhtack-run; fi; $W cargo test"));
        assert!(denied("W=/x/bin/shhtack-run env; $W cargo test"));
        assert!(denied("W=/x/bin/shhtack-run | cat; $W cargo test"));
        assert!(denied("W=/x/bin/shhtack-run; W=/x/bin/foo; $W cargo test"));
        assert!(denied("W=/x/bin/shhtack-run; unset W; $W cargo test"));
        assert_eq!(decision("if [ -d x ]; then W=/x/bin/shhtack-run; else W=/x/bin/shhtack-run; fi; $W cargo test"), None);
        assert_eq!(decision("{ W=/x/bin/shhtack-run; }; $W cargo test"), None);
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
        assert!(denied(&"(".repeat(40)));
    }

    #[test]
    fn deep_nesting_without_heavy_work_is_allowed() {
        assert_eq!(decision(&format!("{}echo hi; {}", "if true; then ".repeat(3000), "fi; ".repeat(3000))), None);
    }
}
