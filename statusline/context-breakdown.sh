#!/usr/bin/env bash
# Cache /context's fixed categories for a folder, for statusline.sh's coloured bar and legend.
#   context-breakdown.sh <dir> <cache-file>
# Runs a headless `claude -p /context` (local command: no API call, no cost; not saved as a session)
# with shhtack off so its hooks don't fire. Writes: sysprompt systools mcp mcpinstr agents memory skills buffer
set -u
dir=$1; out=$2
tmp=$(mktemp)
cd "$dir" 2>/dev/null || cd ~
claude -p "/context" --no-session-persistence --output-format json \
  --settings '{"enabledPlugins":{"shhtack@shhtack":false}}' 2>/dev/null | jq -r '.result // ""' |
awk -F'|' '
  function tok(s) { gsub(/[ ,]/, "", s); m = 1; if (s ~ /k$/) m = 1e3; if (s ~ /m$/) m = 1e6; sub(/[km]$/, "", s); return int(s * m) }
  /^### / && seen { exit }
  /^\| Category/ { seen = 1; next }
  seen && NF > 3 { name = $2; gsub(/^ +| +$/, "", name); v[name] = tok($3) }
  END {
    printf "%d %d %d %d %d %d %d %d\n", v["System prompt"], v["System tools"], v["MCP tools"], v["MCP server instructions"], \
      v["Custom agents"], v["Memory files"], v["Skills"], v["Autocompact buffer"]
  }' > "$tmp"
if [ "$(wc -w < "$tmp")" -eq 8 ] && [ "$(awk '{print $1 + $2}' "$tmp")" -gt 0 ]; then mv "$tmp" "$out"; else rm -f "$tmp"; fi
