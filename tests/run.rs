//! shhtack-run's admission: the gap between admissions applies only while agent work still runs in
//! the slice, and is 10 s only near the limits.

use std::fs;
use std::io::Read;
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

/// Every wrapper these tests start reads an idle machine (90% of RAM available, no load), so the
/// real machine's load can't hold a test past its time limit. Set once, before any test spawns.
fn fake_an_idle_machine() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let proc = std::env::temp_dir().join(format!("shhtack-run-{}-proc", std::process::id()));
        fs::create_dir_all(&proc).unwrap();
        fs::write(proc.join("meminfo"), format!("MemAvailable: {} kB\n", mem_total_kb() * 90 / 100)).unwrap();
        fs::write(proc.join("loadavg"), "0.00 0.00 0.00 1/100 1\n").unwrap();
        std::env::set_var("SHHTACK_PROC_ROOT", proc);
    });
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
        fake_an_idle_machine();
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
    let lock = t.state.join("admit.lock");
    let free = (0..10)
        .filter(|_| {
            sleep(Duration::from_millis(200));
            Command::new("flock").args(["-n"]).arg(&lock).arg("true").status().unwrap().success()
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
fn a_first_admission_prints_nothing_about_the_missing_admit_last() {
    let Some(t) = Admission::setup("first") else { return };
    t.procs("");
    fs::remove_file(t.state.join("admit.last")).unwrap();
    let out = t.command().output().unwrap();
    assert!(out.status.success(), "exited {}", out.status);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.is_empty(), "stderr: {stderr}");
}

#[test]
fn an_admission_time_in_the_future_does_not_hold_the_next_one() {
    let Some(t) = Admission::setup("future") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.admitted(&format!("{}\n", now() + 100));
    let status = t.start().exits_within(Duration::from_secs(8));
    assert!(status.success(), "exited {status}");
}

#[test]
fn a_recent_admission_time_with_leading_zeros_still_holds_the_gap() {
    let Some(t) = Admission::setup("zeros") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
    t.admitted(&format!("000{}\n", now()));
    let mut proc = t.start();
    assert!(proc.still_waiting_after(Duration::from_secs(3)), "a recent admit.last with leading zeros let a job in inside the gap");
}

#[test]
fn a_corrupt_all_zero_or_overlong_admission_time_admits_at_once_and_quietly() {
    for (name, line) in [("corrupt", "abc def\n"), ("allzero", "0000\n"), ("overlong", "99999999999999999999\n")] {
        let Some(t) = Admission::setup(name) else { return };
        t.procs(&format!("{}\n", std::process::id()));
        t.admitted(line);
        let mut proc = t.start();
        let status = proc.exits_within(Duration::from_secs(3));
        assert!(status.success(), "{name}: exited {status}");
        let mut stderr = String::new();
        proc.0.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
        assert!(stderr.is_empty(), "{name}: stderr: {stderr}");
    }
}

#[test]
fn a_long_admission_time_is_read_at_once() {
    let zeros = "0".repeat(50_000);
    let nines = "9".repeat(1_000_000);
    for (name, line) in [("zeros", format!("{zeros}{}\n", now() - 100)), ("nines", format!("{nines}\n"))] {
        let Some(t) = Admission::setup(&format!("long-{name}")) else { return };
        t.procs(&format!("{}\n", std::process::id()));
        t.admitted(&line);
        let status = t.start().exits_within(Duration::from_secs(3));
        assert!(status.success(), "{name}: exited {status}");
    }
}

#[test]
fn callers_that_wait_on_a_slow_first_admission_still_keep_the_gap() {
    let Some(t) = Admission::setup("slow-first") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.admitted(&format!("{}{}\n", "0".repeat(20_000), now() - 100));
    let mut procs: Vec<Started> = (0..3).map(|_| t.start()).collect();
    let t0 = Instant::now();
    let mut done: Vec<Option<Duration>> = vec![None; procs.len()];
    while done.iter().any(Option::is_none) {
        assert!(t0.elapsed() < Duration::from_secs(60), "still waiting after 60 s: {done:?}");
        for (p, d) in procs.iter_mut().zip(done.iter_mut()) {
            if d.is_none() && p.0.try_wait().unwrap().is_some() {
                *d = Some(t0.elapsed());
            }
        }
        sleep(Duration::from_millis(20));
    }
    let mut at: Vec<Duration> = done.into_iter().flatten().collect();
    at.sort();
    for pair in at.windows(2) {
        assert!(pair[1] - pair[0] >= Duration::from_secs(1), "two admissions less than 1 s apart: {at:?}");
    }
}
