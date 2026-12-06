# Skill button

When the main agent's reply ends with a `Skill: /pstack:<name> — <why>` line, a row appears above the prompt with **Run** and **Dismiss** buttons. Run runs that pstack command as if Shri had typed it. The row goes on Run, on Dismiss, on Shri's next prompt, or when a new reply replaces it.

## Sub-features

- `show` shows a row only for the reply's last line, unindented and outside a code fence.
- `own` shows a row only for pstack's own command, and nothing when another command of that name shadows it.
- `run` runs the command on Run.
- `clear` removes the row on Run, Dismiss, the next prompt or a new reply.

## How to get to it (user POV)

- A main-agent reply ends with a `Skill:` line, in a session where shhtack is installed and mods are on.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. The candidate worktree has `hooks/skill-button.tsx` (PR #17 and later).

- **Mod tests.** In the candidate worktree, run `bin/shhtack-run claude plugin test .`. The tests in `tests/skill-button.test.tsx` pass.
- **Load check.** Run `claude plugin validate <candidate>`. It lists `ui.render{component=AbovePrompt}` among the module's hooks.
- **On screen.** Showing the row in Shri's terminal needs his session. Ask him to look, and say that this step is unverified until he does.

## Gotchas

- `claude -p` draws no UI, so `bin/live` can't show the row.
- `claude plugin validate` also reports plugin-directory listing rules, such as a missing README. Those don't affect loading.
