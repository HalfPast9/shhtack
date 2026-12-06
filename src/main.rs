//! shhtack's hooks in one binary: `shhtack-hooks <hook>` reads the hook event as JSON on stdin and
//! prints the hook's JSON output (or nothing). Run through `bin/shhtack-hook`, which builds it on first use.

mod hooks;
mod out;
mod runners;
mod shell;
mod text_reading;

use std::io::{Read, Write};
use std::panic;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::Value;

/// The second argument that makes this binary run a guard itself instead of supervising a copy that does.
const SUPERVISED: &str = "--supervised";
/// How long a guard may take before it's denied: well under the 600 s Claude Code waits for a hook.
const GUARD_TIME: Duration = Duration::from_secs(30);

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let mut raw = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut raw);
    let output = if hooks::GUARDS.contains(&name.as_str()) && args.next().as_deref() != Some(SUPERVISED) {
        let exe = PathBuf::from("/proc/self/exe");
        let exe = if exe.exists() { exe } else { std::env::current_exe().unwrap_or_default() };
        let mut guard = Command::new(exe);
        guard.args([name.as_str(), SUPERVISED]);
        supervise(&name, guard, &raw, GUARD_TIME)
    } else {
        run(&name, &raw)
    };
    if let Some(value) = output {
        println!("{value}");
    }
}

fn run(name: &str, raw: &[u8]) -> Option<Value> {
    let event = serde_json::from_slice(raw).unwrap_or(Value::Null);
    // A guard that panics must not let the command through: fail closed with the reason.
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
fn supervise(name: &str, mut guard: Command, raw: &[u8], limit: Duration) -> Option<Value> {
    let crashed = |what: String| hooks::on_crash(name, &what);
    let mut child = match guard.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(e) => return crashed(format!("it couldn't start: {e}")),
    };
    let mut stdin = child.stdin.take().expect("piped stdin");
    let raw = raw.to_vec();
    thread::spawn(move || stdin.write_all(&raw));
    let mut stdout = child.stdout.take().expect("piped stdout");
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let read = stdout.read_to_end(&mut out);
        let _ = send.send(read.map(|_| out));
    });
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
        let out = supervise("heavy_commands", guard, b"{}", Duration::from_secs(1))?;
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
