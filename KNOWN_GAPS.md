# Known gaps

Non-blocking findings that were not fixed in their PR (`shhtack:review`'s Finish line). Each line names the PR that found it.

- The read-first line in the context hooks is followed unevenly: haiku leads read `SKILL.md` first in 1 of 6 runs, `general-purpose` subagents ignore the line, and Explore reads it after a Glob. The critical block covers the preview instead. (#33)
- shhri-mode's Spending tokens section ends past the 2,000-character hook preview. (#33)
- Teammates are untested (`claude -p` can't start one), and the hooks can't tell a teammate apart. (#33)
- Compaction is tested only at the hook level, with `source: compact`. (#33)
- An unreadable `skills/shhri-mode/SKILL.md` gives no hook output at all. (#33, pre-existing)
- `skills/shhri-mode/agent-rules.md`'s stop-list and never-merge lines aren't pinned by a test; the critical block and `agents/shhri-agent.md` are. (#33)
- A paragraph in shhri-mode's `SKILL.md` outside the critical markers that contradicts the block passes the tests. (#33)
- `agents/shhri-agent.md`'s frontmatter description isn't pinned; its body is. (#33)
- The `no_merge` guard can't tell a merge request relayed in a brief from Shri's own message. The merge rule's text is the guard. (#33, pre-existing)
