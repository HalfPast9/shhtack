"""PreToolUse(Bash): heavy commands (builds, tests, installs, sims, docker) must run through bin/shhtack-run.

The wrapper caps all agent work in one systemd slice and waits for room before starting, so parallel
agents can't run the laptop out of memory. Generalized from the hackathon's "RESOURCES FIRST" rule.
"""
import json
import re
import sys
from pathlib import Path

RUN = Path(__file__).resolve().parent.parent / "bin" / "shhtack-run"
SEGMENT = re.compile(r"&&|\|\||;|\||\n")
ENV_PREFIX = r"^\s*(?:\(\s*)?(?:(?:env\s+)?[A-Za-z_][A-Za-z0-9_]*=\S*\s+)*(?:time\s+|nice\s+(?:-n\s*-?\d+\s+)?|timeout\s+\S+\s+)*"
HEAVY = re.compile(ENV_PREFIX + r"""(
    (npx\s+|pnpm\s+(exec\s+)?)?nx\s+(run|run-many|affected|build|test|lint|check|e2e|serve|dev)\b
  | pnpm\s+(install|i|add|build|test|run|dlx|-r|--recursive|--filter)\b
  | (corepack\s+)?pnpm\s+install\b
  | npm\s+(install|ci|i|run|test)\b
  | yarn(\s+(install|build|test))?\s*$
  | colcon\s+(build|test)\b
  | west\s+(build|twister)\b | twister\b
  | cmake\s+--build\b | make\b | ninja\b
  | cargo\s+(build|test|run|bench|clippy)\b
  | go\s+(build|test)\b
  | ((\S*/)?python3?(\.\d+)?\s+-m\s+|uv\s+run\s+|\S*/)?pytest\b
  | uv\s+(sync|pip\s+install)\b | pip3?\s+install\b
  | docker(\s+compose|-compose)?\s+(build|run|create|up)\b | docker\s+buildx\s+build\b
  | podman\s+(build|run)\b
  | ros2\s+launch\b | gz\s+sim\b
  | next\s+build\b | tsc\b | gradle\b | mvn\b
)""", re.VERBOSE)
# Heavy work launched through another runner (uv run, poetry run, xargs), matched anywhere in a segment.
ANYWHERE = re.compile(r"\bpython3?(\.\d+)?\s+-m\s+pytest\b|\b(uv|poetry|pdm|hatch)\s+run\b.*\bpytest\b")
LIGHT = re.compile(r"\s--(version|help)\b|\s-h\s*$")
HEREDOC = re.compile(r"<<-?\s*(['\"]?)(\w+)\1[^\n]*\n.*?\n\s*\2\b", re.DOTALL)
# `W=/path/bin/shhtack-run; $W docker run ...`: the wrapper behind a shell variable set in the same command.
WRAPPER_VAR = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)=[\"']?\S*shhtack-run[\"']?(?=\s|;|&|$)")
QUOTED = re.compile(r"'[^']*'|\"(?:[^\"\\]|\\.)*\"", re.DOTALL)


def unwrapped_heavy(command):
    wrappers = set(WRAPPER_VAR.findall(command))
    # Text inside heredocs and quotes (commit messages, PR bodies) is data, not commands.
    command = QUOTED.sub("''", HEREDOC.sub("", command))
    for segment in SEGMENT.split(command):
        if "shhtack-run" in segment or LIGHT.search(segment):
            continue
        var = re.match(r"\s*(?:\(\s*)?\$\{?([A-Za-z_][A-Za-z0-9_]*)\}?\s", segment)
        if var and var.group(1) in wrappers:
            continue
        if HEAVY.search(segment) or ANYWHERE.search(segment):
            return segment.strip()
    return None


def main():
    event = json.load(sys.stdin)
    segment = unwrapped_heavy(event.get("tool_input", {}).get("command", ""))
    if not segment:
        return
    reason = (
        f"shhtack: `{segment[:120]}` is heavy work, so it runs through the capped wrapper: prefix that command "
        f"with {RUN} (for example `cd ros && {RUN} npx nx test ros`). The wrapper caps all agent work at 85% of "
        "RAM and CPU and waits for room before starting. Run one heavy job at a time. If a job is Killed "
        "(exit 137), rerun it smaller (fewer workers, seeds or targets); never remove the cap."
    )
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}}))


if __name__ == "__main__":
    main()
