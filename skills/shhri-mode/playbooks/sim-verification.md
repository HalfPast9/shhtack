### Sim verification

**You own this task. The sim run is the proof, not the diff.** Triggers on any change to firmware, ROS nodes, the estimator, the simulator or a link protocol, and on any claim about how the robot behaves. The run on the base commit is what makes the head run mean something: without it, a passing number can't be told apart from one that was always passing.

Every heavy step (image builds, sims, nx targets, Monte Carlo) runs through `shhtack-run`, one at a time.

1. **Name the claim and its surface.** Write one sentence: what behaviour changes, and what observable would show it (a pose, a stop time, an error metric, a log line). Then find the surface that exercises it, in this order:
   - the repo's verification skill: `.claude/skills/verify-*/SKILL.md` (arc: `verify-sim`, the Gazebo sim through the ground-station protocol). Read it and its `features/` map; use the feature recipe that covers the claim.
   - the repo's sim and test targets, through its runner:

     | Repo | Sim | Tests that run code in a sim |
     | --- | --- | --- |
     | arc-monorepo | `verify-sim` (Gazebo, `simulator/`) | `npx nx test firmware-in-loop`, `npx nx test sync-mcu` (native_sim), `npx nx test ros` |
     | genocide-hackathon | `just sim <scenario>`, `just replay <mcap>` | `just eval <scenario> <runs>` (Monte Carlo), `just qa` |

   - none of these reaches the claim: say so, and propose `/pstack:create-verification-skill` or a new feature recipe. Don't claim the change verified on a surface that doesn't exercise it.

2. **Baseline on the base commit.** `git worktree add` the merge base (`git merge-base origin/main HEAD`) in scratch space, and run the exact recipe there: same scenario, seed, parameters, track. Keep its evidence. A verify skill that isn't committed (arc's `.claude/` is gitignored) isn't in the new worktree: copy it in, the same version for base and head. When the behaviour is new and the base can't run the recipe at all, record that run failing: that is the baseline.

3. **Run the head.** Same recipe, same inputs, on the change. One sim per machine (fixed ports and container names): finish and clean up the baseline first. For a noisy metric (Monte Carlo, sensor noise), run enough seeds that the difference is bigger than the spread between seeds, and report the spread.

4. **Compare.** Put base and head side by side, per metric. The claimed difference shows up, and nothing else moved beyond the spread. An unexplained change in a metric you didn't mean to touch is a finding: investigate it or report it, never average it away. Check the run was valid: real-time factor near 1 (arc's `rtf`), no dropped frames or killed jobs (exit 137). A starved run proves nothing about timing.

5. **Run the repo's tests for the affected projects** through its runner (arc: `npx nx affected -t test check`; genocide: `just qa`). Code outside the runner's projects needs its own tests run too: arc's `simulator/` isn't an nx project, so run its pytest in the image `run.sh` builds (`simulator/README.md`, Tests). They show branch behaviour; the sim comparison shows the claim. Both pass, or it isn't done.

6. **Keep the evidence, clean up the instances.** Evidence lives outside the worktrees (arc: `~/.local/state/arc-verify/runs/`), named by commit. Keep each step's stderr next to its summary: a step that crashes writes no summary, and its exit code alone doesn't say why. Run the verify skill's cleanup after every run, failed ones too, and remove the baseline worktree.

7. Run **Opening a PR**. The description carries the base-vs-head table and where the evidence lives.

**Reply:** the claim, the surface and recipe used, the base-vs-head table (measured), the tests run, and what the sim doesn't stand in for. A sim result is never "verified on the car" or "on the board": name the gap, such as real sensor noise, timing on the target, hardware the sim leaves out.
