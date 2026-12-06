//! The guards as Claude Code runs them: whatever the command, the binary exits 0 and prints a decision.
//! Claude Code runs a command unchecked when its guard exits non-zero or prints nothing it can read.

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_shhtack-hooks");

/// The guard's decision for `command` ("deny", or "allow" when it prints nothing), asserting it exited 0.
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
    // No shell can be handed a NUL in a command, so there's no telling what would run.
    assert_eq!(decision("heavy_commands", "make\0 all"), "deny");
    assert_eq!(decision("no_merge", "git\0 push origin main"), "deny");
}

#[test]
fn many_heredocs_answer_in_time() {
    // Each unterminated `<<A` used to rescan the rest of the command: quadratic, past the hook timeout
    // at a couple of megabytes.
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
