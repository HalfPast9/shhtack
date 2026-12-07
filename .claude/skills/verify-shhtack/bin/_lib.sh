set -eu
unset CARGO_TARGET_DIR CDPATH

die() { printf 'verify-shhtack: %s\n' "$*" >&2; exit 1; }

optarg() { [ $# -ge 2 ] && [ -n "$2" ] && [ "${2#-}" = "$2" ] || die "$1 takes a value; usage: $usage"; }

state_home=${XDG_STATE_HOME:-}
case $state_home in /*) ;; *) state_home=$HOME/.local/state ;; esac
STATE_ROOT=${SHHTACK_VERIFY_STATE_ROOT:-$state_home/shhtack/verify}
case $STATE_ROOT in /*) ;; *) STATE_ROOT=$PWD/$STATE_ROOT ;; esac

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
  root=$(cd -- "$root" && pwd -P) || die "no such baseline directory: $root"
  git -C "$root" rev-parse --git-dir >/dev/null 2>&1 || die "baseline $root is not a git checkout; SHHTACK_VERIFY_BASELINE must be one"
  printf '%s\n' "$root"
}

launcher_stale() {
  fn=$(sed -n '/^stale() {$/,/^}$/p' "$1/bin/shhtack-hook")
  [ -n "$fn" ] || die "$1/bin/shhtack-hook has no stale() to ask"
  (root=$1 bin=${CARGO_TARGET_DIR:-$1/target}/release/shhtack-hooks; eval "$fn"; stale)
}

load_run() {
  [ -n "${SHHTACK_VERIFY_RUN:-}" ] || die "set SHHTACK_VERIFY_RUN to the directory prep printed"
  [ -f "$SHHTACK_VERIFY_RUN/run.env" ] || die "$SHHTACK_VERIFY_RUN/run.env missing: run prep first"
  . "$SHHTACK_VERIFY_RUN/run.env"
  if [ -n "${SHHTACK_VERIFY_BASELINE:-}" ] \
     && [ "$(cd -- "$SHHTACK_VERIFY_BASELINE" && pwd -P)" != "$(cd -- "$BASE_ROOT" && pwd -P)" ]; then
    die "SHHTACK_VERIFY_BASELINE is $SHHTACK_VERIFY_BASELINE, but prep fixed this run's baseline as $BASE_ROOT: unset it, or prep a new run"
  fi
}

resolve_cwd() {
  case "$1" in
    main) printf '%s\n' "$REPO_MAIN" ;;
    feature) printf '%s\n' "$REPO_FEATURE" ;;
    *) (cd -- "$1" && pwd -P) || die "no such directory: $1" ;;
  esac
}

SKILL_DIR=$(cd -- "$(dirname -- "$0")/.." && pwd)
