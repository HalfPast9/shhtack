---
name: review
description: "shhtack's adversarial review: three new reviewers try to break a change or design, and only findings a run proves survive. Use when shhri-mode calls for a review (before asking Shri to merge a PR that touches shhtack's hooks or guards, or a safety function), or when Shri says review, interrogate, tear this apart, stress test it or find blind spots. Replaces pstack's interrogate."
---

<!-- Adapted from pstack 0.15.51 skills/interrogate/SKILL.md and skills/arena/SKILL.md. Copyright (c) 2026 Lauren Tan, MIT License; see NOTICE. -->

# Review

Reviewers try to break a change. A finding survives only when a run proves it. The review reports findings and keeps their repros. Fixes go to the PR's fix owner, after shhri-mode's merit check.

## Frame

- **Scope**: what Shri names, else the PR's diff from its merge base with the base branch. For uncommitted work, copy the working tree into the review's own clone (Build once), never into a shared build.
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
> - **proposed fix**: the smallest change, and whether it's right: what it could break.
>
> Leave out anything you did not run. That covers style, naming, structure, and risks that need a future change to matter. No findings is a valid result. Keep your report under 60 lines.

## Verify

Rerun each finding's command yourself. Keep it when the output shows the failure and the failure breaks the intent. Drop the rest, and say why. Merge findings that share a root cause.

## Hand off

The moment verification ends, run shhri-mode's merit check on each kept finding. Copy the repro of each finding that passes into `cases/round-<n>/`; a finding that fails it goes to Shri and stays out of the corpus. Send the passing findings to the PR's fix owner with SendMessage, or to a new owner when the PR has none. Log the round (shhri-mode, Leading fix rounds).

## Finish line

Rounds repeat until one ends with no verified findings. Every finding that passes the merit check is fixed in the PR, pre-existing and low ones included: no severity floor and no round cap. Shri deferred anything more on 2026-12-06. A finish line goes in this section and nowhere else.

## Output

- **Intent**: the restatement.
- **Corpus**: the cases rerun, and each that failed.
- **Findings**: for each, the command, its output, how it breaks the intent, its tags, and the reviewers that found it. Say "no verified findings" when none survive.
- **Dropped**: for each reviewer, the count of dropped findings and why.
