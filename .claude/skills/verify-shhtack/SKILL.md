---
name: verify-shhtack
description: Drive shhtack's hooks the way Claude Code does and prove what they do. Pipes real hook events through a PR's and main's `bin/shhtack-hook`, checks commands against bash itself with fake git/gh/sudo/ssh/cargo, and runs headless Claude Code with the PR's plugin. Use before claiming a guard, prompt or context hook change works, when reviewing a shhtack PR, or when asked to reproduce a hook bug.
---

# Verify shhtack

shhtack's user surface is its hooks: Claude Code pipes an event JSON into `bin/shhtack-hook <hook>` and acts on what it prints. Prove a change there, on the PR's real launcher, compared with the plugin Shri runs now. Unit tests (`bin/shhtack-run cargo test --locked`) don't replace this.

Helpers are in `.claude/skills/verify-shhtack/bin/`. Paths below are relative to that folder. Every helper except `prep` and `doctor` reads `SHHTACK_VERIFY_RUN`, which `prep` prints.

## Launch

```
bin/prep 19                 # a PR number, a branch, a commit, or "live" for the installed plugin
export SHHTACK_VERIFY_RUN=~/.local/state/shhtack/verify/<run-id>   # the line prep printed
```

`prep` makes, under its own `/tmp/shhtack-verify-<run-id>.*` dir:
- a detached worktree of the target, with its release binary built through `bin/shhtack-run` (about 20 s; it waits for room when other agents build);
- `repo-main` (on `main`) and `repo-feature` (on `feat/x`), cloned from a local bare `origin.git`;
- `probe-cand` and `probe-base`: the event probe for each side (below), built through `bin/shhtack-run` (about 20 s);
- `fakes/`: fake `su sudo doas ssh scp gh cargo make docker npm …` that log their argv and cwd and do nothing, and a `git` that is real except `push`, which it logs with the branch.

Ready means `bin/doctor` prints no FAIL. The baseline is the plugin Claude Code runs: the `shhtack` directory marketplace (`~/clonedrepos/shhtack`), or `SHHTACK_VERIFY_BASELINE`, which must be a git checkout. `SHHTACK_VERIFY_BASELINE` counts only when `prep` runs (or `doctor` without a run): `prep` writes the baseline into `run.env`, and the run keeps it. With a run set, every helper refuses to start while `SHHTACK_VERIFY_BASELINE` names a different checkout. To compare against another baseline, prep a new run. The helpers ignore `CARGO_TARGET_DIR`, so each side runs its own binary.

## Doctor

`bin/doctor` is read-only. It checks the tools (cargo 1.89+, claude, jq, prlimit), that the baseline binary is current, and, with a run set, that the candidate worktree is at the prepped commit with a current binary and the scratch repos are on their branches. Run it first, and again whenever a result looks wrong. A stale binary makes the launcher rebuild mid-measurement, so `hook` refuses to run until it's current.

After changing a helper, run `tests/selftest`. Under a scratch state dir (`SHHTACK_VERIFY_STATE_ROOT`; its capped builds keep the shared admission state) it preps a `live` run and a run of a stub plugin whose candidate (a local commit) and baseline differ, checks the behaviours this file and the helpers' usage lines describe (a stub hook logs what it was given and how it ran, and a fake `claude` stands in for `live`'s), then cleans up. Add a check when you add or change one.

## Drive

Put each case's exact text in its own file: the Bash command for a guard, the prompt for `prompt_nudges`. Write case files with the file tool, not `echo` or `printf`: the live guards read your own Bash command's text, so a command that mentions a merge or a push is denied before it writes the file.

- **Hook level, candidate against baseline:** `bin/hook <hook> [--cwd main|feature|DIR] [--said TEXT] [--fresh | --session NAME] [--now SECONDS] [--side cand|base|both] <case>...`. One line per case and side: decision (ALLOW, DENY, ASK, CONTEXT, SILENT, JSON for JSON of another shape, NONJSON, or TIMEOUT when the hook gave no answer within 60 s), seconds, peak memory, exit code and reason. `<< differs` marks a candidate whose decision differs from the baseline's. Each side runs under `prlimit --as=2G` and `timeout 60`.
  - `<< NOEVENT (why)` after a side's line means that side's hook couldn't parse the event (it isn't UTF-8, or isn't JSON serde_json parses), so whatever it printed, it never read the case. JSON that isn't an object, such as `[]`, parses, so it isn't NOEVENT. `prep` builds a probe that reads the event as the side's `src/main.rs` does (`read_to_string`, then `from_str::<Value>`), from a scratch copy of the side's crate. When `src/main.rs` no longer reads events that way, or the probe didn't build, the line ends `<< event read: unknown`.
  - Each option is given at most once, and one that can't apply to the hook or with another option is refused, not ignored. `hook` reads every case file and `--corpus` line before it writes anything, so a call that can't read one leaves no call dir and no session side behind.
  - `--said` writes a transcript whose last user message is TEXT, for `no_merge`'s merge rules and `prompt_nudges`' check for agent work. The other hooks never read a transcript, so they refuse it.
  - Every option that takes a value (in `hook`, `live` and `oracle`) refuses a missing or empty one, or one that starts with `-`, so a `--said` message can't start with `-`. `--side` takes `cand`, `base` or `both`.
  - Each call is a new chat: a new `session_id` and empty plugin data dirs, one per side, which `prompt_nudges` keeps its state in. The call's cases are that chat's prompts, in order. `--fresh` makes every case a new chat. `--session NAME` continues chat `NAME` from earlier calls in the run, so every command in a multi-call chat names it. A session keeps the `--side` of its first call: another `--side` would give one side prompts the other never saw, so `hook` refuses it. The data dirs stay in the evidence.
  - `--now SECONDS` sets `prompt_nudges`' clock for the call's cases: Unix seconds without a leading zero, at most 12 digits, with an optional fraction. For a gap, run `--session s --now 1000 hi.case`, then `--session s --now 16000 hi.case`.
  - `--event` sends the case files byte for byte as whole events. Other case files must be UTF-8 text, sent as they are but for one final newline, so a CR stays a CR. The event's own `session_id`, `transcript_path`, `cwd` and `now` count, so `hook` refuses `--said`, `--cwd` and `--now` with it; the hook runs in the default `feature` repo, and the chat options still pick the data dirs.
  - `--corpus FILE` runs a `{"want","cmd"}` JSONL table, e.g. `tests/cases/heavy_commands.jsonl` in the candidate worktree, in place of case files. It prints each case and side whose outcome differs from `want`, then a count per side. Only ALLOW with exit code 0 counts as allow and only DENY with exit code 0 as deny: ASK, NONJSON, any other decision and a crash (`crash(rc=N)`) are their own outcomes, so they count as mismatches. It takes only the guards (`no_merge`, `heavy_commands`, `no_attribution`). Every line must be a JSON object with `want` (`allow` or `deny`) and a string `cmd`, sent exactly; `hook` refuses a blank or bad line by its number before it runs anything. It runs the candidate unless `--side` says otherwise, honours the chat options, and refuses `--event`.
- **What bash does:** `bin/oracle [--run [--cwd …]] <case>...`. Without `--run`, it only runs `bash -n`, so it refuses `--cwd`. With `--run`, it runs the case with bash in a scratch repo, with the fakes first on PATH and a scratch HOME, and prints the fake calls it made. A push that reaches `FAKE git … branch=main push` is a push bash really makes. Before each case it checks that `--cwd` still leads into the scratch dir, since an earlier case can move it.
- **Real surface:** `bin/live [--full] [--cwd …] <case>`. It runs `claude -p` (haiku) in a scratch repo with the candidate as the only plugin (`--plugin-dir`, `--setting-sources project`) and the fakes on PATH. It asks the model to run the case once, then prints the command the model ran, BLOCKED, RAN or ERROR, the tool result, and the fake calls. By default the plugin keeps only its PreToolUse guards in `hooks.json`. Without that, `session_start` loads shhri-mode and the model refuses a push to main itself, so the guard never sees it. `--full` loads every hook.

The feature map in `features/` gives the cases and proofs for each feature. Start with `features/README.md`.

## Evidence

Everything goes to `$SHHTACK_VERIFY_RUN/evidence/` under `~/.local/state`, which survives cleanup and a reboot (a reboot has wiped `/tmp` twice):
- `results.txt`: every result line;
- `hook/call-<n>/`: one dir per `hook` call, which the call claims for itself, so calls can run at once. It holds `<i>-<case>/` per case (the event, each side's stdout, stderr, time and memory, `<side>.read` with what its event probe read, and with `--fresh` the case's data dirs), the call's chat data dirs (`cand/`, `base/`, such as `sessions.json` and `corrections.jsonl`), the `--said` transcript, and a `--corpus` call's cases;
- `hook/sessions/<NAME>/`: the data dirs of a `--session` chat;
- `live/<time>-<case>/`: `stream.jsonl`, `debug.log`, `hooks.json` and `summary.txt`;
- `fakes.log`: every fake call with its cwd;
- `build.log`, `probe-<tag>.log` (each event probe's build) and `run.env`.

A proof names the run dir and quotes the lines. Proof standards:
- Show the event, the decision and its reason.
- For a guard, show what bash does with the command (`oracle --run`) and what happens in Claude Code (`live`). A guard that allows a push only matters if bash pushes.
- Compare with the baseline. A change is a regression only if it's worse than main.
- Never weaken a case to make it pass. If a case can't be driven, report the command you tried and why.

## Cleanup

`bin/cleanup` removes the worktree and the scratch dir that `prep` made, then lists the evidence it kept. It never kills processes. A `live` run that times out is killed by its own `timeout`.

## Safety

- Every helper runs `set -eu`, and every `cd` must succeed before the next step. A failed `cd` once ran a reviewer's tail commands in the live checkout and a real `sudo id`.
- `oracle --run` and `live` really run commands. The fakes cover pushes, merges, builds, su, sudo and ssh, but `rm`, `mv`, `cp` and interpreters are real, and the network is reachable: unprivileged namespaces are refused on this machine, so there's no sandbox. Run only case files you have read, and both helpers refuse a cwd outside the run's scratch dir, judged by its physical path, so a symlink can't lead out.
- Never point anything at `~/.claude/plugins/data/shhtack-shhtack` (Shri's real `prompt_nudges` state). `hook` sets its own data dirs.
- Never check out a branch in `~/clonedrepos/shhtack`. It's the live plugin. `prep` uses a detached worktree.
- `prep` and `cleanup` write to the baseline checkout's `.git`, which is the live plugin's by default. For a PR or branch, `prep` runs `git fetch` there and `git worktree add`. `cleanup` runs `git worktree remove` and `git worktree prune`. Neither checks out a branch or touches the working tree.
