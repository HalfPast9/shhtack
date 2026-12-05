"""UserPromptSubmit: log corrections and suggest pstack skills Shri would otherwise have to remember.

Nudges are suggestions for the agent to mention in one line. Nothing here runs a skill.
- /pstack:correct  the same correction class came up twice in this repo within CORRECTION_WINDOW
- /pstack:ketchup  Shri returns to a chat after KETCHUP_GAP of silence
- /pstack:recall   the first prompt of a chat picks up earlier work
"""
import json
import os
import re
import sys
import time
from pathlib import Path

CORRECTION_WINDOW = 14 * 24 * 3600
KETCHUP_GAP = 3 * 3600
SESSION_TTL = 30 * 24 * 3600

# First match wins. Tune these from corrections.jsonl, not from guesses.
CORRECTION_CLASSES = [
    ("acted before go", r"\b(no ?one said|nobody (said|asked)|only read|dont (make|change|edit|touch|do anything|implement)"
                        r"|didnt (say|ask)|research,? not implement)"),
    ("stopped early", r"\b(keep going|dont stop|why did (u|you) stop|dont hand (it )?off|not blocked by me|run as long)"),
    ("guessed", r"\b(stop inferring|dont (guess|infer|assume)|lay out (the )?facts|made (that|this|it) up"
                r"|where did (u|you) get|thats not true)"),
    ("wrong runner", r"\b(disregarding nx|use nx|use just|through nx)\b"),
    ("general", r"\bwhy (did|are|would) (u|you)\b|\bthats (wrong|not what)|\bnot what i (said|asked|meant)"
                r"|\bi (said|told (u|you))\b|^(undo|revert)\b"),
]
INJECTED = re.compile(r"\A\s*(<(agent-message|task-notification|system-reminder)\b|Another Claude session sent a message)", re.IGNORECASE)
RECALL = re.compile(
    r"where were we|left off|pick (it |this |back |things )?up|continue (the|where|from|on)"
    r"|(new|last|previous|other|old) chat|keep going|carry on"
)


def data_dir():
    configured = os.environ.get("CLAUDE_PLUGIN_DATA")
    base = Path(configured) if configured else Path.home() / ".local" / "state" / "shhtack"
    base.mkdir(parents=True, exist_ok=True)
    return base


def normalize(prompt):
    return re.sub(r"[’']", "", prompt.lower()).strip()


def repo_key(cwd):
    path = Path(cwd).resolve()
    for candidate in (path, *path.parents):
        if (candidate / ".git").exists():
            return str(candidate)
    return str(path)


def classify(text):
    for name, pattern in CORRECTION_CLASSES:
        if re.search(pattern, text):
            return name
    return None


def load_json(path, default):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return default


def write_json(path, value):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(value))
    tmp.replace(path)


def recent_corrections(log, repo, cls, now):
    count, latest = 0, None
    try:
        lines = log.read_text().splitlines()
    except OSError:
        return 0, None
    for line in lines:
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        if entry.get("repo") == repo and entry.get("class") == cls and now - entry.get("ts", 0) <= CORRECTION_WINDOW:
            count += 1
            latest = entry.get("prompt")
    return count, latest


def main():
    event = json.load(sys.stdin)
    if INJECTED.search(event.get("prompt", "")):
        return  # a subagent hand-back or harness notice, not something Shri typed
    now = event.get("now", time.time())  # "now" lets tests pin the clock
    session_id = event.get("session_id", "unknown")
    text = normalize(event.get("prompt", ""))
    repo = repo_key(event.get("cwd", os.getcwd()))

    base = data_dir()
    state_path, log = base / "sessions.json", base / "corrections.jsonl"
    sessions = {
        sid: s for sid, s in load_json(state_path, {}).items() if now - s.get("last", 0) <= SESSION_TTL
    }
    session = sessions.get(session_id)
    nudges = []

    if session is None:
        session = {"last": now, "prompts": 0, "nudged": []}
        if RECALL.search(text):
            nudges.append(
                "Shri seems to be picking up earlier work in a new chat. "
                "Suggest /pstack:recall to rebuild the working context."
            )
    elif now - session["last"] >= KETCHUP_GAP:
        hours = (now - session["last"]) / 3600
        nudges.append(
            f"Shri is back after {hours:.0f}h away from this chat. "
            "Suggest /pstack:ketchup to catch up on what changed and what waits on him."
        )

    # A correction corrects something done earlier in this chat, so a chat's first prompt never counts.
    cls = classify(text) if session["prompts"] > 0 else None
    if cls:
        with log.open("a") as f:
            f.write(json.dumps({"ts": now, "repo": repo, "class": cls, "prompt": event.get("prompt", "")[:200]}) + "\n")
        count, latest = recent_corrections(log, repo, cls, now)
        if count >= 2 and cls not in session["nudged"]:
            session["nudged"].append(cls)
            nudges.append(
                f"The '{cls}' correction has come up {count} times in this repo in the last 14 days "
                f"(latest: {latest!r}). Suggest /pstack:correct to turn it into a check."
            )

    session["last"] = now
    session["prompts"] += 1
    sessions[session_id] = session
    write_json(state_path, sessions)

    if nudges:
        context = "\n".join(f"shhtack nudge: {n} Mention it in one line; don't run it." for n in nudges)
        print(json.dumps({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": context}}))


if __name__ == "__main__":
    main()
