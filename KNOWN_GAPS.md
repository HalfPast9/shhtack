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

## shhtack-run (from #35)

- **Six limit-boundary mutants survive.** Moving a gate by one point (slice under 71%, slice at or under 70%, MemAvailable over 14%, MemAvailable at or over 15%, load under 86% of cores, load at or under 85%) passes the tests. Each admits at most 1 point past a limit. Found by the #35 checker (F3).
- **`a_waiting_job_does_not_hold_the_next_one_while_it_sleeps` flaked once in about 29 runs.** Found by the #35 checker (F4).
- **Every test run leaves a `shhtack-run-<pid>-proc` folder in the temp dir.** The idle-machine fake is never removed. Found in #35's review (F6).
- **Slowing the wait loop survives.** `sleep 1` changed to `sleep 3` passes: the gap test runs on a fake clock, so it does not depend on the loop period.
- **A waiter that gives up after more than 15 s survives.** `a_waiter_still_waits_after_15_s` catches giving up at any time up to 15 s; `escape_after_16s` passes. No test with a time limit can catch every later escape. Found by the #35 checker.
- **A stall after the claim is written still shortens the gap between job starts.** The gap runs from the second the claim is written in. A stall between that write and the job's `exec systemd-run` (releasing the lock, starting systemd-run) starts the job later by the stall, minus the up to 1 s the whole-second gap leaves spare. No order of stamping closes this, because the job can only start after the lock is released. Found by the #35 fix owner.
- **The leading-zero and lockwait tests have no time limit.** A mutant that never admits hangs them until the harness is killed.
- **A future `admit.last` blocks callers, and 18446744073709551615 skips the gap.** Home: #36.
- **Waiting jobs aren't admitted in arrival order.** Whichever waiter takes the lock first after room frees up goes next. The fix was in #37 (https://github.com/HalfPast9/shhtack/pull/37), closed unmerged.
