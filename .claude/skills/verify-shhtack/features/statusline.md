# Status line

Shri's status line shows a badge, the model, the effort level and the folder. Then it shows a context bar split into `/context`'s categories, with the percentage and tokens, and the 5-hour and 7-day limits, each with its reset countdown. A second line holds the legend.

## Sub-features

- `bar` draws 20 cells coloured by category, with the percentage and token count.
- `limits` shows `5h N% ↻HhMMm` and `7d N% ↻DdHHh` whenever Claude Code sends them.
- `badge` shows the label and colour from `SHHTACK_STATUSLINE_LABEL` and `_COLOR`.
- `legend` shows each category's colour and tokens.
- `agent` (`hooks/statusline.tsx`) draws the viewed agent's badge, model, effort (`set→carried` when they differ), context, tokens, cost and token split, with the account limits, while its transcript is open from the tasks list.
- `hover` shows a card above the prompt for the part of the line under the pointer.

## How to get to it (user POV)

- It is always on screen in Shri's sessions, once `/shhtack:statusline` has set `statusLine` in `~/.claude/settings.json`.
- For `agent`, open a running agent from the tasks list under the prompt (Down, then Enter). For `hover`, point at the line in the fullscreen renderer.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. Status line input is a JSON file in the shape of `session()` in `tests/statusline.rs`.

- **Render.** Run `bash <candidate>/statusline/statusline.sh < input.json | sed 's/\x1b\[[0-9;]*m//g'`. The first line ends `│ 5h 42% ↻2h01m 7d 23% ↻3d04h` for limits 2 h 1 min and 3 d 4 h away.
- **No limits.** Remove `rate_limits` from the input. The line ends after the token count.
- **Unit table.** Run `bin/shhtack-run cargo test --locked --test statusline` in the candidate worktree.
- **Mod tests.** Run `bin/shhtack-run claude plugin test .` in the candidate worktree. The tests in `tests/statusline.test.tsx` pass.
- **Agent view on screen.** In a scratch project whose `.claude/settings.json` sets `statusLine` to the candidate's script and `"tui": "fullscreen"`, start `claude --plugin-dir <candidate> --setting-sources project --model haiku` in a private tmux server (`tmux -L <name>`). Have it start a background Agent that runs a few 15-second `python3 -c` sleeps. Press Down twice and Enter to open the agent, then `tmux capture-pane -p`: the line starts with the agent's badge. Press Up and Enter to go back. Send `\e[<35;<col>;<row>M` with `send-keys -l` to hover a part of the line.

## Gotchas

- `tests/statusline.rs` renders in a temp dir named after the test, and that name appears in the line. A test that asserts a string is absent fails if the folder name contains it, as `no5h` did.
- The breakdown runs `claude -p /context` in the background and caches it for 6 h. A fresh render shows the approximate split.
- The classic renderer turns the mouse off, so hover cards show only in fullscreen. `/tui fullscreen` in a session would write the user's settings; set it in the scratch project instead.
- Claude Code's sleep guard blocks a bare `sleep` in an agent, so use `python3 -c` to keep it running.
