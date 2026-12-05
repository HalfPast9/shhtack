"""PreToolUse(Bash): agents never merge. Deny merging a PR, auto-merge, approving or dismissing reviews, and pushing to main.

Ported from the "Agents never merge" rule in SEAN's AGENTS.md. Opening and updating PRs stays allowed.
"""
import json
import re
import shlex
import subprocess
import sys

PROTECTED = ("main", "master")
SEGMENT = re.compile(r"&&|\|\||;|\||\n")
RULES = [
    (re.compile(r"\bgh\s+pr\s+merge\b"), "merging a PR (or enabling auto-merge)"),
    (re.compile(r"\bgh\s+pr\s+review\b.*(--approve|\s-a\b)"), "approving a PR"),
    (re.compile(r"\bgh\s+api\b.*(/merge\b|/dismissals\b|enablePullRequestAutoMerge|mergePullRequest)"), "merging or dismissing a review through the API"),
]


def current_branch(cwd):
    try:
        out = subprocess.run(["git", "-C", cwd, "symbolic-ref", "--short", "HEAD"], capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return out.stdout.strip() if out.returncode == 0 else None


def pushes_to_protected(segment, cwd):
    try:
        words = shlex.split(segment)
    except ValueError:
        words = segment.split()
    if "git" not in words or "push" not in words[words.index("git"):]:
        return False
    args = [w for w in words[words.index("push") + 1 :] if not w.startswith("-")]
    refspecs = args[1:]  # args[0] is the remote
    if not refspecs:
        return current_branch(cwd) in PROTECTED
    for spec in refspecs:
        dest = spec.split(":")[-1].removeprefix("+").removeprefix("refs/heads/")
        if dest in PROTECTED or (dest == "HEAD" and current_branch(cwd) in PROTECTED):
            return True
    return False


def violation(command, cwd):
    for pattern, what in RULES:
        if pattern.search(command):
            return what
    if any(pushes_to_protected(seg, cwd) for seg in SEGMENT.split(command)):
        return "pushing to main"
    return None


def main():
    event = json.load(sys.stdin)
    command = event.get("tool_input", {}).get("command", "")
    what = violation(command, event.get("cwd", "."))
    if not what:
        return
    reason = (
        f"shhtack: agents never merge, so {what} is blocked, even when someone asks for it. "
        "A human owner merges after reviewing. Opening and updating PRs and pushing feature branches are fine."
    )
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}}))


if __name__ == "__main__":
    main()
