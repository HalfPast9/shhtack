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

The hooks are one Rust binary. Install [Rust](https://rustup.rs) 1.89 or newer (cargo) first: the first hook after an install or update builds it under the resource cap (about 10 seconds on a recent laptop), and later ones run it directly. If it can't be built, the guards block Bash commands and say why, rather than letting them through unchecked.

The three guard hooks also set `"onFailure": "block"` in `hooks/hooks.json`, so Claude Code (v2.1.295 or later) blocks the command itself when a guard can't start, exits with a code other than 0 or 2, prints JSON that fails validation, or times out.

## What runs

Each hook is a module in `src/hooks/`, run as `bin/shhtack-hook <hook>`.

| Hook | Event | Does |
|---|---|---|
| `session_start` | SessionStart (startup, resume, clear, compact) | Puts `shhri-mode` in context, so it survives compaction without being typed |
| `subagent_start` | SubagentStart | Puts `shhri-mode` in every subagent's context with a short header: it wins over pstack's `worker.md`, the brief is the go for its task only, and stop-list items go back to the parent as open items. Without it, subagents follow only `worker.md` ("make any choice you can undo") and never see Shri's stop list |
| `prompt_nudges` | UserPromptSubmit | Reminds Shri of pstack skills only he can type, at the moments they fit: `teach`, `how`, `why`, `reframe`, `ketchup` and `recall` from what his prompt says; `ketchup` when he's back after 3h and the agent worked meanwhile; `correct` when the same correction comes up twice in a repo; `reflect` when a chat reaches 40 prompts with 3 corrections. Asks the agent to run `interrogate` when Shri wants something attacked |
| `no_attribution` | PreToolUse (Bash) | Denies `git commit` and `gh pr create/edit/comment` whose text carries a Claude attribution line |
| `no_merge` | PreToolUse (Bash) | Agents never merge on their own: `gh pr merge` (and auto-merge) goes through only when the user's latest message in the chat asks for it, and only for the PR numbers it names. Approving a PR, merging or dismissing through `gh api`, `--admin`, and pushing to main are always denied. Pushing feature branches and opening PRs stay allowed. Started from SEAN's AGENTS.md |
| `after_search` | PostToolUse (WebSearch) | Reminds the agent that a search result isn't a source: open the page before citing a link or a figure from it, and give no figure if no opened page has it. Ported from arc's agent setup, where the rule alone passed 2 of 5 eval runs and the rule plus this reminder 6 of 6 |
| `heavy_commands` | PreToolUse (Bash) | Builds, tests, installs, sims and docker must run through `bin/shhtack-run`, which caps all agent work in one systemd slice (85% of RAM and CPU; a docker shim puts every container it starts in the slice too, even from inside a script) and waits for room before starting. Generalized from the hackathon's resources-first rule |

A nudge asks the agent to end its reply with one line, `Skill: /pstack:<name> — <why>`, the same line shhri-mode tells it to write when its own judgment says a user-only skill fits. The agent never runs the skill itself, except the pstack skills shhri-mode has agents run unasked (architect, blast-radius, interrogate, show-me-your-work, no-comments): a nudge for one of those asks for the run, not the line. Each prompt gets at most one nudge, and each skill is nudged at most once per chat, and never after Shri runs it as `/pstack:<name>`; `correct` is nudged once per correction class per repo (a git worktree counts as its repo) in 14 days. A slash command, `>`-quoted lines and a collapsed paste never trigger a nudge. Claude Code collapses and marks a paste of more than 800 characters or three lines ([terminal docs](https://code.claude.com/docs/en/terminal-config.md#paste-large-content)); a shorter paste, or any paste in a session that doesn't mark them (such as the first after an install), arrives unmarked and counts as typed text.

The phrase lists in `src/hooks/prompt_nudges.rs` were tuned by replaying Shri's typed prompts through the hook: about one nudge per 33 prompts. Retune them the same way, from the correction log in the plugin data directory (`corrections.jsonl`) and the transcripts in `~/.claude/projects`, and keep the prompts out of the repo.

### Long command output

When an agent's Bash tool runs `bin/shhtack-run` (stdout and stderr both go to Claude Code's own `tasks/<id>.output` file), output of more than 130 lines reaches the agent trimmed: the first 30 lines as they come, every error, failed-test and panic line and the first 20 warnings, each with 2 lines before and 6 after, then the last 100 lines. One line names a log in `~/.local/state/shhtack/logs/` that holds every line; logs older than 2 days are deleted. Shorter output, the exit status, and output into a pipe, a terminal or a file the agent chose (`> build.log`) are unchanged. `SHHTACK_FULL_OUTPUT=1 bin/shhtack-run ...` shows everything. Claude Code's [cost docs](https://code.claude.com/docs/en/costs#offload-processing-to-hooks-and-skills) recommend filtering verbose output before Claude sees it.

## Agents

`shhtack:shhri-agent` (`agents/shhri-agent.md`) is the delegate shhri-mode spawns wherever poteto-mode says `poteto-agent`. It reads shhri-mode (the SubagentStart hook puts it in context), then pstack's poteto-mode and `worker.md`, so it keeps pstack's playbooks and principles but stops on Shri's stop list and never merges.

## Skill button

When a user-only pstack skill fits, the agent ends its reply with one line:

```
Skill: /pstack:<name> — <why>
```

`hooks/skill-button.tsx` turns that line into a row above the prompt, `💡 /pstack:<name> — <why>`, with a **Run** button and a **Dismiss** button. Run runs the command as if you had typed it. The row goes away when you press either button or send your next prompt, and each new reply replaces it. Only the main conversation's replies count, not subagents'. The line must be the reply's last line, unindented and outside any code fence, so a Skill line quoted from a file or tool output shows nothing. The command must be pstack's own and the only command of that name: a line naming a skill pstack doesn't ship, or one a project or user command of the same name shadows, shows nothing.

This part is TypeScript, not Rust or bash: Claude Code loads a mod only as a TypeScript or JavaScript hooks module (the plugin-authoring skill that ships with Claude Code says a hooks module is a `.ts`, `.tsx` or `.js` file). `hooks/mods.json` lists it under `modules`, and `plugin.json` names that file under `hooks`, so Claude Code loads it beside `hooks/hooks.json`. The command guards stay in their own file and don't depend on mod support. Its `$.state` contract is `types/index.d.ts`, and `tsconfig.json` is the one Claude Code writes for a mod, so `tsc -p .` type-checks it once a session has loaded the plugin from this folder.

## Status line

`statusline/statusline.sh` is a two-line Claude Code status line:

```
 CLAUDE  Opus 5.5  ~/code/app │ ▰▰▰▰▰▰▰▰▰▰▱▱▱▱▱▱▱▱▱▱ 25% 101k │ 5h 37% ↻2h13m 7d 61% ↻3d04h
■ mcp 18k  ■ tools 5.2k  ■ sys 2.7k  ■ skills 5.8k  ■ mem 1.1k  ■ other 1.7k  ■ msgs 67k  ■ buf 33k  ■ free 272k
```

- **First line.** A badge, the model and the folder. Then a 20-cell context bar split into `/context`'s categories and in its colours, with the percentage used and the token count. Then the 5-hour and 7-day limits, each with the time until it resets (`2h13m`, or `3d04h` once a reset is a day or more away). Claude Code sends the limits only on Pro, Max and Ultra plans, after the first reply. Percentages turn yellow at 50% and red at 80%.
- **Second line.** The legend: each category's colour and tokens.

The status line input has no per-category breakdown, so `statusline/context-breakdown.sh` runs a headless `claude -p /context` for the folder in the background, with shhtack turned off for that run, and caches the result for 6 hours under `~/.cache/claude-statusline/`. Until the first run finishes, the split is approximate: the first request's setup tokens show as MCP tools and the rest as messages.

Needs `jq`, `flock` and `md5sum`, and `claude` on `PATH` for the breakdown.

A plugin can't set the status line: `statusLine` lives in user or project settings ([statusline docs](https://code.claude.com/docs/en/statusline)), and `plugin.json` has no field for it ([plugin manifest reference](https://code.claude.com/docs/en/plugins-reference)). Run `/shhtack:statusline` to set it. It checks the tools, shows the current `statusLine` and the entry it will write to `~/.claude/settings.json`, and asks before writing. Rerun it after updating shhtack: a plugin installed from a git marketplace runs from a directory named for its version, so the path changes ([plugin loading reference](https://code.claude.com/docs/en/plugins/loading.md#find-plugins-on-disk)).

To change the badge, set `SHHTACK_STATUSLINE_LABEL` and `SHHTACK_STATUSLINE_COLOR` (an SGR background code, such as `48;5;25`) in the environment Claude Code starts in.

## Tests

```
bin/shhtack-run cargo test
bin/shhtack-run claude plugin test .
```

To prove a hook change on the real surface, agents use the project skill `.claude/skills/verify-shhtack`: it pipes the same events through a PR's launcher and the installed one, checks what bash itself does with a command using fake git, gh, sudo and ssh, and runs headless Claude Code with the PR's plugin. Its evidence stays in `~/.local/state/shhtack/verify/`.

## License

MIT, see `LICENSE`.

## Credits

`skills/standard-first` is adapted from pstack's `sharpen` skill (MIT). See `NOTICE`.
