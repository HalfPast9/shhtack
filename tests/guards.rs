//! The guards as Claude Code runs them: whatever the command, the binary exits 0 and prints a decision.
//! Claude Code lets the command run when its guard exits with a code other than 0 or 2, times out, or
//! prints JSON it can't parse: https://code.claude.com/docs/en/hooks#block-the-action-when-a-hook-fails

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_shhtack-hooks");

fn decision(hook: &str, command: &str) -> String {
    reasoned(hook, command, None).0
}

/// The decision and its reason, with the binary's address space capped at `cap` bytes when given.
fn reasoned(hook: &str, command: &str, cap: Option<usize>) -> (String, String) {
    let event = json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "/"});
    let mut child = match cap {
        Some(bytes) => {
            let mut prlimit = Command::new("prlimit");
            prlimit.arg(format!("--as={bytes}")).arg(BIN);
            prlimit
        }
        None => Command::new(BIN),
    };
    let mut child = child
        .arg(hook)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{hook} exited with {} on {:.60}…", out.status, command);
    let stdout = String::from_utf8(out.stdout).unwrap();
    if stdout.trim().is_empty() {
        return ("allow".into(), String::new());
    }
    let value: Value = serde_json::from_str(&stdout).unwrap();
    let output = &value["hookSpecificOutput"];
    (output["permissionDecision"].as_str().unwrap().into(), output["permissionDecisionReason"].as_str().unwrap().into())
}

#[test]
fn input_that_overflows_the_parser_is_denied() {
    let bangs = format!("[[ {}a ]]; ", "! ".repeat(5000));
    let ands = format!("[[ a{} ]]; ", " && a".repeat(100_000));
    for test in [bangs, ands] {
        assert_eq!(decision("heavy_commands", &format!("{test}make")), "deny");
        assert_eq!(decision("no_merge", &format!("{test}git push origin main")), "deny");
    }
}

#[test]
fn a_nul_byte_is_denied() {
    assert_eq!(decision("heavy_commands", "make\0 all"), "deny");
    assert_eq!(decision("no_merge", "git\0 push origin main"), "deny");
}

#[test]
fn many_heredocs_answer_in_time() {
    let start = std::time::Instant::now();
    assert_eq!(decision("no_merge", &"cat <<A\n".repeat(40_000)), "allow");
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "took {:?}", start.elapsed());
}

#[test]
fn deeply_nested_eval_is_denied() {
    // Each `eval` reads the rest again: 3,000 of them ran the reading past its time limit, and the
    // fallback for input brush-parser can't read missed the `make` the way main does.
    let evals = "eval ".repeat(3000);
    assert_eq!(decision("heavy_commands", &format!("{evals}make")), "deny");
}

#[test]
fn a_guard_short_of_memory_denies_or_never_starts() {
    // Under a small address-space limit the supervisor couldn't start its threads: the panic exited 101
    // with nothing on stdout, which Claude Code lets through. Lower still, the loader can't map libc
    // (exit 127, or a segfault before main), which no code in the binary can answer.
    if Command::new("prlimit").arg("--version").output().is_err() {
        eprintln!("skipped: no prlimit");
        return;
    }
    let event = json!({"tool_name": "Bash", "tool_input": {"command": "git push origin main"}, "cwd": "/"}).to_string();
    for mib in 3..=48 {
        let mut child = Command::new("prlimit")
            .arg(format!("--as={}", mib << 20))
            .args([BIN, "no_merge"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A child that can't start exits before reading its stdin: the write then fails with a broken pipe.
        let _ = child.stdin.take().unwrap().write_all(event.as_bytes());
        let out = child.wait_with_output().unwrap();
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        // Rust's runtime can't map the main thread's signal stack: it aborts before main, as the loader does.
        let before_main = stderr.contains("initialization or cleanup bug");
        let ran_main = !before_main && (stderr.contains("panicked") || stderr.contains("memory allocation"));
        let denied = out.status.success() && stdout.contains("\"deny\"");
        assert!(denied || (!out.status.success() && !ran_main), "{mib} MiB: {} {stdout:?} {stderr}", out.status);
    }
}

#[test]
fn memory_grows_with_the_input_not_with_commands_times_variables() {
    // Each program kept a copy of every variable: this 160 KB command took 1.8 GB.
    let command = format!("v={}\n{}", "x".repeat(150_000), "true\n".repeat(12_000));
    assert_eq!(reasoned("no_merge", &command, Some(256 << 20)).0, "allow");
    let (decision, reason) = reasoned("no_merge", &format!("{command}g=git; $g push origin main"), Some(256 << 20));
    assert!(decision == "deny" && reason.contains("pushing to main"), "{reason}");
    // 64 directories up to 48 KB long, kept by every program after them.
    let cds: String = (0..6).map(|i| format!("true || cd d{i}{}\n", "a".repeat(8000))).collect();
    assert_eq!(reasoned("no_merge", &format!("{cds}{}", "true\n".repeat(2000)), Some(256 << 20)).0, "allow");
}

fn raw_output(hook: &str, raw: &[u8]) -> (bool, String) {
    let mut child = Command::new(BIN).arg(hook).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(raw).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn an_event_a_guard_cannot_read_is_denied() {
    // serde_json refuses a lone surrogate, and the event read as null had no command: allowed.
    let surrogate = br#"{"tool_name":"Bash","tool_input":{"command":"cargo build --release # \ud800"},"cwd":"/"}"#;
    let events: [&[u8]; 5] = [
        surrogate,
        b"not json",
        b"",
        br#"{"tool_name":"Bash","tool_input":{},"cwd":"/"}"#,
        br#"{"tool_name":"Bash","tool_input":{"command":5},"cwd":"/"}"#,
    ];
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        for event in events {
            let (exited_0, stdout) = raw_output(guard, event);
            let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("{guard} {:?}: {stdout:?}", String::from_utf8_lossy(event)));
            assert!(exited_0, "{guard}");
            assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny", "{guard} {:?}", String::from_utf8_lossy(event));
        }
    }
    for hook in ["prompt_nudges", "after_search"] {
        assert_eq!(raw_output(hook, b"not json"), (true, String::new()), "{hook}");
    }
}

/// 26 variables, each `$((next))+$((next))`: read afresh in every nested `$((...))`, they took 2^26 steps.
fn slow_arithmetic() -> String {
    let chain: String = (0..26).map(|i| format!("a{i}='$((a{n}))+$((a{n}))'\n", n = i + 1)).collect();
    format!("{chain}a26=1\nfalse && echo $((a0))\n")
}

#[test]
fn a_slow_walk_is_denied_not_read_as_main_did() {
    // A walk still running at the reading's time limit was read the way main reads text, which misses
    // all of these.
    let slow = slow_arithmetic();
    assert_eq!(decision("heavy_commands", &format!("{slow}sudo cargo build")), "deny");
    assert_eq!(decision("heavy_commands", &format!("{slow}echo $(cargo build)")), "deny");
    assert_eq!(decision("no_merge", &format!("{slow}x=$(git push origin main)")), "deny");
    for runner in ["env ", "sudo "] {
        assert_eq!(decision("heavy_commands", &format!("{}cargo build", runner.repeat(50_000))), "deny", "{runner}");
    }
    assert_eq!(decision("heavy_commands", &format!("echo $(cargo build)\n{}ls", "env ".repeat(16_000))), "deny");
}

#[test]
fn arithmetic_reads_each_variable_once() {
    let start = std::time::Instant::now();
    assert_eq!(decision("heavy_commands", &format!("{}echo ok", slow_arithmetic())), "allow");
    assert!(start.elapsed() < std::time::Duration::from_secs(1), "took {:?}", start.elapsed());
    // A variable whose arithmetic names itself recursed until the stack overflowed.
    assert_eq!(decision("heavy_commands", "x='a[$((x))]'; false && echo $((x)); echo ok"), "allow");
}

#[test]
fn a_runner_chain_keeps_to_the_memory_budget() {
    // Each xargs copied the rest of the chain: 10,000 of them took 1.8 GB.
    let (decision, reason) = reasoned("heavy_commands", &format!("{}ls", "xargs ".repeat(10_000)), Some(512 << 20));
    assert!(decision == "deny" && reason.contains("too large to check"), "{reason}");
}

#[test]
fn keys_typed_into_a_terminal_are_read_as_commands() {
    for command in ["tmux send-keys -t x 'git push origin main' Enter", "screen -X stuff 'git push origin main^M'"] {
        assert_eq!(decision("no_merge", command), "deny", "{command}");
    }
    assert_eq!(decision("heavy_commands", "tmux send-keys 'cargo build' C-m"), "deny");
    assert_eq!(decision("no_merge", "tmux send-keys -t x 'git status' Enter"), "allow");
}

#[test]
fn git_is_asked_once_per_directory_and_question() {
    // 60 directories the shell may be in, and 200 runs of an alias git looks up in each: 22 s.
    let cds: String = (0..60).map(|i| format!(": || cd /d{i}; ")).collect();
    let start = std::time::Instant::now();
    decision("no_merge", &format!("{cds}\n{}", "git lg -1\n".repeat(200)));
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "took {:?}", start.elapsed());
}

#[test]
fn a_heredoc_ends_where_bash_ends_it_whatever_its_quotes() {
    // brush-parser read `<<$'E'` as ending at `$E`, so the body ran on over the push bash runs.
    for open in ["<<$'E'", "<<$\"E\"", "<<a$'E'b", "<<-$'E'", "<<$'E\\x46'"] {
        let end = match open {
            "<<a$'E'b" => "aEb",
            "<<$'E\\x46'" => "EF",
            "<<-$'E'" => "\tE",
            _ => "E",
        };
        assert_eq!(decision("no_merge", &format!("cat {open}\nx\n{end}\ngit push origin main")), "deny", "{open}");
        assert_eq!(decision("no_merge", &format!("cat {open}\nx\n{end}\ngit push origin main\n$E\n")), "deny", "{open}");
        assert_eq!(decision("heavy_commands", &format!("cat {open}\nx\n{end}\ncargo build")), "deny", "{open}");
    }
    assert_eq!(decision("heavy_commands", "git commit -F- <<'MSG'\nfix: thing\nMSG\ngit status"), "allow");
}

#[test]
fn a_heredoc_in_a_substitution_cannot_hide_what_runs_after_it() {
    let hidden = |tail: &str| format!("y=$(cat <<EOF\nx\nEOF)\n{tail}\nEOF\n)");
    assert_eq!(decision("no_merge", &hidden("git push origin main")), "deny");
    assert_eq!(decision("heavy_commands", &hidden("cargo build")), "deny");
    assert_eq!(decision("no_merge", "git commit -m \"$(cat <<'EOF'\nfix: x\nEOF)\"\ngit push origin main\nEOF\n)\""), "deny");
    assert_eq!(decision("heavy_commands", "git commit -m \"$(cat <<'EOF'\nfix: x\n\nRan cargo build.\nEOF\n)\""), "allow");
}

#[test]
fn a_cd_follows_the_cdpath_the_hook_inherits() {
    // bash takes CDPATH from its environment, which the hook shares with Claude Code's shell.
    let parent = std::env::temp_dir().join(format!("shhtack-cdpath-{}", std::process::id()));
    let repo = parent.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").args(["init", "-q", "-b", "main"]).arg(&repo).status().unwrap().success());
    let event = json!({"tool_name": "Bash", "tool_input": {"command": "cd repo && git push"}, "cwd": "/"});
    let mut child = Command::new(BIN).arg("no_merge").env("CDPATH", &parent).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&parent);
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"deny\""), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn a_variable_set_in_a_way_the_walk_cannot_follow_is_unknown() {
    // Each sets W to `env` in bash (bash 5.2), so cargo runs without the wrapper.
    let w = "W=/x/bin/shhtack-run; ";
    for set in [
        "builtin printf -v W env",
        "command printf -v W env",
        "builtin declare W=env",
        "command export W=env",
        "builtin read W <<< env",
        "e=env; builtin declare -n W=e",
        "declare -n R=W; R=env",
        "declare -n R=W; read R <<< env",
        "declare -n R=W; W=/y/bin/shhtack-run; R=env",
        "n=W; printf -v \"$n\" env",
        "n=W; declare \"$n=env\"",
        "n=W; export \"$n\"=env",
        "f() { local -n r=W; r=env; }; f",
        "declare -l W; W=ENV",
    ] {
        assert_eq!(decision("heavy_commands", &format!("{w}{set}; $W cargo build")), "deny", "{set}");
    }
    for lastpipe in ["bash -O lastpipe -c '{}'", "bash -eO lastpipe -c '{}'", "o=lastpipe; shopt -s $o; {}"] {
        let command = lastpipe.replace("{}", "W=/x/bin/shhtack-run; true | W=env; $W cargo build");
        assert_eq!(decision("heavy_commands", &command), "deny", "{command}");
    }
    for set in ["declare X=1", "export W", "local x", "read -r line <<< x", "printf -v x %s y", "shopt -s extglob; true | W=env"] {
        assert_eq!(decision("heavy_commands", &format!("{w}{set}; $W cargo build")), "allow", "{set}");
    }
}

#[test]
fn a_git_that_does_not_answer_reads_as_on_main() {
    // A push with no refspec goes where HEAD is. A git that couldn't start, or didn't answer within its
    // 5 s, read as "not on main": the push went through.
    let dir = std::env::temp_dir().join(format!("shhtack-silent-git-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let git = dir.join("git");
    std::fs::write(&git, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let decide = |path: &str, cwd: &str| {
        let event = json!({"tool_name": "Bash", "tool_input": {"command": "git push"}, "cwd": cwd}).to_string();
        let mut child = Command::new(BIN).arg("no_merge").env("PATH", path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(event.as_bytes()).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let silent = dir.to_str().unwrap();
    assert!(decide(silent, "/").contains("pushing to main"), "a git that times out");
    assert!(decide("/nonexistent", "/").contains("pushing to main"), "no git to start");
    // git's own answer that this isn't a repository stays "not on main", as main reads it.
    assert_eq!(decide(&std::env::var("PATH").unwrap(), "/"), "");
    let _ = std::fs::remove_dir_all(&dir);
}
