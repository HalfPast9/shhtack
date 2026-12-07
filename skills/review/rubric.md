# Finding severity rubric

Rate a finding's impact, given how it is triggered. Introduced or pre-existing doesn't change severity, only where the finding goes (the review skill's Finish line). Split a finding that bundles several triggers into one row per trigger, and rate each row by its own trigger.

## Base level

- **Critical**: a guard (`no_merge`, `no_attribution`, `heavy_commands`) allows a command it exists to deny, or the compute cap (`shhtack-run`, `heavy_commands`) is bypassed, on a command an agent plausibly writes in normal work, in a default setup. Also: data loss, or a real push, merge or approve.
- **High**: a guard allow or cap bypass that needs an unusual but non-adversarial input or state. Also: a hook that can crash or freeze the machine, or a total lockout of guarded commands in Shri's live checkout or the default install that doesn't clear by itself.
- **Medium**: a guard false-deny of everyday commands in a default setup (fail-closed, recoverable); a lockout that clears without action, or needs an uncommon setup; a regression against main in a common flow of a non-safety hook, such as a wrong nudge on an everyday prompt; a test gap whose surviving mutant would let a safety regression pass CI; a test or verify tool that reports a wrong result on a common use.
- **Low**: anything that needs an unrealistic or hand-made input or state (127-deep nesting, invalid UTF-8, a hand-written state file, commands over 8 MB); a setup not used here (no `timeout`, a read-only root, a quote in a path, `CDPATH` set); a nudge that fires late, once or not at all; cosmetic text; a gap in a non-safety helper's input checks; a test gap in non-safety code.

A "working repair" is one the deny message prints that works when Shri runs it in a terminal. Safety code is the list in the review skill's Finish line. `prompt_nudges` (except its shared injected list, which is safety code by [Shri's decision on #38](https://github.com/HalfPast9/shhtack/pull/38#issuecomment-7466853009)), the status line, the verify skill and its selftest are not safety code.

## Modifiers

These follow Chromium's severity guidelines:

- An unusual or unlikely trigger: one level down.
- A trigger only by a deliberate write or deliberate evasion (hand-crafted shell to dodge a guard, forged mtimes, deliberately emptied files): two levels down. Shri's policy lists deliberate-evasion shapes as known gaps.
- An implausible trigger: Low.
- Affecting only some setups is not a mitigation by itself, unless that setup isn't used here.

## Realistic

"y" if Shri or an agent plausibly hits it in normal work, else "n". A rare but possible trigger is "n" and takes the one-level-down modifier. A test gap has no realistic tag.
