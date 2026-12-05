//! The slice shhtack-run writes is sized to the machine, whatever CPU quota the caller runs under.
//! A caller inside the slice (a test that shhtack-run started, a nested shhtack-run) used to size it
//! from its own quota: each such run rewrote the unit and ran a daemon-reload, and shrank the cap.

use std::fs;
use std::process::{Command, Stdio};

const RUN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-run");

fn has_user_systemd() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn the_slice_unit_does_not_depend_on_the_callers_cpu_quota() {
    if !has_user_systemd() {
        eprintln!("skipped: shhtack-run writes the slice only under a systemd user manager");
        return;
    }
    let home = std::env::temp_dir().join(format!("shhtack-slice-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let unit = home.join(".config/systemd/user/shhtack-work.slice");
    // shhtack-run runs as a child of sh, so its scope isn't named after the outer scope's pid.
    let run = |prefix: &[&str]| {
        let status = Command::new(prefix[0])
            .args(&prefix[1..])
            .args(["sh", "-c", &format!("{RUN} true")])
            .env("HOME", &home)
            .env("XDG_STATE_HOME", home.join("state"))
            .env("SHHTACK_NOWAIT", "1")
            .status()
            .unwrap();
        assert!(status.success(), "{prefix:?} shhtack-run true: {status}");
        (fs::read_to_string(&unit).unwrap(), fs::metadata(&unit).unwrap().modified().unwrap())
    };

    let (sized, written) = run(&["env"]);
    let (resized, rewritten) =
        run(&["systemd-run", "--user", "--scope", "--quiet", "-p", "CPUQuota=200%"]);
    let _ = fs::remove_dir_all(&home);

    assert_eq!(sized, resized, "a caller under CPUQuota=200% sized the slice differently");
    assert_eq!(written, rewritten, "a caller under CPUQuota=200% rewrote the unit (and reloaded)");
}
