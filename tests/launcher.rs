//! bin/shhtack-hook: when the binary can't be built, guards deny (fail closed) and session_start says so.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

const LAUNCHER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-hook");

// One test at a time: a test writes executables, and a child forked meanwhile by another test's
// thread would hold one open for writing, so exec'ing it could fail with "text file busy".
static SERIAL: Mutex<()> = Mutex::new(());

/// A scratch dir holding a target dir and a `cargo` that always fails, so the launcher can't build
/// whatever cargo the machine has. Removed on drop.
struct Unbuildable {
    dir: PathBuf,
}

impl Unbuildable {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shhtack-launcher-{}-{test}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        executable(&dir.join("bin/cargo"), "#!/bin/sh\necho 'error: fake cargo' >&2\nexit 101\n");
        Unbuildable { dir }
    }

    fn target(&self) -> PathBuf {
        self.dir.join("target")
    }

    fn run(&self, hook: &str) -> String {
        let path = format!("{}:/usr/bin:/bin", self.dir.join("bin").display());
        run(hook, &self.target(), &path, "ls")
    }
}

impl Drop for Unbuildable {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn executable(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Run the launcher on a Bash event for `command` and return what it printed.
fn run(hook: &str, target: &Path, path: &str, command: &str) -> String {
    let event = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "."});
    let mut child = Command::new(LAUNCHER)
        .arg(hook)
        .env("CARGO_TARGET_DIR", target)
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{hook} exited {:?}", out.status);
    String::from_utf8(out.stdout).unwrap()
}

fn denial(label: &str, out: &str) -> String {
    let out: serde_json::Value = serde_json::from_str(out).unwrap_or_else(|_| panic!("{label} printed {out:?}"));
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny", "{label}");
    out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string()
}

#[test]
fn guards_fail_closed_without_a_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let scratch = Unbuildable::new("none");
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let reason = denial(guard, &scratch.run(guard));
        assert!(reason.contains("couldn't be built: it didn't build or didn't run"), "{guard}: {reason}");
        assert!(reason.contains("cargo clean -p shhtack-hooks"), "{guard}: {reason}");
    }
}

#[test]
fn guards_fail_closed_on_a_broken_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let broken: [(&str, fn(&Path)); 5] = [
        ("empty", |bin| executable(bin, "")),
        ("truncated", |bin| executable(bin, &fs::read(std::env::current_exe().unwrap()).unwrap()[..65536])),
        ("a newline", |bin| executable(bin, "\n")),
        ("a silent script", |bin| executable(bin, "#!/bin/sh\nexit 0\n")),
        ("a link to /bin/true", |bin| std::os::unix::fs::symlink("/bin/true", bin).unwrap()),
    ];
    for (how, make) in broken {
        let scratch = Unbuildable::new(how);
        let bin = scratch.target().join("release/shhtack-hooks");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        make(&bin);
        for guard in ["no_attribution", "no_merge", "heavy_commands"] {
            let reason = denial(guard, &scratch.run(guard));
            assert!(reason.contains("cargo clean -p shhtack-hooks"), "{how} {guard}: {reason}");
        }
    }
}

/// A binary broken after cargo built it is rebuilt, and the guard then judges the command itself.
#[test]
fn a_broken_binary_is_rebuilt() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Kept between runs, so only the first run builds the dependencies.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("launcher-built");
    let bin = target.join("release/shhtack-hooks");
    let cargo_dir = Path::new(env!("CARGO")).parent().unwrap();
    let path = format!("{}:/usr/bin:/bin", cargo_dir.display());
    let attributed = "git commit -m 'fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>'";
    let breaks: [(&str, fn(&Path)); 6] = [
        ("emptied in place", |bin| fs::write(bin, "").unwrap()),
        ("truncated in place", |bin| fs::OpenOptions::new().write(true).open(bin).unwrap().set_len(65536).unwrap()),
        ("zeroed in place", |bin| fs::write(bin, vec![0; fs::metadata(bin).unwrap().len() as usize]).unwrap()),
        ("overwritten with a newline", |bin| fs::write(bin, "\n").unwrap()),
        ("overwritten with a silent script", |bin| fs::write(bin, "#!/bin/sh\nexit 0\n").unwrap()),
        ("replaced by a link to /bin/true", |bin| {
            fs::remove_file(bin).unwrap();
            std::os::unix::fs::symlink("/bin/true", bin).unwrap();
        }),
    ];
    // A failed run can leave the link to /bin/true behind: never write through it.
    if bin.is_symlink() {
        fs::remove_file(&bin).unwrap();
    }
    assert_eq!(run("no_attribution", &target, &path, "ls"), "", "a fresh build allows ls");
    for (how, break_it) in breaks {
        assert!(!bin.is_symlink(), "before {how}: the binary is a link");
        break_it(&bin);
        let reason = denial(how, &run("no_attribution", &target, &path, attributed));
        assert!(reason.contains("AI attribution line"), "{how}: {reason}");
        assert_eq!(run("no_attribution", &target, &path, "ls"), "", "{how}");
    }
}

#[test]
fn session_start_says_the_mode_did_not_load() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let out: serde_json::Value = serde_json::from_str(&Unbuildable::new("session").run("session_start")).expect("JSON");
    assert!(out["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("did not load"));
}

#[test]
fn nudges_stay_silent_without_a_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(Unbuildable::new("nudges").run("prompt_nudges"), "");
}
