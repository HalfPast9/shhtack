---
name: review
description: "shhtack's adversarial review: three new reviewers try to break a change or design, and only findings a run proves survive. Use when shhri-mode calls for a review (before asking Shri to merge a PR that touches shhtack's hooks or guards, or a safety function), or when Shri wants a change, PR or design attacked (interrogate it, tear it apart, stress test it, find its blind spots). Not for reviewing other work, such as a resume or an essay. Replaces pstack's interrogate."
---

<!-- Adapted from pstack 0.15.51 skills/interrogate/SKILL.md and skills/arena/SKILL.md. Copyright (c) 2026 Lauren Tan, MIT License; see NOTICE. -->

# Review

Reviewers try to break a change. A finding survives only when a run proves it. The review reports findings and keeps their repros. Fixes go to the PR's fix owner, after shhri-mode's merit check.

## Frame

- **Scope**: what Shri names, else the PR's diff from its merge base with the base branch. A middle round's scope is the last round's fix commits (Finish line). For uncommitted work, copy the working tree into the review's own clone (Build once), never into a shared build.
- **Intent**: restate it from Shri's message, the commits and the PR description (pstack's `in-your-own-words`). Ask Shri when it's unclear.
- **Done when**: the PR's comment titled "Done when (approved by Shri" (shhri-mode, The loop). Findings outside it are non-blockers unless they meet the safety bar (Finish line).
- **Rules that must keep holding**: from the PR's Owner notes, when it has them.
- **Corpus**: `/var/tmp/review/<repo>-<pr>/`. `cases/round-<n>/` holds every earlier round's repro scripts. Each takes the build's path as its first argument and exits non-zero while its finding reproduces. Cases are permanent: every later round reruns them all. Make the folder in round 1.

## Build once

Make one clone at the PR head (with the uncommitted work copied in, when the scope has any) and one release build through `shhtack-run`, under the corpus folder. Give each reviewer a read-only copy of the tree (`git archive`) in its own folder, `/var/tmp/review/<repo>-<pr>/scratch/<round>-<seat>/`, and the build's path. Reviewers may run that binary but never write into the lead's folders. Their tests and repro scripts run from their own copy and scratch, through `shhtack-run`.

## Fan out

Every round spawns three new `shhtack:shhri-agent` reviewers in one message, with model and effort per seat from the `interrogate reviewers` line (shhri-mode, Agents). A reviewer is never the fix owner or an earlier round's reviewer. Give each the scope, the intent, the Done when, this file's Finish line, the rules, the fix-round commits from the Owner notes (for the fix-induced tag), the build path, the corpus path, its scratch path and this brief:

> First run every case in the corpus against the build. Each one that exits non-zero is a regression: report it first. Then break this change. Prove each finding with a run against the real code: a failing test, a repro script, or command output that shows the wrong behavior. For a design, prototype it or probe the current tree. Save each repro as a script in your scratch folder that takes the build path as its first argument and exits non-zero while the finding reproduces. Report each finding with a title, the exact command, the output it printed, the output the intent requires, and these tags:
>
> - **blocker or non-blocker**, and why (Finish line);
> - **severity**: Critical, High, Medium or Low, per `rubric.md` beside this file;
> - **realistic**: y or n, with the input;
> - **introduced or pre-existing**: run the repro against main;
> - **fix-induced**: y or n, from `git blame` on the lines at fault: did an earlier fix round's commit write them;
> - **what must be true**: the behavior the intent requires, not a patch.
>
> Leave out anything you did not run. That covers style, naming, structure, and risks that need a future change to matter. No findings is a valid result. Keep your report under 60 lines.

## Verify

Rerun each finding's command yourself. Keep it when the output shows the failure and the failure breaks the intent. A finding you would not keep is a disagreement with its reviewer over whether it is real: it blocks the merge when the reviewer's tags would block it (Finish line), and otherwise goes to Shri as an open item with your reasoning. It never ends as only a count. Merge findings that share a root cause.

## Hand off

The moment verification ends, run shhri-mode's merit check on each kept finding. Copy the repro of each finding that passes into `cases/round-<n>/`; a finding that fails it goes to Shri and stays out of the corpus. Send the passing findings to the PR's fix owner with SendMessage, or to a new owner when the PR has none. Each goes with its repro, tags and what must be true, never a patch: the owner designs the fix. Log the round (shhri-mode, Leading fix rounds).

## Finish line

Shri decided this on 2026-12-06 ([1](https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7460670982), [2](https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7462425410), [3](https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7465113826)).

**Safety code:**
- the guards: `src/hooks/no_merge.rs`, `no_attribution.rs`, `heavy_commands.rs`, `src/shell.rs`, and the fail-closed crash handler in `src/main.rs`;
- `bin/shhtack-hook` and `bin/shhtack-run`;
- the critical-block path in `src/hooks/session_start.rs` and its preview test;
- the never-merge pin test in `tests/context.rs`;
- `prompt_nudges`' shared injected list (`INJECTED_TAGS`, `INJECTED_TEXTS` and `injected` in `src/hooks/prompt_nudges.rs`), which `no_merge` reads after #38 ([decided by Shri](https://github.com/HalfPast9/shhtack/pull/38#issuecomment-7466853009));
- the tests of all of the above.

**What blocks the merge:**
- In safety code, a finding the PR introduced blocks if it can let something through (a guard allows what it should deny, the cap admits past a gate, or a test gap whose surviving mutant would fail open) or if it is realistic. A finding that only over-blocks on an unrealistic, hand-made input does not.
- Elsewhere, an introduced finding blocks when it is Medium or higher on `rubric.md`.
- Any disagreement between the reviewer and the lead that changes the block decision blocks: over whether it is real (it reproduces and breaks the intent, Verify), introduced or pre-existing, severity, realistic, or whether the code is safety code.

**Non-blockers** (pre-existing, or below the bar). Every finding that passes the merit check is fixed in the PR if it blocks, or if it is small and stays inside code the PR already touches. Record every other one in the repo's `KNOWN_GAPS.md` (the first PR to merge creates it) and in the PR's Known gaps. Never build a new mechanism to answer a non-blocker.

**Rounds:**
- Round 1 is a full review.
- A middle round covers the last round's fix commits, plus the full corpus.
- The last round before merge is always a full review by new reviewers.
- After round 3, if a blocker is still open, step back. Run pstack's architect and consider, in order: (1) cut scope (drop the part and list it as a known gap), (2) split, (3) redesign. Pick the smallest option that meets the Done when.

**Merit check depth.** The lead reruns every finding and rates it on the same tags as the reviewer. For a Low, it runs the reviewer's repro script as it is. A blocker gets a full reproduction.

**Who found it.** Tag every finding with who found it: the lead or which reviewer. The lead keeps its own attacks for now. Shri will decide on dropping them after more data.

## Output

- **Intent**: the restatement.
- **Corpus**: the cases rerun, and each that failed.
- **Findings**: for each, the command, its output, how it breaks the intent, its tags, who found it (the lead or which reviewers), and whether it blocks the merge (Finish line). Say "no verified findings" when none survive.
- **Not kept**: each finding the lead would not keep at Verify, with the reviewer, why, and whether it blocks or went to Shri as an open item.
