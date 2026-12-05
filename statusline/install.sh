#!/usr/bin/env bash
# Point Claude Code's statusLine setting at this folder's statusline.sh.
#   install.sh [--write] [settings-file]     (default: ~/.claude/settings.json)
# Without --write it only reports: missing tools, the current statusLine, and the entry it would write.
# With --write it sets statusLine and keeps every other key.
set -euo pipefail
write=0
if [ "${1:-}" = --write ]; then write=1; shift; fi
settings=${1:-$HOME/.claude/settings.json}
here=$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")

missing=()
for tool in jq flock md5sum; do command -v "$tool" >/dev/null || missing+=("$tool"); done
if [ ${#missing[@]} -gt 0 ]; then
  echo "missing (the status line needs these): ${missing[*]}"
  exit 1
fi
command -v claude >/dev/null ||
  echo "missing: claude (the bar can't split context into /context's categories without it; it still shows % and limits)"

entry=$(jq -cn --arg c "$(printf '%q' "$here/statusline.sh")" '{type: "command", command: $c, padding: 0}')
current=
if [ -s "$settings" ]; then
  current=$(jq -c '.statusLine // empty' "$settings") || { echo "not valid JSON: $settings"; exit 1; }
fi
echo "settings: $settings"
echo "current:  ${current:-none}"
echo "new:      $entry"
[ "$write" = 1 ] || exit 0

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
if [ -s "$settings" ]; then jq --argjson e "$entry" '.statusLine = $e' "$settings" > "$tmp"
else mkdir -p "$(dirname "$settings")"; jq -n --argjson e "$entry" '{statusLine: $e}' > "$tmp"; fi
cat "$tmp" > "$settings"
echo "written"
