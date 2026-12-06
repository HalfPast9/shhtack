# Run cap

`bin/shhtack-run <command>` runs heavy agent work inside one systemd slice capped at 85% of RAM and CPU. It waits for room before it starts and puts docker containers in the slice too, so agent work can't take the laptop down. A job that outgrows the cap is killed with exit 137, not the machine.

## Sub-features

- `slice` writes and loads `shhtack-work.slice` with the cap sized from the machine's cores and memory.
- `admit` waits until the slice and the machine have room, 10 s after the last admission while work is running, and admits waiters in arrival order.
- `docker` adds `--cgroup-parent` to every `docker run/create`, through `libexec/shim/docker`.
- `fallback` only nices the command without a systemd user manager.

## How to get to it (user POV)

- An agent runs any build, test, install, sim or docker command. The `heavy_commands` guard makes it go through the wrapper.

## Driving it with verify-shhtack

Preconditions:

- A run is prepped. `doctor` reports a systemd user manager.

- **Cap applied.** Run `<candidate>/bin/shhtack-run systemctl --user show shhtack-work.slice -p MemoryMax -p CPUQuotaPerSecUSec`. The values match 85% of `MemTotal` and of `nproc --all`.
- **Runs inside.** Run `<candidate>/bin/shhtack-run cat /proc/self/cgroup`. The path contains `shhtack-work.slice`.
- **Unit tables.** Run `bin/shhtack-run cargo test --locked --test run --test slice --test shim` in the candidate worktree.

## Gotchas

- Testing the admission wait means filling the machine. Don't: run the unit tests, which fake the cgroup root (`SHHTACK_CGROUP_ROOT`).
- The slice is shared with every agent on the machine. A slow start means other agents are building, not a bug.
