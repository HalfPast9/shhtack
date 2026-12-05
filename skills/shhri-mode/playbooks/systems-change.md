### Systems change

**You own the change. `systems/` is the record other people build from: every ID resolves, every number has a parent, and no decision is made in passing.** Triggers on any edit under `systems/` (arc-monorepo, genocide-hackathon): requirements, ICDs, ADRs, budgets, risks, BOM, verification, handoff and review files. The repo's own rules are the bar; this playbook is the order to apply them in and how to prove it.

The rules live in the repo: arc's `AGENTS.md` ("Rules for `systems/`"), `systems/README.md` (IDs, rules, status values) and `systems/adr/README.md`; genocide's `AGENTS.md` ("Rules"), `systems/README.md` and `systems/quality.md`. Read them first, every time: they change.

1. **Name the change and sort it.** One sentence: what changes, in which file, and which IDs it touches. Then sort it:
   - It aligns a doc with a decision already recorded (an ADR, a requirement, an ICD): do it, and cite that record.
   - It needs a new value, part, approach or target: it isn't yours to pick. Step 5.
   - It changes what an accepted ADR decided: step 4.

2. **Look up every ID before you cite it.** For each ID you write, existing or new, confirm it's defined, what it says and its status:
   - arc: `node tools/systems-ids.mts SYS-04 RSK-09 ADR-0015` prints each one's definition, title, status and the files that mention it; it exits 1 and prints `not defined:` for an ID that doesn't exist. It only knows `SYS`, `LIM`, `RSK`, `E` and `ADR`. Check `ICD-<name>` against the file in `icd/` by hand; subsystem prefixes (`PWR-`, `DRV-`…) have no home file yet, so don't cite one.
   - genocide: no lookup tool. Grep the ID's home file (`REQ` in `requirements.md`, `ASM` in `assumptions.md`, `UC` in `use-cases.md`, `RSK` in `risks.md`, `ADR` in `adr/`).
   - Cite what's current: a `Deleted` requirement or a `Superseded` ADR is cited only as history, next to its successor. A new ID takes the next unused number in its home file, counting `Deleted` rows.

3. **Trace every value up; keep unknowns unknown.** Each number you add names its parent requirement (arc `SYS`, genocide `REQ`) next to it, with a unit. No parent: don't hide it. arc lists such values under "Spec items with no parent yet" in `requirements/system.md`; elsewhere, flag it as an open question (step 5). An unknown is `TBD`, a proposed value `TBC`, and either one says who settles it and what it waits on. Before moving on, grep your added lines for `about|around|approximately|roughly`: none may describe a value.

4. **Supersede accepted decisions; never edit them.** If the change alters what an accepted ADR decided, write a new ADR from `adr/0000-template.md` at the next number and record the link on both sides plus the index row, as the repo's rules say. On an accepted ADR, only its status line changes. An amendment (arc's `Amends:` / "amended by") is recorded on both sides by hand: the checker doesn't check amendments. An ADR an agent writes is `Proposed`, with the owner as decider: a recommendation is labelled one (arc ADR-0022 and ADR-0023 are the pattern).

5. **Record open questions instead of deciding.** When the change needs a choice the owner hasn't made, write it down where the repo keeps open items: the document's own "Open questions" / "Open issues" section, the handoff tables (arc `handoff/*.md`: question, recommendation, who decides, what it blocks), or a `needs-decision` issue (arc indexes every issue in #110; posting it follows shhri-mode's stop list). Each one states the question, the options known, your recommendation labelled as one, who decides and what it blocks. Never fill it with your pick.

6. **Sweep what the change makes stale, in the same change.** For each ID you changed, the lookup's `referencedBy` (arc) or a grep (genocide) lists every file that mentions it: read each one. Also check what sits downstream of `systems/`: the verification plan (a new requirement needs a method and a row), budgets, `architecture.md`, docs pages, code constants and generated code (arc `tools/gen-interfaces.sh`, genocide `just gen` after an ICD schema change). A changed ICD needs both owners' sign-off (arc rule 3; genocide's `icd` label).

7. **Run the repo's check**, through `shhtack-run`, on the final state:
   - arc: `npx nx check systems` (with `--skip-nx-cache` when you need a fresh run). It catches broken links, undefined or duplicate `SYS`/`LIM`/`RSK`/`E`/`ADR` IDs, incomplete ADR headers, one-sided supersession, ADR index mismatches, requirements without a verification method or plan row, and stale "ADRs 0001–00nn" ranges. Touched `libs/systems-model`? Add `npx nx test systems-model`.
   - genocide: `just qa`. It runs lint, tests and a sim smoke run; it does not check `systems/` IDs, links or the ADR index, so steps 2 and 4 rest on your greps there.

8. **Hand-check what the check can't see.** Proven on arc: these pass `nx check systems` while breaking a rule. Check each one on `git diff origin/main -- systems/`:
   - No accepted ADR has a changed line other than its status (an edited decision passes the check).
   - No added value is written as "about" or similar (passes).
   - Every added number names its parent (not checked).
   - Every `ICD-<name>` cited exists in `icd/`, and no subsystem ID is cited (neither is checked).
   - Every amendment is on both sides (not checked).
   - No new value, part or approach appears without an ADR or an open question behind it (only you can see this one).

9. Run **Opening a PR**. Commit scope `systems`; the description links the ADR or issue that justifies a requirement, ICD or budget change, lists the open questions recorded, and names who must sign off.

**Done check:** `npx nx check systems` (arc) or `just qa` (genocide) passes on the final commit, run through `shhtack-run`, and every step 8 hand check is clean on the diff.

**Reply:** the change in a sentence; every ID cited, spelled out with what it is; values added with their parents, `TBD`/`TBC` items with who settles them; open questions recorded and who decides each; files swept; the check's summary line (measured) and the step 8 results; what waits on an owner, as numbered items with a pick.

<!-- Built from: Nygard, "Documenting Architecture Decisions" (https://cognitect.com/blog/2011/11/15/documenting-architecture-decisions); Fowler, "Architecture Decision Record" (https://martinfowler.com/bliki/ArchitectureDecisionRecord.html); MADR 4.0.0 template (https://adr.github.io/madr/); NASA Systems Engineering Handbook, Appendix C, "How to Write a Good Requirement" (https://www.nasa.gov/reference/appendix-c-how-to-write-a-good-requirement), 6.2 "Requirements Management" (https://www.nasa.gov/reference/6-2-requirements-management/) and 6.5 "Configuration Management" (https://www.nasa.gov/reference/6-5-configuration-management/); INCOSE Guide to Writing Requirements v4 rule R7 on vague terms, via Jama Software's summary (https://www.jamasoftware.com/requirements-management-guide/writing-requirements/incose-requirements-writing-guide/), the guide itself not opened; and a throwaway run of `nx check systems` on arc with five planted mistakes. -->
