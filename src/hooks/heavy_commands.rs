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

use crate::{out, shell};

/// What can stand before the command's name: `(`, `{`, `!`, the keywords that open a branch or loop
/// body, variable assignments, the runners that start the command they're given (`time`, `nohup`, `env`,
/// `sudo`, `exec`, `command`, `stdbuf`, `ionice`, `setsid`, `nice`, `timeout`, `xargs`) with their flags,
/// and `$VAR` (the wrapper when VAR holds its path, else skipped).
const PREFIX: &str = r"^\s*(?:\(\s*|(?:[{!]|do|then|else|elif|if|while|until|time|nohup)\s+|[A-Za-z_][A-Za-z0-9_]*=\S*\s+|env\s+(?:-[A-Za-z]*[uCSP]\s+\S+\s+|-\S*\s+)*|sudo\s+(?:-[A-Za-z]*[CDghprtTUu]\s+\S+\s+|-\S+\s+)*|exec\s+(?:-a\s+\S+\s+|-\S+\s+)*|command\s+(?:-p\s+)?|stdbuf\s+(?:-[ioe]\s*\S+\s+|-\S+\s+)*|ionice\s+(?:-[A-Za-z]*[cnpPu]\s*\S+\s+|-\S+\s+)*|setsid\s+(?:-\S+\s+)*|nice\s+(?:-n\s*-?\d+\s+)?|timeout\s+(?:-[sk]\s+\S+\s+|-\S+\s+)*\S+\s+|xargs\s+(?:-[0-9A-Za-z]*[adEILnPs]\s+\S+\s+|-\S+\s+)*|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?\s+)*";
const HEAVY: &str = r"(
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
  | ((\S*/)?python3?(\.\d+)?\s+-m\s+|uv\s+run\s+|\S*/)?pytest\b
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+compose|-compose)?\s+(build|run|create|up)\b | docker\s+buildx\s+build\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc\b | gradle\b | mvn\b
)";
/// Heavy work launched through another runner (uv run, poetry run, xargs), matched anywhere in a segment.
const ANYWHERE: &str = r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b";
const LIGHT: &str = r"\s--(version|help)\b|\s-h\s*$";
/// `W=/path/bin/shhtack-run; $W docker run ...`: the wrapper behind a shell variable set in the same
/// command. Python ends this with the lookahead `(?=\s|;|&|$)`; consuming that character instead finds
/// the same names, since no name can start with it.
const WRAPPER_VAR: &str = r#"\b([A-Za-z_][A-Za-z0-9_]*)=["']?\S*shhtack-run["']?(?:\s|;|&|$)"#;
const VAR: &str = r"\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?";
/// `"$W"` and `"${W}"`: one variable in double quotes, the same command word as `$W`.
const QUOTED_VAR: &str = r#""\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?""#;
/// `bash -c '<N>'` once `shell::number_quotes` has run: N numbers the command string.
const SHELL_C: &str = r"(?:\S*/)?(?:ba|z)?sh\s+(?:-\S+\s+)*-[A-Za-z]*c[A-Za-z]*\s+'(\d+)'";

/// Compile a pattern written in Python's re syntax, with Python's `\s` (Rust's plus \x1c-\x1f).
fn py_regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| {
        let pattern = pattern.replace(r"\s", r"[\s\x1c-\x1f]").replace(r"\S", r"[^\s\x1c-\x1f]");
        Regex::new(&pattern).expect("valid regex")
    })
}

/// Python's str.strip(): its whitespace is Rust's plus \x1c-\x1f.
fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

/// The first segment of `command` that is heavy work not run through the wrapper, stripped.
fn unwrapped_heavy(command: &str) -> Option<String> {
    static WRAPPER_VAR_RE: OnceLock<Regex> = OnceLock::new();
    static NUMBERED_RE: OnceLock<Regex> = OnceLock::new();

    let wrappers: HashSet<&str> = py_regex(&WRAPPER_VAR_RE, WRAPPER_VAR)
        .captures_iter(command)
        .map(|c| c.get(1).expect("group 1").as_str())
        .collect();
    let segment = first_unwrapped(command, &wrappers)?;
    Some(py_regex(&NUMBERED_RE, r"'\d+'").replace_all(&segment, "''").into_owned())
}

/// The first segment of `command`, or of a `bash -c` command string in it, that is heavy work not run
/// through the wrapper. `wrappers` are the variables that hold the wrapper's path.
fn first_unwrapped(command: &str, wrappers: &HashSet<&str>) -> Option<String> {
    static QUOTED_VAR_RE: OnceLock<Regex> = OnceLock::new();
    static PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static VAR_RE: OnceLock<Regex> = OnceLock::new();
    static LIGHT_RE: OnceLock<Regex> = OnceLock::new();
    static SHELL_C_RE: OnceLock<Regex> = OnceLock::new();
    static HEAVY_RE: OnceLock<Regex> = OnceLock::new();
    static ANYWHERE_RE: OnceLock<Regex> = OnceLock::new();

    // The shell runs a command substitution before the command it sits in, so a wrapper in front of
    // that command doesn't cover it.
    if let Some(found) = shell::substitutions(command).into_iter().find_map(|inner| first_unwrapped(inner, wrappers)) {
        return Some(found);
    }
    let command = shell::strip_heredocs(command);
    let command = py_regex(&QUOTED_VAR_RE, QUOTED_VAR).replace_all(&command, "$${${1}}");
    // Text inside heredocs and quotes (commit messages, PR bodies) is data, not commands, except the
    // command string of `bash -c` and a quoted command name.
    let (command, quoted) = shell::number_quotes(&command);
    let heavy = py_regex(&HEAVY_RE, &format!("(?x){PREFIX}{HEAVY}"));
    for segment in shell::segments_and_jobs(&command) {
        let prefix = py_regex(&PREFIX_RE, PREFIX).find(segment).map_or("", |m| m.as_str());
        let segment = &named_by_file(segment, prefix.len(), &quoted);
        let wrapped = segment.contains("shhtack-run")
            || py_regex(&VAR_RE, VAR).captures_iter(prefix).any(|c| wrappers.contains(&c[1]));
        if wrapped || py_regex(&LIGHT_RE, LIGHT).is_match(segment) {
            continue;
        }
        if let Some(c) = py_regex(&SHELL_C_RE, &format!("{PREFIX}{SHELL_C}")).captures(segment) {
            if let Some(found) = first_unwrapped(&quoted[c[1].parse::<usize>().expect("a number")], wrappers) {
                return Some(found);
            }
        }
        if heavy.is_match(segment) || py_regex(&ANYWHERE_RE, ANYWHERE).is_match(segment) {
            return Some(py_strip(segment).to_string());
        }
    }
    None
}

/// `segment` with its command word (the word at byte `at`) unquoted and cut to its file name, so
/// `"/usr/bin/make"` and `~/.cargo/bin/cargo` read as `make` and `cargo`. A file name with a dot
/// (`./make.sh`) stays whole: it names a script, not the tool.
fn named_by_file(segment: &str, at: usize, quoted: &[String]) -> String {
    static NUMBERED_RE: OnceLock<Regex> = OnceLock::new();
    let (head, rest) = segment.split_at(at);
    let (word, tail) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
    let word = py_regex(&NUMBERED_RE, r"'(\d+)'")
        .replace_all(word, |c: &regex::Captures| quoted[c[1].parse::<usize>().expect("a number")].clone());
    let name = word.rsplit('/').next().expect("rsplit yields one");
    let word = if !name.is_empty() && !name.contains('.') { name } else { &word };
    format!("{head}{word}{tail}")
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
    let segment = unwrapped_heavy(out::bash_command(event))?;
    let run = wrapper_path();
    let shown: String = segment.chars().take(120).collect();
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
    fn names_the_heavy_command_with_its_quotes_emptied() {
        let reason = |command: &str| {
            let out = run(&json!({"tool_input": {"command": command}})).unwrap();
            out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string()
        };
        assert!(reason("bash -c 'cd a && cargo test'").starts_with("shhtack: `cargo test` is heavy work"));
        assert!(reason("cargo test -p 'x'").starts_with("shhtack: `cargo test -p ''` is heavy work"));
    }

    #[test]
    fn wrapper_variable_needs_a_delimiter_after_it() {
        assert!(denied("W=/x/bin/shhtack-runner; $W python3 -m pytest"));
        assert_eq!(decision("W='/x/bin/shhtack-run'\n$W python3 -m pytest"), None);
    }

    #[test]
    fn denies_heavy_work_in_command_substitution() {
        assert!(denied("x=$(cargo test 2>&1)"));
        assert!(denied("echo \"$(make)\""));
        assert!(denied("out=`npx nx test ros`"));
        assert!(denied("echo \"result: `cargo build`\""));
        assert!(denied("x=$(echo $(cargo test))"));
        assert!(denied("cat <<EOF\n$(cargo test)\nEOF"));
        assert!(denied("W=/x/bin/shhtack-run; $W echo \"$(cargo test)\""));
    }

    #[test]
    fn allows_wrapped_light_and_quoted_command_substitution() {
        assert_eq!(decision("x=$(/x/bin/shhtack-run cargo test 2>&1)"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; x=$($W cargo test 2>&1)"), None);
        assert_eq!(decision("echo '$(cargo test)'"), None);
        assert_eq!(decision("echo 'run `make` first'"), None);
        assert_eq!(decision("git commit -m \"fix \\`make\\` target\""), None);
        assert_eq!(decision("cat <<'EOF'\n$(cargo test)\nEOF"), None);
        assert_eq!(decision("cat <<\\EOF\n`make`\nEOF"), None);
        assert_eq!(decision("echo \"$(date)\""), None);
        assert_eq!(decision("x=$(git rev-parse HEAD)"), None);
        assert_eq!(decision("n=$(( 1 + 2 ))"), None);
    }

    #[test]
    fn allows_messages_written_through_a_quoted_heredoc() {
        // How agents write PR bodies and commit messages: the heavy commands in them are text.
        let body = "## Verification\nRan `cargo test` and $(make), and it's fine (really).";
        assert_eq!(decision(&format!("gh pr create --title t --body \"$(cat <<'EOF'\n{body}\nEOF\n)\"")), None);
        assert_eq!(decision(&format!("git commit -m \"$(cat <<'EOF'\n{body}\nEOF\n)\" && git push")), None);
    }

    #[test]
    fn names_the_heavy_command_inside_a_substitution() {
        let out = run(&json!({"tool_input": {"command": "x=$(cargo test 2>&1)"}})).unwrap();
        let reason = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.starts_with("shhtack: `cargo test 2>&1` is heavy work"));
    }

    #[test]
    fn denies_heavy_work_behind_runners() {
        assert!(denied("sudo cargo test"));
        assert!(denied("sudo -u bob -E make -j8"));
        assert!(denied("nohup cargo build &"));
        assert!(denied("exec cargo test"));
        assert!(denied("command cargo test"));
        assert!(denied("env cargo test"));
        assert!(denied("env -i PATH=/usr/bin cargo test"));
        assert!(denied("env -u FOO make"));
        assert!(denied("stdbuf -oL cargo test"));
        assert!(denied("ionice -c3 make -j8"));
        assert!(denied("ionice -c 2 -n 7 make"));
        assert!(denied("setsid cargo test"));
        assert!(denied("timeout -s KILL 60 cargo test"));
        assert!(denied("sudo nohup nice -n 5 make"));
        assert!(denied("sudo bash -c 'cargo test'"));
    }

    #[test]
    fn allows_light_work_behind_runners() {
        assert_eq!(decision("sudo apt list --installed"), None);
        assert_eq!(decision("command -v cargo"), None);
        assert_eq!(decision("command -v make"), None);
        assert_eq!(decision("env | grep PATH"), None);
        assert_eq!(decision("nohup ./server &"), None);
        assert_eq!(decision("sudo /x/bin/shhtack-run make install"), None);
        assert_eq!(decision("exec > log 2>&1"), None);
    }

    #[test]
    fn reads_a_quoted_or_pathed_command_word_as_the_command() {
        assert!(denied("\"/usr/bin/make\" -j8"));
        assert!(denied("\"cargo\" test"));
        assert!(denied("'make'"));
        assert!(denied("sudo \"/usr/bin/make\" install"));
        assert!(denied("/usr/bin/make -j8"));
        assert!(denied("~/.cargo/bin/cargo test"));
        assert!(denied("\"$HOME\"/.cargo/bin/cargo test"));
        assert_eq!(decision("\"$HOME/bin/x\" cargo test"), None);
        assert_eq!(decision("\"$HOME/clonedrepos/shhtack/bin/shhtack-run\" cargo test"), None);
        assert_eq!(decision("\"/x/bin/shhtack-run\" make"), None);
        assert_eq!(decision("./make.sh"), None);
    }

    #[test]
    fn denies_heavy_work_after_a_background_job() {
        assert!(denied("sleep 1 & cargo test"));
        assert_eq!(decision("cargo --version 2>&1 | tee log"), None);
    }

    #[test]
    fn denies_heavy_work_on_the_line_that_opens_a_heredoc() {
        assert!(denied("cat <<EOF > f && cargo test\nx\nEOF"));
        assert_eq!(decision("cat <<EOF > f && echo ok\ncargo test\nEOF"), None);
    }

    #[test]
    fn python_strip_takes_its_separators() {
        assert_eq!(py_strip("\x1c make \u{3000}"), "make");
    }
}
