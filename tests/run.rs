//! shhtack-run's admission: the 10 s gap between admissions applies only while agent work still runs
//! in the slice.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, sleep};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const OVER_THE_70_PERCENT_GATE: u64 = 75;
/// Long enough for a check on a loaded machine; only a failing test waits it out.
const LOADED: Duration = Duration::from_secs(20);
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

fn cores() -> f64 {
    let out = Command::new("nproc").arg("--all").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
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

    /// This test's MemAvailable and 1-min load, in place of the idle machine.
    fn machine(&self, available_percent: u64, load: f64) {
        let proc = self.root.join("proc");
        fs::create_dir_all(&proc).unwrap();
        let avail = mem_total_kb() * available_percent / 100;
        fs::write(proc.join("meminfo"), format!("MemAvailable: {avail} kB\n")).unwrap();
        fs::write(proc.join("loadavg"), format!("{load:.2} 0.00 0.00 1/100 1\n")).unwrap();
    }

    /// The wrapper's clock (`date`) reads `secs`, so a gap is measured in its own seconds, not
    /// against how fast its loop runs here.
    fn clock(&self, secs: u64) {
        let bin = self.root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let clock = self.root.join("clock");
        fs::write(&clock, format!("{secs}\n")).unwrap();
        let date = bin.join("date");
        fs::write(&date, format!("#!/bin/sh\nexec cat {}\n", clock.display())).unwrap();
        Command::new("chmod").arg("+x").arg(&date).status().unwrap();
    }

    /// Every `awk` the wrapper runs moves the fake clock on a second first: a stall between
    /// reading the clock and writing the claim, as on a loaded machine.
    fn stall_on_awk(&self) {
        let out = Command::new("sh").args(["-c", "command -v awk"]).output().unwrap();
        let real = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let clock = self.root.join("clock");
        let awk = self.root.join("bin").join("awk");
        let script = format!(
            "#!/bin/sh\nc=$(cat {clock}); echo $((c + 1)) > {clock}\nexec {real} \"$@\"\n",
            clock = clock.display()
        );
        fs::write(&awk, script).unwrap();
        Command::new("chmod").arg("+x").arg(&awk).status().unwrap();
    }

    /// `date` reads the fake clock and logs what it read and what admit.last held. Its `stall`th read
    /// moves the clock on a second after reading it: a stall between reading the clock and writing.
    fn clock_stalling_after_read(&self, secs: u64, stall: u32) {
        self.clock(secs);
        let (clock, log, last) = (self.root.join("clock"), self.root.join("reads"), self.state.join("admit.last"));
        let script = format!(
            "#!/bin/sh\nc=$(cat {clock}); echo \"$c|$(cat {last})\" >> {log}\n\
             [ \"$(wc -l < {log})\" -eq {stall} ] && echo $((c + 1)) > {clock}\necho $c\n",
            clock = clock.display(),
            log = log.display(),
            last = last.display()
        );
        fs::write(self.root.join("bin").join("date"), script).unwrap();
    }

    /// Each clock read, oldest first: the second it showed and what admit.last held then.
    fn reads(&self) -> Vec<(u64, String)> {
        let log = fs::read_to_string(self.root.join("reads")).unwrap();
        log.lines()
            .map(|l| {
                let (c, last) = l.split_once('|').unwrap();
                (c.parse().unwrap(), last.to_string())
            })
            .collect()
    }

    fn clock_reads(&self) -> u64 {
        fs::read_to_string(self.root.join("clock")).unwrap().trim().parse().unwrap()
    }

    /// Read without the lock, so a read can land between the claim's truncate and its write: an
    /// empty file is read again.
    fn last_admission(&self) -> u64 {
        let t0 = Instant::now();
        loop {
            let last = fs::read_to_string(self.state.join("admit.last")).unwrap();
            if let Some(at) = last.split_whitespace().next() {
                return at.parse().unwrap();
            }
            assert!(t0.elapsed() < LOADED, "admit.last stayed empty");
            sleep(Duration::from_millis(10));
        }
    }

    fn command(&self) -> Command {
        self.command_running(&["true"])
    }

    /// The wrapper dies with the test's thread, so a test that fails or is killed while the wrapper
    /// waits (on room, or on the pipe in the lock test) leaves nothing running.
    fn command_running(&self, job: &[&str]) -> Command {
        let mut cmd = Command::new("setpriv");
        cmd.args(["--pdeathsig", "KILL", RUN])
            .args(job)
            .env("SHHTACK_CGROUP_ROOT", self.root.join("cg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .stderr(Stdio::piped());
        if self.root.join("proc").exists() {
            cmd.env("SHHTACK_PROC_ROOT", self.root.join("proc"));
        }
        if self.root.join("bin").exists() {
            let path = std::env::var("PATH").unwrap_or_default();
            cmd.env("PATH", format!("{}:{path}", self.root.join("bin").display()));
        }
        cmd
    }

    fn start(&self) -> Started {
        self.start_running(&["true"])
    }

    fn start_running(&self, job: &[&str]) -> Started {
        let mut child = self.command_running(job).spawn().unwrap();
        let stderr = BufReader::new(child.stderr.take().unwrap());
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in stderr.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Started(child, lines)
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The wrapper's process, killed on drop so a failed assertion doesn't leave it waiting for room.
struct Started(Child, Receiver<String>);

impl Started {
    /// Whether the wrapper checked for room and said it is waiting, rather than starting. The first
    /// check that finds no room says so, so this doesn't depend on how fast the loop runs.
    fn says_it_waits(&mut self) -> bool {
        let t0 = Instant::now();
        loop {
            match self.1.recv_timeout(LOADED.saturating_sub(t0.elapsed())) {
                Ok(line) if line.contains("waiting for room") => return true,
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => panic!("neither waited nor started in {LOADED:?}"),
            }
        }
    }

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
fn waits_10_s_after_the_last_job_even_with_headroom() {
    let Some(t) = Admission::setup("headroom") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    let at = now();
    t.admitted(&format!("{at}\n"));
    // A claim stamped `at` may have been made at at.999, so a clock reading of at + 10 can be only
    // 9.001 s later: the wrapper must hold out until at + 11.
    t.clock(at + 10);
    let mut proc = t.start();
    assert!(proc.says_it_waits(), "admitted when the real gap could be under 10 s");
    t.clock(at + 11);
    let status = proc.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
    assert_eq!(t.last_admission(), at + 11);
}

#[test]
fn admits_only_while_the_slice_holds_under_70_percent() {
    let Some(t) = Admission::setup("slice") else { return };
    t.procs("");
    t.slice_holds(71);
    let mut proc = t.start();
    assert!(proc.says_it_waits(), "admitted with the slice at 71%");
    t.slice_holds(69);
    let status = proc.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
}

#[test]
fn admits_only_while_memavailable_is_over_15_percent() {
    let Some(t) = Admission::setup("avail") else { return };
    t.procs("");
    t.machine(14, 0.0);
    let mut proc = t.start();
    assert!(proc.says_it_waits(), "admitted with 14% of RAM available");
    t.machine(16, 0.0);
    let status = proc.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
}

#[test]
fn admits_only_while_load_is_under_85_percent_of_cores() {
    let Some(t) = Admission::setup("load") else { return };
    t.procs("");
    t.machine(90, cores() * 0.86);
    let mut proc = t.start();
    assert!(proc.says_it_waits(), "admitted at a load of 86% of cores");
    t.machine(90, cores() * 0.84);
    let status = proc.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
}

#[test]
fn checks_and_claims_under_the_admission_lock() {
    // admit.last is a pipe here, so the wrapper blocks on it twice: reading the last admission
    // (before it checks for room) and writing its claim (after). The lock must be held throughout.
    let Some(t) = Admission::setup("atomic") else { return };
    t.procs("");
    t.clock(now()); // a second that passes while the write blocks would make the claim write again
    let last = t.state.join("admit.last");
    fs::remove_file(&last).unwrap();
    assert!(Command::new("mkfifo").arg(&last).status().unwrap().success());
    let mut proc = t.start();
    let (done, wrote) = mpsc::channel();
    let pipe = last.clone();
    thread::spawn(move || {
        let r = fs::OpenOptions::new().write(true).open(pipe).and_then(|mut f| f.write_all(b"0\n"));
        let _ = done.send(r.is_ok());
    });
    assert!(wrote.recv_timeout(LOADED).unwrap(), "the wrapper never read the last admission");
    let lock = t.state.join("admit.lock");
    for _ in 0..20 {
        let free = Command::new("flock").arg("-n").arg(&lock).arg("true").status().unwrap().success();
        assert!(!free, "the lock was free between the check and the claim");
        sleep(Duration::from_millis(100));
    }
    let (done, read) = mpsc::channel();
    thread::spawn(move || {
        let mut claim = String::new();
        let r = fs::File::open(last).and_then(|mut f| f.read_to_string(&mut claim));
        let _ = done.send(r.map(|_| claim).unwrap_or_default());
    });
    let claim = read.recv_timeout(LOADED).expect("the wrapper never wrote its claim");
    assert!(!claim.trim().is_empty(), "no claim written");
    let status = proc.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
}

#[test]
fn checks_for_room_only_while_holding_the_lock() {
    // Another holder of the lock, in any mode, must stop a waiter's next check and a new job's
    // first one. A shared hold blocks the wrapper's exclusive lock, but would let a lock that doesn't
    // wait, or a shared one, go straight past it.
    let Some(t) = Admission::setup("relock") else { return };
    t.procs("");
    t.admitted("0\n");
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut waiter = t.start();
    assert!(waiter.says_it_waits(), "admitted with the slice over 70%");
    let (lock, held) = (t.state.join("admit.lock"), t.root.join("held"));
    // -o: only flock holds the lock, and it lets go once `held` is gone (or the test's root is).
    let mut holder = Command::new("flock")
        .args(["-s", "-o"])
        .arg(&lock)
        .args(["sh", "-c", "touch \"$1\"; while [ -e \"$1\" ]; do sleep 0.05; done", "sh"])
        .arg(&held)
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    while !held.exists() {
        assert!(t0.elapsed() < LOADED, "never took the lock");
        sleep(Duration::from_millis(20));
    }
    t.slice_holds(0);
    let mut newcomer = t.start();
    sleep(Duration::from_secs(4));
    let checked = |s: &mut Started| s.0.try_wait().unwrap().is_some();
    let (w, n) = (checked(&mut waiter), checked(&mut newcomer));
    fs::remove_file(&held).unwrap();
    holder.wait().unwrap();
    assert!(!w, "the waiter checked again while another process held the lock");
    assert!(!n, "a new job checked while another process held the lock");
    let t0 = Instant::now();
    while !checked(&mut waiter) && !checked(&mut newcomer) {
        assert!(t0.elapsed() < LOADED, "neither job was admitted once the lock was free");
        sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_claim_carries_the_time_it_was_written() {
    // If the claim kept the time read before a stall, the next job's gap would start that much early.
    let Some(t) = Admission::setup("stall") else { return };
    t.procs("");
    t.admitted("0\n");
    t.clock(now());
    t.stall_on_awk();
    let status = t.start().exits_within(LOADED);
    assert!(status.success(), "exited {status}");
    assert_eq!(t.last_admission(), t.clock_reads(), "the claim is stamped earlier than it was written");
}

#[test]
fn the_claim_carries_the_second_it_was_written_in_even_if_the_clock_moves_on_while_writing() {
    // A clock read after the claim is in the file must still show the claim's second; else the
    // claim was written later than it says, and the next job's gap starts that much early.
    let Some(t) = Admission::setup("stallwrite") else { return };
    t.procs("");
    t.admitted("0\n");
    t.clock_stalling_after_read(now(), 2); // read 1 is the gap check's, read 2 the claim's
    let status = t.start().exits_within(LOADED);
    assert!(status.success(), "exited {status}");
    let claim = fs::read_to_string(t.state.join("admit.last")).unwrap();
    let (second, held) = t.reads().pop().unwrap();
    assert_eq!(held, claim.trim(), "no clock read after the claim was written");
    assert_eq!(second, t.last_admission(), "the claim is stamped earlier than it was written");
}

#[test]
fn two_waiters_are_admitted_10_s_apart_when_room_frees_up() {
    let Some(t) = Admission::setup("pair") else { return };
    t.procs(&format!("{}\n", std::process::id()));
    t.slice_holds(OVER_THE_70_PERCENT_GATE);
    t.admitted("0\n");
    let at = now();
    t.clock(at);
    let mut a = t.start();
    let mut b = t.start();
    assert!(a.says_it_waits() && b.says_it_waits(), "admitted with the slice over 70%");
    t.slice_holds(0);
    let t0 = Instant::now();
    let mut second = loop {
        if a.0.try_wait().unwrap().is_some() {
            break b;
        }
        if b.0.try_wait().unwrap().is_some() {
            break a;
        }
        assert!(t0.elapsed() < LOADED, "neither waiter was admitted once there was room");
        sleep(Duration::from_millis(50));
    };
    assert!(second.still_waiting_after(Duration::from_secs(3)), "admitted the second waiter right after the first");
    t.clock(at + 11);
    let status = second.exits_within(LOADED);
    assert!(status.success(), "exited {status}");
    assert_eq!(t.last_admission(), at + 11);
}

#[test]
fn a_waiter_still_waits_after_15_s() {
    // Longer than the 10 s gap, so a wrapper that stops waiting after any time up to 15 s fails.
    let Some(gap) = Admission::setup("patient-gap") else { return };
    let Some(full) = Admission::setup("patient-full") else { return };
    gap.procs(&format!("{}\n", std::process::id()));
    let at = now();
    gap.clock(at);
    gap.admitted(&format!("{at}\n"));
    full.procs("");
    full.slice_holds(OVER_THE_70_PERCENT_GATE);
    let mut in_gap = gap.start();
    let mut past_limit = full.start();
    assert!(in_gap.says_it_waits(), "admitted inside the gap");
    assert!(past_limit.says_it_waits(), "admitted with the slice over 70%");
    assert!(in_gap.still_waiting_after(Duration::from_secs(15)), "stopped waiting inside the gap");
    assert!(past_limit.still_waiting_after(Duration::ZERO), "stopped waiting with the slice over 70%");
}

#[test]
fn an_admission_time_with_a_leading_zero_is_read_as_decimal() {
    let Some(t) = Admission::setup("zero") else { return };
    t.procs(&format!("{}\n", std::process::id()));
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
    t.admitted("0\n");
    let _first = t.start_running(&["sleep", "60"]);
    let t0 = Instant::now();
    while t.last_admission() == 0 {
        assert!(t0.elapsed() < LOADED, "the first job was never admitted");
        sleep(Duration::from_millis(50));
    }
    assert!(t.start().says_it_waits(), "admitted inside the gap while the last admitted job was alive");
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
