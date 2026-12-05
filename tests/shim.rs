//! The docker shim that shhtack-run puts first on PATH: every run/create joins the capped slice.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

const SHIM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/libexec/shim/docker");

// One test at a time: a test writes an executable, and a child forked meanwhile by another test's
// thread would hold it open for writing, so exec'ing it could fail with "text file busy".
static SERIAL: Mutex<()> = Mutex::new(());

/// A temp dir holding a stand-in for docker that echoes its args, one per line. Removed on drop.
struct FakeDocker {
    dir: PathBuf,
    real: PathBuf,
}

impl FakeDocker {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shhtack-shim-{}-{}", std::process::id(), test));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("docker");
        fs::write(&real, "#!/bin/sh\nprintf \"%s\\n\" \"$@\"\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
        FakeDocker { dir, real }
    }

    fn args(&self, argv: &[&str]) -> Vec<String> {
        let out = Command::new(SHIM)
            .args(argv)
            .env("SHHTACK_REAL_DOCKER", &self.real)
            .env("SHHTACK_SLICE", "test.slice")
            .output()
            .unwrap();
        assert!(out.status.success(), "shim {argv:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().lines().map(String::from).collect()
    }
}

impl Drop for FakeDocker {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn setup(test: &str) -> (std::sync::MutexGuard<'static, ()>, FakeDocker) {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    (guard, FakeDocker::new(test))
}

#[test]
fn run_gets_cgroup_parent_after_subcommand() {
    let (_g, d) = setup("run");
    assert_eq!(d.args(&["run", "--rm", "img"]), ["run", "--cgroup-parent=test.slice", "--rm", "img"]);
}

#[test]
fn create_and_container_run() {
    let (_g, d) = setup("create");
    assert_eq!(d.args(&["create", "img"])[..2], ["create", "--cgroup-parent=test.slice"]);
    assert_eq!(d.args(&["container", "run", "img"])[..3], ["container", "run", "--cgroup-parent=test.slice"]);
}

#[test]
fn global_options_before_subcommand() {
    let (_g, d) = setup("global");
    assert_eq!(
        d.args(&["--context", "x", "--debug", "run", "img"]),
        ["--context", "x", "--debug", "run", "--cgroup-parent=test.slice", "img"]
    );
}

#[test]
fn explicit_cgroup_parent_kept() {
    let (_g, d) = setup("explicit");
    assert_eq!(d.args(&["run", "--cgroup-parent=mine", "img"]), ["run", "--cgroup-parent=mine", "img"]);
}

#[test]
fn other_commands_untouched() {
    let (_g, d) = setup("other");
    for argv in [&["build", "-t", "x", "."][..], &["ps", "-a"], &["compose", "up"], &["image", "run"]] {
        assert_eq!(d.args(argv), argv);
    }
}

#[test]
fn args_with_spaces_survive() {
    let (_g, d) = setup("spaces");
    assert_eq!(d.args(&["run", "img", "sh", "-c", "echo a  b"]).last().unwrap(), "echo a  b");
}

#[test]
fn refuses_without_real_docker() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert!(Path::new(SHIM).exists());
    let out = Command::new(SHIM).arg("ps").env_remove("SHHTACK_REAL_DOCKER").output().unwrap();
    assert!(!out.status.success());
}
