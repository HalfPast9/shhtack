# shhtack

My Claude Code agent stack, built on [pstack](https://github.com/cursor/plugins/tree/main/pstack) by Lauren Tan. It runs its own orchestration in place of pstack's `poteto-mode` and calls pstack's playbooks and leaf skills by path:

- **When the agent acts, and how agents split the work.** Talk first, then go, then keep going; task division, fix owners and reviews (`skills/shhri-mode`, `skills/review`).
- **What "done" is checked against.** The field's standard, researched and cited before the work starts (`skills/standard-first`).
- **Which rules are enforced by hooks** instead of prose (`hooks/`).

## Install

shhtack is Linux-only for now: the hooks, `bin/shhtack-run` (a systemd slice) and the status line are built and tested on Linux only.

Needs pstack first:

```
/plugin marketplace add cursor/plugins
/plugin install pstack@cursor-plugins
/plugin marketplace add HalfPast9/shhtack
/plugin install shhtack@shhtack
```

The hooks are one Rust binary. Install [Rust](https://rustup.rs) 1.89 or newer (cargo) first: the first hook after an install or update builds it under the resource cap (about 10 seconds on a recent laptop), and later ones run it directly. If it can't be built, the guards block Bash commands and say why, rather than letting them through unchecked.

The three guard hooks also set `"onFailure": "block"` in `hooks/hooks.json`, so Claude Code (v2.1.295 or later) blocks the command itself when a guard can't start, exits with a code other than 0 or 2, prints JSON that fails validation, or times out.

## What runs

Each hook is a module in `src/hooks/`, run as `bin/shhtack-hook <hook>`.

| Hook | Event | Does |
|---|---|---|
| `session_start` | SessionStart (startup, resume, clear, compact) | Puts `shhri-mode` in context, so it survives compaction without being typed |
| `subagent_start` | SubagentStart | Puts `shhri-mode` in every subagent's context with a short header: read shhtack's agent rules (`skills/shhri-mode/agent-rules.md`) in place of pstack's `poteto-mode` and `worker.md`, the brief is the go for its task only, and stop-list items go back to the parent as open items. Without it, a subagent never sees Shri's stop list |
| `prompt_nudges` | UserPromptSubmit | Reminds Shri of pstack skills only he can type, at the moments they fit: `teach`, `how`, `why`, `reframe`, `ketchup` and `recall` from what his prompt says; `ketchup` when he's back after 3h and the agent worked meanwhile; `correct` when the same correction comes up twice in a repo; `reflect` when a chat reaches 40 prompts with 3 corrections. Asks the agent to run `shhtack:review` when Shri wants something attacked |
| `no_attribution` | PreToolUse (Bash) | Denies `git commit` and `gh pr create/edit/comment` whose text carries a Claude attribution line |
| `no_merge` | PreToolUse (Bash) | Agents never merge on their own: `gh pr merge` (and auto-merge) goes through only when the user's latest message in the chat asks for it, and only for the PR numbers it names. Approving a PR, merging or dismissing through `gh api`, `--admin`, and pushing to main are always denied. Pushing feature branches and opening PRs stay allowed. Started from SEAN's AGENTS.md |
| `after_search` | PostToolUse (WebSearch) | Reminds the agent that a search result isn't a source: open the page before citing a link or a figure from it, and give no figure if no opened page has it. Ported from arc's agent setup, where the rule alone passed 2 of 5 eval runs and the rule plus this reminder 6 of 6 |
| `heavy_commands` | PreToolUse (Bash) | Builds, tests, installs, sims and docker must run through `bin/shhtack-run`, which caps all agent work in one systemd slice (85% of RAM and CPU; a docker shim puts every container it starts in the slice too, even from inside a script) and waits for room before starting. Generalized from the hackathon's resources-first rule |

A nudge asks the agent to end its reply with one line, `Skill: /pstack:<name> — <why>`, the same line shhri-mode tells it to write when its own judgment says a user-only skill fits. The agent never runs the skill itself, except the skills shhri-mode has agents run unasked (pstack's architect, blast-radius, show-me-your-work and no-comments, and `shhtack:review` in place of interrogate): a nudge for one of those asks for the run, not the line. Each prompt gets at most one nudge, and each skill is nudged at most once per chat, and never after Shri runs it as `/pstack:<name>`; `correct` is nudged once per correction class per repo (a git worktree counts as its repo) in 14 days. A slash command, `>`-quoted lines and a collapsed paste never trigger a nudge. Claude Code collapses and marks a paste of more than 800 characters or three lines ([terminal docs](https://code.claude.com/docs/en/terminal-config.md#paste-large-content)); a shorter paste, or any paste in a session that doesn't mark them (such as the first after an install), arrives unmarked and counts as typed text.

The phrase lists in `src/hooks/prompt_nudges.rs` were tuned by replaying Shri's typed prompts through the hook: about one nudge per 33 prompts. Retune them the same way, from the correction log in the plugin data directory (`corrections.jsonl`) and the transcripts in `~/.claude/projects`, and keep the prompts out of the repo.

## Agents

`shhtack:shhri-agent` (`agents/shhri-agent.md`) is the delegate shhri-mode spawns. It reads shhri-mode (the SubagentStart hook puts it in context), then shhtack's agent rules (`skills/shhri-mode/agent-rules.md`), and not pstack's `poteto-mode` or `worker.md`. It opens pstack's playbooks and principles by path, stops on Shri's stop list and never merges. shhri-mode resumes an agent when its context helps the next task, and keeps one fix owner per PR across review rounds.

`skills/review` (`shhtack:review`) is the review agents run before asking Shri to merge a hook or safety change: three new reviewers per round, a regression corpus of every earlier round's repros, and tagged findings. Blockers are fixed in the PR, and so are small non-blockers inside code it touches; the rest go in `KNOWN_GAPS.md` (its Finish line).

## Skill button

When a user-only pstack skill fits, the agent ends its reply with one line:

```
Skill: /pstack:<name> — <why>
```

`hooks/skill-button.tsx` turns that line into a row above the prompt, `💡 /pstack:<name> — <why>`, with a **Run** button and a **Dismiss** button. Run runs the command as if you had typed it. The row goes away when you press either button or send your next prompt, and each new reply replaces it. Only the main conversation's replies count, not subagents'. The line must be the reply's last line, unindented and outside any code fence, so a Skill line quoted from a file or tool output shows nothing. The command must be pstack's own and the only command of that name: a line naming a skill pstack doesn't ship, or one a project or user command of the same name shadows, shows nothing.

This part is TypeScript, not Rust or bash: Claude Code loads a mod only as a TypeScript or JavaScript hooks module (the plugin-authoring skill that ships with Claude Code says a hooks module is a `.ts`, `.tsx` or `.js` file). A plugin has one hooks module, so `hooks/mods.tsx` registers this mod and the status line's (below), and `hooks/mods.json` lists that file under `modules`. `plugin.json` names `hooks/mods.json` under `hooks`, so Claude Code loads it beside `hooks/hooks.json`. The command guards stay in their own file and don't depend on mod support. Its `$.state` contract is `types/index.d.ts`, and `tsconfig.json` is the one Claude Code writes for a mod, so `tsc -p .` type-checks it once a session has loaded the plugin from this folder.

## Status line

`statusline/statusline.sh` is a two-line Claude Code status line:

```
 CLAUDE  Opus 5.5 high  ~/code/app │ ▰▰▰▰▰▰▰▰▰▰▱▱▱▱▱▱▱▱▱▱ 25% 101k │ 5h 37% ↻2h13m 7d 61% ↻3d04h
■ mcp 18k  ■ tools 5.2k  ■ sys 2.7k  ■ skills 5.8k  ■ mem 1.1k  ■ other 1.7k  ■ msgs 67k  ■ buf 33k  ■ free 272k
```

- **First line.** A badge, the model, the session's effort level (when the model takes one) and the folder. Then a 20-cell context bar split into `/context`'s categories and in its colours, with the percentage used and the token count. Then the 5-hour and 7-day limits, each with the time until it resets (`2h13m`, or `3d04h` once a reset is a day or more away). Claude Code sends the limits only on Pro, Max and Ultra plans, after the first reply. Percentages turn yellow at 50% and red at 80%.
- **Second line.** The legend: each category's colour and tokens.

The status line input has no per-category breakdown, so `statusline/context-breakdown.sh` runs a headless `claude -p /context` for the folder in the background, with shhtack turned off for that run, and caches the result for 6 hours under `~/.cache/claude-statusline/`. Until the first run finishes, the split is approximate: the first request's setup tokens show as MCP tools and the rest as messages.

Needs `jq`, `flock` and `md5sum`, and `claude` on `PATH` for the breakdown.

A plugin can't set the status line: `statusLine` lives in user or project settings ([statusline docs](https://code.claude.com/docs/en/statusline)), and `plugin.json` has no field for it ([plugin manifest reference](https://code.claude.com/docs/en/plugins-reference)). Run `/shhtack:statusline` to set it. It checks the tools, shows the current `statusLine` and the entry it will write to `~/.claude/settings.json`, and asks before writing. Rerun it after updating shhtack: a plugin installed from a git marketplace runs from a directory named for its version, so the path changes ([plugin loading reference](https://code.claude.com/docs/en/plugins/loading.md#find-plugins-on-disk)).

To change the badge, set `SHHTACK_STATUSLINE_LABEL` and `SHHTACK_STATUSLINE_COLOR` (an SGR background code, such as `48;5;25`) in the environment Claude Code starts in.

### Agent view and hover cards

`hooks/statusline.tsx` draws the status line in place of Claude Code's plain copy of the script's output. It does two things the script can't.

- **It follows the view.** When you open a subagent's or a teammate's transcript from the tasks list, the line describes that agent. Switch back to main and the script's line returns. The script's input has no field for the view ([statusline docs](https://code.claude.com/docs/en/statusline)), but the mod's band hook gets it as `e.props.view.agentId` and redraws the line. While an agent is in view, the line refreshes every 5 seconds.
- **Hover cards.** Hover any part of the line (the badge, model, folder, context bar, a legend entry, a limit) and a card above the prompt says what it means. Cards need a terminal that reports the mouse, such as Claude Code's fullscreen renderer.

The agent line keeps the main line's layout:

```
 general-purpose  Haiku 5.5 high  slow counter │ ▰▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱▱ 2% 24k $0.004 │ 5h 52% ↻4h02m 7d 41% ↻4d09h
■ in 668  ■ cached 45k  ■ written 24k  ■ out 576
```

- **First line.** A blue badge with the agent's name (its type if it has none), its model, its effort level and its task description. The effort is the one its last request carried, else the one set for it; where the two differ (a model or limit lowered it, or another level was in force), both show, set first, as `high→medium`. Then its context bar, with the percentage of its model's window and the token count the tasks list shows. Then its own cost and the account's 5-hour and 7-day limits, copied from the main line.
- **Second line.** The agent's own tokens: uncached input, cache reads, cache writes and output.

Claude Code gives a plugin these numbers for each agent, in `$.agent.list()`. It gives no per-category split of an agent's context, so the bar has one colour. The token count is the latest request's input plus the agent's output, so the percentage is approximate. A teammate in a terminal pane of its own has no model, window, usage or cost: the line leaves those out and doesn't show the main session's.

Without a `statusLine` command, the mod draws nothing. A command whose output holds an escape other than a colour or style one, such as a link, an erase or a window title, is drawn by Claude Code as it came, with no hover cards or agent view.

## Tests

```
bin/shhtack-run cargo test
bin/shhtack-run claude plugin test .
```

To prove a hook change on the real surface, agents use the project skill `.claude/skills/verify-shhtack`: it pipes the same events through a PR's launcher and the installed one, checks what bash itself does with a command using fake git, gh, sudo and ssh, and runs headless Claude Code with the PR's plugin. Its evidence stays in `~/.local/state/shhtack/verify/`.

## License

MIT, see `LICENSE`.

## Credits

`skills/standard-first` is adapted from pstack's `sharpen` skill, `skills/shhri-mode` and its `agent-rules.md` partly from `poteto-mode` and its `worker.md`, and `skills/review` from `interrogate` and `arena` (all MIT). See `NOTICE`.
