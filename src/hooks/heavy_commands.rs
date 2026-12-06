//! PreToolUse(Bash): heavy commands (builds, tests, installs, sims, docker) must run through
//! bin/shhtack-run.
//!
//! The wrapper caps all agent work in one systemd slice and waits for room before starting, so parallel
//! agents can't run the laptop out of memory. Generalized from the hackathon's "RESOURCES FIRST" rule.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::runners::file_name;
use crate::shell;
use crate::{out, text_reading};

/// Global options before a subcommand, from `cargo --help` (1.92), `docker --help` and `docker compose
/// --help` (29.7), and npm's config docs (https://docs.npmjs.com/cli/v11/using-npm/config: a flag takes
/// the next word as its value unless it's boolean, so either reading counts).
const CARGO_OPTION: &str = r"(\+\S+ | --(locked|offline|frozen|quiet|verbose) | -[vq]+ | --(color|config|explain)(\s+|=)\S+ | -[CZ]\s*\S+)";
const DOCKER_OPTION: &str =
    r"(-D | --(debug|tls|tlsverify) | --(config|context|host|log-level|tlscacert|tlscert|tlskey)(\s+|=)\S+ | -[cHl]\s*\S+)";
const COMPOSE_OPTION: &str = r"(--(all-resources|compatibility|dry-run)
    | --(ansi|env-file|file|parallel|profile|progress|project-directory|project-name)(\s+|=)\S+ | -[fp]\s*\S+)";
const NPM_OPTION: &str = r"(-\S+(\s+[^-\s]\S*)?)";
/// Options before a pnpm command that pick where it runs (https://pnpm.io/pnpm-cli#options); yarn 1.22's
/// `--cwd` and go's `-C` (https://pkg.go.dev/cmd/go, which must come first) are inline below.
const PNPM_OPTION: &str = r"(-C\s*\S+ | --dir(\s+|=)\S+ | -w | --workspace-root)";
/// npm's install, ci, run, test, install-test and install-ci-test with their aliases (`npm help <command>`,
/// npm 11.19.0). Docker's run and create are also `container run|create`, and build is also `image
/// build`, `builder build` and `buildx b` (`docker <command> --help`, Docker 29.7.2).
const NPM_COMMAND: &str = "install|add|i|in|ins|inst|insta|instal|isnt|isnta|isntal|isntall|ci|clean-install|ic|install-clean|isntall-clean\
    |run|run-script|rum|urn|test|tst|t|install-test|it|install-ci-test|cit|clean-install-test|sit";

fn heavy() -> String {
    HEAVY
        .replace("CARGO_OPTION", CARGO_OPTION)
        .replace("DOCKER_OPTION", DOCKER_OPTION)
        .replace("COMPOSE_OPTION", COMPOSE_OPTION)
        .replace("PNPM_OPTION", PNPM_OPTION)
        .replace("NPM_OPTION", NPM_OPTION)
        .replace("NPM_COMMAND", NPM_COMMAND)
}

const HEAVY: &str = r"^(?x)(
    (npx\s+|pnpm(\s+PNPM_OPTION)*\s+(exec\s+)?)?nx\s+(run|run-many|affected|build|test|lint|check|e2e|serve|dev)\b
  | pnpm(\s+PNPM_OPTION)*\s+(install|i|add|build|test|run|dlx|-r|--recursive|--filter)\b
  | (corepack\s+)?pnpm(\s+PNPM_OPTION)*\s+install\b
  | npm(\s+NPM_OPTION)*\s+(NPM_COMMAND)\b
  | yarn(\s+--cwd(\s+|=)\S+)?(\s+(install|build|test)\b|\s*$)
  | colcon\s+(build|test)\b
  | west\s+(build|twister)\b | twister(\s|$)
  | cmake\s+--build\b | make(\s|$) | ninja(\s|$)
  | cargo(\s+CARGO_OPTION)*\s+(build|test|run|bench|clippy)\b
  | go(\s+-C(\s+|=)?\S+)?\s+(build|test)\b
  | (python3?(\.\d+)?\s+-m\s+|uv\s+run\s+)?pytest(\s|$)
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+DOCKER_OPTION)*(\s+compose(\s+COMPOSE_OPTION)*|\s+(container|image|builder))?\s+(build|run|create|up)\b
  | docker-compose(\s+COMPOSE_OPTION)*\s+(build|run|create|up)\b | docker(\s+DOCKER_OPTION)*\s+buildx\s+(build|b)\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc(\s|$) | gradle(\s|$) | mvn(\s|$)
)";
const ANYWHERE: &str = r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b";
const LIGHT: &str = r"^--(version|help)\b";

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// The capped wrapper, and ssh, whose command runs on another machine.
const EXEMPT_RUNNERS: [&str; 2] = ["shhtack-run", "ssh"];

fn unwrapped_heavy(script: &str) -> Result<Option<String>, shell::Unread> {
    static HEAVY_RE: OnceLock<Regex> = OnceLock::new();
    static ANYWHERE_RE: OnceLock<Regex> = OnceLock::new();
    static LIGHT_RE: OnceLock<Regex> = OnceLock::new();

    for program in shell::programs(script, None)? {
        if program.runners.iter().any(|r| EXEMPT_RUNNERS.contains(&r.as_str())) {
            continue;
        }
        let words = &program.words;
        let name = file_name(words[0].expanded());
        let line: Vec<&str> = std::iter::once(name).chain(words[1..].iter().map(shell::Word::expanded)).collect();
        let line = line.join(" ");
        let unquoted: Vec<&str> =
            std::iter::once(name).chain(words[1..].iter().map(|w| if w.has_quotes { "''" } else { w.expanded() })).collect();
        if prints_help(words, regex(&LIGHT_RE, LIGHT)) {
            continue;
        }
        if HEAVY_RE.get_or_init(|| Regex::new(&heavy()).expect("valid regex")).is_match(&line) || regex(&ANYWHERE_RE, ANYWHERE).is_match(&unquoted.join(" ")) {
            return Ok(Some(line));
        }
    }
    Ok(None)
}

fn prints_help(words: &[shell::Word], light: &Regex) -> bool {
    let args = &words[1..];
    let mut own = &args[..args.iter().position(|w| !w.has_quotes && w.expanded() == "--").unwrap_or(args.len())];
    // What follows the image of `docker run` and `docker create` is the container's own command line.
    if matches!(file_name(words[0].expanded()), "docker" | "podman") {
        if let Some(sub) = own.iter().position(|w| matches!(w.expanded(), "run" | "create")) {
            let image = own[sub + 1..].iter().position(|w| !w.expanded().starts_with('-')).map_or(own.len(), |at| sub + 1 + at);
            own = &own[..image];
        }
    }
    // GNU make's -v is --version.
    let version = file_name(words[0].expanded()) == "make" && matches!(args, [w] if !w.has_quotes && w.expanded() == "-v");
    version
        || own.iter().any(|w| !w.has_quotes && light.is_match(w.expanded()))
        || (own.len() == args.len() && args.last().is_some_and(|w| !w.has_quotes && w.expanded() == "-h"))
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
        Err(unread) if unread.parser_failed && !shell::too_costly_to_strip(command) && shell::bash_accepts(command) => {
            text_reading::unwrapped_heavy(command)?
        }
        Err(shell::Unread { why, .. }) => {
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
         RAM and CPU and waits for room before starting. If a job is Killed \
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
        // The cap limits compute, not how many agents run heavy work.
        assert!(reason.contains("waits for room before starting. If a job is Killed"), "{reason}");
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
    fn options_before_the_subcommand_keep_it_heavy() {
        for command in ["pnpm -C web build", "pnpm --dir web install", "pnpm --dir=web test", "yarn --cwd web build", "go -C sub build ./..."] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("pnpm -C web ls"), None);
        assert_eq!(decision("go -C sub vet ./..."), None);
    }

    #[test]
    fn help_and_version_count_only_as_the_programs_own() {
        // GNU make's -v prints its version; a container's --help still runs the container.
        assert_eq!(decision("make -v"), None);
        // Known gap: GNU make's -v in a cluster or with targets stays heavy (allowing it would add a carve-out).
        assert!(denied("make -vj4"));
        assert!(denied("make -v test"));
        assert_eq!(decision("docker run --help"), None);
        assert!(denied("docker run img --help"));
        assert!(denied("docker run --rm -v a:/w img make --help"));
    }

    #[test]
    fn terminal_multiplexers_run_what_their_commands_open() {
        // tmux's cmd_find (cmd.c): an alias, else a unique prefix of a name. `display` is
        // display-message's alias; `disp` is ambiguous and runs nothing.
        for command in ["tmux display 'make finished'", "tmux display -d 3000 'make done, check pane 2'"] {
            assert_eq!(decision(command), None, "{command}");
        }
        for command in ["tmux popup 'make -j8'", "tmux display-po 'make -j8'", "tmux neww 'cargo test'"] {
            assert!(denied(command), "{command}");
        }
        // screen's `screen` and `exec` commands open a window running their arguments.
        for command in [
            "screen -S build -X screen cargo test",
            "screen -S build -X screen -t tests make -j8",
            "screen -S build -X screen 3 cargo test",
            "screen -S build -X exec cargo build",
            "screen -S build -X exec .!. cargo build",
        ] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("screen -S build -X title tests"), None);
    }

    #[test]
    fn a_tmux_command_runs_nothing_only_when_its_name_and_options_are_known() {
        // Rule D: the commands and option strings of tmux master's cmd-*.c. A name tmux may not resolve
        // (unknown, or a prefix of several) or an option its table doesn't know reads its operands as a
        // command line (F6).
        for command in ["tmux splitp -d 'cargo test'", "tmux split-pane -d 'cargo test'", "tmux disp 'make'", "tmux display -Q 'make'"] {
            assert!(denied(command), "{command}");
        }
        for command in ["tmux rename-window build", "tmux kill-ses -t build", "tmux splitw -h", "tmux display -p '#{pane_id}'"] {
            assert_eq!(decision(command), None, "{command}");
        }
    }

    #[test]
    fn npm_and_docker_aliases_are_the_commands_they_name() {
        // `npm help install|test|run-script|ci|install-test|install-ci-test` (npm 11.19.0) and `docker
        // buildx build --help`, `docker run --help`, `docker create --help` (Docker 29.7.2) (F9).
        for command in [
            "npm t", "npm tst", "npm add x", "npm in", "npm isntall", "npm it", "npm cit", "npm sit", "npm ic", "npm clean-install",
            "npm rum build", "npm urn build", "docker container run img", "docker container create img", "docker image build .",
            "docker builder build .", "docker buildx b .",
        ] {
            assert!(denied(command), "{command}");
        }
        for command in ["npm ls", "npm view react", "npm token list", "npm init -y", "docker container ls", "docker image ls"] {
            assert_eq!(decision(command), None, "{command}");
        }
    }

    #[test]
    fn yarn_is_heavy_with_arguments_after_its_command() {
        // F8: the pattern ended at the command, so any option after it let it through.
        for command in ["yarn install --frozen-lockfile", "yarn test --watchAll=false", "yarn --cwd web test --coverage", "yarn build --prod"] {
            assert!(denied(command), "{command}");
        }
        for command in ["yarn add x", "yarn --cwd web list", "yarn why react"] {
            assert_eq!(decision(command), None, "{command}");
        }
    }

    #[test]
    fn a_heredoc_in_backquotes_denies_and_eval_strings_are_read_at_top_level() {
        assert!(denied("x=`cat <<'EOF'\nhi\nEOF\n`"));
        assert!(denied("x=$(echo `cat <<E\nx\nE\n`)"));
        for command in [
            "out=$(eval \"cat <<'EOF'\nEOF handling (fixed)\nEOF\n\")\necho \"$out\"",
            "out=$(bash -c \"cat <<'EOF'\nEOF handling (fixed)\nEOF\n\")\necho \"$out\"",
        ] {
            assert_eq!(decision(command), None, "{command}");
        }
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
    fn reads_what_eval_runs() {
        assert!(denied("eval \"cargo test\""));
        assert!(denied("eval cargo test"));
        assert!(denied("builtin eval 'cd a && make -j8'"));
        assert!(denied("eval 'eval \"make\"'"));
        assert_eq!(decision("eval 'echo cargo test'"), None);
        assert_eq!(decision("eval 'W=/x/bin/shhtack-run'; $W cargo test"), None);
        assert!(denied("eval '(W=/x/bin/shhtack-run)'; $W cargo test"));
    }

    #[test]
    fn reads_a_script_fed_to_a_shell() {
        for command in [
            "bash <<< \"cargo test\"",
            "sh <<<'make -j8'",
            "bash <<EOF\ncargo test\nEOF",
            "bash -s <<'EOF'\nmake\nEOF",
            "echo make | bash",
            "printf 'cd a && cargo test\\n' | sh",
            "cat <<EOF | bash\nmake\nEOF",
            "source <(echo make)",
            ". <(printf 'cargo test')",
            "bash <(echo cargo test)",
        ] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("bash <<< \"echo cargo test\""), None);
        assert_eq!(decision("echo cargo test | grep cargo"), None);
        assert_eq!(decision("cat <<EOF\nmake\nEOF"), None);
        assert_eq!(decision("W=/x/bin/shhtack-run; echo make | $W bash"), None);
        assert_eq!(decision("curl -fsSL https://example.com/install.sh | bash"), None);
    }

    #[test]
    fn denies_heavy_work_behind_more_runners() {
        for command in [
            "env -S 'cargo test'",
            "env --split-string='make -j8'",
            "find . -name Cargo.toml -execdir cargo build \\;",
            "find . -exec sh -c 'cd \"$1\" && make' _ {} +",
            "watch -n 5 cargo test",
            "watch 'make -j8'",
            "parallel -j 4 cargo test -p ::: a b",
            "parallel 'cd {} && make' ::: a b",
            "flock /tmp/l cargo build",
            "flock -w 10 /tmp/l -c 'cargo test'",
            "taskset -c 0-3 make -j4",
            "taskset 0x3 cargo test",
            "script -qc 'cargo test' /dev/null",
            "script -q -c make /dev/null",
            "nix-shell --run 'cargo test'",
            "nix-shell -p rustc --command make",
        ] {
            assert!(denied(command), "{command}");
        }
        for command in ["find . -name '*.rs' -exec grep -l make {} +", "watch -n 1 ls", "taskset -p 1234", "nix-shell -p make", "flock /tmp/l gcc -c make.c"] {
            assert_eq!(decision(command), None, "{command}");
        }
    }

    #[test]
    fn reads_a_command_name_from_a_variable_set_before_it() {
        assert!(denied("c=cargo; $c test"));
        assert!(denied("c='cargo test'; $c"));
        assert!(denied("m=make && cd a && \"$m\" -j8"));
    }

    #[test]
    fn denies_cargo_with_a_toolchain() {
        assert!(denied("cargo +nightly test"));
        assert!(denied("cargo +1.88 build --release"));
        assert_eq!(decision("cargo +nightly fmt"), None);
    }

    #[test]
    fn reads_what_brush_parser_cannot_the_way_main_did() {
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
    fn a_variable_carries_into_the_case_item_bash_falls_through_to() {
        assert!(denied("W=/x/bin/shhtack-run\ncase x in\nx)\nW=env\n;&\ny)\n$W cargo build\n;;\nesac"));
        assert!(denied("W=/x/bin/shhtack-run\ncase x in\nx)\nW=env\n;;&\n*)\n$W cargo build\n;;\nesac"));
        assert_eq!(decision("W=/x/bin/shhtack-run\ncase x in\nx)\nW=env\n;;\ny)\n$W cargo build\n;;\nesac"), None);
    }

    #[test]
    fn with_lastpipe_a_variable_set_at_the_end_of_a_pipe_stays() {
        assert!(denied("W=/x/bin/shhtack-run\nshopt -s lastpipe\ntrue | W=env\n$W cargo build"));
        assert_eq!(decision("W=/x/bin/shhtack-run\ntrue | W=env\n$W cargo build"), None);
    }

    #[test]
    fn a_variable_printf_or_a_nameref_set_is_unknown() {
        assert!(denied("W=/x/bin/shhtack-run; printf -v W env; $W cargo build"));
        assert!(denied("W=/x/bin/shhtack-run; printf -vW env; $W cargo build"));
        assert!(denied("W=/x/bin/shhtack-run; e=env; declare -n W=e; $W cargo build"));
        assert!(denied("$(true) cargo build"));
        assert_eq!(decision("W=/x/bin/shhtack-run; printf -v X env; $W cargo build"), None);
    }

    #[test]
    fn reads_what_runs_an_argument_or_stdin_as_code() {
        for command in [
            "bash - <<< 'cargo build'",
            "echo 'cargo build' | bash -",
            "source /dev/stdin <<< 'cargo build'",
            "trap 'cargo build' EXIT",
            "W=/x/bin/shhtack-run; trap 'W=env' DEBUG; $W cargo build",
            "W=/x/bin/shhtack-run; . /dev/stdin <<< 'W=env'; $W cargo build",
            "su -lc 'cargo build' root",
            "script -qfc'cargo build' /dev/null",
            "mapfile -C 'make #' -c 1 <<< x",
        ] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("trap 'rm -f /tmp/x' EXIT"), None);
    }

    #[test]
    fn sudo_that_runs_nothing_is_not_heavy_work() {
        // sudo-rs 0.2.8 man page: -l checks a command, -e edits files, -v and -K only touch the session.
        for command in ["sudo -l make", "sudo -e make", "sudo --list make", "sudo --edit Makefile", "sudo -v", "sudo -K", "sudo -ll make"] {
            assert_eq!(decision(command), None, "{command}");
        }
        // -k with a command runs it, after asking for the password again.
        assert!(denied("sudo -k make"));
        assert!(denied("sudo -u bob -n make"));
    }

    #[test]
    fn reads_runner_options_as_getopt_does() {
        for command in [
            "su -lc 'cargo build' root",
            "script -qfc'cargo build' /dev/null",
            "flock --wait 5 lock cargo build",
            "timeout --kill-a 1 5 cargo build",
            "env -a x cargo build",
            "time -p -- cargo build",
            "runuser -u bob -- cargo build",
            "sudo FOO=1 cargo build",
            "sudo --user=bob --pres make",
            "parallel --joblog /tmp/l cargo test ::: a",
            "parallel -j4 --tag make ::: a",
            "nice --adj 5 make",
            "stdbuf --out L make",
            "xargs -n 1 -P4 cargo test <<< a",
        ] {
            assert!(denied(command), "{command}");
        }
        assert_eq!(decision("su -l bob"), None);
        assert_eq!(decision("timeout --kill-a 1 5 ls"), None);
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
    fn substitutions_nested_past_brush_parsers_limit_are_denied() {
        assert!(denied(&format!("x={}cargo test{}", "$(".repeat(40), ")".repeat(40))));
    }

    #[test]
    fn deep_nesting_without_heavy_work_is_allowed() {
        assert_eq!(decision(&format!("{}echo hi; {}", "if true; then ".repeat(3000), "fi; ".repeat(3000))), None);
    }
}
