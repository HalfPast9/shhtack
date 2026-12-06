# Context injection

Every session and every subagent starts with shhri-mode in context, so its rules hold without Shri typing anything and survive compaction. A subagent also gets a header telling it to read shhtack's agent rules in place of pstack's poteto-mode and `worker.md`, and that stop-list items go back to its parent.

## Sub-features

- `session` injects shhri-mode for every SessionStart source: startup, resume, clear, compact.
- `subagent` injects shhri-mode with the subagent header, naming the agent type.
- `paths` gives the absolute paths of pstack's skills and playbooks, shhtack's agent rules, `shhtack-run` and shhtack's playbooks.

## How to get to it (user POV)

- Shri starts, resumes, clears or compacts a session.
- An agent spawns a subagent.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. Case files hold a source name (`startup`, `compact`) or an agent type (`shhtack:shhri-agent`).

- **Session start.** Run `bin/hook session_start startup.case`. Both sides read `CONTEXT 'shhri-mode is loaded (shhtack SessionStart hook, source: startup)…'`.
- **Subagent start.** Run `bin/hook subagent_start agent.case`. The context names the agent type and starts with the subagent header.
- **Real surface.** Run `bin/live --full <any harmless case>` and grep `live/*/debug.log` for `SessionStart:startup` and `provided additionalContext`.

## Gotchas

- The injected text is long. `results.txt` shows the first 140 characters. Read `hook/<n>-<case>/cand.out` for all of it.
- The paths in the text are the candidate's own, the worktree under `/tmp`, so expect them to differ from the baseline's.
