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

## Rules and context hooks (from #33)

- The read-first line in the context hooks is followed unevenly: haiku leads read `SKILL.md` first in 1 of 6 runs, `general-purpose` subagents ignore the line, and Explore reads it after a Glob. The critical block covers the preview instead.
- shhri-mode's Spending tokens section ends past the 2,000-character hook preview.
- Teammates are untested (`claude -p` can't start one), and the hooks can't tell a teammate apart.
- Compaction is tested only at the hook level, with `source: compact`.
- An unreadable `skills/shhri-mode/SKILL.md` gives no hook output at all. Pre-existing.
- `skills/shhri-mode/agent-rules.md`'s stop-list and never-merge lines aren't pinned by a test; the critical block and `agents/shhri-agent.md` are.
- A paragraph in shhri-mode's `SKILL.md` outside the critical markers that contradicts the block passes the tests.
- `agents/shhri-agent.md`'s frontmatter description isn't pinned; its body is.
- Moving the critical block to the end of shhri-mode's `SKILL.md` passes the tests. It doesn't fail open: the hook still puts the block first.
- Deleting the SubagentStart entry from `hooks/hooks.json` passes the tests, and subagents would then get no shhri-mode. Pre-existing.
- The `no_merge` guard can't tell a merge request relayed in a brief from Shri's own message. The merge rule's text is the guard. Pre-existing.
- The context hooks' whole-output pin covers only the inputs it generates: each present/absent set of the 9 event fields with every listed value, and every pair. Mutants that branch on other inputs survive: three or more fields together (Q2, C3, C4), an agent type not on the list (U1), more than 9 keys (U2), a float (U3), a real `effort` value (C19), cwd equal to the plugin root (C6) and the `CLAUDE_PROJECT_DIR` env var (C10). For those inputs the guarantee rests on `src/hooks/session_start.rs` reading only `source` and `agent_type` from the event, plus `CLAUDE_PLUGIN_ROOT`, `HOME`, its own path (`current_exe`), HOME's `.claude/plugins/installed_plugins.json` and the files it injects. Found by the checker at 05047e7. Low, realistic, non-blocker under Shri's cap rule.
- A panic in the pstack lookup survives the tests: changing `get("pstack@cursor-plugins")?` to `.expect(...)` at `src/hooks/session_start.rs:109` passes `cargo test`, and with an `installed_plugins.json` that has no pstack entry the hook then prints nothing (no stop list, no merge rule). Medium test gap, realistic n/a, pre-existing, non-blocker. Found by r2 in #33's final review (N2, https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7471157086).
- The SubagentStart first line tells every agent type to Read two files in full, including ones that can't Read (web-fetch has only WebFetch). The critical block still shows. Low, realistic, introduced (b7e1b71), non-blocker. Found by r3 in #33's final review (N4, https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7471157086).
- When the hook binary can't be built (no cargo), subagent_start prints nothing and session_start prints only "shhri-mode did not load", with no stop list or merge rule. Low, not realistic, pre-existing (`bin/shhtack-hook`), non-blocker. Found by r3 in #33's final review (N5, https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7471157086).
- The critical block says "approve your own PR", while `skills/shhri-mode/agent-rules.md:13` and `agents/shhri-agent.md` say "approve". `no_merge` denies approvals anyway. Low, not realistic, pre-existing, non-blocker. Found by r1 in #33's final review (N6, https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7471157086).
