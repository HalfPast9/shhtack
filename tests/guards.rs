//! The guards as Claude Code runs them: whatever the command, the binary exits 0 and prints a decision.
//! Claude Code lets the command run when its guard exits with a code other than 0 or 2, times out, or
//! prints JSON it can't parse: https://code.claude.com/docs/en/hooks#block-the-action-when-a-hook-fails

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_shhtack-hooks");

fn decision(hook: &str, command: &str) -> String {
    let event = json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "/"});
    let mut child = Command::new(BIN)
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
        return "allow".into();
    }
    let value: Value = serde_json::from_str(&stdout).unwrap();
    value["hookSpecificOutput"]["permissionDecision"].as_str().unwrap().to_string()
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
        child.stdin.take().unwrap().write_all(event.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let ran_main = stderr.contains("panicked") || stderr.contains("memory allocation");
        let denied = out.status.success() && stdout.contains("\"deny\"");
        assert!(denied || (!out.status.success() && !ran_main), "{mib} MiB: {} {stdout:?} {stderr}", out.status);
    }
}
