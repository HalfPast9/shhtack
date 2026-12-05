# shhtack

My Claude Code agent stack: a thin layer over [pstack](https://github.com/cursor/plugins/tree/main/pstack) by Lauren Tan. It doesn't fork pstack. It changes three things and calls the rest by name:

- **When the agent acts.** Talk first, then go, then keep going (`skills/shhri-mode`).
- **What "done" is checked against.** The field's standard, researched and cited before the work starts (`skills/standard-first`).
- **Which rules are enforced by hooks** instead of prose (`hooks/`).

## Install

Needs pstack first:

```
/plugin marketplace add cursor/plugins
/plugin install pstack@cursor-plugins
/plugin marketplace add HalfPast9/shhtack
/plugin install shhtack@shhtack
```

The hooks are one Rust binary. Install [Rust](https://rustup.rs) (cargo) first: the first hook after an install or update builds it under the resource cap (about 10 seconds on a recent laptop), and later ones run it directly. If it can't be built, the guards block Bash commands and say why, rather than letting them through unchecked.

## What runs

Each hook is a module in `src/hooks/`, run as `bin/shhtack-hook <hook>`.

| Hook | Event | Does |
|---|---|---|
| `session_start` | SessionStart (startup, resume, clear, compact) | Puts `shhri-mode` in context, so it survives compaction without being typed |
| `subagent_start` | SubagentStart | Puts `shhri-mode` in every subagent's context with a short header: it wins over pstack's `worker.md`, the brief is the go for its task only, and stop-list items go back to the parent as open items. Without it, subagents follow only `worker.md` ("make any choice you can undo") and never see Shri's stop list |
| `prompt_nudges` | UserPromptSubmit | Suggests `/pstack:correct` when the same correction comes up twice in a repo, `/pstack:ketchup` after 3h away, `/pstack:recall` when a new chat picks up old work |
| `no_attribution` | PreToolUse (Bash) | Denies `git commit` and `gh pr create/edit/comment` whose text carries a Claude attribution line |
| `no_merge` | PreToolUse (Bash) | Agents never merge on their own: `gh pr merge` (and auto-merge) goes through only when the user's latest message in the chat asks for it, and only for the PR numbers it names. Approving a PR, merging or dismissing through `gh api`, `--admin`, and pushing to main are always denied. Pushing feature branches and opening PRs stay allowed. Started from SEAN's AGENTS.md |
| `after_search` | PostToolUse (WebSearch) | Reminds the agent that a search result isn't a source: open the page before citing a link or a figure from it, and give no figure if no opened page has it. Ported from arc's agent setup, where the rule alone passed 2 of 5 eval runs and the rule plus this reminder 6 of 6 |
| `heavy_commands` | PreToolUse (Bash) | Builds, tests, installs, sims and docker must run through `bin/shhtack-run`, which caps all agent work in one systemd slice (85% of RAM and CPU; a docker shim puts every container it starts in the slice too, even from inside a script) and waits for room before starting. Generalized from the hackathon's resources-first rule |

Nudges are suggestions the agent mentions. Nothing runs a skill on its own. The correction log lives in the plugin data directory (`corrections.jsonl`), so the phrase lists can be tuned from real prompts.

## Agents

`shhtack:shhri-agent` (`agents/shhri-agent.md`) is the delegate shhri-mode spawns wherever poteto-mode says `poteto-agent`. It reads shhri-mode (the SubagentStart hook puts it in context), then pstack's poteto-mode and `worker.md`, so it keeps pstack's playbooks and principles but stops on Shri's stop list and never merges.

## Tests

```
bin/shhtack-run cargo test
```

## License

MIT, see `LICENSE`.

## Credits

`skills/standard-first` is adapted from pstack's `sharpen` skill (MIT). See `NOTICE`.
