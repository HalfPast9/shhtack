//! shhtack-run's admission: the hard gates, the 10 s gap between admissions (only while agent work
//! still runs in the slice), the lock, and arrival order.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Linux's O_NONBLOCK (no libc dependency for one flag).
const O_NONBLOCK: i32 = 0o4000;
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

fn now_f() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

/// The clock admission measures gaps on: seconds since boot, in hundredths.
fn uptime_cs() -> u64 {
    let up = fs::read_to_string("/proc/uptime").unwrap();
    let secs: f64 = up.split_whitespace().next().unwrap().parse().unwrap();
    (secs * 100.0).round() as u64
}

/// The start time /proc gives a process (field 22 of its stat), which tells a live waiter from a reused pid.
fn start_time(pid: u32) -> String {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let after_comm = &stat[stat.rfind(") ").unwrap() + 2..];
    after_comm.split_whitespace().nth(19).unwrap().to_string()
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

    /// An admission `ago` seconds back, recorded the way this shhtack-run records it.
    fn admitted_ago(&self, ago: f64) {
        let (up, wall, pid) = (uptime_cs(), now_f(), std::process::id());
        let at = (wall - ago) as u64;
        fs::write(self.state.join("admit.at"), format!("{} {at} {pid}\n", up - (ago * 100.0) as u64)).unwrap();
        self.admitted(&format!("{at} {pid}\n"));
    }

    /// A job still runs in the slice, so only the gap since the last admission holds the next one.
    fn busy(&self) {
        self.procs(&format!("{}\n", std::process::id()));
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

    /// A job that logs `<unix time> <name>` when it starts, just after its admission.
    fn start_logging(&self, name: &str) -> Started {
        let line = format!("echo $(date +%s.%N) {name} >> {}", self.root.join("jobs.log").display());
        Started(self.command_running(&["sh", "-c", &line]).spawn().unwrap())
    }

    /// The logged jobs' names and start times, in start order.
    fn started(&self) -> Vec<(String, f64)> {
        let text = fs::read_to_string(self.root.join("jobs.log")).unwrap_or_default();
        let mut jobs: Vec<(String, f64)> = text
            .lines()
            .map(|l| {
                let (at, name) = l.split_once(' ').unwrap();
                (name.to_string(), at.parse().unwrap())
            })
            .collect();
        jobs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        jobs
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
fn admits_10_s_after_the_last_job_even_with_headroom() {
    let Some(t) = Admission::setup("headroom") else { return };
    t.busy();
    t.admitted(&format!("{}\n", now() - 8));
    let mut proc = t.start();
    assert!(proc.still_waiting_after(Duration::from_millis(500)), "admitted inside the 10 s gap");
    let status = proc.exits_within(Duration::from_secs(5));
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
    t.admitted("");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut first = t.start();
    let free = (0..10)
        .filter(|_| {
            sleep(Duration::from_millis(200));
            t.lock_is_free()
        })
        .count();
    assert!(free >= 7, "the lock was free {free} of 10 times while the first job waited");
    fs::remove_file(t.slice.join("memory.stat")).unwrap();
    let t0 = Instant::now();
    let mut second = t.start();
    // The first waiter goes first, within its next check; once it has finished, nothing runs and the
    // second follows at its own next check.
    assert!(first.exits_within(Duration::from_secs(3)).success());
    let status = second.exits_within(Duration::from_secs(8));
    assert!(status.success(), "exited {status}");
    assert!(t0.elapsed() < Duration::from_millis(3500), "took {:?}", t0.elapsed());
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

/// Starts a wrapper against a slice with nothing running and nothing admitted lately, after `held`
/// moves one hard gate to its threshold, and says whether it was still waiting 2 s later. Then `room`
/// moves the gate one step inside, and the wrapper must be admitted.
fn held_at_a_hard_gate(test: &str, held: impl Fn(&Admission), room: impl Fn(&Admission)) -> bool {
    let Some(t) = Admission::setup(test) else { return true };
    t.procs("");
    t.admitted("");
    held(&t);
    let mut proc = t.start();
    let waited = proc.still_waiting_after(Duration::from_secs(2));
    room(&t);
    let status = proc.exits_within(Duration::from_secs(4));
    assert!(status.success(), "{test}: exited {status}");
    waited
}

#[test]
fn waits_while_the_slice_holds_70_percent_of_ram_and_not_69() {
    let held = held_at_a_hard_gate("gate-slice", |t| t.slice_holds(70), |t| t.slice_holds(69));
    assert!(held, "admitted with the slice at 70% of RAM");
}

#[test]
fn waits_while_mem_available_is_15_percent_and_not_16() {
    let held = held_at_a_hard_gate("gate-avail", |t| t.mem_available(15), |t| t.mem_available(16));
    assert!(held, "admitted with MemAvailable at 15% of RAM");
}

#[test]
fn waits_while_load_is_85_percent_of_the_cores_and_not_84() {
    let held = held_at_a_hard_gate("gate-load", |t| t.load(0.85), |t| t.load(0.84));
    assert!(held, "admitted with the load at 85% of the cores");
}

#[test]
fn waits_while_the_load_reads_as_no_number() {
    let held = held_at_a_hard_gate(
        "gate-load-nan",
        |t| fs::write(t.proc.join("loadavg"), "nan nan nan 1/100 1\n").unwrap(),
        |t| t.load(0.0),
    );
    assert!(held, "admitted with a load that isn't a number");
}

/// A job still runs and the last admission was `ago` seconds back: whether a wrapper started now is
/// admitted within 1 s, that is, on its first check. None when the test can't run here. The admission
/// is planted early in a second of the wall clock, so counting it from the end of its admit.last
/// second, as for an older caller's, would hold the wrapper.
fn admitted_at_once(test: &str, ago: f64, set: impl Fn(&Admission)) -> Option<bool> {
    let t = Admission::setup(test)?;
    t.busy();
    while !(0.05..0.35).contains(&(now_f() - ago).fract()) {
        sleep(Duration::from_millis(5));
    }
    t.admitted_ago(ago);
    set(&t);
    let mut proc = t.start();
    Some(!proc.still_waiting_after(Duration::from_secs(1)))
}

#[test]
fn the_gap_is_10_s_with_headroom() {
    // Seen in a measured burst: with a 2 s gap, five jobs started before the first one's memory showed.
    let idle = |_: &Admission| {};
    let Some(early) = admitted_at_once("gap-early", 9.5, idle) else { return };
    assert!(!early, "admitted 9.5 s after the last admission");
    assert_eq!(admitted_at_once("gap-late", 10.3, idle), Some(true), "not admitted 10.3 s after the last admission");
}

#[test]
fn the_gap_is_10_s_near_the_limits() {
    let near = |t: &Admission| t.slice_holds(PAST_THE_40_PERCENT_HEADROOM);
    let Some(early) = admitted_at_once("gap-near-early", 9.5, near) else { return };
    assert!(!early, "admitted 9.5 s after the last admission");
    assert_eq!(admitted_at_once("gap-near-late", 10.3, near), Some(true), "not admitted 10.3 s after the last admission");
}

#[test]
fn the_gap_is_not_cut_short_by_whole_seconds() {
    // 9.5 s after an admission late in a second, whole seconds count 10 s: on the wall clock (which
    // admit.last counts in) and on uptime (which the gap is measured on).
    let wall = || now_f().fract();
    let up = || (uptime_cs() % 100) as f64 / 100.0;
    for (clock, fraction) in [("wall clock", &wall as &dyn Fn() -> f64), ("uptime", &up)] {
        let Some(t) = Admission::setup(&format!("subsecond-{}", clock.replace(' ', "-"))) else { return };
        t.busy();
        while !(0.05..0.35).contains(&fraction()) {
            sleep(Duration::from_millis(5));
        }
        t.admitted_ago(9.5);
        let mut proc = t.start();
        assert!(proc.still_waiting_after(Duration::from_millis(300)), "{clock}: admitted 9.8 s after the last admission");
    }
}

#[test]
fn an_older_callers_admission_counts_from_the_end_of_its_second() {
    // An older shhtack-run records only whole seconds in admit.last, so its admission may have come at
    // any point of that second: the gap counts from the second's end. Half a second into second S, one
    // in S - 9 ends the gap at S + 2, not S + 1; the wrapper checks at about S + 0.5, S + 1.5, S + 2.5.
    let Some(t) = Admission::setup("older") else { return };
    t.busy();
    while !(0.4..0.6).contains(&now_f().fract()) {
        sleep(Duration::from_millis(5));
    }
    t.admitted(&format!("{} 1\n", now() - 9));
    let mut proc = t.start();
    assert!(proc.still_waiting_after(Duration::from_millis(1500)), "admitted before the end of an older caller's gap");
    assert!(proc.exits_within(Duration::from_secs(3)).success());
}

#[test]
fn an_admission_from_before_a_reboot_does_not_hold_the_next() {
    // Uptime restarts at boot, so a recorded time past the current uptime is from an earlier boot.
    let Some(t) = Admission::setup("reboot") else { return };
    t.busy();
    t.admitted("");
    fs::write(t.state.join("admit.at"), format!("{} {} 1\n", uptime_cs() + 100_000, now())).unwrap();
    assert!(t.start().exits_within(Duration::from_secs(1)).success());
}

#[test]
fn checks_for_room_while_holding_the_lock() {
    // meminfo as a FIFO stops the wrapper inside its check, until the test writes it.
    let Some(t) = Admission::setup("locked-check") else { return };
    t.procs("");
    let meminfo = t.proc.join("meminfo");
    fs::remove_file(&meminfo).unwrap();
    assert!(Command::new("mkfifo").arg(&meminfo).status().unwrap().success());
    let mut proc = t.start();
    sleep(Duration::from_millis(500));
    let free = t.lock_is_free();
    fs::write(&meminfo, format!("MemAvailable: {} kB\n", mem_total_kb() * 90 / 100)).unwrap();
    assert!(proc.exits_within(Duration::from_secs(5)).success());
    assert!(!free, "the lock was free while the wrapper checked for room");
}

#[test]
fn claims_its_admission_while_holding_the_lock() {
    // The wrapper records its admission through admit.at.<its pid>: as a FIFO, that stops it there.
    let Some(t) = Admission::setup("locked-claim") else { return };
    t.procs("");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut proc = t.start();
    let fifo = t.state.join(format!("admit.at.{}", proc.0.id()));
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    t.slice_holds(0);
    sleep(Duration::from_millis(1500));
    let free = t.lock_is_free();
    // Opened without blocking, the read end lets the wrapper's write through, whether it comes or not.
    let _reader = fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&fifo).unwrap();
    assert!(proc.exits_within(Duration::from_secs(5)).success());
    assert!(!free, "the lock was free while the wrapper recorded its admission");
}

#[test]
fn racing_callers_are_admitted_10_s_apart() {
    let Some(t) = Admission::setup("race") else { return };
    t.busy();
    t.admitted("");
    let mut jobs: Vec<Started> = (0..2).map(|i| t.start_logging(&i.to_string())).collect();
    for job in &mut jobs {
        assert!(job.exits_within(Duration::from_secs(20)).success());
    }
    let at: Vec<f64> = t.started().iter().map(|j| j.1).collect();
    assert_eq!(at.len(), 2, "started: {at:?}");
    // Each start lags its admission by a scope's start-up, so allow 0.1 s of jitter.
    assert!(at[1] - at[0] > 9.9, "two admitted {:.3} s apart", at[1] - at[0]);
}

#[test]
fn a_newcomer_waits_behind_an_earlier_waiter() {
    // A live process at the head of the queue stands for a job that arrived first and still waits.
    let Some(t) = Admission::setup("behind") else { return };
    t.procs("");
    t.admitted("");
    let mut earlier = Command::new("sleep").arg("30").spawn().unwrap();
    let entry = format!("{} {}\n", earlier.id(), start_time(earlier.id()));
    fs::write(t.state.join("admit.queue"), entry).unwrap();
    let mut proc = t.start();
    let waited = proc.still_waiting_after(Duration::from_millis(2500));
    earlier.kill().unwrap();
    earlier.wait().unwrap();
    assert!(proc.exits_within(Duration::from_secs(3)).success());
    assert!(waited, "admitted ahead of an earlier waiter");
}

#[test]
fn a_reused_pid_in_the_queue_does_not_hold_it() {
    // A waiter that died left its entry; its pid now belongs to a process that started at another time.
    let Some(t) = Admission::setup("reused") else { return };
    t.procs("");
    t.admitted("");
    let mut other = Command::new("sleep").arg("30").spawn().unwrap();
    fs::write(t.state.join("admit.queue"), format!("{} 1\n", other.id())).unwrap();
    let status = t.start().exits_within(Duration::from_secs(2));
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(status.success(), "exited {status}");
}

#[test]
fn a_stopped_or_dead_waiter_does_not_hold_the_queue() {
    // A wrapper stopped with Ctrl-Z, or one killed but not yet reaped, still has its /proc entry.
    let Some(t) = Admission::setup("stopped") else { return };
    t.procs("");
    t.admitted("");
    let mut stopped = Command::new("sleep").arg("30").spawn().unwrap();
    assert!(Command::new("kill").args(["-STOP", &stopped.id().to_string()]).status().unwrap().success());
    let mut dead = Command::new("true").spawn().unwrap();
    sleep(Duration::from_millis(300));
    let queue = format!(
        "{} {}\n{} {}\n",
        stopped.id(),
        start_time(stopped.id()),
        dead.id(),
        start_time(dead.id())
    );
    fs::write(t.state.join("admit.queue"), queue).unwrap();
    let status = t.start().exits_within(Duration::from_secs(2));
    stopped.kill().unwrap();
    stopped.wait().unwrap();
    dead.wait().unwrap();
    assert!(status.success(), "exited {status}");
}

#[test]
fn the_first_waiter_is_admitted_first() {
    // A checks at +0, +1, +2 ...; B, which arrived later, at +0.5, +1.5 ... Room comes back at +2.2,
    // so B checks first, and must still let A go first.
    let Some(t) = Admission::setup("order") else { return };
    t.procs("");
    t.admitted("");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut a = t.start_logging("A");
    sleep(Duration::from_millis(500));
    let mut b = t.start_logging("B");
    sleep(Duration::from_millis(1700));
    t.slice_holds(0);
    a.exits_within(Duration::from_secs(8));
    b.exits_within(Duration::from_secs(8));
    let order: Vec<String> = t.started().into_iter().map(|j| j.0).collect();
    assert_eq!(order, ["A", "B"]);
}

#[test]
fn a_waiter_whose_queue_file_was_removed_rejoins_it() {
    let Some(t) = Admission::setup("rejoin") else { return };
    t.procs("");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut proc = t.start();
    sleep(Duration::from_millis(1500));
    fs::remove_file(t.state.join("admit.queue")).unwrap();
    t.slice_holds(0);
    assert!(proc.exits_within(Duration::from_secs(4)).success());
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
