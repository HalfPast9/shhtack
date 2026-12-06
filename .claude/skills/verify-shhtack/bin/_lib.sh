# Sourced by the verify-shhtack helpers. Not run on its own.
set -eu

die() { printf 'verify-shhtack: %s\n' "$*" >&2; exit 1; }

STATE_ROOT=${XDG_STATE_HOME:-$HOME/.local/state}/shhtack/verify

# The plugin Claude Code runs: the "shhtack" directory marketplace, else the checkout holding this skill.
baseline_root() {
  if [ -n "${SHHTACK_VERIFY_BASELINE:-}" ]; then
    printf '%s\n' "$SHHTACK_VERIFY_BASELINE"
    return
  fi
  root=$(jq -r '.shhtack.installLocation // empty' "$HOME/.claude/plugins/known_marketplaces.json" 2>/dev/null || true)
  if [ -n "$root" ] && [ -x "$root/bin/shhtack-hook" ]; then
    printf '%s\n' "$root"
    return
  fi
  common=$(git -C "$SKILL_DIR" rev-parse --path-format=absolute --git-common-dir) || die "not inside a shhtack checkout"
  dirname "$common"
}

# bin/shhtack-hook's staleness test, except a zero-byte binary counts as missing (the launcher runs it).
stale() {
  bin=$1/target/release/shhtack-hooks
  [ ! -s "$bin" ] && return 0
  [ -n "$(find "$1/src" "$1/Cargo.toml" "$1/Cargo.lock" -newer "$bin" 2>/dev/null | head -1)" ]
}

load_run() {
  [ -n "${SHHTACK_VERIFY_RUN:-}" ] || die "set SHHTACK_VERIFY_RUN to the directory prep printed"
  [ -f "$SHHTACK_VERIFY_RUN/run.env" ] || die "$SHHTACK_VERIFY_RUN/run.env missing: run prep first"
  . "$SHHTACK_VERIFY_RUN/run.env"
}

resolve_cwd() {
  case "$1" in
    main) printf '%s\n' "$REPO_MAIN" ;;
    feature) printf '%s\n' "$REPO_FEATURE" ;;
    *) (cd -- "$1" && pwd) || die "no such directory: $1" ;;
  esac
}

SKILL_DIR=$(cd -- "$(dirname -- "$0")/.." && pwd)
