"""SessionStart: put shhri-mode in context on startup, resume, clear and compact."""
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODE = ROOT / "skills" / "shhri-mode" / "SKILL.md"


def strip_frontmatter(text):
    if text.startswith("---\n"):
        end = text.find("\n---\n", 4)
        if end != -1:
            return text[end + 5 :]
    return text


def poteto_mode_path():
    installed = Path.home() / ".claude" / "plugins" / "installed_plugins.json"
    try:
        entries = json.loads(installed.read_text())["plugins"]["pstack@cursor-plugins"]
        path = Path(entries[0]["installPath"]) / "skills" / "poteto-mode" / "SKILL.md"
    except (OSError, ValueError, KeyError, IndexError, TypeError):
        return None
    return path if path.is_file() else None


def main():
    try:
        event = json.load(sys.stdin)
    except ValueError:
        event = {}
    source = event.get("source", "startup")
    poteto = poteto_mode_path()
    header = (
        f"shhri-mode is loaded (shhtack SessionStart hook, source: {source}). "
        "Follow it for this whole session.\n"
        f"pstack poteto-mode: {poteto or 'not installed'}\n"
        f"shhtack-run (capped wrapper for heavy commands): {ROOT / 'bin' / 'shhtack-run'}\n"
        f"shhtack playbooks: {MODE.parent / 'playbooks'}\n"
    )
    context = header + strip_frontmatter(MODE.read_text())
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": context}}))


if __name__ == "__main__":
    main()
