set -eu
unset CARGO_TARGET_DIR

die() { printf 'verify-shhtack: %s\n' "$*" >&2; exit 1; }

STATE_ROOT=${XDG_STATE_HOME:-$HOME/.local/state}/shhtack/verify

baseline_root() {
  root=${SHHTACK_VERIFY_BASELINE:-}
  if [ -z "$root" ]; then
    root=$(jq -r '.shhtack.installLocation // empty' "$HOME/.claude/plugins/known_marketplaces.json" 2>/dev/null || true)
    [ -n "$root" ] && [ -x "$root/bin/shhtack-hook" ] || root=
  fi
  if [ -z "$root" ]; then
    common=$(git -C "$SKILL_DIR" rev-parse --path-format=absolute --git-common-dir) || die "not inside a shhtack checkout"
    root=$(dirname "$common")
  fi
  git -C "$root" rev-parse --git-dir >/dev/null 2>&1 || die "baseline $root is not a git checkout; SHHTACK_VERIFY_BASELINE must be one"
  printf '%s\n' "$root"
}

# A launcher from #25 on runs its binary when checked() && built(); an older one when not stale().
launcher_stale() {
  fn=$(sed -n '/^stale() {$/,/^}$/p' "$1/bin/shhtack-hook")
  if [ -z "$fn" ]; then
    fn=$(sed -n '/^checked() {$/,/^}$/p; /^built() {$/,/^}$/p' "$1/bin/shhtack-hook")
    case $fn in *'checked() {'*'built() {'*) ;; *) die "$1/bin/shhtack-hook has neither stale() nor checked() and built() to ask" ;; esac
    fn="$fn
stale() { ! { checked && built; }; }"
  fi
  (root=$1 bin=${CARGO_TARGET_DIR:-$1/target}/release/shhtack-hooks; eval "$fn"; stale)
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
