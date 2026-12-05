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

## What runs

| Hook | Event | Does |
|---|---|---|
| `session_start.py` | SessionStart (startup, resume, clear, compact) | Puts `shhri-mode` in context, so it survives compaction without being typed |
| `prompt_nudges.py` | UserPromptSubmit | Suggests `/pstack:correct` when the same correction comes up twice in a repo, `/pstack:ketchup` after 3h away, `/pstack:recall` when a new chat picks up old work |
| `no_attribution.py` | PreToolUse (Bash) | Denies `git commit` and `gh pr create/edit/comment` whose text carries a Claude attribution line |
| `no_merge.py` | PreToolUse (Bash) | Agents never merge on their own: `gh pr merge` (and auto-merge) goes through only when the user's latest message in the chat asks for it, and only for the PR numbers it names. Approving a PR, merging or dismissing through `gh api`, `--admin`, and pushing to main are always denied. Pushing feature branches and opening PRs stay allowed. Started from SEAN's AGENTS.md |
| `heavy_commands.py` | PreToolUse (Bash) | Builds, tests, installs, sims and docker must run through `bin/shhtack-run`, which caps all agent work in one systemd slice (85% of RAM and CPU; a docker shim puts every container it starts in the slice too, even from inside a script) and waits for room before starting. Generalized from the hackathon's resources-first rule |

Nudges are suggestions the agent mentions. Nothing runs a skill on its own. The correction log lives in the plugin data directory (`corrections.jsonl`), so the phrase lists can be tuned from real prompts.

## Tests

```
python3 -m unittest discover -s tests
```

## License

MIT, see `LICENSE`.

## Credits

`skills/standard-first` is adapted from pstack's `sharpen` skill (MIT). See `NOTICE`.
