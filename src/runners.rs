//! Programs and builtins that run another command or a command line: `sudo make`, `timeout 60 cargo
//! test`, `bash -c '...'`, `su -c '...'`, `trap '...' EXIT`. The shell walk peels them off a simple
//! command to find what it runs. Options are read as getopt reads them: clusters (`-lc`), a value in the
//! same word or the next (`-c'cmd'`, `-c cmd`), and long options by any unique prefix (`--comm`).

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::shell::Word;

/// What a runner's operands, once its options and the `operands` before them are read, are.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// A command and its arguments: `sudo make -j8`.
    Command,
    /// A command line a shell runs, the operands joined with spaces: `watch make -j8`, `ssh box make`.
    Joined,
    /// Nothing that can be read: `su bob` starts a shell reading the terminal.
    Nothing,
    /// A command line this shell runs, the operands joined: `eval`.
    Eval,
    /// A file this shell reads: `source f`, `. /dev/stdin`.
    Source,
    /// A shell: `bash -c '...'`, `bash file`, `bash` reading stdin.
    Shell,
    /// `trap 'action' SIGNAL...`.
    Trap,
    /// `mapfile -C callback`: the callback runs in this shell.
    Callback,
    /// `xargs cmd`: the command, with stdin's words after it.
    Xargs,
    /// `parallel cmd ::: args`: the command line once per argument.
    Parallel,
    /// `find ... -exec cmd {} +`.
    Find,
    Tmux,
    /// GNU screen, which reads its options its own way: `screen [-opts] [cmd [args]]`, `screen -X stuff text`.
    Screen,
    Keys,
    /// tmux's `shell-command [argument ...]`: one word is a command line a shell runs, more are a command
    /// and its arguments.
    ShellCommand,
}

/// A program or builtin that runs something else, and how to read its options.
struct Runner {
    names: &'static [&'static str],
    /// getopt's optstring: a letter, `:` after one that takes a value, `::` after one whose value is
    /// only ever in the same word.
    short: &'static str,
    /// Long options: `name=` takes a value, `name?` only after `=`, `name` none.
    long: &'static [&'static str],
    /// GNU getopt's default: options may come after operands (`su bob -c cmd`).
    permute: bool,
    /// Operands before what it runs: `timeout 60`, `flock file`, `ssh host`.
    operands: usize,
    /// Options whose value is a command line a shell runs: `su -c`, `script --command`.
    script: &'static [&'static str],
    /// Options with which it runs nothing: `sudo -l`, `command -v`, `taskset -p`.
    nothing: &'static [&'static str],
    then: Then,
}

const SUDO_LONG: &[&str] = &[
    "askpass", "background", "bell", "close-from=", "chdir=", "preserve-env?", "edit", "group=", "set-home", "help", "host=",
    "login", "remove-timestamp", "reset-timestamp", "list", "non-interactive", "preserve-groups", "prompt=", "chroot=", "role=",
    "stdin", "shell", "type=", "command-timeout=", "other-user=", "user=", "version", "validate",
];
const SU_LONG: &[&str] = &[
    "command=", "session-command=", "fast", "group=", "supp-group=", "login", "preserve-environment", "pty", "no-pty", "shell=",
    "whitelist-environment=", "help", "version", "user=",
];
const STRACE_LONG: &[&str] = &[
    "columns=", "output-append-mode", "detach-on=", "summary-only", "summary", "debug", "daemonize?", "daemonised?", "daemonized?", "env=",
    "follow-forks", "output-separately", "help", "instruction-pointer", "interruptible=", "kill-on-exit", "stack-trace?", "stack-traces?",
    "stack-trace-frame-limit=", "syscall-limit=", "syscall-number", "arg-names", "output=", "summary-syscall-overhead=", "attach=",
    "trace-path=", "relative-timestamps?", "string-limit=", "summary-sort-by=", "absolute-timestamps?", "timestamps?", "syscall-times?",
    "user=", "summary-columns=", "no-abbrev", "version", "summary-wall-clock", "strings-in-hex?", "const-print-style=",
    "pidns-translation", "successful-only", "failed-only", "failing-only", "seccomp-bpf", "tips?", "argv0=", "always-show-pid", "trace=",
    "trace-fds=", "abbrev=", "verbose=", "raw=", "signals=", "status=", "read=", "write=", "fault=", "inject=", "kvm=", "namespace?",
    "quiet?", "silent?", "silence?", "decode-fds?", "decode-pids=", "secontext?",
];
const SYSTEMD_RUN_LONG: &[&str] = &[
    "help", "version", "user", "system", "capsule=", "scope", "unit=", "description=", "slice=", "slice-inherit", "remain-after-exit",
    "expand-environment=", "send-sighup", "host=", "machine=", "service-type=", "wait", "uid=", "gid=", "nice=", "setenv=", "property=",
    "tty", "pty", "pipe", "quiet", "on-active=", "on-boot=", "on-startup=", "on-unit-active=", "on-unit-inactive=", "on-calendar=",
    "on-timezone-change", "on-clock-change", "timer-property=", "path-property=", "socket-property=", "no-block", "no-ask-password",
    "collect", "working-directory=", "same-dir", "shell", "ignore-failure", "background=", "json=",
];
const NSENTER_LONG: &[&str] = &[
    "all", "help", "version", "target=", "mount?", "uts?", "ipc?", "net?", "net-socket=", "pid?", "user?", "cgroup?", "time?", "setuid=",
    "setgid=", "root?", "wd?", "wdns?", "env", "no-fork", "join-cgroup", "preserve-credentials", "keep-caps", "user-parent",
    "follow-context",
];
const UNSHARE_LONG: &[&str] = &[
    "help", "version", "mount?", "uts?", "ipc?", "net?", "pid?", "user?", "cgroup?", "time?", "fork", "kill-child?", "mount-proc?",
    "mount-binfmt?", "map-user=", "map-users=", "map-group=", "map-groups=", "map-root-user", "map-current-user", "map-auto", "map-subids",
    "propagation=", "setgroups=", "keep-caps", "setuid=", "setgid=", "root=", "wd=", "monotonic=", "boottime=", "load-interp=",
];
const BWRAP_LONG: &[&str] = &[
    "help", "version", "args=", "argv0=", "level-prefix", "unshare-all", "share-net", "unshare-user", "unshare-user-try", "unshare-ipc",
    "unshare-pid", "unshare-net", "unshare-uts", "unshare-cgroup", "unshare-cgroup-try", "userns=", "userns2=", "disable-userns",
    "assert-userns-disabled", "pidns=", "uid=", "gid=", "hostname=", "chdir=", "clearenv", "setenv==", "unsetenv=", "lock-file=",
    "sync-fd=", "bind==", "bind-try==", "dev-bind==", "dev-bind-try==", "ro-bind==", "ro-bind-try==", "bind-fd==", "ro-bind-fd==",
    "remount-ro=", "overlay-src=", "overlay===", "tmp-overlay=", "ro-overlay=", "exec-label=", "file-label=", "proc=", "dev=", "tmpfs=",
    "mqueue=", "dir=", "file==", "bind-data==", "ro-bind-data==", "symlink==", "seccomp=", "add-seccomp-fd=", "block-fd=",
    "userns-block-fd=", "info-fd=", "json-status-fd=", "new-session", "die-with-parent", "as-pid-1", "cap-add=", "cap-drop=", "perms=",
    "size=", "chmod==",
];
const GDB_LONG: &[&str] = &[
    "tui", "readnow", "readnever", "r", "quiet", "q", "silent", "nh", "nx", "n", "batch-silent", "batch", "fullname", "f", "annotate=",
    "help", "se=", "symbols=", "s=", "exec=", "e=", "core=", "c=", "pid=", "p=", "command=", "eval-command=", "version", "configuration",
    "x=", "ex=", "init-command=", "init-eval-command=", "ix=", "iex=", "early-init-command=", "early-init-eval-command=", "eix=", "eiex=",
    "ui=", "interpreter=", "i=", "directory=", "d=", "data-directory=", "D=", "cd=", "tty=", "baud=", "b=", "nw", "nowindows", "w",
    "windows", "statistics", "write", "args", "l=", "return-child-result",
];
const PERF_RECORD_LONG: &[&str] = &[
    "event=", "filter=", "latency", "exclude-perf", "pid=", "tid=", "realtime=", "no-buffering", "raw-samples", "all-cpus", "cpu=",
    "count=", "output=", "no-inherit", "tail-synthesize", "overwrite", "no-bpf-event", "strict-freq", "freq=", "mmap-pages=",
    "mmap-flush=", "call-graph=", "verbose", "quiet", "stat", "data", "phys-data", "data-page-size", "code-page-size", "sample-mem-info",
    "sample-cpu", "sample-identifier", "timestamp", "period", "no-samples", "no-buildid-cache", "no-buildid", "cgroup=", "delay=", "kcore",
    "uid=", "branch-any", "branch-filter=", "weight", "transaction", "per-thread", "intr-regs?", "user-regs?", "running-time", "clockid=",
    "snapshot?", "aux-sample?", "proc-map-timeout=", "namespaces", "all-cgroups", "switch-events", "all-kernel", "all-user",
    "kernel-callchains", "user-callchains", "vmlinux=", "buildid-all", "buildid-mmap", "timestamp-filename", "timestamp-boundary",
    "switch-output?", "switch-output-event=", "switch-max-files=", "dry-run", "aio?", "affinity=", "compression-level?", "max-size=",
    "num-thread-synthesize=", "pfm-events=", "control=", "synth=", "debuginfod?", "threads?", "off-cpu", "setup-filter=", "off-cpu-thresh=",
];
const PERF_STAT_LONG: &[&str] = &[
    "transaction", "event=", "filter=", "no-inherit", "pid=", "tid=", "bpf-prog=", "bpf-counters", "bpf-attr-map=", "all-cpus", "scale",
    "verbose", "repeat=", "table", "null", "detailed", "sync", "big-num", "cpu=", "no-aggr", "no-merge", "hybrid-merge", "field-separator=",
    "json-output", "cgroup=", "for-each-cgroup=", "output=", "append", "log-fd=", "pre=", "post=", "interval-print=", "interval-count=",
    "interval-clear", "timeout=", "per-socket", "per-die", "per-cluster", "per-cache?", "per-core", "per-thread", "per-node", "delay=",
    "metric-only", "metric-no-group", "metric-no-merge", "metric-no-threshold", "topdown", "record-tpebs", "tpebs-mode=", "td-level=",
    "smi-cost", "metrics=", "all-kernel", "all-user", "percore-show-thread", "summary", "no-csv-summary", "quiet", "cputype=",
    "pfm-events=", "control=", "iostat?",
];
const PERF_TRACE_LONG: &[&str] = &[
    "event=", "filter=", "comm", "tool_stats", "expr=", "output=", "input=", "pid=", "tid=", "filter-pids=", "all-cpus", "cpu=",
    "no-inherit", "mmap-pages=", "uid=", "duration=", "sched", "verbose", "time", "failure", "summary", "with-summary", "errno-summary",
    "summary-mode=", "pf=", "syscalls", "force", "call-graph=", "libtraceevent_print", "kernel-syscall-graph", "max-events=", "min-stack=",
    "max-stack=", "sort-events", "print-sample", "proc-map-timeout=", "cgroup=", "delay=", "force-btf", "bpf-summary",
];
const PARALLEL_LONG: &[&str] = &[
    "arg-file=", "arg-file-sep=", "arg-sep=", "basefile=", "bf=", "bin=", "block=", "block-size=", "block-timeout=", "bt=", "colsep=",
    "delay=", "delimiter=", "env=", "filter=", "group-by=", "halt-on-error=", "halt=", "header=", "jobs=", "max-procs=", "jl=",
    "joblog=", "limit=", "load=", "max-args=", "max-replace-args=", "max-chars=", "memfree=", "memsuspend=", "nice=", "profile=",
    "results=", "res=", "retries=", "return=", "sshlogin=", "workdir=", "wd=", "tagstring=", "timeout=", "termseq=", "tmpdir=",
    "transfer-file=", "tf=", "sshloginfile=", "slf=", "dry-run", "keep-order", "line-buffer", "null", "pipe", "quote", "tag",
    "ungroup", "verbose", "xargs", "will-cite", "bar", "progress", "eta",
];

/// Sources: `--help` and the man pages of util-linux 2.39 (su, runuser, script, flock, ionice, taskset,
/// setsid), procps watch, uutils coreutils (env, timeout, nice, stdbuf, nohup), GNU findutils xargs,
/// sudo-rs 0.2.8, bash 5.2's builtins, GNU parallel's man page, tmux 3.8's tmux.c (its own non-permuting
/// getopt, per configure.ac) and GNU screen 4.9.1's screen.c. The getopt strings and long-option tables
/// of util-linux 2.41 (chrt.c, prlimit.c, nsenter.c, unshare.c), strace 6.16 (strace.c), systemd 257
/// (run.c), gdb 16.3 (main.c), Linux 6.17's perf (builtin-record.c, builtin-stat.c, builtin-trace.c) and
/// valgrind's launcher-linux.c; bubblewrap 0.11.0's `--help`, Debian's xvfb-run script, and expect's
/// unbuffer man page. Their options end at the first operand (gdb's at `--args`).
const RUNNERS: &[Runner] = &[
    Runner { names: &["nohup"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["setsid"], short: "cfw", long: &["ctty", "fork", "wait"], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["exec"], short: "a:cl", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner { names: &["builtin"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // bash's `time -p -- cmd`: brush-parser reads `time -p` and leaves the `--` as the first word.
    Runner { names: &["--"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["time"],
        short: "f:o:apqvV",
        long: &["format=", "output=", "append", "portability", "quiet", "verbose", "help", "version"],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["sudo", "doas"],
        short: "a:AbBC:D:Eeg:Hh::iKklLnPp:R:r:SsT:t:U:u:Vv",
        long: SUDO_LONG,
        permute: false,
        operands: 0,
        script: &[],
        // -k with a command runs it: sudo-rs's man page.
        nothing: &["-l", "--list", "-e", "--edit", "-v", "--validate", "-K", "--remove-timestamp"],
        then: Then::Command,
    },
    Runner {
        names: &["env"],
        short: "u:C:S:P:a:f:iv0",
        long: &[
            "unset=", "chdir=", "split-string=", "argv0=", "file=", "ignore-environment", "null", "debug", "block-signal?",
            "default-signal?", "ignore-signal?", "list-signal-handling", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["stdbuf"], short: "i:o:e:", long: &["input=", "output=", "error="], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["ionice"],
        short: "c:n:p:P:u:t",
        long: &["class=", "classdata=", "pid=", "pgid=", "uid=", "ignore"],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &["-p", "--pid", "-P", "--pgid", "-u", "--uid"],
        then: Then::Command,
    },
    Runner { names: &["nice"], short: "n:", long: &["adjustment="], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["timeout"],
        short: "fk:ps:v",
        long: &["foreground", "kill-after=", "preserve-status", "signal=", "verbose"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["xargs"],
        short: "0a:d:E:e::I:i::L:l::n:oP:prs:tx",
        long: &[
            "null", "arg-file=", "delimiter=", "eof?", "replace?", "max-lines=", "max-args=", "open-tty", "max-procs=", "interactive",
            "process-slot-var=", "no-run-if-empty", "max-chars=", "show-limits", "verbose", "exit", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Xargs,
    },
    Runner { names: &["command"], short: "pvV", long: &[], permute: false, operands: 0, script: &[], nothing: &["-v", "-V"], then: Then::Command },
    // `taskset 0x3 make`, `taskset -c 0-3 make`: the CPU mask or list is the operand.
    Runner {
        names: &["taskset"],
        short: "apc",
        long: &["all-tasks", "pid", "cpu-list"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &["-p", "--pid"],
        then: Then::Command,
    },
    // `flock [options] file command...` or `flock [options] file -c 'command line'`.
    Runner {
        names: &["flock"],
        short: "sexnoFuw:E:hV",
        long: &["shared", "exclusive", "unlock", "nonblock", "close", "no-fork", "wait=", "timeout=", "conflict-exit-code=", "fcntl", "verbose"],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["shhtack-run"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // watch runs `sh -c` on its arguments joined.
    Runner {
        names: &["watch"],
        short: "bcCd::eghq:n:prtwxv",
        long: &[
            "beep", "color", "no-color", "differences?", "errexit", "chgexit", "equexit=", "interval=", "precise", "no-rerun", "no-title",
            "no-wrap", "exec", "help", "version",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Joined,
    },
    // The remote shell runs ssh's command words joined.
    Runner {
        names: &["ssh"],
        short: "46AaB:b:Cc:D:E:e:F:fGgI:i:J:KkL:l:m:MNnO:o:p:P:qQ:R:S:sTtVvW:w:XxYy",
        long: &[],
        permute: false,
        operands: 1,
        script: &[],
        nothing: &[],
        then: Then::Joined,
    },
    // Without -c, su starts a shell reading the terminal; `runuser -u bob -- cmd` runs cmd itself.
    Runner {
        names: &["su", "runuser"],
        short: "c:fg:G:lmpPTs:hVw:u:",
        long: SU_LONG,
        permute: true,
        operands: 0,
        script: &["-c", "--command", "--session-command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["script"],
        short: "I:O:B:T:t::m:ac:efE:o:qhV",
        long: &[
            "log-in=", "log-out=", "log-io=", "log-timing=", "timing?", "logging-format=", "append", "command=", "return", "flush", "force",
            "echo=", "output-limit=", "quiet", "help", "version",
        ],
        permute: true,
        operands: 0,
        script: &["-c", "--command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["nix-shell"],
        short: "A:I:pi:",
        long: &["run=", "command=", "attr=", "include=", "packages", "pure", "keep=", "expr", "option="],
        permute: true,
        operands: 0,
        script: &["--run", "--command"],
        nothing: &[],
        then: Then::Nothing,
    },
    Runner {
        names: &["tmux"],
        short: "2c:CDdf:hlL:NqS:T:uUvV",
        long: &[],
        permute: false,
        operands: 0,
        script: &["-c"],
        nothing: &["-V"],
        then: Then::Tmux,
    },
    Runner { names: &["screen"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Screen },
    Runner {
        names: &["chrt"],
        short: "abdD:fiphmoP:T:rRvV",
        long: &[
            "all-tasks", "batch", "deadline", "fifo", "idle", "pid", "help", "max", "other", "rr", "sched-runtime=", "sched-period=",
            "sched-deadline=", "reset-on-fork", "verbose", "version",
        ],
        permute: false,
        // The priority.
        operands: 1,
        script: &[],
        nothing: &["-p", "--pid", "-m", "--max"],
        then: Then::Command,
    },
    Runner {
        names: &["strace"],
        short: "a:Ab:cCdDe:E:fFhiI:knNo:O:p:P:qrs:S:tTu:U:vVwxX:yYzZ",
        long: STRACE_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["prlimit"],
        short: "c::d::e::f::i::l::m::n::q::r::s::t::u::v::x::y::p:o:vVh",
        long: &[
            "pid=", "output=", "as?", "core?", "cpu?", "data?", "fsize?", "locks?", "memlock?", "msgqueue?", "nice?", "nofile?", "nproc?",
            "rss?", "rtprio?", "rttime?", "sigpending?", "stack?", "version", "help", "noheadings", "raw", "verbose",
        ],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["systemd-run"],
        short: "hrC:H:M:E:p:tPqGdSu:",
        long: SYSTEMD_RUN_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["unbuffer"], short: "p", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["nsenter"],
        short: "ahVt:m::u::i::n::N:p::C::U::T::S:G:r::w::W::ecFZ",
        long: NSENTER_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["unshare"],
        short: "fhVmuinpCTUrR:w:S:G:cl:",
        long: UNSHARE_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner { names: &["bwrap"], short: "", long: BWRAP_LONG, permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // Every valgrind option is one word; the first word that isn't one is the program.
    Runner { names: &["valgrind"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    // gdb runs its first operand (with `--args`, the words after it are the program's arguments).
    Runner { names: &["gdb"], short: "", long: GDB_LONG, permute: false, operands: 0, script: &[], nothing: &[], then: Then::Command },
    Runner {
        names: &["perf record"],
        short: "e:p:t:r:RaC:c:o:iF:m:gvqsdTPnNBG:D:u:bj:WI::k:S::z::",
        long: PERF_RECORD_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["perf stat"],
        short: "Te:ip:t:b:avr:ndSBC:Ax:jG:o:I:D:M:",
        long: PERF_STAT_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["perf trace"],
        short: "e:o:i:p:t:aC:m:u:vTsSF:fG:D:",
        long: PERF_TRACE_LONG,
        permute: false,
        operands: 0,
        script: &[],
        nothing: &[],
        then: Then::Command,
    },
    Runner {
        names: &["xvfb-run"],
        short: "ae:f:hn:lp:s:w:",
        long: &["auto-servernum", "error-file=", "auth-file=", "help", "server-num=", "listen-tcp", "xauth-protocol=", "server-args=", "wait="],
        permute: false,
        operands: 0,
        script: &[],
        nothing: &["-h", "--help"],
        then: Then::Command,
    },
    Runner { names: &["parallel"], short: "a:d:E:I:j:P:L:n:N:s:C:S:J:", long: PARALLEL_LONG, permute: false, operands: 0, script: &[], nothing: &[], then: Then::Parallel },
    Runner { names: &["find"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Find },
    Runner { names: &["eval"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Eval },
    Runner { names: &["source", "."], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Source },
    Runner { names: &["bash", "sh", "zsh", "dash", "ksh"], short: "", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Shell },
    Runner { names: &["trap"], short: "lp", long: &[], permute: false, operands: 0, script: &[], nothing: &["-l", "-p"], then: Then::Trap },
    Runner {
        names: &["mapfile", "readarray"],
        short: "d:n:O:s:tu:C:c:",
        long: &[],
        permute: false,
        operands: 0,
        script: &["-C"],
        nothing: &[],
        then: Then::Callback,
    },
];

/// What a simple command runs once the runners in front of it are peeled off.
pub enum Runs {
    Program(Vec<Word>),
    /// A script another shell reads: `bash -c '...'`.
    Script(String),
    /// A script this shell reads, so what it sets stays set: `eval '...'`.
    Eval(String),
    /// Commands it runs, each with runners of its own to peel: `find . -exec sh -c '...' {} +`.
    Commands(Vec<Vec<Word>>),
    /// A program whose name the walk can't know (`$c push`, `$(pick) push`), with its words as written.
    /// What follows runs as its own command too when the name may expand to nothing.
    Unnamed(Vec<Word>),
    /// A trap's action: it runs in this shell later, on a signal or at exit.
    Trap { action: String, exit_only: bool },
    /// Nothing known: `command -v make`.
    Unknown,
}

pub fn unresolved(text: &str) -> bool {
    text.contains(['$', '`'])
}

/// The files that name stdin.
const STDIN_FILES: [&str; 3] = ["/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"];

/// What a word names as a file to read, when that's known: a process substitution's output, or stdin.
fn file_text(word: &Word, stdin: Option<&str>) -> Option<String> {
    word.file_text.clone().or_else(|| STDIN_FILES.contains(&word.text.as_str()).then(|| stdin.map(str::to_string)).flatten())
}

/// `words`, run in a shell whose known variables are `vars`: the runners peeled off it (their file names,
/// outermost first) and what it runs.
/// `stdin` is the text fed to it, when that's known.
pub fn peel(words: &[Word], vars: &BTreeMap<String, String>, stdin: Option<&str>) -> (Vec<String>, Runs) {
    let mut runners = Vec::new();
    let mut words = words;
    loop {
        let Some(first) = words.first() else { return (runners, Runs::Unknown) };
        if let Some(var) = &first.lone_var {
            if vars.get(var).is_some_and(|text| file_name(text) == "shhtack-run") {
                runners.push("shhtack-run".into());
                words = &words[1..];
                continue;
            }
            if let Some(text) = vars.get(var).filter(|text| !unresolved(text)) {
                let named: Vec<Word> = if first.has_quotes {
                    vec![Word { text: text.clone(), ..Word::default() }]
                } else {
                    let ifs = vars.get("IFS").map_or(" \t\n", String::as_str);
                    text.split(|c| ifs.contains(c)).filter(|t| !t.is_empty()).map(|t| Word { text: t.to_string(), ..Word::default() }).collect()
                };
                let mut commands = vec![[named, words[1..].to_vec()].concat()];
                if words.get(1).is_some_and(|next| !next.has_quotes) {
                    commands.push(words[1..].to_vec());
                }
                return (runners, Runs::Commands(commands));
            }
            return (runners, Runs::Unnamed(words.to_vec()));
        }
        if unresolved(&first.text) {
            return (runners, Runs::Unnamed(words.to_vec()));
        }
        let name = file_name(&first.text);
        let sub = words.get(1).map(|w| w.text.as_str());
        let named = |n: &&str| n.split_once(' ').map_or(*n == name, |(program, command)| program == name && Some(command) == sub);
        let Some(runner) = RUNNERS.iter().find(|r| r.names.iter().any(named)) else {
            return (runners, Runs::Program(words.to_vec()));
        };
        let args = &words[1 + runner.names[0].matches(' ').count()..];
        let read = getopt(args, runner);
        if read.options.iter().any(|(option, _)| runner.nothing.contains(&option.as_str())) {
            return (runners, Runs::Unknown);
        }
        let script = read.options.iter().rev().find(|(option, _)| runner.script.contains(&option.as_str()));
        let operands = read.operands.get(runner.operands..).unwrap_or_default();
        let has = |options: &[&str]| read.options.iter().any(|(option, _)| options.contains(&option.as_str()));
        let runs = match (runner.then, script) {
            (Then::Callback, Some((_, Some(callback)))) => Runs::Eval(callback.clone()),
            (Then::Callback, _) => return (runners, Runs::Program(words.to_vec())),
            (_, Some((_, code))) => Runs::Script(code.clone().unwrap_or_default()),
            (Then::Nothing, None) if name == "runuser" && has(&["-u", "--user"]) => {
                runners.push(name.into());
                words = operands_as_words(&read, args, runner.operands);
                continue;
            }
            (Then::Nothing, None) => Runs::Unknown,
            (Then::Command, None) => {
                runners.push(name.into());
                let mut rest = operands_as_words(&read, args, runner.operands);
                if name == "flock" && rest.first().is_some_and(|w| w.text == "-c" || w.text == "--command") {
                    return (runners, rest.get(1).map_or(Runs::Unknown, |w| Runs::Script(w.text.clone())));
                }
                if matches!(name, "env" | "sudo" | "doas") {
                    while rest.first().is_some_and(|w| w.lone_var.is_none() && is_assignment(&w.text)) {
                        rest = &rest[1..];
                    }
                }
                if name == "env" {
                    if let Some((_, Some(split))) = read.options.iter().rev().find(|(o, _)| o == "-S" || o == "--split-string") {
                        return (runners, Runs::Script(format!("{split} {}", joined(rest))));
                    }
                }
                if matches!(name, "sudo") && has(&["-s", "--shell", "-i", "--login"]) && !rest.is_empty() {
                    return (runners, Runs::Script(joined(rest)));
                }
                words = rest;
                continue;
            }
            (Then::Joined, None) => Runs::Script(joined(operands)),
            (Then::Eval, None) => Runs::Eval(joined(args)),
            (Then::Source, None) => match args.first().and_then(|w| file_text(w, stdin)) {
                Some(text) => Runs::Eval(text),
                None => return (runners, Runs::Program(words.to_vec())),
            },
            (Then::Shell, None) => match shell_script(args, stdin) {
                Some(text) => Runs::Script(text),
                None => return (runners, Runs::Program(words.to_vec())),
            },
            (Then::Trap, None) => match operands {
                [action, signals @ ..] if action.text != "-" && !action.text.is_empty() => Runs::Trap {
                    action: action.text.clone(),
                    exit_only: !signals.is_empty() && signals.iter().all(|s| matches!(s.text.as_str(), "EXIT" | "0" | "SIGEXIT")),
                },
                _ => Runs::Unknown,
            },
            (Then::Xargs, None) => {
                runners.push(name.into());
                let items: Vec<Word> = match stdin.filter(|_| !has(&["-a", "--arg-file"])) {
                    Some(text) => text.split_whitespace().map(|t| Word { text: t.into(), ..Word::default() }).collect(),
                    None => vec![Word { text: UNKNOWN_INPUT.into(), ..Word::default() }],
                };
                let replace = read.options.iter().find_map(|(o, v)| match o.as_str() {
                    "-I" => v.clone(),
                    "-i" | "--replace" => Some(v.clone().unwrap_or_else(|| "{}".into())),
                    _ => None,
                });
                let command: Vec<Word> = operands.to_vec();
                let command = if command.is_empty() { vec![Word { text: "echo".into(), ..Word::default() }] } else { command };
                let commands = match replace {
                    Some(r) => items
                        .iter()
                        .map(|item| command.iter().map(|w| Word { text: w.text.replace(&r, &item.text), ..w.clone() }).collect())
                        .collect(),
                    None => vec![[command, items].concat()],
                };
                return (runners, Runs::Commands(commands));
            }
            (Then::Parallel, None) => {
                let end = operands.iter().position(|w| w.text.starts_with(":::")).unwrap_or(operands.len());
                let command = joined(&operands[..end]);
                let mut lines: Vec<String> = operands[end..]
                    .iter()
                    .filter(|w| !w.text.starts_with(":::"))
                    .map(|arg| if command.contains("{}") { command.replace("{}", &arg.text) } else { format!("{command} {}", arg.text) })
                    .collect();
                if end == operands.len() {
                    lines.push(match stdin {
                        Some(text) => text.lines().map(|arg| format!("{command} {arg}")).collect::<Vec<_>>().join("\n"),
                        None => command,
                    });
                }
                Runs::Script(lines.join("\n"))
            }
            (Then::Tmux, None) => Runs::Script(tmux_script(operands)),
            (Then::Screen, None) => match screen(args) {
                Some((true, at)) => match args[at..].split_first() {
                    Some((command, text)) if command.text == "stuff" => Runs::Script(stuffed(&joined(text))),
                    // `screen [opts] [n] cmd` opens a window running cmd, like screen itself.
                    Some((command, _)) if command.text == "screen" => {
                        runners.push(name.into());
                        words = &args[at..];
                        continue;
                    }
                    // `exec [[fdpat] cmd]` runs cmd in the window.
                    Some((command, rest)) if command.text == "exec" => {
                        runners.push(name.into());
                        let fdpat = rest.first().is_some_and(|w| !w.text.is_empty() && w.text.chars().all(|c| ".!:|".contains(c)));
                        words = &rest[usize::from(fdpat)..];
                        continue;
                    }
                    _ => Runs::Unknown,
                },
                Some((false, at)) => {
                    runners.push(name.into());
                    let window = args.get(at).is_some_and(|w| !w.text.is_empty() && w.text.bytes().all(|b| b.is_ascii_digit()));
                    words = &args[at + usize::from(window)..];
                    continue;
                }
                None => Runs::Unknown,
            },
            (Then::Keys | Then::ShellCommand, None) => Runs::Unknown,
            (Then::Find, None) => {
                let mut commands = Vec::new();
                let mut rest = args;
                while let Some(at) = rest.iter().position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")) {
                    rest = &rest[at + 1..];
                    let end = rest.iter().position(|w| w.text == ";" || w.text == "+").unwrap_or(rest.len());
                    commands.push(rest[..end].to_vec());
                    rest = &rest[end..];
                }
                Runs::Commands(commands)
            }
        };
        runners.push(name.into());
        return (runners, runs);
    }
}

/// tmux's commands by name and alias, in cmd.c's cmd_table order (tmux master caebae2, 2026-12-06). No
/// name is a prefix of another.
const TMUX_TABLE: &[(&str, Option<&str>)] = &[
    ("attach-session", Some("attach")), ("bind-key", Some("bind")), ("break-pane", Some("breakp")), ("capture-pane", Some("capturep")),
    ("choose-buffer", None), ("choose-client", None), ("choose-tree", None), ("clear-history", Some("clearhist")),
    ("clear-prompt-history", Some("clearphist")), ("clock-mode", None), ("command-prompt", None), ("confirm-before", Some("confirm")),
    ("copy-mode", None), ("customize-mode", None), ("delete-buffer", Some("deleteb")), ("detach-client", Some("detach")),
    ("display-menu", Some("menu")), ("display-message", Some("display")), ("display-popup", Some("popup")), ("display-panes", Some("displayp")),
    ("find-window", Some("findw")), ("has-session", Some("has")), ("if-shell", Some("if")), ("join-pane", Some("joinp")),
    ("kill-pane", Some("killp")), ("kill-server", None), ("kill-session", None), ("kill-window", Some("killw")),
    ("last-pane", Some("lastp")), ("last-window", Some("last")), ("link-window", Some("linkw")), ("list-buffers", Some("lsb")),
    ("list-clients", Some("lsc")), ("list-commands", Some("lscm")), ("list-keys", Some("lsk")), ("list-panes", Some("lsp")),
    ("list-sessions", Some("ls")), ("list-windows", Some("lsw")), ("load-buffer", Some("loadb")), ("lock-client", Some("lockc")),
    ("lock-server", Some("lock")), ("lock-session", Some("locks")), ("move-pane", Some("movep")), ("move-window", Some("movew")),
    ("new-pane", Some("newp")), ("new-session", Some("new")), ("new-window", Some("neww")), ("next-layout", Some("nextl")),
    ("next-window", Some("next")), ("paste-buffer", Some("pasteb")), ("pipe-pane", Some("pipep")), ("previous-layout", Some("prevl")),
    ("previous-window", Some("prev")), ("refresh-client", Some("refresh")), ("rename-session", Some("rename")), ("rename-window", Some("renamew")),
    ("resize-pane", Some("resizep")), ("resize-window", Some("resizew")), ("respawn-pane", Some("respawnp")), ("respawn-window", Some("respawnw")),
    ("rotate-window", Some("rotatew")), ("run-shell", Some("run")), ("save-buffer", Some("saveb")), ("select-layout", Some("selectl")),
    ("select-pane", Some("selectp")), ("select-window", Some("selectw")), ("send-keys", Some("send")), ("send-prefix", None),
    ("server-access", None), ("set-buffer", Some("setb")), ("set-environment", Some("setenv")), ("set-hook", None),
    ("set-option", Some("set")), ("set-window-option", Some("setw")), ("show-buffer", Some("showb")), ("show-environment", Some("showenv")),
    ("show-hooks", None), ("show-messages", Some("showmsgs")), ("show-options", Some("show")), ("show-prompt-history", Some("showphist")),
    ("show-window-options", Some("showw")), ("source-file", Some("source")), ("split-window", Some("splitw")), ("start-server", Some("start")),
    ("suspend-client", Some("suspendc")), ("swap-pane", Some("swapp")), ("swap-window", Some("swapw")), ("switch-client", Some("switchc")),
    ("switch-mode", None), ("unbind-key", Some("unbind")), ("unlink-window", Some("unlinkw")), ("wait-for", Some("wait")),
];

/// Each tmux command's option template (`.args` in tmux master caebae2's cmd-*.c): a letter, `:` after one
/// that takes a value, `::` after one whose value is optional.
const TMUX_OPTIONS: &[(&str, &str)] = &[
    ("attach-session", "c:dEf:rt:x"), ("bind-key", "nrN:T:"), ("break-pane", "abdPF:n:s:t:Wx:X:y:Y:"),
    ("capture-pane", "ab:CeE:FHIJLMNpPqRS:Tt:"), ("choose-buffer", "F:f:K:kNO:rt:yZ"), ("choose-client", "F:f:hiK:kNO:rt:yZ"),
    ("choose-tree", "F:f:GhiK:kNO:rst:wyZ"), ("clear-history", "Ht:"), ("clear-prompt-history", "T:"), ("clock-mode", "t:"),
    ("command-prompt", "1CbeFiklI:NPp:t:T:"), ("confirm-before", "bc:p:t:y"), ("copy-mode", "dekHMqSs:t:u"),
    ("customize-mode", "F:f:kNt:yZ"), ("delete-buffer", "b:"), ("detach-client", "aE:s:t:P"),
    ("display-menu", "b:c:C:H:s:S:MOt:T:x:y:"), ("display-message", "aCc:d:jlINpt:F:v"), ("display-panes", "d:kNPs:t:Z"),
    ("display-popup", "Bb:Cc:d:e:Eh:ks:S:t:T:w:x:y:"), ("find-window", "CiNrt:TZ"), ("has-session", "t:"), ("if-shell", "bFt:"),
    ("join-pane", "bdfhvp:l:s:t:"), ("kill-pane", "af:t:"), ("kill-server", ""), ("kill-session", "aCgf:t:"),
    ("kill-window", "af:t:"), ("last-pane", "det:Z"), ("last-window", "t:"), ("link-window", "abdks:t:"),
    ("list-buffers", "F:f:O:r"), ("list-clients", "F:f:O:rt:"), ("list-commands", "F:h"), ("list-keys", "1aF:NO:P:rT:"),
    ("list-panes", "aF:f:O:rst:"), ("list-sessions", "F:f:O:r"), ("list-windows", "aF:f:O:rt:"), ("load-buffer", "b:t:w"),
    ("lock-client", "t:"), ("lock-server", ""), ("lock-session", "t:"), ("move-pane", "bdD::fhMvl:L::P:R::s:t:U::X:Y:z:"),
    ("move-window", "abdkrs:t:"), ("new-pane", "AbB:Cc:Dde:EfF:hIkl:KLMm:Op:PR:s:S:t:T:vWx:X:y:Y:Z"),
    ("new-session", "Ac:dDe:EF:f:n:Ps:t:x:Xy:"), ("new-window", "abc:de:EF:kn:PSt:"), ("next-layout", "t:"),
    ("next-window", "at:"), ("paste-buffer", "db:prSs:t:"), ("pipe-pane", "IOot:"), ("previous-layout", "t:"),
    ("previous-window", "at:"), ("refresh-client", "A:B:cC:Df:r:F:lLqRSt:U"), ("rename-session", "nt:"), ("rename-window", "nt:"),
    ("resize-pane", "D::L::MR::Tt:U::x:y:Z"), ("resize-window", "aADLRt:Ux:y:"), ("respawn-pane", "c:e:Ekt:"),
    ("respawn-window", "c:e:Ekt:"), ("rotate-window", "Dt:UZ"), ("run-shell", "bd:Ct:Es:c:"), ("save-buffer", "ab:"),
    ("select-layout", "Enopt:"), ("select-pane", "DdegLlMmnP:RT:t:UZ"), ("select-window", "lnpTt:"),
    ("send-keys", "c:FHKlMN:Rt:X"), ("send-prefix", "2t:"), ("server-access", "adglrw"), ("set-buffer", "ab:t:n:w"),
    ("set-environment", "Fhgrt:u"), ("set-hook", "agpERTt:uB:w"), ("set-option", "aFgopqst:uUw"),
    ("set-window-option", "aFgoqt:u"), ("show-buffer", "b:"), ("show-environment", "hgst:"), ("show-hooks", "BF:gpt:w"),
    ("show-messages", "JTt:"), ("show-options", "AgF:Hpqst:vw"), ("show-prompt-history", "T:"), ("show-window-options", "F:gvt:"),
    ("source-file", "t:Fnqv"), ("split-window", "bB:c:de:EfF:hIkl:m:p:PR:s:S:t:T:vWZ"), ("start-server", ""),
    ("suspend-client", "t:"), ("swap-pane", "dDs:t:UZ"), ("swap-window", "ds:t:"), ("switch-client", "c:EFlnO:pt:rT:Z"),
    ("switch-mode", "F:f:kO:rst:wZ"), ("unbind-key", "anqT:"), ("unlink-window", "kt:"), ("wait-for", "EF:LSUlvw:"),
];

/// Whether tmux's args_parse_flags (arguments.c) reads every option of `args` with `template`.
fn tmux_options_known(args: &[Word], template: &str) -> bool {
    let mut i = 0;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()) {
        let Some(flags) = text.strip_prefix('-').filter(|f| !f.is_empty()) else { return true };
        i += 1;
        if flags == "-" {
            return true;
        }
        for (at, c) in flags.char_indices() {
            let Some(found) = template.find(c).filter(|_| c.is_ascii_alphanumeric()) else { return false };
            if template[found + 1..].starts_with(':') {
                let optional = template[found + 1..].starts_with("::");
                let next = args.get(i).map(|w| w.text.as_bytes());
                let option_next = next.is_some_and(|n| n.len() > 1 && n[0] == b'-' && (n[1] == b'-' || n[1].is_ascii_alphabetic()));
                if flags[at + 1..].is_empty() && next.is_some() && !(optional && option_next) {
                    i += 1;
                }
                break;
            }
        }
    }
    true
}

/// The command tmux's cmd_find (cmd.c) runs for `name`: the one it's the alias of, else the one name it
/// starts. None for an unknown or ambiguous name, which tmux refuses.
fn tmux_find(name: &str) -> Option<&'static str> {
    if let Some((full, _)) = TMUX_TABLE.iter().find(|(_, alias)| *alias == Some(name)) {
        return Some(full);
    }
    let mut prefixed = TMUX_TABLE.iter().filter(|(full, _)| full.starts_with(name));
    let (full, _) = prefixed.next()?;
    prefixed.next().is_none().then_some(*full)
}

/// tmux's commands that run something, with their option strings (`.args` in cmd-*.c).
const TMUX_COMMANDS: &[Runner] = &[
    Runner { names: &["send-keys", "send"], short: "c:FHKlMN:Rt:X", long: &[], permute: false, operands: 0, script: &[], nothing: &[], then: Then::Keys },
    tmux_shell_command(&["new-session", "new"], "Ac:dDe:EF:f:n:Ps:t:x:Xy:", &[]),
    tmux_shell_command(&["new-window", "neww"], "abc:de:EF:kn:PSt:", &[]),
    tmux_shell_command(&["split-window", "splitw"], "bB:c:de:EfF:hIkl:m:p:PR:s:S:t:T:vWZ", &[]),
    tmux_shell_command(&["new-pane", "newp"], "AbB:Cc:Dde:EfF:hIkl:KLMm:Op:PR:s:S:t:T:vWx:X:y:Y:Z", &[]),
    tmux_shell_command(&["respawn-pane", "respawnp"], "c:e:Ekt:", &[]),
    tmux_shell_command(&["respawn-window", "respawnw"], "c:e:Ekt:", &[]),
    // -C runs a tmux command instead.
    tmux_shell_command(&["run-shell", "run"], "bd:Ct:Es:c:", &["-C"]),
    tmux_shell_command(&["display-popup", "popup"], "Bb:Cc:d:e:Eh:kNs:S:t:T:w:x:y:", &[]),
    tmux_shell_command(&["pipe-pane", "pipep"], "IOot:", &[]),
];

const fn tmux_shell_command(names: &'static [&'static str], short: &'static str, nothing: &'static [&'static str]) -> Runner {
    Runner { names, short, long: &[], permute: false, operands: 0, script: &[], nothing, then: Then::ShellCommand }
}

fn tmux_script(words: &[Word]) -> String {
    let mut lines = Vec::new();
    let mut command = Vec::new();
    for word in words {
        // A `;` word, or one ending in an unescaped `;`, ends a command.
        match word.text.strip_suffix(';').filter(|head| !head.ends_with('\\')) {
            Some(head) => {
                if !head.is_empty() {
                    command.push(Word { text: head.into(), ..word.clone() });
                }
                lines.extend(tmux_command(&command));
                command.clear();
            }
            None => command.push(word.clone()),
        }
    }
    lines.extend(tmux_command(&command));
    lines.join("\n")
}

/// Rule D: a tmux command runs nothing only when its name resolves and its options are all in its
/// template. Otherwise each of its words that isn't an option is read as a command line.
fn tmux_command(words: &[Word]) -> Option<String> {
    let (name, args) = words.split_first()?;
    let unread = || Some(args.iter().filter(|w| !w.text.starts_with('-')).map(|w| w.text.as_str()).collect::<Vec<_>>().join("\n"));
    let Some(full) = tmux_find(&name.text) else { return unread() };
    let template = TMUX_OPTIONS.iter().find(|(n, _)| *n == full).map_or("", |(_, t)| *t);
    if !tmux_options_known(args, template) {
        return unread();
    }
    let command = TMUX_COMMANDS.iter().find(|c| c.names[0] == full)?;
    let read = getopt(args, command);
    let operands = operands_as_words(&read, args, 0);
    let has = |option: &str| read.options.iter().any(|(o, _)| o == option);
    if command.nothing.iter().any(|option| has(option)) {
        return None;
    }
    match command.then {
        // -X runs a copy-mode command: `copy-pipe [-CP] [command]` and `pipe [command]` give theirs to a shell.
        Then::Keys if has("-X") => {
            let (mode_command, rest) = operands.split_first()?;
            mode_command.text.contains("pipe").then(|| rest.iter().find(|w| !w.text.starts_with('-')).map(|w| w.text.clone()))?
        }
        Then::Keys if has("-M") => None,
        Then::Keys => Some(operands.iter().map(|key| typed(&key.text, has("-l"), has("-H"))).collect()),
        _ => match operands {
            [] => None,
            [line] => Some(line.text.clone()),
            words => Some(words.iter().map(|w| crate::shell::quoted(&w.text)).collect::<Vec<_>>().join(" ")),
        },
    }
}

/// tmux 3.8's key names (key-string.c) that type no text: read as the end of a line.
const TMUX_KEYS: &[&str] = &[
    "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "ic", "insert", "dc", "delete", "home", "end", "npage",
    "pagedown", "pgdn", "ppage", "pageup", "pgup", "btab", "bspace", "escape", "up", "down", "left", "right", "kp0", "kp1", "kp2",
    "kp3", "kp4", "kp5", "kp6", "kp7", "kp8", "kp9", "any", "none",
];

/// What one `send-keys` argument types (key-string.c's key_string_lookup_string): a key name, matched
/// ignoring case, or `C-`, `M-`, `S-` and `^` before a key, types its character; anything else, or
/// every argument with -l, its text. -H gives each key as a hex code.
fn typed(key: &str, literal: bool, hex: bool) -> String {
    let code = |text: &str| u32::from_str_radix(text, 16).ok().and_then(char::from_u32).map(|c| if c < ' ' { '\n' } else { c });
    if hex {
        return code(key).map(String::from).unwrap_or_default();
    }
    let lower = key.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let modified = (bytes.len() > 1 && bytes[0] == b'^') || (bytes.len() > 2 && bytes[1] == b'-' && b"cms".contains(&bytes[0]));
    match lower.as_str() {
        _ if literal => key.into(),
        "enter" | "kpenter" | "c-m" | "^m" | "c-j" | "^j" => "\n".into(),
        "space" => " ".into(),
        "tab" | "c-i" | "^i" => "\t".into(),
        _ if lower.starts_with("0x") => code(&lower[2..]).map_or_else(|| key.into(), String::from),
        _ if modified || TMUX_KEYS.contains(&lower.as_str()) => "\n".into(),
        _ => key.into(),
    }
}

/// GNU screen 4.9.1's own option loop (screen.c).
fn screen(args: &[Word]) -> Option<(bool, usize)> {
    let mut i = 0;
    let mut command = false;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()).filter(|t| t.starts_with('-')) {
        i += 1;
        if text == "--" {
            break;
        }
        let flags = &text[1..];
        for (at, c) in flags.char_indices() {
            let rest = &flags[at + 1..];
            match c {
                // A value in the same word or the next.
                'p' | 'c' | 'e' => {
                    i += usize::from(rest.is_empty());
                    break;
                }
                // A value in the next word, and the letters after it read on.
                'h' | 't' | 'T' | 's' | 'S' => i += 1,
                // -Logfile file, -ls and -list [match], -wipe [match].
                'L' if rest == "ogfile" => {
                    i += 1;
                    break;
                }
                'l' if rest.starts_with('s') || rest.starts_with('i') => return None,
                'w' => return None,
                'f' | 'l' => break,
                'v' => return None,
                'X' | 'Q' => command = true,
                // A session to attach to or detach, when the next word isn't an option.
                'r' | 'R' | 'x' => i += usize::from(args.get(i).is_some_and(|w| !w.text.starts_with('-'))),
                'd' | 'D' => i += usize::from(args.len() == i + 1 && !args[i].text.starts_with('-')),
                _ => {}
            }
        }
    }
    Some((command, i.min(args.len())))
}

/// The text `stuff` types: screen reads `^M`, `^J`, `\n`, `\r` and their octal codes as line ends.
fn stuffed(text: &str) -> String {
    ["^M", "^J", "\\n", "\\r", "\\015", "\\012"].iter().fold(text.to_string(), |text, end| text.replace(end, "\n"))
}

/// What xargs reads from a stdin the walk doesn't know: unresolved, as an expansion would be.
const UNKNOWN_INPUT: &str = "$(…)";

fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

/// The words a runner runs as a command: what follows its options and leading operands. When options
/// may follow operands, the command is the operands and everything after `--`, in order.
fn operands_as_words<'a>(read: &Getopt<'_>, args: &'a [Word], leading: usize) -> &'a [Word] {
    args.get(read.first_operand + leading..).unwrap_or_default()
}

/// A runner's options as getopt reads them: `-c`, `--command` (long names in full), with their values.
struct Getopt<'a> {
    options: Vec<(String, Option<String>)>,
    operands: Cow<'a, [Word]>,
    /// Where the first operand is in the arguments: with permuting, options may follow it.
    first_operand: usize,
}

enum Takes {
    Nothing,
    Values(usize),
    /// A value only in the same word: `-l5`, `--eof=x`.
    AttachedValue,
}

fn short_takes(runner: &Runner, c: char) -> Takes {
    let spec = runner.short.as_bytes();
    match runner.short.find(c).filter(|_| c != ':') {
        Some(at) if spec.get(at + 1..at + 3) == Some(b"::") => Takes::AttachedValue,
        Some(at) if spec.get(at + 1) == Some(&b':') => Takes::Values(1),
        _ => Takes::Nothing,
    }
}

/// A long option's full name, by exact match or unique prefix, and what it takes.
fn long_option(runner: &Runner, name: &str) -> Option<(&'static str, Takes)> {
    let split = |spec: &'static str| {
        let name = spec.trim_end_matches('=');
        match spec.len() - name.len() {
            0 => spec.strip_suffix('?').map_or((spec, Takes::Nothing), |n| (n, Takes::AttachedValue)),
            values => (name, Takes::Values(values)),
        }
    };
    if let Some(spec) = runner.long.iter().find(|spec| split(spec).0 == name) {
        return Some(split(spec));
    }
    let mut matches = runner.long.iter().filter(|spec| split(spec).0.starts_with(name));
    let only = matches.next()?;
    matches.next().is_none().then(|| split(only))
}

fn getopt<'a>(args: &'a [Word], runner: &Runner) -> Getopt<'a> {
    let mut read = Getopt { options: Vec::new(), operands: Cow::Borrowed(&[]), first_operand: args.len() };
    let mut i = 0;
    while let Some(word) = args.get(i) {
        let text = word.text.as_str();
        let operand = word.lone_var.is_some() || !text.starts_with('-') || (text == "-" && runner.short.is_empty());
        if text == "--" {
            read.first_operand = read.first_operand.min(i + 1);
            read.operands = match read.operands {
                Cow::Borrowed(_) => Cow::Borrowed(&args[i + 1..]),
                Cow::Owned(mut some) => {
                    some.extend(args[i + 1..].iter().cloned());
                    Cow::Owned(some)
                }
            };
            break;
        }
        if operand {
            read.first_operand = read.first_operand.min(i);
            if !runner.permute {
                read.operands = Cow::Borrowed(&args[i..]);
                break;
            }
            read.operands.to_mut().push(word.clone());
            i += 1;
            continue;
        }
        let next = args.get(i + 1).map(|w| w.text.clone());
        if text == "-" {
            // `su -`: a login shell.
            read.options.push(("-l".into(), None));
        } else if let Some(long) = text.strip_prefix("--").or_else(|| text.strip_prefix('-').filter(|_| runner.short.is_empty() && !runner.long.is_empty())) {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (long, None),
            };
            let (full, takes) = long_option(runner, name).unwrap_or((name, Takes::Nothing));
            let full = format!("--{full}");
            match (takes, value) {
                (Takes::Values(values), None) => {
                    read.options.push((full, next));
                    i += values;
                }
                (_, value) => read.options.push((full, value)),
            }
        } else {
            for (at, c) in text.char_indices().skip(1) {
                let rest = &text[at + c.len_utf8()..];
                match short_takes(runner, c) {
                    Takes::Nothing => read.options.push((format!("-{c}"), None)),
                    Takes::AttachedValue => {
                        read.options.push((format!("-{c}"), (!rest.is_empty()).then(|| rest.to_string())));
                        break;
                    }
                    Takes::Values(_) if rest.is_empty() => {
                        read.options.push((format!("-{c}"), next.clone()));
                        i += 1;
                        break;
                    }
                    Takes::Values(_) => {
                        read.options.push((format!("-{c}"), Some(rest.to_string())));
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    read.first_operand = read.first_operand.min(args.len());
    read
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The script a shell runs: its `-c` string, the file it's given, or stdin; None when that isn't known.
fn shell_script(args: &[Word], stdin: Option<&str>) -> Option<String> {
    let (mut has_c, mut has_s) = (false, false);
    let mut i = 0;
    while let Some(text) = args.get(i).map(|w| w.text.as_str()) {
        // `-` and `--` end the options.
        if text == "--" || text == "-" {
            i += 1;
            break;
        } else if text.starts_with("--") {
            i += if text == "--rcfile" || text == "--init-file" { 2 } else { 1 };
        } else if text.len() > 1 && (text.starts_with('-') || text.starts_with('+')) {
            has_c |= text.contains('c');
            has_s |= text.contains('s');
            i += if text.ends_with(['o', 'O']) { 2 } else { 1 };
        } else {
            break;
        }
    }
    match args.get(i) {
        Some(word) if has_c => Some(word.text.clone()),
        Some(word) if !has_s => file_text(word, stdin),
        _ => stdin.map(str::to_string),
    }
}

/// What a program prints, when the walk knows it exactly: `echo make`, `printf 'cargo test\n'`, `cat <<EOF`.
/// A backslash other than printf's `\n`, or a printf `%`, may print anything (`echo -e`, `shopt -s xpg_echo`).
pub fn printed(words: &[Word], stdin: Option<&str>) -> Option<String> {
    let args: Vec<&str> = words[1..].iter().map(|w| w.text.as_str()).collect();
    match (file_name(&words[0].text), args.as_slice()) {
        ("echo", args) => {
            let text = args.iter().skip_while(|a| a.len() > 1 && a.starts_with('-') && a[1..].bytes().all(|b| b"neE".contains(&b)));
            let text = text.copied().collect::<Vec<_>>().join(" ");
            (!text.contains('\\')).then_some(text)
        }
        ("printf", [format]) if !format.starts_with('-') && !format.replace("\\n", "").contains(['%', '\\']) => Some(format.replace("\\n", "\n")),
        ("cat", []) => stdin.map(str::to_string),
        _ => None,
    }
}
