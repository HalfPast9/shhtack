//! shhtack-run's output: long output written to Claude Code's own capture file reaches the agent
//! trimmed, with every error, the last lines and the path of a log that holds all of it.

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const RUN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-run");

/// 1000 numbered lines on stdout, a compile error in the middle and a failed test near the end
/// on stderr, then exit 3.
const LONG: &str = r#"
for i in $(seq 1 1000); do
  echo "line $i"
  [ "$i" = 500 ] && printf 'error[E0425]: cannot find value `x`\n --> src/main.rs:2:5\n' >&2
  [ "$i" = 850 ] && echo "thread 'adds' panicked at src/lib.rs:9:5:" >&2
done
exit 3"#;

struct Run {
    dir: PathBuf,
}

impl Run {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shhtack-run-out-{}-{}", std::process::id(), test));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("tasks")).unwrap();
        Run { dir }
    }

    fn command(&self, script: &str) -> Command {
        let mut c = Command::new(RUN);
        c.args(["bash", "-c", script])
            .env("CLAUDECODE", "1")
            .env("SHHTACK_NOWAIT", "1")
            .env_remove("SHHTACK_FULL_OUTPUT")
            .env("XDG_STATE_HOME", self.dir.join("state"));
        c
    }

    /// Stdout and stderr both go to `name`, the way Claude Code's Bash tool captures a command.
    fn to_file(&self, mut c: Command, name: &str) -> (i32, String) {
        let path = self.dir.join(name);
        let f = File::create(&path).unwrap();
        let status = c.stdout(f.try_clone().unwrap()).stderr(f).status().unwrap();
        (status.code().unwrap(), fs::read_to_string(path).unwrap())
    }

    fn captured(&self, script: &str) -> (i32, String) {
        self.to_file(self.command(script), "tasks/b1.output")
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn log_path(shown: &str) -> PathBuf {
    let line = shown.lines().rev().find(|l| l.contains("full output: ")).expect("no log line");
    let rest = &line[line.find("full output: ").unwrap() + "full output: ".len()..];
    PathBuf::from(rest.split_whitespace().next().unwrap())
}

#[test]
fn long_output_is_trimmed_to_errors_and_the_tail() {
    let t = Run::new("long");
    let (code, shown) = t.captured(LONG);
    assert_eq!(code, 3);
    for want in [
        "error[E0425]: cannot find value `x`",
        " --> src/main.rs:2:5",
        "line 499",
        "line 503",
        "thread 'adds' panicked at src/lib.rs:9:5:",
        "line 901",
        "line 1000",
    ] {
        assert!(shown.lines().any(|l| l == want), "missing {want:?} in:\n{shown}");
    }
    assert!(!shown.lines().any(|l| l == "line 300"), "line 300 was not cut:\n{shown}");
    assert!(shown.len() < 3000, "{} characters shown", shown.len());

    let log = fs::read_to_string(log_path(&shown)).unwrap();
    assert_eq!(log.lines().count(), 1003, "the log keeps every line");
}

#[test]
fn short_output_passes_unchanged() {
    let t = Run::new("short");
    let script = "seq 1 120; echo 'error: boom' >&2; exit 1";
    let (code, shown) = t.captured(script);
    assert_eq!(code, 1);
    let expected: String = (1..=120).map(|i| format!("{i}\n")).collect::<String>() + "error: boom\n";
    assert_eq!(shown, expected);
}

#[test]
fn full_output_when_asked() {
    let t = Run::new("full");
    let mut c = t.command(LONG);
    c.env("SHHTACK_FULL_OUTPUT", "1");
    let (code, shown) = t.to_file(c, "tasks/b1.output");
    assert_eq!(code, 3);
    assert_eq!(shown.lines().count(), 1003);
}

#[test]
fn full_output_when_stdout_is_not_claude_codes() {
    let t = Run::new("other");
    // A file the agent chose (`> build.log 2>&1`).
    let (code, shown) = t.to_file(t.command(LONG), "build.log");
    assert_eq!(code, 3);
    assert_eq!(shown.lines().count(), 1003);
    // A pipe into another program.
    let out = t.command(LONG).stderr(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 1000);
}

#[test]
fn output_streams_while_the_command_runs() {
    let t = Run::new("stream");
    let path = t.dir.join("tasks/b1.output");
    let f = File::create(&path).unwrap();
    let mut child = t
        .command("echo started; sleep 4")
        .stdout(f.try_clone().unwrap())
        .stderr(f)
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    let seen = loop {
        if fs::read_to_string(&path).unwrap().contains("started") {
            break true;
        }
        if t0.elapsed() > Duration::from_secs(3) {
            break false;
        }
        sleep(Duration::from_millis(50));
    };
    let _ = child.kill();
    let _ = child.wait();
    assert!(seen, "nothing shown while the command ran");
}
