# Known gaps

Non-blocking findings that were recorded instead of fixed. Each entry says where it was found.

## prompt_nudges

- **After an upgrade from main, a loop that was already running counts as presence once.** Main keeps no `commands/` file, so the loop's first firing after the upgrade looks like a new command line and resets the away clock (`last`). If Shri then comes back after 3h or more, his next prompt gets no catch-up nudge. From then on the line is recorded and its firings leave the clock alone. Found in PR #21's final review (N5, https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7465873864). Not fixed because a fix needs a migration mechanism.
- **A typed prompt of 200 to 300 KB is slower than main.** Paired at 1 chat, n=160: 200 KB is +0.18 ms (95% CI +0.12..+0.23) and 250 KB is +0.28 ms (CI +0.23..+0.37). At 200 chats, 200 KB is +0.20 ms (CI +0.08..+0.30). Typed prompts of 100 KB, and of 400 KB to 1 MB, are below main. Found in PR #21's final review (N1, https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7465873864). Shri's large-input exemption covers it (https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7466040510).
- **A command with an argument of 500 KB or more is slower than main.** Main never hashes a command line, but the branch hashes it once, and a `/loop` also copies its argument into its fired line. Paired against main, `/pstack:review <text>` is +0.08 ms at 500 KB, +0.63 ms at 1 MB and +9.93 ms at 8 MB (n=40). `/loop <8 MB text> every 5m` is +134 ms (min of runs). Found in PR #21's final review (N2, same link). Shri's large-input exemption covers it (same decision).

## Status line (from #34)

- **A folder drawn as exactly `│` or ` │ ` is lost.** The mod reads it as a separator, so the folder card shows nothing. Main does the same. Claude Code passes an absolute or `~` path, so it can't happen with shhtack's script.
- **An undefined `columns` adds a stray `…` to each row.** The cut compares against `NaN`. Claude Code always passes `columns` to the status line, so it can't happen there.
- **`concurrent_chats_keep_every_session` flakes under load.** The cargo test sometimes fails when the machine is busy, for example during a mutation run, and passes on a rerun. It is not caused by the status line code.
- **Mutants no test catches.** T8: dropping SGR 27 leaves inverse on. T6: SGR 107 is no longer bright white background. T22: the 48-cell cap on padding is removed. S10: the colour of the context percent is picked from the unrounded percent, which is nearly equivalent. T16: a carriage return passes the line through. Each is a missing test in status line code, not a known wrong output.
- **A NUL inside a JSON field shifts the later statusline.sh fields.** The fields are read NUL-separated, so an escaped `\u0000` in a value splits it.
- **A non-numeric `used_percentage` loses the context bar.**
- **`columns` at or below twice the padding gives a lone `…` one cell too wide.**

## verify-shhtack (from #28)

- **An unknown `hook` option is read as a case file.** `--sied cand` is refused as "no such case file: --sied", not by name. Every refusal still fires. Left out of #28 as not needed for its Done when.
- **A raw CR inside a `--corpus` line reads as a line break.** The line is then refused as bad JSON, so nothing runs wrongly. A CR inside a `cmd` (escaped as `\r`) reaches the event exactly. Left out of #28 as not needed for its Done when.
- **A side that ignores SIGTERM holds `hook` past its 60 s timeout.** `timeout` sends TERM only, so such a hook runs until it exits. The Rust hook exits on TERM.
- **`--session call-43` shares a `session_id` with call 43's own chat.** The data dirs stay separate. Found in #28's round 2.
- **`want: ask` in a corpus is refused rather than defined.** The only corpus found, on the guards-bash-parser branch, uses just allow and deny.
- **The baseline commit can move during a run unnoticed.** `prep` writes `BASE_SHA` to `run.env`, but nothing reads it back, so after a commit in the baseline checkout the base side runs the new code and `doctor` still prints `ok baseline`. Already on main. Found in #28's final review (N8, https://github.com/HalfPast9/shhtack/pull/28#issuecomment-7467894130).
- **Two `oracle --run` calls at once list each other's fake calls.** Each call prints the shared `fakes.log` from the line count it saw when it started (`bin/oracle:48`). Already on main. Found in #28's final review (N9, same link).
- **Two `live` calls in the same second share one evidence dir** (`evidence/live/<HHMMSS>-<case>`), so one fails on a file that exists or both print the same result. Already on main. Found in #28's final review (N10, same link).
- **`prep` with a ref that doesn't exist leaves its run dir and scratch dir behind.** It makes `$RUN/evidence` and the `shhtack-verify-*` scratch dir before it resolves the ref (`bin/prep`), then dies with `unknown ref` before writing `run.env`, so `cleanup` refuses the run dir and can't find the scratch dir. Remove both by hand. Already on main. Found in #28's second final review (P1, https://github.com/HalfPast9/shhtack/pull/28#issuecomment-7470142444).
- **`bin/shhtack-run` uses a relative XDG_STATE_HOME as it is** (`bin/shhtack-run:20`), so its admission state lands under the caller's cwd. The XDG Base Directory spec 0.8 (https://specifications.freedesktop.org/basedir/latest/) says to ignore a relative value; verify's `bin/_lib.sh` now does. Already on main; safety code, so left out of #39.
- **No selftest run has two different event probes, so mutant Q6 (the candidate's probe for both sides) survives.** The NOEVENT checks use the `live` run, whose candidate and baseline are one checkout, so `probe-base` is a copy of `probe-cand` (`bin/prep:63`). The stub runs build no probe: the stub has no `Cargo.toml` and its `src/main.rs` doesn't read events. Found in the NOEVENT PR (#39); reason corrected after its final review (N4, https://github.com/HalfPast9/shhtack/pull/28#issuecomment-7467894130).
- **The selftest has no side whose probe fails to build.** Lines still read `<< event read: unknown`, but prep's "its build failed" message is untested; mutant Q9 survives.
- **The event probe runs without the hook's 2 GB memory limit.** `hook` runs each side under `prlimit --as=2147483648` but its probe without it, so an event too big for the hook still reads `read`. On a 128 MB `[0,…]` event the hook aborts (rc=134) and the line reads `ALLOW … rc=134` with no NOEVENT mark. Needs an event of 8 MB or more. Found in #39's final review (N6, https://github.com/HalfPast9/shhtack/pull/28#issuecomment-7467894130).
- **A `null` event parses, the same rule as `[]`, so it has no NOEVENT mark.** serde_json parses `null`, yet `main` in `src/main.rs` reads an event it can't parse as that same `Null` (`unwrap_or(serde_json::Value::Null)`), so both print the same crash-DENY. Hand-made input. Found in #39's final review (N7, same link as N6); kept as the same rule as `[]` by Shri's decision (https://github.com/HalfPast9/shhtack/pull/28#issuecomment-7469584198).
