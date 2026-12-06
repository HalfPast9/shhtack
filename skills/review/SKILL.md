---
name: review
description: "shhtack's adversarial review: three new reviewers try to break a change or design, and only findings a run proves survive. Use when shhri-mode calls for a review (before asking Shri to merge a PR that touches shhtack's hooks or guards, or a safety function), or when Shri says review, interrogate, tear this apart, stress test it or find blind spots. Replaces pstack's interrogate."
---

<!-- Adapted from pstack 0.15.51 skills/interrogate/SKILL.md and skills/arena/SKILL.md. Copyright (c) 2026 Lauren Tan, MIT License; see NOTICE. -->

# Review

Reviewers try to break a change. A finding survives only when a run proves it. The review reports findings and keeps their repros. Fixes go to the PR's fix owner, after shhri-mode's merit check.

## Frame

- **Scope**: what Shri names, else the PR's diff from its merge base with the base branch. A middle round's scope is the last round's fix commits (Finish line). For uncommitted work, copy the working tree into the review's own clone (Build once), never into a shared build.
- **Intent**: restate it from Shri's message, the commits and the PR description (pstack's `in-your-own-words`). Ask Shri when it's unclear.
- **Rules that must keep holding**: from the PR's Owner notes, when it has them.
- **Corpus**: `/var/tmp/review/<repo>-<pr>/`. `cases/round-<n>/` holds every earlier round's repro scripts. Each takes the build's path as its first argument and exits non-zero while its finding reproduces. Cases are permanent: every later round reruns them all. Make the folder in round 1.

## Build once

Make one clone at the PR head (with the uncommitted work copied in, when the scope has any) and one release build through `shhtack-run`, under the corpus folder, and give reviewers its path to use read-only. Reviewers don't clone or build. Each keeps its own scratch repos, data and fake tools under `/var/tmp/review/<repo>-<pr>/scratch/<round>-<seat>/`.

## Fan out

Every round spawns three new `shhtack:shhri-agent` reviewers in one message, with model and effort per seat from the `interrogate reviewers` line (shhri-mode, Agents). A reviewer is never the fix owner or an earlier round's reviewer. Give each the scope, the intent, the rules, the fix-round commits from the Owner notes (for the fix-induced tag), the build path, the corpus path, its scratch path and this brief:

> First run every case in the corpus against the build. Each one that exits non-zero is a regression: report it first. Then break this change. Prove each finding with a run against the real code: a failing test, a repro script, or command output that shows the wrong behavior. For a design, prototype it or probe the current tree. Save each repro as a script in your scratch folder that takes the build path as its first argument and exits non-zero while the finding reproduces. Report each finding with a title, the exact command, the output it printed, the output the intent requires, and these tags:
>
> - **severity**: high (breaks a rule the change exists to hold, or loses data), medium (wrong behavior a user could hit), low (wrong only on contrived input, or cosmetic);
> - **realistic input**: y or n, with the input;
> - **introduced or pre-existing**: run the repro against main;
> - **fix-induced**: y or n, from `git blame` on the lines at fault: did an earlier fix round's commit write them;
> - **proposed fix**: the smallest change, and whether it's right: what it could break. It is for the lead's merit check only.
>
> Leave out anything you did not run. That covers style, naming, structure, and risks that need a future change to matter. No findings is a valid result. Keep your report under 60 lines.

## Verify

Rerun each finding's command yourself. Keep it when the output shows the failure and the failure breaks the intent. A finding you would not keep is a disagreement with its reviewer over whether it is real: it blocks the merge when the reviewer's tags would block it (Finish line), and otherwise goes to Shri as an open item with your reasoning. It never ends as only a count. Merge findings that share a root cause.

## Hand off

The moment verification ends, run shhri-mode's merit check on each kept finding. Copy the repro of each finding that passes into `cases/round-<n>/`; a finding that fails it goes to Shri and stays out of the corpus. Send the passing findings to the PR's fix owner with SendMessage, or to a new owner when the PR has none. Each goes with its repro and tags, never with the reviewer's proposed fix: the owner finds the fix. Log the round (shhri-mode, Leading fix rounds).

## Finish line

Shri adopted this on 2026-12-06 ([decision](https://github.com/HalfPast9/shhtack/pull/33#issuecomment-7460670982)).

**What blocks the merge:**
- in safety code, any finding the PR introduced;
- elsewhere, an introduced finding rated medium or higher;
- any finding where the reviewer and the lead disagree in a way that changes whether it blocks: over whether it is real (it reproduces and breaks the intent, Verify), introduced or pre-existing, severity, realistic input, or whether the code is safety code.

**Safety code** is:
- the guards: `src/hooks/no_merge.rs`, `no_attribution.rs`, `heavy_commands.rs`, `src/shell.rs`, and the fail-closed crash handler in `src/main.rs`;
- `bin/shhtack-hook` and `bin/shhtack-run`, and their tests (`tests/launcher.rs`, `run.rs`, `slice.rs`, `shim.rs`);
- the critical-block path in `src/hooks/session_start.rs` and its tests (`the_read_first_line_and_critical_block_fit_the_preview`, `a_mode_without_well_formed_markers_goes_out_whole`).

**Findings that don't block.** Every finding that passes the merit check is fixed in the PR. Those that don't block (pre-existing ones, and lows outside safety code) never hold up the merge. Any still open at merge go under the PR's Known gaps. There are no follow-up PRs.

**Rounds:**
- Round 1 is a full review of the scope.
- A middle round reviews the last round's fix commits, plus the full corpus.
- The last round before merge, once no blocker is open, is a full review by new reviewers. A blocker it finds starts another round.
- After round 3, step back with pstack's architect: redesign the change or split the PR.

**Merit check depth.** The lead reruns every finding and rates it on the same tags as the reviewer. For a low, it runs the reviewer's repro script as it is. A blocker gets a full reproduction.

**Who found it.** Tag every finding with who found it: a reviewer, or the lead's own attacks on the change during the review. If after 3 rounds the lead's attacks found nothing the reviewers missed, the lead stops attacking in middle rounds. Final reviews keep them. This covers only the lead's attacks. Its checks on each fix (shhri-mode's Leading fix rounds, step 3) run after every fix round and are never dropped.

## Output

- **Intent**: the restatement.
- **Corpus**: the cases rerun, and each that failed.
- **Findings**: for each, the command, its output, how it breaks the intent, its tags, who found it (the lead or which reviewers), and whether it blocks the merge (Finish line). Say "no verified findings" when none survive.
- **Not kept**: each finding the lead would not keep at Verify, with the reviewer, why, and whether it blocks or went to Shri as an open item.
