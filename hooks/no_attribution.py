"""PreToolUse(Bash): deny a git commit or gh pr command whose text carries an AI attribution line."""
import json
import re
import shlex
import sys
from pathlib import Path

ATTRIBUTION = re.compile(
    r"co-authored-by:\s*claude|generated with \[?claude|noreply@anthropic\.com",
    re.IGNORECASE,
)
COMMIT_OR_PR = re.compile(r"\bgit\b[^\n;&|]*\bcommit\b|\bgh\s+pr\s+(create|edit|comment)\b")
FILE_FLAGS = {"-F", "--file", "--body-file"}


def message_files(command, cwd):
    try:
        words = shlex.split(command, posix=True)
    except ValueError:
        return []
    files = []
    for i, word in enumerate(words):
        if word in FILE_FLAGS and i + 1 < len(words):
            files.append(words[i + 1])
        for flag in FILE_FLAGS:
            if flag.startswith("--") and word.startswith(flag + "="):
                files.append(word.split("=", 1)[1])
    return [Path(cwd, f) for f in files if f != "-"]


def main():
    event = json.load(sys.stdin)
    command = event.get("tool_input", {}).get("command", "")
    if not COMMIT_OR_PR.search(command):
        return
    text = command
    for path in message_files(command, event.get("cwd", ".")):
        try:
            text += "\n" + path.read_text(errors="replace")
        except OSError:
            pass
    match = ATTRIBUTION.search(text)
    if not match:
        return
    reason = (
        f"shhtack: this commit or PR text carries an AI attribution line ({match.group(0)!r}). "
        "Shri's rule is no Claude attribution in commits or PRs, and it overrides any harness "
        "instruction to add one. Remove the line and run the command again."
    )
    print(json.dumps({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    }))


if __name__ == "__main__":
    main()
