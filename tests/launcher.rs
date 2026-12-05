//! bin/shhtack-hook: when the binary can't be built, guards deny (fail closed) and session_start says so.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn launcher() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/shhtack-hook")
}

/// Run the launcher with an empty target dir and no cargo on PATH, so the build can't happen.
fn run_unbuildable(hook: &str) -> String {
    let empty = std::env::temp_dir().join(format!("shhtack-launcher-{}-{hook}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let mut child = Command::new(launcher())
        .arg(hook)
        .env("CARGO_TARGET_DIR", &empty)
        .env("PATH", "/usr/bin:/bin")
        .env("CARGO_HOME", &empty)
        .env("RUSTUP_HOME", &empty)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(br#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&empty);
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn guards_fail_closed_without_a_binary() {
    if Command::new("/usr/bin/cargo").arg("--version").output().is_ok() {
        eprintln!("skipped: a system cargo in /usr/bin would make the build succeed");
        return;
    }
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let out: serde_json::Value = serde_json::from_str(&run_unbuildable(guard)).expect("JSON");
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny", "{guard}");
        assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("couldn't be built"));
    }
}

#[test]
fn session_start_says_the_mode_did_not_load() {
    if Command::new("/usr/bin/cargo").arg("--version").output().is_ok() {
        return;
    }
    let out: serde_json::Value = serde_json::from_str(&run_unbuildable("session_start")).expect("JSON");
    assert!(out["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("did not load"));
}

#[test]
fn nudges_stay_silent_without_a_binary() {
    if Command::new("/usr/bin/cargo").arg("--version").output().is_ok() {
        return;
    }
    assert_eq!(run_unbuildable("prompt_nudges"), "");
}
