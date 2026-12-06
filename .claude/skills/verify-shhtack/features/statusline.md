# Status line

Shri's status line shows a badge, the model and the folder. Then it shows a context bar split into `/context`'s categories, with the percentage and tokens, and the 5-hour and 7-day limits, each with its reset countdown. A second line holds the legend.

## Sub-features

- `bar` draws 20 cells coloured by category, with the percentage and token count.
- `limits` shows `5h N% ↻HhMMm` and `7d N% ↻DdHHh` whenever Claude Code sends them.
- `badge` shows the label and colour from `SHHTACK_STATUSLINE_LABEL` and `_COLOR`.
- `legend` shows each category's colour and tokens.

## How to get to it (user POV)

- It is always on screen in Shri's sessions, once `/shhtack:statusline` has set `statusLine` in `~/.claude/settings.json`.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. Status line input is a JSON file in the shape of `session()` in `tests/statusline.rs`.

- **Render.** Run `bash <candidate>/statusline/statusline.sh < input.json | sed 's/\x1b\[[0-9;]*m//g'`. The first line ends `│ 5h 42% ↻2h01m 7d 23% ↻3d04h` for limits 2 h 1 min and 3 d 4 h away.
- **No limits.** Remove `rate_limits` from the input. The line ends after the token count.
- **Unit table.** Run `bin/shhtack-run cargo test --locked --test statusline` in the candidate worktree.

## Gotchas

- `tests/statusline.rs` renders in a temp dir named after the test, and that name appears in the line. A test that asserts a string is absent fails if the folder name contains it, as `no5h` did.
- The breakdown runs `claude -p /context` in the background and caches it for 6 h. A fresh render shows the approximate split.
