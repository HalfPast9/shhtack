use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const LAUNCHER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bin/shhtack-hook");
const HOOKS: &str = env!("CARGO_BIN_EXE_shhtack-hooks");
const ATTRIBUTED: &str = "git commit -m 'fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>'";

// One test at a time: a test writes executables, and a child forked meanwhile by another test's
// thread would hold one open for writing, so exec'ing it could fail with "text file busy".
static SERIAL: Mutex<()> = Mutex::new(());

struct Plugin {
    root: PathBuf,
}

impl Plugin {
    fn cached(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("shhtack-launcher-{}-{}", std::process::id(), test.replace('/', "_")));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("target/release")).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        for tool in ["shhtack-hook", "shhtack-run"] {
            std::os::unix::fs::symlink(repo.join("bin").join(tool), root.join("bin").join(tool)).unwrap();
        }
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        for (file, text) in [("src/main.rs", "fn main() {}\n"), ("Cargo.toml", "[package]\n"), ("Cargo.lock", "")] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), text).unwrap();
            fs::File::options().write(true).open(root.join(file)).unwrap().set_modified(old).unwrap();
        }
        let plugin = Plugin { root };
        plugin.cargo("echo 'error: fake cargo' >&2\nexit 101");
        plugin
    }

    fn checkout(test: &str) -> Self {
        let plugin = Plugin::cached(test);
        fs::create_dir(plugin.root.join(".git")).unwrap();
        plugin
    }

    fn bin(&self) -> PathBuf {
        self.root.join("target/release/shhtack-hooks")
    }

    fn replace_bin(&self, text: impl AsRef<[u8]>) {
        let _ = fs::remove_file(self.bin());
        executable(&self.bin(), text);
    }

    fn install_hooks(&self) {
        self.replace_bin(fs::read(HOOKS).unwrap());
    }

    fn cargo(&self, script: &str) {
        let log = self.root.join("cargo.log");
        let log = sh_quote(&log);
        let text = format!("#!/bin/sh\nprintf '%s|' \"$CARGO_TARGET_DIR\" \"$@\" >> {log}\necho >> {log}\n{script}\n");
        executable(&self.root.join("path/cargo"), text);
    }

    fn cargo_builds_when_missing(&self, product: &Path) {
        self.cargo(&format!(
            "bin=$CARGO_TARGET_DIR/release/shhtack-hooks\ncase $1 in\n  build) [ -e \"$bin\" ] || {{ cp '{}' \"$bin.new\" && mv \"$bin.new\" \"$bin\"; }} ;;\n  clean) rm -f \"$bin\" ;;\nesac",
            product.display()
        ));
    }

    fn cargo_calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("cargo.log")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn path(&self) -> String {
        format!("{}:/usr/bin:/bin", self.root.join("path").display())
    }

    fn spawn(&self, hook: &str, command: &str) -> Child {
        spawn(&self.root.join("bin/shhtack-hook"), hook, None, &self.path(), command, &[])
    }

    fn run(&self, hook: &str, command: &str) -> String {
        finish(hook, self.spawn(hook, command))
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        for dir in [&self.root, &self.root.join("target"), &self.root.join("target/release")] {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn usr_bin_without(dir: &Path, tool: &str) -> PathBuf {
    let tools = dir.join(format!("usr-bin-without-{tool}"));
    fs::create_dir(&tools).unwrap();
    for entry in fs::read_dir("/usr/bin").unwrap() {
        let name = entry.unwrap().file_name();
        if name != tool {
            std::os::unix::fs::symlink(Path::new("/usr/bin").join(&name), tools.join(&name)).unwrap();
        }
    }
    tools
}

fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn executable(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn spawn(launcher: &Path, hook: &str, target: Option<&Path>, path: &str, command: &str, env: &[(&str, &str)]) -> Child {
    let event = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "."});
    let mut cmd = Command::new(launcher);
    cmd.arg(hook).env("PATH", path).envs(env.iter().copied()).stdin(Stdio::piped()).stdout(Stdio::piped());
    match target {
        Some(target) => cmd.env("CARGO_TARGET_DIR", target),
        None => cmd.env_remove("CARGO_TARGET_DIR"),
    };
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
    child
}

fn finish(hook: &str, child: Child) -> String {
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{hook} exited {:?}", out.status);
    String::from_utf8(out.stdout).unwrap()
}

fn denial(label: &str, out: &str) -> String {
    let out: serde_json::Value = serde_json::from_str(out).unwrap_or_else(|_| panic!("{label} printed {out:?}"));
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny", "{label}");
    out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_string()
}

fn assert_guard_runs(label: &str, plugin: &Plugin) {
    assert_eq!(plugin.run("no_attribution", "ls"), "", "{label}: ls");
    let reason = denial(label, &plugin.run("no_attribution", ATTRIBUTED));
    assert!(reason.contains("AI attribution line"), "{label}: {reason}");
}

fn assert_launcher_denies(label: &str, plugin: &Plugin) {
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let reason = denial(label, &plugin.run(guard, "ls"));
        assert!(reason.contains("cargo clean -p shhtack-hooks"), "{label} {guard}: {reason}");
    }
}

#[test]
fn guards_fail_closed_without_a_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("none");
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let reason = denial(guard, &plugin.run(guard, "ls"));
        assert!(reason.contains("couldn't be built: it didn't build or didn't run"), "{guard}: {reason}");
    }
    assert_launcher_denies("no binary", &plugin);
}

#[test]
fn guards_fail_closed_on_a_broken_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let broken: [(&str, fn(&Path)); 5] = [
        ("empty", |bin| executable(bin, "")),
        ("truncated", |bin| executable(bin, &fs::read(HOOKS).unwrap()[..65536])),
        ("a newline", |bin| executable(bin, "\n")),
        ("a silent script", |bin| executable(bin, "#!/bin/sh\nexit 0\n")),
        ("a link to /bin/true", |bin| std::os::unix::fs::symlink("/bin/true", bin).unwrap()),
    ];
    for (how, make) in broken {
        let plugin = Plugin::cached(how);
        make(&plugin.bin());
        assert_launcher_denies(how, &plugin);
    }
}

#[test]
fn a_built_binary_runs_without_cargo() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("prebuilt");
    plugin.install_hooks();
    assert_guard_runs("first call", &plugin);
    assert_eq!(plugin.cargo_calls(), Vec::<String>::new());
}

#[test]
fn a_stand_in_with_an_old_mtime_never_runs() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("stand-in");
    let set_mtime = |bin: &Path, to: SystemTime| fs::File::options().write(true).open(bin).unwrap().set_modified(to).unwrap();
    let swaps: [(&str, &dyn Fn(&Path)); 2] = [
        ("cp -p /bin/true", &|bin| {
            fs::remove_file(bin).unwrap();
            fs::copy("/bin/true", bin).unwrap();
            set_mtime(bin, fs::metadata("/bin/true").unwrap().modified().unwrap());
        }),
        ("a silent script with the binary's mtime", &|bin| {
            let mtime = fs::metadata(bin).unwrap().modified().unwrap();
            fs::remove_file(bin).unwrap();
            executable(bin, "#!/bin/sh\nexit 0\n");
            set_mtime(bin, mtime);
        }),
    ];
    for (how, swap) in swaps {
        plugin.install_hooks();
        assert_guard_runs(how, &plugin);
        swap(&plugin.bin());
        assert_launcher_denies(how, &plugin);
    }
}

#[test]
fn editing_next_to_the_sources_keeps_the_guards_running() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::checkout("editor");
    plugin.install_hooks();
    plugin.cargo_builds_when_missing(Path::new(HOOKS));
    assert_guard_runs("before", &plugin);
    let src = plugin.root.join("src");
    let edits: [(&str, usize, &dyn Fn()); 3] = [
        ("vim's 4913 probe", 0, &|| {
            fs::write(src.join("4913"), "").unwrap();
            fs::remove_file(src.join("4913")).unwrap();
        }),
        ("a swap file", 1, &|| fs::write(src.join(".main.rs.swp"), "swap").unwrap()),
        ("a touched Cargo.toml", 1, &|| {
            fs::File::options().write(true).open(plugin.root.join("Cargo.toml")).unwrap().set_modified(SystemTime::now()).unwrap();
        }),
    ];
    for (how, cargo_runs, edit) in edits {
        let before = plugin.cargo_calls().len();
        edit();
        assert_guard_runs(how, &plugin);
        assert_guard_runs(how, &plugin);
        assert_eq!(plugin.cargo_calls().len() - before, cargo_runs, "{how}: {:?}", plugin.cargo_calls());
    }
}

#[test]
fn a_failed_rebuild_of_a_stale_binary_is_named() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::checkout("wip source");
    plugin.install_hooks();
    assert_guard_runs("before the edit", &plugin);
    fs::write(plugin.root.join("src/main.rs"), "fn main() {\n").unwrap();
    for guard in ["no_attribution", "no_merge", "heavy_commands"] {
        let reason = denial(guard, &plugin.run(guard, "ls"));
        assert!(reason.contains(&format!("a source changed and the rebuild failed (log: {}/build.log)", plugin.root.display())), "{guard}: {reason}");
    }
    assert_eq!(plugin.cargo_calls().len(), 1, "a real failure waits for a change: {:?}", plugin.cargo_calls());
}

#[test]
fn a_source_saved_during_a_build_is_built_next() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::checkout("saved mid-build");
    plugin.install_hooks();
    assert_guard_runs("before", &plugin);
    let main = sh_quote(&plugin.root.join("src/main.rs"));
    plugin.cargo(&format!("[ -e \"$0.ran\" ] && {{ echo 'error: fake cargo' >&2; exit 101; }}\n[ \"$1\" = build ] && touch \"$0.ran\" && sleep 0.05 && touch {main} && sleep 0.05\nexit 0"));
    fs::File::options().write(true).open(plugin.root.join("src/main.rs")).unwrap().set_modified(SystemTime::now()).unwrap();
    assert_eq!(plugin.run("no_merge", "ls"), "", "the build that a save overlaps");
    let reason = denial("after the build", &plugin.run("no_merge", "ls"));
    assert!(reason.contains("a source changed and the rebuild failed"), "{reason}");
}

#[test]
fn a_failed_build_runs_again_only_after_a_change() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plugin in [Plugin::cached("failed build"), Plugin::checkout("failed build git")] {
        let log = format!("(log: {}/build.log)", plugin.root.display());
        for call in 0..3 {
            let reason = denial("failed build", &plugin.run("no_merge", "ls"));
            assert!(reason.contains(&log), "call {call}: {reason}");
        }
        assert_eq!(plugin.cargo_calls().len(), 1, "{:?}", plugin.cargo_calls());
        assert!(fs::read_to_string(plugin.root.join("build.log")).unwrap().contains("error: fake cargo"));
        if plugin.root.join(".git").exists() {
            fs::File::options().write(true).open(plugin.root.join("src/main.rs")).unwrap().set_modified(SystemTime::now()).unwrap();
            denial("after a source change", &plugin.run("no_merge", "ls"));
            assert_eq!(plugin.cargo_calls().len(), 2, "{:?}", plugin.cargo_calls());
        }
        plugin.install_hooks();
        assert_guard_runs("after the repair", &plugin);
    }
}

#[test]
fn a_missing_binary_is_rebuilt_after_a_failed_build() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plugin in [Plugin::cached("missing after a failure"), Plugin::checkout("missing after a failure git")] {
        denial("no binary, a failed build", &plugin.run("no_merge", "ls"));
        plugin.install_hooks();
        assert_guard_runs("after the repair", &plugin);
        fs::remove_file(plugin.bin()).unwrap();
        plugin.cargo_builds_when_missing(Path::new(HOOKS));
        assert_guard_runs("deleted after the repair", &plugin);

        plugin.replace_bin("");
        plugin.cargo("echo 'error: fake cargo' >&2\nexit 101");
        denial("an empty binary, a failed build", &plugin.run("no_merge", "ls"));
        fs::remove_file(plugin.bin()).unwrap();
        let calls = plugin.cargo_calls().len();
        for call in 0..3 {
            denial(&format!("deleted, still failing, call {call}"), &plugin.run("no_merge", "ls"));
        }
        assert_eq!(plugin.cargo_calls().len(), calls + 1, "{:?}", plugin.cargo_calls());
        plugin.cargo_builds_when_missing(Path::new(HOOKS));
        denial("a failure with no binary waits for the repair", &plugin.run("no_merge", "ls"));
        assert_eq!(plugin.cargo_calls().len(), calls + 1, "{:?}", plugin.cargo_calls());
    }
}

// What cargo prints and returns when a build fails without the source being at fault, as measured with
// real cargo through shhtack-run.
const NOT_THE_SOURCE: [(&str, &str); 6] = [
    ("cargo killed", "exit 137"),
    ("cargo killed after an error", "echo 'error: could not compile `serde`' >&2\nexit 137"),
    (
        "rustc killed",
        "echo 'error: could not compile `shhtack-hooks` (bin \"shhtack-hooks\")' >&2\necho '' >&2\necho 'Caused by:' >&2\necho \"  process didn't exit successfully: \\`rustc --crate-name shhtack_hooks\\` (signal: 9, SIGKILL: kill)\" >&2\nexit 101",
    ),
    ("the linker killed", "echo 'error: linking with `cc` failed: signal: 9 (SIGKILL)' >&2\nexit 101"),
    ("a scope that didn't start", "echo 'Failed to start transient scope unit: Connection timed out' >&2\nexit 1"),
    ("a scope that couldn't run", "echo 'fake: cannot execute' >&2\nexit 126"),
];

#[test]
fn a_killed_build_or_a_stale_binary_builds_again() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (how, failure) in NOT_THE_SOURCE {
        let once = format!(
            "[ -e \"$0.ran\" ] || {{ touch \"$0.ran\"\n{failure}\n}}\nbin=$CARGO_TARGET_DIR/release/shhtack-hooks\n[ \"$1\" = build ] && cp '{HOOKS}' \"$bin\"\nexit 0"
        );
        let stale = Plugin::checkout(&format!("{how} stale"));
        stale.install_hooks();
        assert_guard_runs(how, &stale);
        stale.cargo(&once);
        fs::File::options().write(true).open(stale.root.join("src/main.rs")).unwrap().set_modified(SystemTime::now()).unwrap();
        denial(how, &stale.run("no_merge", "ls"));
        assert_eq!(stale.run("no_merge", "ls"), "", "{how}, stale: the next call");

        for missing in [Plugin::cached(&format!("{how} missing")), Plugin::checkout(&format!("{how} missing git"))] {
            missing.cargo(&once);
            denial(how, &missing.run("no_merge", "ls"));
            assert_eq!(missing.run("no_merge", "ls"), "", "{how}, missing: the next call");
        }
    }
}

#[test]
fn a_compile_error_in_colour_waits_for_a_change() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("colour");
    plugin.cargo("if [ \"$CARGO_TERM_COLOR\" = always ]; then printf '\\033[1m\\033[91merror\\033[0m: fake\\n' >&2; else echo 'error: fake' >&2; fi\nexit 101");
    let launcher = plugin.root.join("bin/shhtack-hook");
    for call in 0..3 {
        let child = spawn(&launcher, "no_merge", None, &plugin.path(), "ls", &[("CARGO_TERM_COLOR", "always")]);
        denial(&format!("call {call}"), &finish("no_merge", child));
    }
    assert_eq!(plugin.cargo_calls().len(), 1, "{:?}", plugin.cargo_calls());
}

#[test]
fn a_binary_that_answers_after_a_failed_build_runs() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plugin in [Plugin::cached("answers after a failure"), Plugin::checkout("answers after a failure git")] {
        let once = plugin.root.join("probed once");
        plugin.replace_bin(format!("#!/bin/sh\n[ \"$1\" = --version ] && [ ! -e '{0}' ] && {{ touch '{0}'; exit 1; }}\nexec '{HOOKS}' \"$@\"\n", once.display()));
        denial("a probe that failed once", &plugin.run("no_merge", "ls"));
        assert_eq!(plugin.run("no_merge", "ls"), "", "the next call");
        assert_eq!(plugin.cargo_calls().len(), 1, "{:?}", plugin.cargo_calls());
    }
}

#[test]
fn a_binary_that_never_answers_is_rebuilt_once() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("never answers");
    let silent = plugin.root.join("silent");
    executable(&silent, "#!/bin/sh\nexit 0\n");
    plugin.cargo_builds_when_missing(&silent);
    assert_launcher_denies("first calls", &plugin);
    let calls = plugin.cargo_calls();
    assert_eq!(calls.iter().filter(|call| call.contains("|clean|")).count(), 1, "{calls:?}");
    assert_launcher_denies("later calls", &plugin);
    assert_eq!(plugin.cargo_calls(), calls, "cargo ran again for the same binary");
}

#[test]
fn a_binary_repaired_in_place_runs() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("repaired in place");
    let silent = plugin.root.join("silent");
    executable(&silent, "#!/bin/sh\nexit 0\n");
    plugin.cargo_builds_when_missing(&silent);
    assert_launcher_denies("before the repair", &plugin);
    let calls = plugin.cargo_calls();
    fs::write(plugin.bin(), fs::read(HOOKS).unwrap()).unwrap();
    assert_guard_runs("after the repair", &plugin);
    assert_eq!(plugin.cargo_calls(), calls, "cargo ran for a binary that answers");
}

#[test]
fn a_binary_that_answers_runs_without_timeout() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("no timeout");
    plugin.install_hooks();
    let tools = usr_bin_without(&plugin.root, "timeout");
    let path = format!("{}:{}", plugin.root.join("path").display(), tools.display());
    for call in ["first call", "second call"] {
        assert_eq!(finish(call, spawn(&plugin.root.join("bin/shhtack-hook"), "no_merge", None, &path, "ls", &[])), "", "{call}");
    }
}

#[test]
fn a_hanging_binary_is_denied_and_frees_the_lock() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("hang");
    plugin.replace_bin("#!/bin/sh\nexec sleep 20\n");
    let start = Instant::now();
    denial("hanging binary", &plugin.run("no_merge", "ls"));
    assert!(start.elapsed() < Duration::from_secs(10), "took {:?}", start.elapsed());

    let mut killed = plugin.spawn("no_merge", "ls");
    std::thread::sleep(Duration::from_secs(1));
    killed.kill().unwrap();
    killed.wait().unwrap();
    plugin.install_hooks();
    let start = Instant::now();
    assert_guard_runs("after a killed hook", &plugin);
    assert!(start.elapsed() < Duration::from_secs(5), "waited {:?} for the killed hook's lock", start.elapsed());
}

#[test]
fn a_read_only_plugin_runs_a_binary_that_answers() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("read-only");
    plugin.install_hooks();
    for dir in [&plugin.root, &plugin.root.join("target"), &plugin.root.join("target/release")] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    }
    assert_guard_runs("read-only", &plugin);
}

#[test]
fn a_read_only_plugin_with_a_leftover_lock_runs_a_binary_that_answers() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plugin in [Plugin::cached("read-only lock"), Plugin::checkout("read-only lock git")] {
        plugin.install_hooks();
        fs::write(plugin.root.join(".build.lock"), "").unwrap();
        for dir in [&plugin.root, &plugin.root.join("target"), &plugin.root.join("target/release")] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        assert_guard_runs("read-only with a lock", &plugin);
    }
}

fn unwritable(plugin: &Plugin, how: &str) {
    let _ = fs::remove_file(plugin.root.join(".build.lock"));
    let _ = fs::remove_file(plugin.root.join("build.log"));
    match how {
        "the lock is a directory" => fs::create_dir(plugin.root.join(".build.lock")).unwrap(),
        "build.log is a directory" => fs::create_dir(plugin.root.join("build.log")).unwrap(),
        _ => fs::set_permissions(&plugin.root, fs::Permissions::from_mode(0o555)).unwrap(),
    }
}

const UNWRITABLE: [&str; 3] = ["the lock is a directory", "build.log is a directory", "a read-only root"];

#[test]
fn a_root_that_cant_be_written_denies_a_binary_older_than_a_source() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for how in UNWRITABLE {
        let plugin = Plugin::checkout(how);
        plugin.install_hooks();
        assert_guard_runs(how, &plugin);
        unwritable(&plugin, how);
        assert_guard_runs(&format!("{how}, sources older"), &plugin);
        fs::File::options().write(true).open(plugin.root.join("src/main.rs")).unwrap().set_modified(SystemTime::now()).unwrap();
        denial(how, &plugin.run("no_merge", "ls"));
    }
}

#[test]
fn a_root_that_cant_be_written_says_so() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for how in UNWRITABLE {
        let plugin = Plugin::cached(how);
        unwritable(&plugin, how);
        let reason = denial(how, &plugin.run("no_merge", "ls"));
        let root = plugin.root.display();
        assert!(reason.contains(&format!("the launcher can't write {root}/.build.lock or {root}/build.log")), "{how}: {reason}");
        assert!(!reason.contains("(log:"), "{how}: {reason}");
    }
}

#[test]
fn the_repair_command_runs_from_a_path_with_a_space_or_a_quote() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for name in ["my plugin", "o'brien plugin"] {
        let plugin = Plugin::cached(name);
        for target in [None, Some(plugin.root.join(name.replace("plugin", "target")))] {
            let child = spawn(&plugin.root.join("bin/shhtack-hook"), "no_merge", target.as_deref(), &plugin.path(), "ls", &[]);
            let reason = denial("repair", &finish("no_merge", child));
            let (_, repair) = reason.split_once("Shri has to rebuild it in a terminal").expect(&reason);
            let (_, repair) = repair.split_once(" until it runs: ").expect(&reason);
            let _ = fs::remove_file(plugin.root.join("cargo.log"));
            plugin.cargo("");
            let status = Command::new("sh").arg("-c").arg(repair).env("PATH", plugin.path()).env_remove("CARGO_TARGET_DIR").status().unwrap();
            assert!(status.success(), "{repair}");
            let manifest = format!("|--manifest-path|{}|", plugin.root.join("Cargo.toml").display());
            let target = target.map(|t| t.display().to_string()).unwrap_or_default();
            for call in plugin.cargo_calls() {
                assert!(call.starts_with(&format!("{target}|")) && call.ends_with(&manifest), "{call}");
            }
            assert_eq!(plugin.cargo_calls().len(), 2, "{repair}");
            plugin.cargo("exit 101");
        }
    }
}

#[test]
fn the_repair_command_makes_a_relative_target_absolute() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("relative target");
    let cwd = plugin.root.join("cwd");
    fs::create_dir(&cwd).unwrap();
    let mut hook = Command::new(plugin.root.join("bin/shhtack-hook"));
    hook.arg("no_merge").current_dir(&cwd).env("CARGO_TARGET_DIR", "rel target").env("PATH", plugin.path());
    let child = hook.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let reason = denial("relative", &finish("no_merge", child));
    let (_, repair) = reason.split_once(" until it runs: ").expect(&reason);
    let _ = fs::remove_file(plugin.root.join("cargo.log"));
    plugin.cargo("");
    let status = Command::new("sh").arg("-c").arg(repair).current_dir(&plugin.root).env("PATH", plugin.path()).env_remove("CARGO_TARGET_DIR").status().unwrap();
    assert!(status.success(), "{repair}");
    let target = cwd.join("rel target").display().to_string();
    for call in plugin.cargo_calls() {
        assert!(call.starts_with(&format!("{target}|")), "{call}");
    }
}

#[test]
fn the_repair_command_keeps_hard_paths_without_sed() {
    use std::os::unix::ffi::OsStrExt;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("hard paths");
    let hook_path = format!("{}:{}", plugin.root.join("path").display(), usr_bin_without(&plugin.root, "sed").display());
    let args = plugin.root.join("args");
    let hard = ["o'brien", "a\nb", "trail\n", "trail\n\n", "back\\slash", "d$HOME", "b`id`", "-lead", " sp ", "q''q", "'", "x'\n$`\\\""];
    for name in hard {
        let target = plugin.root.join(name);
        let child = spawn(&plugin.root.join("bin/shhtack-hook"), "no_merge", Some(&target), &hook_path, "ls", &[]);
        let reason = denial(name, &finish("no_merge", child));
        let (_, repair) = reason.split_once(" until it runs: ").expect(&reason);
        plugin.cargo(&format!("printf '%s\\0' \"$CARGO_TARGET_DIR\" \"$@\" >> {}", sh_quote(&args)));
        let _ = fs::remove_file(&args);
        let status = Command::new("sh").arg("-c").arg(repair).env("PATH", plugin.path()).env_remove("CARGO_TARGET_DIR").status().unwrap();
        assert!(status.success(), "{name:?}: {repair}");
        let got = fs::read(&args).unwrap();
        let fields: Vec<&[u8]> = got.split(|b| *b == 0).collect();
        assert_eq!(fields[0], target.as_os_str().as_bytes(), "{name:?}: {repair}");
        assert!(fields.contains(&plugin.root.join("Cargo.toml").as_os_str().as_bytes()), "{name:?}: {repair}");
        plugin.cargo("exit 101");
    }
}

#[test]
fn the_deny_is_json_from_a_path_with_quotes_and_a_tab() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("a \"quoted\" back\\slash\ttab");
    let root = plugin.root.display().to_string();
    let reason = denial("odd path", &plugin.run("no_merge", "ls"));
    assert!(reason.contains(&format!("{root}/build.log")), "{reason}");
    let out: serde_json::Value = serde_json::from_str(&plugin.run("session_start", "")).expect("session_start JSON");
    assert!(out["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains(&root));
}

#[test]
fn hooks_that_fire_together_check_the_binary_once() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("together");
    let probes = plugin.root.join("probes");
    plugin.replace_bin(format!("#!/bin/sh\n[ \"$1\" = --version ] && echo >> '{}'\nexec '{HOOKS}' \"$@\"\n", probes.display()));
    let lock = plugin.root.join(".build.lock");
    let mut holder = Command::new("flock").arg(&lock).args(["sleep", "2"]).spawn().unwrap();
    while Command::new("flock").arg("-n").arg(&lock).arg("true").status().unwrap().success() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let hooks: Vec<Child> = (0..3).map(|_| plugin.spawn("no_merge", "ls")).collect();
    holder.wait().unwrap();
    for hook in hooks {
        assert_eq!(finish("no_merge", hook), "");
    }
    assert_eq!(fs::read_to_string(&probes).unwrap().lines().count(), 1);
}

#[test]
fn an_old_binary_never_eats_the_event() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = Plugin::cached("old binary");
    plugin.replace_bin("#!/bin/sh\ncat > /dev/null\n");
    plugin.cargo_builds_when_missing(Path::new(HOOKS));
    let reason = denial("old binary", &plugin.run("no_attribution", ATTRIBUTED));
    assert!(reason.contains("AI attribution line"), "{reason}");
}

#[test]
fn a_broken_binary_is_rebuilt() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let cached_target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("launcher-built");
    let bin = cached_target.join("release/shhtack-hooks");
    let cargo_dir = Path::new(env!("CARGO")).parent().unwrap();
    let path = format!("{}:/usr/bin:/bin", cargo_dir.display());
    let run = |command: &str| finish("no_attribution", spawn(Path::new(LAUNCHER), "no_attribution", Some(&cached_target), &path, command, &[]));
    let breaks: [(&str, fn(&Path)); 4] = [
        ("emptied in place", |bin| fs::write(bin, "").unwrap()),
        ("truncated in place", |bin| fs::OpenOptions::new().write(true).open(bin).unwrap().set_len(65536).unwrap()),
        ("overwritten with a silent script", |bin| fs::write(bin, "#!/bin/sh\nexit 0\n").unwrap()),
        ("replaced by a link to /bin/true", |bin| {
            fs::remove_file(bin).unwrap();
            std::os::unix::fs::symlink("/bin/true", bin).unwrap();
        }),
    ];
    if bin.is_symlink() {
        fs::remove_file(&bin).unwrap();
    }
    assert_eq!(run("ls"), "", "a fresh build allows ls");
    for (how, break_it) in breaks {
        assert!(!bin.is_symlink(), "before {how}: the binary is a link");
        break_it(&bin);
        let reason = denial(how, &run(ATTRIBUTED));
        assert!(reason.contains("AI attribution line"), "{how}: {reason}");
        assert_eq!(run("ls"), "", "{how}");
    }
}

#[test]
fn session_and_subagent_start_say_the_mode_did_not_load() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (hook, event) in [("session_start", "SessionStart"), ("subagent_start", "SubagentStart")] {
        let out = Plugin::cached(hook).run(hook, "");
        let out: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{hook} printed {out:?}"));
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], event, "{hook}");
        assert!(out["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("did not load"), "{hook}");
    }
}

#[test]
fn nudges_stay_silent_without_a_binary() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(Plugin::cached("nudges").run("prompt_nudges", ""), "");
}
