//! shhtack-run's admission: the gap between admissions applies only while agent work still runs in
//! the slice, and is 10 s only near the limits.

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OVER_THE_70_PERCENT_GATE: u64 = 75;
const PAST_THE_40_PERCENT_HEADROOM: u64 = 50;
const RUN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-run");

fn has_user_systemd() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn mem_total_kb() -> u64 {
    let info = fs::read_to_string("/proc/meminfo").unwrap();
    let line = info.lines().find(|l| l.starts_with("MemTotal:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn cores() -> u64 {
    let out = Command::new("nproc").arg("--all").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// A fake cgroup root holding the slice with one scope, a fake /proc reading an idle machine (90% of
/// RAM available, no load) so the real machine's load can't hold a test past its time limit, and a
/// state dir in which something was just admitted. All under one directory, removed on drop.
struct Admission {
    root: PathBuf,
    slice: PathBuf,
    scope: PathBuf,
    state: PathBuf,
    proc: PathBuf,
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
        let proc = root.join("proc");
        fs::create_dir_all(&proc).unwrap();
        let t = Admission { root, slice, scope, state, proc };
        t.mem_available(90);
        t.load(0.0);
        t.admitted(&format!("{}\n", now())); // something was just admitted
        Some(t)
    }

    /// An admission the way an older shhtack-run records it: whole seconds in admit.last only.
    fn admitted(&self, line: &str) {
        fs::write(self.state.join("admit.last"), line).unwrap();
    }

    fn slice_holds(&self, percent: u64) {
        let anon = mem_total_kb() * 1024 * percent / 100;
        fs::write(self.slice.join("memory.stat"), format!("anon {anon}\n")).unwrap();
    }

    fn mem_available(&self, percent: u64) {
        let kb = mem_total_kb() * percent / 100;
        fs::write(self.proc.join("meminfo"), format!("MemAvailable: {kb} kB\n")).unwrap();
    }

    /// The 1-minute load, as a share of the machine's cores.
    fn load(&self, per_core: f64) {
        let load = per_core * cores() as f64;
        fs::write(self.proc.join("loadavg"), format!("{load:.2} {load:.2} {load:.2} 1/100 1\n")).unwrap();
    }

    fn procs(&self, content: &str) {
        fs::write(self.scope.join("cgroup.procs"), content).unwrap();
    }

    fn command(&self) -> Command {
        self.command_running(&["true"])
    }

    fn command_running(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(RUN);
        cmd.args(args)
            .env("SHHTACK_CGROUP_ROOT", self.root.join("cg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("SHHTACK_PROC_ROOT", &self.proc)
            .stderr(Stdio::piped());
        cmd
    }

    fn start(&self) -> Started {
        Started(self.command().spawn().unwrap())
    }

    fn lock_is_free(&self) -> bool {
        let lock = self.state.join("admit.lock");
        Command::new("flock").args(["-n"]).arg(&lock).arg("true").status().unwrap().success()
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
    t.procs(&format!("{}\n", std::process::id()));
    let mut proc = t.start();
    assert!(proc.still_waiting_after(Duration::from_millis(500)), "admitted inside the 2 s gap");
    let status = proc.exits_within(Duration::from_secs(4));
    assert!(status.success(), "exited {status}");
}

#[test]
fn admits_10_s_after_the_last_job_near_the_limits() {
    let Some(t) = Admission::setup("near") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
    t.admitted(&format!("{}\n", now() - 8));
    let mut proc = t.start();
    assert!(proc.still_waiting_after(Duration::from_millis(500)), "admitted inside the 10 s gap");
    let status = proc.exits_within(Duration::from_secs(5));
    assert!(status.success(), "exited {status}");
}

#[test]
fn an_admission_time_with_a_leading_zero_is_read_as_decimal() {
    let Some(t) = Admission::setup("zero") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
    t.admitted("0999\n");
    let before = now();
    let out = t.command().output().unwrap();
    assert!(out.status.success(), "exited {}", out.status);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.is_empty(), "stderr: {stderr}");
    let last = fs::read_to_string(t.state.join("admit.last")).unwrap();
    let at: u64 = last.split_whitespace().next().unwrap().parse().unwrap();
    assert!(at >= before, "admit.last not rewritten: {last}");
}

#[test]
fn a_waiting_job_does_not_hold_the_next_one_while_it_sleeps() {
    let Some(t) = Admission::setup("sleeping") else { return };
    t.procs("");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let _first = t.start();
    let free = (0..10)
        .filter(|_| {
            sleep(Duration::from_millis(200));
            t.lock_is_free()
        })
        .count();
    assert!(free >= 7, "the lock was free {free} of 10 times while the first job waited");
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
    t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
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
    t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
    let mut proc = t.start();
    assert!(
        proc.still_waiting_after(Duration::from_secs(3)),
        "admitted inside the 10 s gap while the slice was busy"
    );
}

#[test]
fn leaves_nothing_behind_in_the_temp_dir() {
    let Some(t) = Admission::setup("tidy") else { return };
    let root = t.root.clone();
    drop(t);
    assert!(!root.exists(), "{} left behind", root.display());
    let proc = std::env::temp_dir().join(format!("shhtack-run-{}-proc", std::process::id()));
    assert!(!proc.exists(), "{} left behind", proc.display());
    assert!(std::env::var_os("SHHTACK_PROC_ROOT").is_none(), "the fake /proc is set for the whole test process");
}
