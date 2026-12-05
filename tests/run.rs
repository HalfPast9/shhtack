//! shhtack-run's admission: the 10 s gap between admissions applies only while agent work still runs
//! in the slice.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RUN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-run");

fn has_user_systemd() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// A fake cgroup root holding the slice with one scope, and a state dir in which something was just
/// admitted. Removed on drop.
struct Admission {
    root: PathBuf,
    scope: PathBuf,
    state: PathBuf,
}

impl Admission {
    /// None (after saying why) when the test can't run here: there's no built-in skip.
    fn setup(test: &str) -> Option<Self> {
        if !has_user_systemd() {
            eprintln!("skipped {test}: admission runs only under a systemd user manager");
            return None;
        }
        let out = Command::new("systemctl")
            .args(["--user", "show", "shhtack-work.slice", "-p", "ControlGroup", "--value"])
            .output()
            .unwrap();
        let cg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if cg.is_empty() {
            eprintln!("skipped {test}: shhtack-work.slice has no cgroup yet: run shhtack-run once first");
            return None;
        }
        let root = std::env::temp_dir().join(format!("shhtack-run-{}-{}", std::process::id(), test));
        let _ = fs::remove_dir_all(&root);
        let scope = root.join("cg").join(cg.trim_start_matches('/')).join("run-x.scope");
        fs::create_dir_all(&scope).unwrap();
        let state = root.join("state").join("shhtack");
        fs::create_dir_all(&state).unwrap();
        let t = Admission { root, scope, state };
        t.admitted(&format!("{}\n", now())); // something was just admitted
        Some(t)
    }

    fn admitted(&self, line: &str) {
        fs::write(self.state.join("admit.last"), line).unwrap();
    }

    fn procs(&self, content: &str) {
        fs::write(self.scope.join("cgroup.procs"), content).unwrap();
    }

    fn start(&self) -> Started {
        let child = Command::new(RUN)
            .arg("true")
            .env("SHHTACK_CGROUP_ROOT", self.root.join("cg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Started(child)
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The wrapper's process, killed on drop so a failed assertion doesn't leave it waiting for room.
struct Started(Child);

impl Started {
    fn still_waiting_after(&mut self, d: Duration) -> bool {
        sleep(d);
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn starts_at_once_when_the_last_job_has_finished() {
    let Some(t) = Admission::setup("finished") else { return };
    t.procs("");
    let t0 = Instant::now();
    let mut proc = t.start();
    let status = loop {
        if let Some(s) = proc.0.try_wait().unwrap() {
            break s;
        }
        assert!(t0.elapsed() < Duration::from_secs(8), "still waiting after 8 s");
        sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "exited {status}");
    assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
}

#[test]
fn waits_for_a_job_admitted_but_not_in_the_slice_yet() {
    // Seen in a measured burst: two jobs started together were both admitted, because the first
    // hadn't reached the slice when the second checked. The admitted pid closes that window.
    let Some(t) = Admission::setup("admitted") else { return };
    t.procs("");
    t.admitted(&format!("{} {}\n", now(), std::process::id()));
    let mut proc = t.start();
    assert!(
        proc.still_waiting_after(Duration::from_secs(3)),
        "admitted inside the gap while the last admitted job was alive"
    );
}

#[test]
fn waits_out_the_gap_while_a_job_still_runs() {
    let Some(t) = Admission::setup("busy") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    let mut proc = t.start();
    assert!(
        proc.still_waiting_after(Duration::from_secs(3)),
        "admitted inside the 10 s gap while the slice was busy"
    );
}
