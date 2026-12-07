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

## Bash guards (from #19)

Each was found in #19's rounds 3 to 5 or by its owner's self-attack. Disguised forms are gaps by Shri's decision (https://github.com/HalfPast9/shhtack/pull/19#issuecomment-7452794532).

- **Not followed (heavy work or a push let through):** IFS splitting (`IFS=_; c=cargo_build; $c`); arithmetic subscripts; non-literal arrays; `$X "cargo" build` and `sh -c '"$@"' _ cargo build`; function positional parameters (`f() { "$@"; }; f cargo build`); `${c:0:5}` and `$'\x63argo'`; `xargs -I{} sh -c '{}'`; unknown stdin (`curl ... | bash`, script files, and what `printf` prints with a `%` format or an escape other than `\n`, or `echo` with a backslash: `printf '%s\n' 'cargo test' | bash`); a `cd` or variable set in a called function or a later loop iteration; `eval "$n=env"`; a `CDPATH` set on one branch; repository config set by an earlier tool call; `gdb -ex 'shell make'`; `tmux if-shell`; tmux `#()` formats in `display`; `screen -X eval` and `screen -X '!' cmd`; runners `chroot`, `at`, `faketime`, `dbus-run-session`, `rr record`, `entr`; a repository made by `cp -r`, `tar` or a git alias.
- **Denied though bash is safe (fail closed):**
  - A push from a repository the command makes, even when the command names its branch: `git worktree add -b feat/q ../wt && cd ../wt && git push` (no branch inference, by design). Naming the refspec (`git push -u origin feat/q`) is allowed.
  - `git clone x c; cd other-missing; git push`: the clone is matched as a word.
  - A GraphQL query with variables, `gh api graphql -f query='query($n:Int!){...}'`: any `$` in a word reads as an expansion, quoted or not.
  - A command where heredoc count times length passes 2^28 (about 30,000 heredocs in 600 KB): main's heredoc stripper is quadratic, so the guard denies instead of running it. Main allows these.
  - `make -vj4` and `make -v test` are heavy: only a bare `make -v` is read as light.
  - A heredoc inside backquotes, at any depth: `` msg=`cat <<'EOF' ... EOF` `` denies.
  - A command whose text names an API client the walk doesn't read as a program, with a merge-shaped API path (an inline PR body quoting `curl -X PUT .../merge`).
- **Mutants the unit tests don't catch.** Removing the heredoc cost cap (src/shell.rs `too_costly_to_strip`): tests/guards.rs `many_heredocs_answer_in_time` kills it. Letting the text backstop skip one more client mention than the walk read (src/hooks/no_merge.rs `violation`): it changes only text bash doesn't run (`X="curl -X PUT ..."`, a here-string), so it lets nothing through and no test pins that over-block.
- **Mutants that only change speed or over-blocks.** Removing the 64-directory collapse for `git -C` (src/hooks/no_merge.rs `git_at`): every directory is still asked, so it can only take longer, and past the 30 s limit the guard denies. Dropping the heredoc cost cap before `heavy_commands`' text fallback (src/hooks/heavy_commands.rs): main's stripper then runs past the time limit and the guard denies. No test pins either. Found by the fix owner's mutation check after round 5.
