//! bin/shhtack-hook: when the binary can't be built, guards deny (fail closed) and session_start says so.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn launcher() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/shhtack-hook")
}

/// Run the launcher with an empty target dir and no cargo on PATH, so the build can't happen.
fn run_unbuildable(hook: &str) -> String {
    run_unbuildable_with(hook, "none", |_| {})
}

fn run_unbuildable_with(hook: &str, case: &str, setup: impl Fn(&std::path::Path)) -> String {
    let target = std::env::temp_dir().join(format!("shhtack-launcher-{}-{hook}-{case}", std::process::id()));
    std::fs::create_dir_all(&target).unwrap();
    setup(&target);
    let mut child = Command::new(launcher())
        .arg(hook)
        .env("CARGO_TARGET_DIR", &target)
        .env("PATH", "/usr/bin:/bin")
        .env("CARGO_HOME", &target)
        .env("RUSTUP_HOME", &target)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(br#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&target);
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
fn guards_fail_closed_on_an_empty_binary() {
    if Command::new("/usr/bin/cargo").arg("--version").output().is_ok() {
        return;
    }
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let out = run_unbuildable_with(guard, "empty", |target| {
            use std::os::unix::fs::PermissionsExt;
            let bin = target.join("release/shhtack-hooks");
            std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
            std::fs::write(&bin, b"").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        });
        let out: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{guard} printed {out:?}"));
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny", "{guard}");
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
