---
name: statusline
description: "Set Claude Code's status line to shhtack's: model, folder, a context bar coloured like /context, and the 5-hour limit. Use for /shhtack:statusline. Shows the settings change and asks before writing it."
disable-model-invocation: true
---

# Status line

A plugin can't set `statusLine` itself. The setting lives in user or project settings ([statusline docs](https://code.claude.com/docs/en/statusline)), and `plugin.json` has no field for it ([plugin manifest reference](https://code.claude.com/docs/en/plugins-reference)). This skill writes it into `~/.claude/settings.json` for the user.

1. Run the check. It changes nothing:

   ```
   "${CLAUDE_PLUGIN_ROOT}/statusline/install.sh"
   ```

   It prints missing tools, the settings file, the current `statusLine` and the entry it would write. The status line needs `jq`, `flock` and `md5sum`. Without `claude` on `PATH`, it still runs but can't split the bar into `/context`'s categories.

2. If it exits non-zero, show the user what's missing and stop.

3. Show the user the `current` and `new` lines verbatim, and say that the new entry replaces the current one. Ask before writing. If the user wants project settings instead, pass that file's path as the last argument.

4. On yes, write it. Every other key in the file is kept:

   ```
   "${CLAUDE_PLUGIN_ROOT}/statusline/install.sh" --write
   ```

   The status line appears on the next update, such as the next message.

5. Tell the user to rerun `/shhtack:statusline` after updating shhtack. A plugin installed from a git or GitHub marketplace runs from a directory named for its version (`~/.claude/plugins/cache/<marketplace>/shhtack/<version>/`), so the path written here stops existing about 14 days after an update ([plugin loading reference](https://code.claude.com/docs/en/plugins/loading.md#find-plugins-on-disk)). A plugin from a marketplace added from a local path loads in place, and its path doesn't change.

The badge reads `CLAUDE` in orange. To change it, set `SHHTACK_STATUSLINE_LABEL` and `SHHTACK_STATUSLINE_COLOR` (an SGR background code, such as `48;5;25`) in the environment Claude Code starts in.
