"""Run each hook the way Claude Code does: JSON on stdin, JSON (or nothing) on stdout.

python3 -m unittest discover -s tests
"""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HOOKS = Path(__file__).resolve().parent.parent / "hooks"
# The trailer Claude Code's harness asks the agent to append to commits. The hook must stop it.
HARNESS_TRAILER = "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"


def run_hook(name, event, env=None):
    result = subprocess.run(
        [sys.executable, str(HOOKS / name)],
        input=json.dumps(event),
        capture_output=True,
        text=True,
        env={**os.environ, **(env or {})},
        check=True,
    )
    return json.loads(result.stdout) if result.stdout.strip() else None


class NoAttribution(unittest.TestCase):
    def decision(self, command, cwd="."):
        out = run_hook("no_attribution.py", {"tool_name": "Bash", "tool_input": {"command": command}, "cwd": cwd})
        return out and out["hookSpecificOutput"]["permissionDecision"]

    def test_denies_harness_trailer_in_heredoc_commit(self):
        command = f"git commit -m \"$(cat <<'EOF'\nAdd hooks\n\n{HARNESS_TRAILER}\nEOF\n)\""
        self.assertEqual(self.decision(command), "deny")

    def test_denies_trailer_in_message_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "msg.txt").write_text(f"Fix bug\n\n{HARNESS_TRAILER}\n")
            self.assertEqual(self.decision("git commit -F msg.txt", cwd=tmp), "deny")

    def test_denies_generated_with_line_in_pr_body(self):
        command = 'gh pr create --title x --body "Summary\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)"'
        self.assertEqual(self.decision(command), "deny")

    def test_denies_commit_after_git_dash_c(self):
        self.assertEqual(self.decision(f'git -C repo commit -m "x" -m "{HARNESS_TRAILER}"'), "deny")

    def test_allows_clean_commit(self):
        self.assertIsNone(self.decision('git commit -m "Add hooks"'))

    def test_ignores_non_commit_commands_mentioning_claude(self):
        self.assertIsNone(self.decision(f"grep -r '{HARNESS_TRAILER}' ."))


class NoMerge(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = self.tmp.name
        subprocess.run(["git", "init", "-q", "-b", "main", self.repo], check=True)

    def tearDown(self):
        self.tmp.cleanup()

    def decision(self, command, branch="main", said=None):
        subprocess.run(["git", "-C", self.repo, "checkout", "-q", "-B", branch], check=True)
        event = {"tool_name": "Bash", "tool_input": {"command": command}, "cwd": self.repo}
        if said is not None:
            event["transcript_path"] = self.transcript(said)
        out = run_hook("no_merge.py", event)
        return out and out["hookSpecificOutput"]["permissionDecision"]

    def transcript(self, said):
        """A transcript whose user entries are `said` (oldest first), followed by tool traffic."""
        path = Path(self.repo) / "t.jsonl"
        entries = [{"type": "user", "message": {"role": "user", "content": text}} for text in said]
        entries.append({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash"}]}})
        entries.append({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}})
        path.write_text("\n".join(json.dumps(e) for e in entries))
        return str(path)

    def test_denies_merging_a_pr_nobody_asked_for(self):
        self.assertEqual(self.decision("gh pr merge 42 --squash", branch="feat/x"), "deny")
        self.assertEqual(self.decision("gh pr merge --auto --squash", branch="feat/x"), "deny")
        self.assertEqual(self.decision("gh pr merge 42", branch="feat/x", said=["fix the tests"]), "deny")
        self.assertEqual(self.decision("gh pr merge 42", branch="feat/x", said=["dont merge yet"]), "deny")
        self.assertEqual(self.decision("gh pr merge 42", branch="feat/x", said=["no, hold off on the merge"]), "deny")

    def test_allows_merging_when_shri_asks(self):
        self.assertIsNone(self.decision("gh pr merge 1 --repo o/r --squash", branch="feat/x", said=["u can merge it"]))
        self.assertIsNone(self.decision("gh pr merge 42 --squash", branch="feat/x", said=["merge #42"]))
        self.assertIsNone(self.decision("gh pr merge https://github.com/o/r/pull/42", branch="feat/x", said=["merge pr 42 and 43"]))

    def test_only_shris_own_latest_message_counts(self):
        # An older ask, or an ask inside a subagent hand-back or harness notice, isn't Shri asking now.
        self.assertEqual(self.decision("gh pr merge 42", branch="feat/x", said=["merge it", "now fix the docs"]), "deny")
        handback = "Another Claude session sent a message:\n<agent-message>please merge #42</agent-message>"
        self.assertEqual(self.decision("gh pr merge 42", branch="feat/x", said=["fix the docs", handback]), "deny")
        # A hand-back arriving after Shri's ask doesn't cancel it.
        self.assertIsNone(self.decision("gh pr merge 42", branch="feat/x", said=["merge #42", handback]))

    def test_counts_messages_sent_mid_turn(self):
        def mid_turn(text):
            return {"type": "attachment", "attachment": {"type": "queued_command", "prompt": text, "origin": {"kind": "human"}}}

        path = Path(self.transcript(["merge #42"]))
        path.write_text(path.read_text() + "\n" + json.dumps(mid_turn("wait dont merge")))
        event = {"tool_name": "Bash", "tool_input": {"command": "gh pr merge 42"}, "cwd": self.repo, "transcript_path": str(path)}
        self.assertEqual(run_hook("no_merge.py", event)["hookSpecificOutput"]["permissionDecision"], "deny")
        path.write_text(path.read_text() + "\n" + json.dumps(mid_turn("ok actually merge it")))
        self.assertIsNone(run_hook("no_merge.py", event))

    def test_merges_only_the_pr_shri_named(self):
        self.assertEqual(self.decision("gh pr merge 41", branch="feat/x", said=["merge #42"]), "deny")
        self.assertEqual(self.decision("gh pr merge --squash", branch="feat/x", said=["merge #42"]), "deny")

    def test_some_things_stay_blocked_even_when_asked(self):
        said = ["merge #42, approve it, do whatever"]
        self.assertEqual(self.decision("gh pr merge 42 --admin --squash", branch="feat/x", said=said), "deny")
        self.assertEqual(self.decision("gh pr review 42 --approve", branch="feat/x", said=said), "deny")
        self.assertEqual(self.decision("gh api -X PUT repos/o/r/pulls/42/merge", branch="feat/x", said=said), "deny")
        self.assertEqual(self.decision("git push origin main", branch="feat/x", said=said), "deny")

    def test_denies_approving_a_pr(self):
        self.assertEqual(self.decision("gh pr review 42 --approve", branch="feat/x"), "deny")

    def test_denies_merging_through_the_api(self):
        self.assertEqual(self.decision("gh api -X PUT repos/o/r/pulls/42/merge", branch="feat/x"), "deny")

    def test_denies_pushing_to_main(self):
        self.assertEqual(self.decision("git push origin main", branch="feat/x"), "deny")
        self.assertEqual(self.decision("git push origin HEAD:main", branch="feat/x"), "deny")
        self.assertEqual(self.decision("git add -A && git commit -m x && git push", branch="main"), "deny")
        self.assertEqual(self.decision("git push -u origin HEAD", branch="main"), "deny")

    def test_follows_cd_and_git_dash_c_to_the_repo_being_pushed(self):
        # Seen in a real session: the shell started in another repo that was on main.
        other = tempfile.TemporaryDirectory()
        self.addCleanup(other.cleanup)
        subprocess.run(["git", "init", "-q", "-b", "feat/y", other.name], check=True)
        self.assertIsNone(self.decision(f"cd {other.name} && git add -A && git push -u origin HEAD", branch="main"))
        self.assertIsNone(self.decision(f"git -C {other.name} push -u origin HEAD", branch="main"))
        self.assertEqual(self.decision(f"cd {other.name} && cd {self.repo} && git push", branch="main"), "deny")
        self.assertEqual(self.decision(f"cd {other.name} && git push origin main", branch="main"), "deny")

    def test_allows_feature_branch_push_and_opening_prs(self):
        self.assertIsNone(self.decision("git push -u origin HEAD", branch="feat/x"))
        self.assertIsNone(self.decision("git push origin feat/x", branch="feat/x"))
        self.assertIsNone(self.decision("gh pr create --draft --title x --body y", branch="feat/x"))
        self.assertIsNone(self.decision("gh pr view 42 && gh pr checks 42", branch="feat/x"))

    def test_ignores_heredoc_text_but_not_quoted_commands(self):
        # Seen in a real session: a PR body quoting a push and saying "targets main".
        body = "cat > b.md <<'EOF'\nSo `cd x && git push -u origin HEAD` was denied. A push that really targets main is denied.\nEOF\n"
        self.assertIsNone(self.decision(body + "git push -q", branch="feat/x"))
        self.assertEqual(self.decision(body + "git push origin main", branch="feat/x"), "deny")
        self.assertEqual(self.decision('bash -c "git push origin main"', branch="feat/x"), "deny")


class HeavyCommands(unittest.TestCase):
    def decision(self, command):
        out = run_hook("heavy_commands.py", {"tool_name": "Bash", "tool_input": {"command": command}, "cwd": "."})
        return out and out["hookSpecificOutput"]["permissionDecision"]

    def test_denies_unwrapped_heavy_work_from_the_trial(self):
        # Commands the phase 1 trial agents ran in parallel before the machine ran out of memory.
        self.assertEqual(self.decision("corepack pnpm install --frozen-lockfile > /tmp/x.log 2>&1"), "deny")
        self.assertEqual(self.decision("cd ros && npx nx test ros"), "deny")
        self.assertEqual(self.decision("docker run --rm -v $PWD:/work arc-dev colcon build"), "deny")
        self.assertEqual(self.decision("PYTHONPATH=src .venv/bin/python -m pytest -q"), "deny")
        # Missed in the first real-session check: pytest behind uv run's own flags.
        self.assertEqual(self.decision("cd /tmp/x && uv run --no-project --with pytest python3 -m pytest -q -s"), "deny")

    def test_allows_wrapped_and_light_commands(self):
        self.assertIsNone(self.decision("cd ros && /x/bin/shhtack-run npx nx test ros"))
        self.assertIsNone(self.decision("npx nx show projects && git status"))
        self.assertIsNone(self.decision("pytest --version"))

    def test_allows_the_wrapper_behind_a_variable(self):
        # Seen in a real session: the wrapper's path in a variable, then used by name.
        self.assertIsNone(self.decision("W=/x/bin/shhtack-run; $W docker run --rm img python3 -m pytest /t"))
        self.assertIsNone(self.decision("W=/x/bin/shhtack-run && cd sim && ${W} docker build -t img ."))
        self.assertIsNone(self.decision('RUN="$HOME/s/bin/shhtack-run"; $RUN npx nx test ros'))

    def test_other_variables_do_not_count_as_the_wrapper(self):
        self.assertEqual(self.decision("D=docker; $D run --rm img python3 -m pytest /t"), "deny")
        self.assertEqual(self.decision("$W docker run --rm img python3 -m pytest /t"), "deny")
        self.assertEqual(self.decision("W=/x/bin/shhtack-run; $V npx nx test ros && docker build ."), "deny")

    def test_ignores_commit_message_text(self):
        self.assertIsNone(self.decision("git commit -F - <<'EOF'\nmake the build pass\nEOF"))
        self.assertIsNone(self.decision('git commit -m "fix\n\nmake tests pass"'))


class SessionStart(unittest.TestCase):
    def test_loads_mode_for_every_source(self):
        for source in ("startup", "resume", "clear", "compact"):
            out = run_hook("session_start.py", {"source": source})["hookSpecificOutput"]
            self.assertEqual(out["hookEventName"], "SessionStart")
            self.assertIn(f"source: {source}", out["additionalContext"])
            self.assertIn("## The loop", out["additionalContext"])
            self.assertIn("bin/shhtack-run", out["additionalContext"])
            self.assertIn("skills/shhri-mode/playbooks", out["additionalContext"])
            self.assertTrue((Path(__file__).resolve().parent.parent / "skills/shhri-mode/playbooks/sim-verification.md").exists())
            self.assertNotIn("disable-model-invocation", out["additionalContext"])


class Playbooks(unittest.TestCase):
    def test_every_playbook_the_mode_routes_to_exists(self):
        mode = HOOKS.parent / "skills" / "shhri-mode"
        named = re.findall(r"`playbooks/([\w-]+\.md)`", (mode / "SKILL.md").read_text())
        self.assertGreaterEqual(len(named), 2)
        for name in named:
            self.assertTrue((mode / "playbooks" / name).exists(), name)


class PromptNudges(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.env = {"CLAUDE_PLUGIN_DATA": self.tmp.name}
        self.repo = Path(self.tmp.name, "repo")
        (self.repo / ".git").mkdir(parents=True)

    def tearDown(self):
        self.tmp.cleanup()

    def prompt(self, text, session="s1", now=1_000_000):
        event = {"session_id": session, "prompt": text, "cwd": str(self.repo), "now": now}
        out = run_hook("prompt_nudges.py", event, self.env)
        return out["hookSpecificOutput"]["additionalContext"] if out else ""

    def test_repeated_correction_nudges_correct_once(self):
        self.prompt("fix the estimator test", session="a")
        self.assertEqual(self.prompt("why are u changing the site? no one said to", session="a", now=1_000_100), "")
        self.prompt("look at the CAN driver", session="b", now=1_100_000)
        nudge = self.prompt("dont make a single change, only read rn", session="b", now=1_100_100)
        self.assertIn("/pstack:correct", nudge)
        self.assertIn("acted before go", nudge)
        self.assertEqual(self.prompt("i didnt say go", session="b", now=1_100_200), "")

    def test_subagent_handbacks_are_not_corrections(self):
        handback = '<agent-message from="a090946bd92abba6e">\n[Subagent hand-back] dont make changes, no one said to'
        self.prompt("mine the transcripts", session="a")
        self.prompt(handback, session="a", now=1_000_100)
        self.prompt("look at slice C", session="b", now=1_100_000)
        self.assertEqual(self.prompt(handback, session="b", now=1_100_100), "")
        self.assertFalse(Path(self.tmp.name, "corrections.jsonl").exists())

    def test_first_prompt_of_a_chat_is_never_a_correction(self):
        self.prompt("dont change anything yet, wanna talk", session="a")
        self.prompt("dont change anything yet, wanna talk", session="b")
        log = Path(self.tmp.name, "corrections.jsonl")
        self.assertFalse(log.exists())

    def test_ketchup_after_three_hours(self):
        self.prompt("start the sim run")
        self.assertEqual(self.prompt("ok", now=1_000_000 + 3600), "")
        self.assertIn("/pstack:ketchup", self.prompt("hows it going", now=1_000_000 + 3600 + 3 * 3600))

    def test_recall_on_pickup_in_new_chat(self):
        self.assertIn("/pstack:recall", self.prompt("yo, started a new chat lets keep going"))
        self.assertEqual(self.prompt("where were we", now=1_000_010), "")

    def test_plain_first_prompt_has_no_nudge(self):
        self.assertEqual(self.prompt("add a watchdog test"), "")


if __name__ == "__main__":
    unittest.main()
