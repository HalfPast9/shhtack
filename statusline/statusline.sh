#!/usr/bin/env bash
# Claude Code status line (shhtack). Set it up with /shhtack:statusline.
#   badge · model effort · folder │ context bar % tokens │ 5h limit % ↻ reset  7d limit % ↻ reset
#   legend: each context category, coloured like /context, with its tokens
# Badge text/colour: SHHTACK_STATUSLINE_LABEL / SHHTACK_STATUSLINE_COLOR (an SGR background code,
# such as 48;5;25 or 48;2;R;G;B). CLAUDE_ALT_LABEL / CLAUDE_ALT_COLOR are read as fallbacks.
# With neither set, the badge is an orange CLAUDE.
# "setup" = the session's first request (system prompt, tools, MCP, memory), read once from the
# transcript and cached; the status line input has no per-category breakdown like /context.
input=$(cat)
for field in model dir used_pct used_tok sid transcript h5 h5_reset d7 d7_reset effort; do
  IFS= read -r -d '' "$field"
done < <(jq -j '[
  (first((.model | objects | .display_name, .id), (.model | strings) | strings | select(. != "")) // "?"),
  ((.workspace | objects | .current_dir) // .cwd // ""),
  (.context_window.used_percentage // 0),
  (.context_window.total_input_tokens // 0),
  (.session_id // ""), (.transcript_path // ""),
  (.rate_limits.five_hour.used_percentage // ""), (.rate_limits.five_hour.resets_at // ""),
  (.rate_limits.seven_day.used_percentage // ""), (.rate_limits.seven_day.resets_at // ""),
  ((.effort | objects | .level) // "")
] | map(tostring | gsub("[\r\n]"; " ") + "\u0000") | add' <<<"$input")

R=$'\033[0m'; DIM=$'\033[2m'
# green under 50%, yellow under 80%, red above
level() { if [ "${1%.*}" -ge 80 ]; then printf '\033[38;5;203m'; elif [ "${1%.*}" -ge 50 ]; then printf '\033[38;5;221m'; else printf '\033[38;5;114m'; fi; }
short() { awk -v n="$1" 'BEGIN{ if (n >= 1000000) printf "%.1fM", n/1e6; else if (n >= 9950) printf "%dk", n/1e3; else if (n >= 1000) printf "%.1fk", n/1e3; else printf "%d", n }'; }

# Setup tokens: first assistant usage in the transcript, cached per session.
base=0
if [ -n "$sid" ] && [ -f "$transcript" ]; then
  cache="${XDG_CACHE_HOME:-$HOME/.cache}/claude-statusline/$sid"
  if [ -s "$cache" ]; then base=$(<"$cache")
  else
    base=$(grep -m1 '"type":"assistant"' "$transcript" | jq -r '.message.usage | (.input_tokens + (.cache_creation_input_tokens // 0) + (.cache_read_input_tokens // 0))' 2>/dev/null)
    case "$base" in ''|*[!0-9]*) base=0 ;; *) mkdir -p "${cache%/*}" && echo "$base" > "$cache" ;; esac
  fi
fi

# Context bar, 20 cells, coloured like /context: fixed categories come from a cached headless /context
# per folder (refreshed in the background every 6h); setup tokens it can't see (interactive-only MCP
# servers) count as MCP tools; messages = everything after setup.
cdir="${XDG_CACHE_HOME:-$HOME/.cache}/claude-statusline"; mkdir -p "$cdir"
bfile="$cdir/ctx-$(printf '%s' "$dir" | md5sum | cut -c1-12)"
if [ ! -s "$bfile" ] || [ -n "$(find "$bfile" -mmin +360 2>/dev/null)" ]; then
  here=$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")
  ( flock -n 9 || exit 0; "$here/context-breakdown.sh" "${dir:-$HOME}" "$bfile" ) 9>"$bfile.lock" >/dev/null 2>&1 &
  disown 2>/dev/null
fi
{ read -r c_sys c_tools c_mcp c_mcpi c_agents c_mem c_skills c_buf < "$bfile"; } 2>/dev/null
: "${c_sys:=0}" "${c_tools:=0}" "${c_mcp:=0}" "${c_mcpi:=0}" "${c_agents:=0}" "${c_mem:=0}" "${c_skills:=0}" "${c_buf:=33000}"
fixed=$((c_sys + c_tools + c_mcp + c_mcpi + c_agents + c_mem + c_skills))
[ "$base" -gt "$fixed" ] && c_mcp=$((c_mcp + base - fixed))
c_other=$((c_mcpi + c_agents))
setup=$((c_sys + c_tools + c_mcp + c_other + c_mem + c_skills))
c_msgs=$((used_tok - setup)); [ "$c_msgs" -lt 0 ] && c_msgs=0
read -r pct win < <(awk -v p="$used_pct" -v t="$used_tok" 'BEGIN { printf "%.0f %d\n", p, p >= 2 ? t * 100 / p : 400000 }')
c_free=$((win - used_tok - c_buf)); [ "$c_free" -lt 0 ] && c_free=0

#       name    tokens     colour  glyph
cats=( "mcp     $c_mcp     75      ▰"
       "tools   $c_tools   209     ▰"
       "sys     $c_sys     43      ▰"
       "skills  $c_skills  220     ▰"
       "mem     $c_mem     250     ▰"
       "other   $c_other   244     ▰"
       "msgs    $c_msgs    141     ▰"
       "buf     $c_buf     238     ▰"
       "free    $c_free    237     ▱" )
cells=20; bar=""; legend=""; given=0
for i in "${!cats[@]}"; do
  read -r name n col glyph <<<"${cats[$i]}"
  if [ "$name" = free ]; then k=$((cells - given)); [ "$k" -lt 0 ] && k=0
  else
    k=$(( (n * cells * 2 + win) / (win * 2) ))
    [ "$k" -eq 0 ] && [ "$n" -gt $((win / 250)) ] && k=1   # anything over 0.4% stays visible
  fi
  [ $((given + k)) -gt "$cells" ] && k=$((cells - given))
  given=$((given + k))
  [ "$k" -gt 0 ] && bar+=$'\033[38;5;'"${col}m$(printf "%${k}s" | sed "s/ /$glyph/g")"
  [ "$n" -ge 1000 ] && legend+=$'\033[38;5;'"${col}m■${R} ${DIM}${name}${R} $(short "$n")  "
done
ctx="${bar}${R} $(level "$pct")${pct}%${R} ${DIM}$(short "$used_tok")${R}"

limit() {
  local left=$(( ${3:-0} - $(date +%s) )); [ "$left" -lt 0 ] && left=0
  if [ "$left" -ge 86400 ]; then left="$((left / 86400))d$(printf '%02d' $((left % 86400 / 3600)))h"
  else left="$((left / 3600))h$(printf '%02d' $((left % 3600 / 60)))m"; fi
  printf ' %s%s%s %s%s%%%s %s↻%s%s' "$DIM" "$1" "$R" "$(level "$2")" "${2%.*}" "$R" "$DIM" "$left" "$R"
}
limits=""
[ -n "$h5" ] && limits+=$(limit 5h "$h5" "$h5_reset")
[ -n "$d7" ] && limits+=$(limit 7d "$d7" "$d7_reset")
[ -n "$limits" ] && limits=" ${DIM}│${R}${limits}"

[ -n "$effort" ] && effort=$' \033[1m'"$effort"$'\033[0m'
printf '\033[1;97;%sm %s \033[0m \033[1m%s\033[0m%s  \033[2m%s\033[0m %s│%s %s%s' \
  "${SHHTACK_STATUSLINE_COLOR:-${CLAUDE_ALT_COLOR:-48;2;204;120;92}}" \
  "${SHHTACK_STATUSLINE_LABEL:-${CLAUDE_ALT_LABEL:-CLAUDE}}" "$model" "$effort" "${dir/#$HOME/\~}" \
  "$DIM" "$R" "$ctx" "$limits"
printf '\n%s' "${legend%  }"
