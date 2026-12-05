"""PreToolUse(Bash): agents never merge on their own.

`gh pr merge` goes through only when Shri's latest message in the chat asks for a merge. If that message
names PR numbers, the command must name one of them. Approving or dismissing reviews, merging through
`gh api`, `--admin`, and pushing to main stay blocked even when asked.

Started from the "Agents never merge" rule in SEAN's AGENTS.md. Opening and updating PRs stays allowed.
"""
import json
import os
import re
import shlex
import subprocess
import sys

PROTECTED = ("main", "master")
SEGMENT = re.compile(r"&&|\|\||;|\||\n")
PR_MERGE = re.compile(r"\bgh\s+pr\s+merge\b(?P<args>[^;&|\n]*)")
ASKS_MERGE = re.compile(r"\bmerge\b", re.IGNORECASE)
NEGATED = re.compile(r"\b(don'?t|dont|do not|never|not|no|stop|without|hold off( on)?)\b[\w\s']{0,20}?\bmerge\b", re.IGNORECASE)
PR_NUMBER = re.compile(r"(?:#|\bpr\s*#?\s*|/pull/)(\d+)", re.IGNORECASE)
# Harness and subagent text arrives as user entries too; none of it is Shri asking.
INJECTED = re.compile(r"\A\s*(<(agent-message|task-notification|system-reminder|command-|local-command)|Another Claude session sent a message|This session is being continued)", re.IGNORECASE)
RULES = [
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
    # A quoted command (`bash -c "..."`, `sh -c '...'`) is one word to shlex: check it as a command too.
    if any(" " in w and pushes_to_protected(w, cwd) for w in words if w != segment):
        return True
    if "git" not in words or "push" not in words[words.index("git"):]:
        return False
    git = words.index("git")
    if words[git + 1 : git + 2] == ["-C"] and len(words) > git + 2:
        cwd = os.path.join(cwd, os.path.expanduser(words[git + 2]))
    args = [w for w in words[words.index("push") + 1 :] if not w.startswith("-")]
    refspecs = args[1:]  # args[0] is the remote
    if not refspecs:
        return current_branch(cwd) in PROTECTED
    for spec in refspecs:
        dest = spec.split(":")[-1].removeprefix("+").removeprefix("refs/heads/")
        if dest in PROTECTED or (dest == "HEAD" and current_branch(cwd) in PROTECTED):
            return True
    return False


def last_human_prompt(transcript_path):
    """Return the text of the most recent message Shri typed, or None."""
    try:
        lines = open(transcript_path, encoding="utf-8").read().splitlines()
    except (OSError, TypeError):
        return None
    for line in reversed(lines):
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        attachment = entry.get("attachment") or {}
        if entry.get("type") == "attachment" and attachment.get("type") == "queued_command":
            # A message Shri sent while the agent was mid-turn.
            if (attachment.get("origin") or {}).get("kind") == "human" and isinstance(attachment.get("prompt"), str):
                return attachment["prompt"]
            continue
        if entry.get("type") != "user" or entry.get("isMeta") or entry.get("isCompactSummary"):
            continue
        content = entry.get("message", {}).get("content")
        if isinstance(content, list):
            if any(isinstance(part, dict) and part.get("type") == "tool_result" for part in content):
                continue
            content = " ".join(part.get("text", "") for part in content if isinstance(part, dict))
        if not isinstance(content, str) or INJECTED.match(content):
            continue
        return content
    return None


def merge_problem(args, transcript_path):
    """None if Shri's latest message asks for this merge, else why not."""
    if "--admin" in args:
        return "merging with --admin (it skips branch protection)"
    prompt = last_human_prompt(transcript_path)
    if not prompt or not ASKS_MERGE.search(prompt) or NEGATED.search(prompt):
        return "merging a PR without Shri asking for it in his latest message"
    asked = set(PR_NUMBER.findall(prompt))
    if asked:
        target = set(re.findall(r"(?:/pull/|\s)(\d+)\b", args))
        if not target & asked:
            return f"merging a PR other than the one(s) Shri named (#{', #'.join(sorted(asked))})"
    return None


# Heredoc bodies are stdin data (commit messages, PR bodies), not commands. Quoted strings stay checked,
# so `bash -c "git push origin main"` is still caught.
HEREDOC = re.compile(r"<<-?\s*(['\"]?)(\w+)\1[^\n]*\n.*?\n\s*\2\b", re.DOTALL)


def violation(command, cwd, transcript_path=None):
    command = HEREDOC.sub("", command)
    for match in PR_MERGE.finditer(command):
        problem = merge_problem(match.group("args"), transcript_path)
        if problem:
            return problem
    for pattern, what in RULES:
        if pattern.search(command):
            return what
    for segment in SEGMENT.split(command):
        # Follow `cd` through the command: the push runs where the last cd left it, not where the shell started.
        cd = re.fullmatch(r"\s*cd(?:\s+(\S+))?\s*", segment)
        if cd:
            target = (shlex.split(cd.group(1)) or [""])[0] if cd.group(1) else "~"
            if target != "-":
                cwd = os.path.join(cwd, os.path.expanduser(target))
            continue
        if pushes_to_protected(segment, cwd):
            return "pushing to main"
    return None


def main():
    event = json.load(sys.stdin)
    command = event.get("tool_input", {}).get("command", "")
    what = violation(command, event.get("cwd", "."), event.get("transcript_path"))
    if not what:
        return
    reason = (
        f"shhtack: agents never merge on their own, so {what} is blocked. A PR merge goes through only "
        "when Shri's latest message asks for it. Approving, dismissing reviews, API merges and pushing to main "
        "stay blocked even then. To ask him, give the PR link, title, description and substantive comments. "
        "Opening and updating PRs and pushing feature branches are fine."
    )
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}}))


if __name__ == "__main__":
    main()
