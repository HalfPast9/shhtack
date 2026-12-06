# Skill reminders

When Shri's prompt fits a pstack skill only he can type, the agent is told to end its reply with one `Skill: /pstack:<name> — <why>` line, which the skill button turns into a Run button. The same hook logs Shri's corrections and suggests `correct` when one repeats, and `reflect` late in long chats. Text Shri didn't type (pastes, slash commands, hand-backs, task notifications, compaction summaries) never triggers anything.

## Sub-features

- `phrase` nudges `teach`, `how`, `why`, `reframe`, `ketchup` and `recall` from what the prompt says.
- `gap` nudges `ketchup` when Shri is back after 3 h and agents worked meanwhile.
- `once` caps each skill at one nudge per chat and one nudge per prompt.
- `correction` logs corrections to `corrections.jsonl` and nudges `correct` when a class repeats in a repo.
- `machine` stays silent on text Shri didn't type.

## How to get to it (user POV)

- Shri types a prompt in any session with shhtack installed.
- Shri comes back to a chat after a break.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. Cases are prompt texts, one per file.

- **Phrase nudge.** Run `bin/hook prompt_nudges --fresh how.case` with `how does the planner work` in the file. The line reads `CONTEXT … Skill: /pstack:how …`.
- **Once per chat.** Run `bin/hook prompt_nudges how.case how.case` without `--fresh`. The first reads CONTEXT, the second SILENT.
- **Machine text.** Run `bin/hook prompt_nudges --fresh` on a compaction summary or a `<bash-stdout>`-wrapped prompt. SILENT is expected from PR #21 on.
- **Gap.** Run `bin/hook prompt_nudges --session gap --now 1000 hi.case`, then `bin/hook prompt_nudges --session gap --now 16000 hi.case`. The second reads `CONTEXT 'shhtack nudge: Shri is back after 4h away …'`.
- **Correction log.** Run a sequence in one call, or across calls with `--session`. The log is `corrections.jsonl` in the chat's data dirs under `evidence/hook/` (`call-<n>/cand/` or `sessions/<NAME>/cand/`, `base/` for the baseline).

## Gotchas

- The hook decides by time. Pin the clock with `--now`. Without `--said` the transcript is `/dev/null`, which the hook can't read, so it assumes agents worked meanwhile. With `--said` the transcript has no agent turns, so a gap stays SILENT.
- A candidate branched before PR #18 has no `Skill:` nudges, so `<< differs` against a later main is expected.
- Never replay Shri's real prompts from `~/.claude/projects` into a case file. Use synthetic prompts.
- `bin/live --full` runs this hook with Claude Code's data dir for `--plugin-dir` plugins, `~/.claude/plugins/data/shhtack-inline`, which every such run shares. It's not Shri's real state (`shhtack-shhtack`).
