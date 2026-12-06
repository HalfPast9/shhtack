# Known gaps

Non-blocking findings that were recorded instead of fixed. Each entry says where it was found.

## prompt_nudges

- **After an upgrade from main, a loop that was already running counts as presence once.** Main keeps no `commands/` file, so the loop's first firing after the upgrade looks like a new command line and resets the away clock (`last`). If Shri then comes back after 3h or more, his next prompt gets no catch-up nudge. From then on the line is recorded and its firings leave the clock alone. Found in PR #21's final review (N5, https://github.com/HalfPast9/shhtack/pull/21#issuecomment-7465873864). Not fixed because a fix needs a migration mechanism.
