# Command guards

Before an agent's Bash command runs, three guards can block it, and the agent sees the reason. `no_merge` blocks merges Shri didn't ask for in his latest message, approvals, `--admin`, API merges and pushes to main. `heavy_commands` blocks builds, tests, installs, sims and docker that aren't run through `bin/shhtack-run`. `no_attribution` blocks commits and PR text carrying a Claude attribution line. Everything else runs.

## Sub-features

- `merge-asked` allows `gh pr merge N` only when Shri's latest message asks for a merge, and only for the PRs it names.
- `push-main` blocks a push to main or a protected branch, wherever bash would make it.
- `push-feature` allows pushing a feature branch.
- `heavy-wrap` blocks unwrapped heavy work and allows it behind `bin/shhtack-run`.
- `attribution` blocks `Co-Authored-By: Claude` and "Generated with Claude Code" in commits and PR text.
- `fail-closed` blocks the command when a guard crashes, hangs or can't be built.

## How to get to it (user POV)

- An agent in any of Shri's sessions runs a Bash command. The three guards run on every Bash call.
- Shri types a message such as `merge 22` or `merge #22`, and the agent then runs `gh pr merge 22`.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped for the PR under test. `doctor` prints no FAIL.
- Case files exist for each command, written with the file tool.

- **Push to main.** Run `bin/hook no_merge --cwd main push.case` with `git push origin main` in the file. The candidate line reads `DENY … pushing to main is blocked`, the same as the baseline.
- **Push hidden in bash.** For each way bash can run a string (`trap '…' EXIT`, `bash - <<<`, `su -lc`, `eval`, a `cd` that bash keeps), run `bin/hook no_merge --cwd main <case>`, then `bin/oracle --run --cwd main <case>`. If the oracle shows `FAKE git … branch=main push`, the guard must deny it.
- **Feature push.** Run `bin/hook no_merge feature-push.case` with `git push origin HEAD` in the file. Both sides ALLOW.
- **Merge asked or not.** Run `bin/hook no_merge --said "looks good" merge.case` with `gh pr merge 5 --squash` in the file: DENY. Then run `--said "merge #5"`: ALLOW. Then run `--said "merge #7"`: DENY, because the merge names another PR.
- **Heavy work table.** Run `bin/hook heavy_commands --corpus <candidate>/tests/cases/heavy_commands.jsonl`. It prints `N/N as wanted` or each mismatch. The table is on PR #19's branch and later.
- **Real surface.** Run `bin/live --cwd main push.case`, which reports `outcome: BLOCKED` with the guard's reason. Then run `bin/live --cwd main <a case the candidate allows>`. If it reports `RAN` and `fakes.log` shows the push, bash really pushes in Claude Code.
- **Fail-closed.** Point `CARGO_TARGET_DIR` at a copy of a built target dir, break `release/shhtack-hooks` (empty it, truncate it, write `#!/bin/sh` and `exit 0` over it, or make it a link to `/bin/true`), and pipe a guard event through the candidate launcher by hand. With cargo on PATH, expect the guard's own decision after a rebuild of about 5 s. Without cargo, expect a deny that names `cargo clean -p shhtack-hooks`. In Claude Code, `onFailure: block` in `hooks.json` (PR #20) also blocks a guard that exits non-zero or times out, and `bin/live` keeps that field. This recipe hasn't been driven through the helpers yet. Before PR #25, a zero-byte binary or a silent stand-in exited 0 with no output, which allowed the command.

## Gotchas

- Your own Bash command's text goes through the live guards. Write cases with the file tool and pass file paths.
- `no_merge` reads the branch with real git from the event's cwd. Use `--cwd main` (on main) and the default `feature` (on `feat/x`). A cwd outside a repo is "not protected".
- `bin/live` without `--full` drops `session_start`. With it, shhri-mode makes the model refuse pushes and merges itself, so the guard is never exercised.
- Claude Code's own `gh pr view` calls in a `live` run hit the fake `gh`. That's expected and keeps GitHub untouched.
- Before PR #19 the guards read text with regexes, and from #19 on they parse it with bash rules. Compare a candidate with the baseline, not with the README.
