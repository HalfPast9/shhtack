//! shhtack-run's admission: the gap between admissions applies only while agent work still runs in
//! the slice, and is 10 s only near the limits.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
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

fn meminfo_kb(key: &str) -> u64 {
    let info = fs::read_to_string("/proc/meminfo").unwrap();
    let line = info.lines().find(|l| l.starts_with(key)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn mem_total_kb() -> u64 {
    meminfo_kb("MemTotal:")
}

/// The machine has the headroom that lets admissions come 2 s apart, outside what the test fakes.
fn machine_has_headroom() -> bool {
    let load: f64 = fs::read_to_string("/proc/loadavg").unwrap().split(' ').next().unwrap().parse().unwrap();
    let cores = std::thread::available_parallelism().unwrap().get() as f64;
    meminfo_kb("MemAvailable:") > mem_total_kb() * 35 / 100 && load < cores * 0.4
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// A fake cgroup root holding the slice with one scope, and a state dir in which something was just
/// admitted. Removed on drop.
struct Admission {
    root: PathBuf,
    slice: PathBuf,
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
        let slice = root.join("cg").join(cg.trim_start_matches('/'));
        let scope = slice.join("run-x.scope");
        fs::create_dir_all(&scope).unwrap();
        let state = root.join("state").join("shhtack");
        fs::create_dir_all(&state).unwrap();
        let t = Admission { root, slice, scope, state };
        t.admitted(&format!("{}\n", now())); // something was just admitted
        Some(t)
    }

    fn admitted(&self, line: &str) {
        fs::write(self.state.join("admit.last"), line).unwrap();
    }

    /// Agent work in the slice, as a share of RAM.
    fn slice_holds(&self, percent: u64) {
        let anon = mem_total_kb() * 1024 * percent / 100;
        fs::write(self.slice.join("memory.stat"), format!("anon {anon}\n")).unwrap();
    }

    fn procs(&self, content: &str) {
        fs::write(self.scope.join("cgroup.procs"), content).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(RUN);
        cmd.arg("true")
            .env("SHHTACK_CGROUP_ROOT", self.root.join("cg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .stderr(Stdio::piped());
        cmd
    }

    fn start(&self) -> Started {
        Started(self.command().spawn().unwrap())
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

    fn exits_within(&mut self, d: Duration) -> ExitStatus {
        let t0 = Instant::now();
        loop {
            if let Some(s) = self.0.try_wait().unwrap() {
                return s;
            }
            assert!(t0.elapsed() < d, "still waiting after {d:?}");
            sleep(Duration::from_millis(50));
        }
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
    let status = t.start().exits_within(Duration::from_secs(8));
    assert!(status.success(), "exited {status}");
    assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
}

#[test]
fn admits_2_s_after_the_last_job_when_there_is_headroom() {
    let Some(t) = Admission::setup("headroom") else { return };
    if !machine_has_headroom() {
        eprintln!("skipped admits_2_s_after_the_last_job_when_there_is_headroom: the machine is busy");
        return;
    }
    t.procs(&format!("{}\n", std::process::id()));
    t.admitted(&format!("{} {}\n", now() - 3, std::process::id()));
    let status = t.start().exits_within(Duration::from_secs(2));
    assert!(status.success(), "exited {status}");
}

#[test]
fn a_waiting_job_does_not_hold_the_next_one_while_it_sleeps() {
    let Some(t) = Admission::setup("sleeping") else { return };
    t.procs("");
    t.slice_holds(75); // over the 70% gate: the first job waits
    let _first = t.start();
    sleep(Duration::from_secs(1));
    fs::remove_file(t.slice.join("memory.stat")).unwrap();
    let t0 = Instant::now();
    let status = t.start().exits_within(Duration::from_secs(8));
    assert!(status.success(), "exited {status}");
    assert!(t0.elapsed() < Duration::from_millis(2500), "took {:?}", t0.elapsed());
}

#[test]
fn the_reported_wait_counts_the_wait_for_the_lock() {
    let Some(t) = Admission::setup("lockwait") else { return };
    t.procs("");
    let lock = t.state.join("admit.lock");
    let mut holder = Command::new("flock").arg(&lock).args(["sleep", "2"]).spawn().unwrap();
    sleep(Duration::from_millis(300));
    let out = t.command().output().unwrap();
    holder.wait().unwrap();
    assert!(out.status.success(), "exited {}", out.status);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("admitted after 1s") || stderr.contains("admitted after 2s"), "stderr: {stderr}");
}

#[test]
fn waits_for_a_job_admitted_but_not_in_the_slice_yet() {
    // Seen in a measured burst: two jobs started together were both admitted, because the first
    // hadn't reached the slice when the second checked. The admitted pid closes that window.
    let Some(t) = Admission::setup("admitted") else { return };
    t.procs("");
    t.slice_holds(50); // near the limits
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
    t.slice_holds(50); // near the limits
    let mut proc = t.start();
    assert!(
        proc.still_waiting_after(Duration::from_secs(3)),
        "admitted inside the 10 s gap while the slice was busy"
    );
}
