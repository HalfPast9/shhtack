# shhtack verification map

This directory is the maintained source for verifying what shhtack's hooks, status line and run cap do for the user, Shri, and for agents in his sessions. Read the index, then use the matching feature file as the recipe.

## Baseline preconditions

- `bin/prep <target>` has run and `SHHTACK_VERIFY_RUN` is exported.
- `bin/doctor` prints no FAIL.
- Case files are written with the file tool, one exact command or prompt per file.
- Drive only the worktree and scratch repos this run made, never `~/clonedrepos/shhtack` itself.

## Driving conventions

- Run each hook case through `bin/hook`, which compares the candidate with the baseline.
- For a guard case that is allowed, check bash's behaviour with `bin/oracle --run`.
- Confirm at least one case per changed guard with `bin/live`.
- Each `bin/hook` call starts a new `prompt_nudges` chat. Use `--fresh` for unrelated cases in one call, and `--session NAME` for a chat that spans calls.
- Treat every command as literal. Keep quoting and spacing unchanged.

## Proof and skip reporting

- Quote the result lines from `$SHHTACK_VERIFY_RUN/evidence/results.txt` and name the run dir.
- A guard proof includes the decision, bash's behaviour and the baseline's decision.
- A context-hook proof includes the injected text, or the silence.
- Report a case you could not drive with the command you tried and the unmet precondition.
- Don't report a feature as verified through a different entry point than the one asked about.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behaviour. It then uses exactly four H2 sections in this order: `Sub-features`, `How to get to it (user POV)`, `Driving it with verify-shhtack`, `Gotchas`.

## Features

- [Command guards](./guards.md) covers `no_merge`, `heavy_commands` and `no_attribution` on agents' Bash commands.
- [Skill reminders](./prompt-nudges.md) covers the `Skill:` nudges and the correction log of `prompt_nudges`.
- [Context injection](./context-injection.md) covers shhri-mode loading at session start and in every subagent.
- [Status line](./statusline.md) covers the two-line status line and its limits.
- [Run cap](./run-cap.md) covers `bin/shhtack-run`'s capped slice and admission wait.
- [Skill button](./skill-button.md) covers the Run button above the prompt.
