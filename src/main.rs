//! shhtack's hooks in one binary: `shhtack-hooks <hook>` reads the hook event as JSON on stdin and
//! prints the hook's JSON output (or nothing). Run through `bin/shhtack-hook`, which builds it on first use.

mod hooks;
mod http_clients;
mod out;
mod runners;
mod shell;
mod text_reading;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{Read, Write};
use std::panic;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::Value;

const SUPERVISED: &str = "--supervised";
/// How long a guard may take before it's denied: well under the 600 s Claude Code waits for a hook.
const GUARD_TIME: Duration = Duration::from_secs(30);

fn main() {
    let mut args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let name = args.next().unwrap_or_default();
    if !hooks::GUARDS.contains(&name.as_str()) {
        OUT_OF_MEMORY_DENIES.store(false, Ordering::Relaxed);
    }
    let mut raw = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut raw);
    let output = if hooks::GUARDS.contains(&name.as_str()) && args.next().as_deref() != Some(SUPERVISED) {
        let exe = PathBuf::from("/proc/self/exe");
        let exe = if exe.exists() { exe } else { std::env::current_exe().unwrap_or_default() };
        let mut guard = Command::new(exe);
        guard.args([name.as_str(), SUPERVISED]);
        supervise(&name, guard, raw, GUARD_TIME)
    } else {
        run(&name, &raw)
    };
    if let Some(value) = output {
        print_whole(format!("{value}\n").as_bytes());
    }
}

/// Write straight to stdout in one go: stdout's own buffer is allocated on first use, and an
/// allocation that fails part way through a print would leave half a decision behind.
fn print_whole(bytes: &[u8]) {
    use std::os::fd::FromRawFd;
    // SAFETY: fd 1 is open for the life of the process, and ManuallyDrop never closes it.
    let mut stdout = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
    let _ = stdout.write_all(bytes);
}

/// Whether running out of memory prints a deny: in a guard, or before the hook's name is known.
static OUT_OF_MEMORY_DENIES: AtomicBool = AtomicBool::new(true);
static OUT_OF_MEMORY: AtomicBool = AtomicBool::new(false);
const OUT_OF_MEMORY_DENY: &[u8] = br#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"shhtack: a guard ran out of memory, so this command is blocked. Report it; don't work around the guard."}}
"#;

/// The system allocator, except that running out of memory ends the process with a deny instead of an
/// abort that prints nothing (which Claude Code reads as no decision, letting the command through).
struct DenyOnOutOfMemory;

#[global_allocator]
static ALLOCATOR: DenyOnOutOfMemory = DenyOnOutOfMemory;

fn checked(ptr: *mut u8) -> *mut u8 {
    if !ptr.is_null() {
        return ptr;
    }
    // A test that runs out of memory must fail, not exit 0.
    if cfg!(test) {
        std::process::abort();
    }
    if OUT_OF_MEMORY.swap(true, Ordering::SeqCst) {
        loop {
            std::hint::spin_loop();
        }
    }
    if OUT_OF_MEMORY_DENIES.load(Ordering::Relaxed) {
        print_whole(OUT_OF_MEMORY_DENY);
    }
    std::process::exit(0)
}

// SAFETY: every call goes to the system allocator unchanged; only a null result is handled.
unsafe impl GlobalAlloc for DenyOnOutOfMemory {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        checked(System.alloc(layout))
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        checked(System.alloc_zeroed(layout))
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        checked(System.realloc(ptr, layout, new_size))
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

fn run(name: &str, raw: &[u8]) -> Option<Value> {
    let event = match serde_json::from_slice::<Value>(raw) {
        Ok(event) => event,
        Err(e) => return hooks::on_unreadable_event(name, &format!("it isn't JSON: {e}")),
    };
    if event.pointer("/tool_input/command").and_then(Value::as_str).is_none() {
        if let Some(deny) = hooks::on_unreadable_event(name, "it has no Bash command") {
            return Some(deny);
        }
    }
    panic::set_hook(Box::new(|_| {}));
    match panic::catch_unwind(|| hooks::run(name, &event)) {
        Ok(output) => output,
        Err(cause) => {
            let what = cause
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| cause.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown panic".into());
            hooks::on_crash(name, &what)
        }
    }
}

/// Run a guard in a child process and pass its decision on. A guard that dies in a way it can't catch
/// itself (a stack overflow aborts the process), hangs, or prints something that isn't a decision would
/// otherwise let the command through: each of those is a deny.
fn supervise(name: &str, mut guard: Command, raw: Vec<u8>, limit: Duration) -> Option<Value> {
    let crashed = |what: String| hooks::on_crash(name, &what);
    let mut child = match guard.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(e) => return crashed(format!("it couldn't start: {e}")),
    };
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return crashed("it started without pipes".into());
    };
    let (send, receive) = mpsc::channel();
    let started = thread::Builder::new().spawn(move || stdin.write_all(&raw)).and_then(|_| {
        thread::Builder::new().spawn(move || {
            let mut out = Vec::new();
            let read = stdout.read_to_end(&mut out);
            let _ = send.send(read.map(|_| out));
        })
    });
    if let Err(e) = started {
        let _ = child.kill();
        let _ = child.wait();
        return crashed(format!("it couldn't start a thread: {e}"));
    }
    let Ok(Ok(out)) = receive.recv_timeout(limit) else {
        let _ = child.kill();
        let _ = child.wait();
        return crashed(format!("it took longer than {} s", limit.as_secs()));
    };
    match child.wait() {
        Ok(status) if status.success() => {
            let text = String::from_utf8_lossy(&out);
            if text.trim().is_empty() {
                return None;
            }
            match serde_json::from_str(&text) {
                Ok(value) => Some(value),
                Err(_) => crashed("it printed something that isn't JSON".into()),
            }
        }
        Ok(status) => crashed(exit_reason(status)),
        Err(e) => crashed(format!("it couldn't be waited for: {e}")),
    }
}

fn exit_reason(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(signal) => format!("it was killed by signal {signal}"),
        None => format!("it exited with {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(child: &str) -> Option<String> {
        let mut guard = Command::new("sh");
        guard.args(["-c", child]);
        let out = supervise("heavy_commands", guard, b"{}".to_vec(), Duration::from_secs(1))?;
        Some(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string())
    }

    #[test]
    fn passes_the_guards_decision_on() {
        assert_eq!(decision("cat > /dev/null"), None);
        let deny = r#"cat > /dev/null; echo '{"hookSpecificOutput":{"permissionDecisionReason":"no"}}'"#;
        assert_eq!(decision(deny).as_deref(), Some("no"));
    }

    #[test]
    fn a_guard_that_dies_hangs_or_babbles_denies() {
        let crashed = |reason: Option<String>, what: &str| {
            let reason = reason.expect("denied");
            assert!(reason.starts_with("shhtack: the heavy_commands hook crashed (") && reason.contains(what), "{reason}");
        };
        // SIGKILL: an abort (SIGABRT, what a stack overflow raises) also waits on the core dump.
        crashed(decision("kill -KILL $$"), "signal 9");
        crashed(decision("exit 3"), "exit status: 3");
        crashed(decision("sleep 5"), "longer than 1 s");
        crashed(decision("echo not json"), "isn't JSON");
    }
}
