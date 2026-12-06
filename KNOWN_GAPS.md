# Known gaps

Non-blocking findings that were recorded instead of fixed. Each entry says where it was found.

## prompt_nudges

- **After an upgrade from main, a loop that was already running counts as presence once.** Main keeps no `commands/` file, so the loop's first firing after the upgrade looks like a new command line and resets the away clock (`last`). If Shri then comes back after 3h or more, his next prompt gets no catch-up nudge. From then on the line is recorded and its firings leave the clock alone. Found in PR #21's final review (N5, https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7465873864). Not fixed because a fix needs a migration mechanism.
- **A typed prompt of 200 to 300 KB is slower than main.** Paired at 1 chat, n=160: 200 KB is +0.18 ms (95% CI +0.12..+0.23) and 250 KB is +0.28 ms (CI +0.23..+0.37). At 200 chats, 200 KB is +0.20 ms (CI +0.08..+0.30). Typed prompts of 100 KB, and of 400 KB to 1 MB, are below main. Found in PR #21's final review (N1, https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7465873864). Shri's large-input exemption covers it (https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7466040510).
- **A command with an argument of 500 KB or more is slower than main.** Main never hashes a command line, but the branch hashes it once, and a `/loop` also copies its argument into its fired line. Paired against main, `/pstack:review <text>` is +0.08 ms at 500 KB, +0.63 ms at 1 MB and +9.93 ms at 8 MB (n=40). `/loop <8 MB text> every 5m` is +134 ms (min of runs). Found in PR #21's final review (N2, same link). Shri's large-input exemption covers it (same decision).

## no_merge (from #23)

- **A message that only starts like a harness tag or notice now counts as Shri's.** Main skipped any user entry starting `<agent-message`, `<task-notification`, `<system-reminder`, `<command-` or `<local-command`, or "this session is being continued". The shared list (prompt_nudges' `INJECTED_TAGS` and `INJECTED_TEXTS`) needs the whole tag name, ended by a space, `/` or `>`, or the whole listed text. So `<command-foo> merge #42` or "This session is being continued, merge #42" now counts as an ask. Every such tag and text in Claude Code 2.1.337's binary is in the list, so only typed text differs, and typed text is Shri's.
- **A number after a comma names a PR even when it isn't one.** "merge 22, 3 tests failed" names #22 and #3. Shri decided a comma list names every PR in it.
- **"merge pr 42 and 43" names only #42.** Only bare numbers and `#` numbers right after "merge" form a list. This denies #43 (fails closed), as main does.
- **"merge-22" and "merge 22nd" name no PR,** so any PR may be merged, as on main. Skipping injected text now also reaches such an ask when a `!` output or notice follows it.

## Status line (from #34)

- **A folder drawn as exactly `│` or ` │ ` is lost.** The mod reads it as a separator, so the folder card shows nothing. Main does the same. Claude Code passes an absolute or `~` path, so it can't happen with shhtack's script.
- **An undefined `columns` adds a stray `…` to each row.** The cut compares against `NaN`. Claude Code always passes `columns` to the status line, so it can't happen there.
- **`concurrent_chats_keep_every_session` flakes under load.** The cargo test sometimes fails when the machine is busy, for example during a mutation run, and passes on a rerun. It is not caused by the status line code.
- **Mutants no test catches.** T8: dropping SGR 27 leaves inverse on. T6: SGR 107 is no longer bright white background. T22: the 48-cell cap on padding is removed. S10: the colour of the context percent is picked from the unrounded percent, which is nearly equivalent. T16: a carriage return passes the line through. Each is a missing test in status line code, not a known wrong output.
- **A NUL inside a JSON field shifts the later statusline.sh fields.** The fields are read NUL-separated, so an escaped `\u0000` in a value splits it.
- **A non-numeric `used_percentage` loses the context bar.**
- **`columns` at or below twice the padding gives a lone `…` one cell too wide.**
