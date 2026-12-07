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

## Launcher (bin/shhtack-hook, from #25)

- **A binary left by a killed hook's build can run after a broken save.** If a hook is killed mid-build, its cargo finishes on its own and writes a binary dated after a source saved during that build. If the saved source doesn't compile, that binary still counts as current until the next source change. Main does the same (measured with real cargo in #25's step-back). Not fixed because a fix needs a new mechanism: dating a binary that no finished build dated.
- **A binary written during a build that then fails counts as current** when it is newer than every source. Main does the same. Same reason.
- **Hooks that fire together each rebuild after a killed build.** With every build killed (a lasting OOM), three guards on two Bash calls run cargo 6 times instead of 2 (measured in #25's step-back). They all deny, so nothing gets through. Not fixed because it needs hooks to share a build's result.
- **A compile error that quotes `signal: N` from the source reads as a kill.** The launcher reads build.log to tell a real failure from a kill, so such a build reruns cargo at each hook. It still denies.
- **A `CARGO_TARGET_DIR` shared with another project costs one failing cargo run per outside release build.** After a stamped build failure, the launcher builds again once the binary's directory is newer than the stamp, and another project's `--release` build bumps `target/release`. So the next hook runs the failing cargo once more and still denies. Main reruns on every call (7 runs vs 4 in the repro). Found in #25's final review (F1, https://github.com/HalfPast9/shhtack/pull/25#issuecomment-7470889275). Low: it fails closed, and CARGO_TARGET_DIR isn't set in Shri's shell.

## verify-shhtack (from #25)

- **`launcher_stale` accepts a launcher with `checked()` but no `built()`.** Its `case` pattern doesn't require `built()`, so such a launcher reads stale (`built: command not found`) and doctor and `hook` fail closed. No launcher on main or at #25 has that shape. Non-blocker, Low, not realistic, introduced, fix-induced (647115c). Found by #25's checker (N1, https://github.com/HalfPast9/shhtack/pull/25#issuecomment-7471197684).
- **An unchecked binary at #25 reads stale while its launcher would run it.** Before any hook has run, doctor says `run any hook once` and `hook` refuses, but the launcher only probes `--version` and runs it, with no cargo. Fails closed, and doctor's message gives the fix. Non-blocker, Low, realistic, introduced, fix-induced (647115c). Found by #25's checker (N2, same link).
- **With `CARGO_TARGET_DIR` set, doctor's hint runs cargo.** `echo '{}' | <root>/bin/shhtack-hook after_search` builds the binary under `CARGO_TARGET_DIR`, not the one doctor checks, so doctor stays FAIL. Non-blocker, Low, not realistic (unset in Shri's shell), pre-existing (the hint is on main). Found by #25's checker (N3, same link).
