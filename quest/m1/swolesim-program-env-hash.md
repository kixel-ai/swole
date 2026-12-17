# [S] Stabilize SwoleSim --program env hash across identical runs

## Goal

Identify and eliminate the incidental run-to-run setup input that changes `swole sim --program`'s `env` hash across identical launches on x86_64 Linux, so repeated runs of the same `--program` share one Kixel Quest series (unblocking [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)) while genuine setup input changes still split it.

Non-goals: adding new observation-class digests or diagnostic fields to `--report`; merging historical series based on instruction counts alone; or weakening the measured-read guard or semantic setup observation hashing in `inputs.rs`.

## Plan

Decided 2026-12-17 (`/quest-import`, [#386](https://github.com/kixel-ai/swole/issues/386)):

- ✅ Root-cause fix only, keeping `--report` schema unchanged (rejected: adding new observation-class digests to `--report`).

Implementation guidance:

- **Reproduce and isolate the varying input on x86_64 Linux**:
  - Reproduce with two consecutive `swole sim --program <binary> --report ...` runs from the same directory and environment (matching [#386](https://github.com/kixel-ai/swole/issues/386)'s `bench-moq-c` launch from [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872), or a minimal bracketed C program under `swole sim --program`).
  - Diff the exact `Env` components (`run`, `first`, `build`, `host`) entering `Env::hash()` (`crates/cargo-swole/src/inputs.rs:585-620`) between two identical runs before deciding what to normalize.
  - Inspect concrete suspects in SwoleSim:
    - **Forked child virtual PID (`crates/cargo-swole/src/swolesim/process.rs:109`)**: `fork()` currently assigns `d.launch.pid = unsafe { libc::getpid() } as u64` (the host PID, which changes every launch) rather than a deterministic virtual PID sequence derived from `PID = 4242` (`process.rs:17`). When `sh -c ...` forks to exec the `--program` binary, the child carries a varying host PID across `execve`, which can leak into `/proc/<pid>` observations, `getpid()`-derived paths, or metadata.
    - **Shell `environ` enumeration (`crates/cargo-swole/src/swolesim/observe.rs:201-208, 311-314`; `swolesim/mod.rs:641-652`)**: `sh` scanning or mutating `environ` sets `enumerated = true`, hashing the full `crate::launched(&job.command)` environment array into `environment_arrays` (check whether any per-run variable or alias enters that hash, or whether `sh` triggers it unnecessarily).
    - **Hidden `loader`, `metadata`, or `readlink` observations (`crates/cargo-swole/src/swolesim/dispatch.rs:1475-1492`, `observe.rs:325-428`, `inputs.rs:474-566`)**: entries tagged `loader` or recorded in `inputs.metadata` enter `Env.host` (and therefore `env`) while being omitted from `--report`'s `files`/`variables`, which matches [#386](https://github.com/kixel-ai/swole/issues/386)'s symptom where only `env` differed. Check whether per-launch staging paths (`/tmp/swole-<16 hex>`), descriptor links, or host-varying paths leak into `Trace::host`.
- **Fix only the proven incidental variance**:
  - Eliminate the proven run-to-run incidental input at its source without collapsing any genuine semantic setup input (environment variable value, external file content/metadata, or loaded library change must still produce a different `env` hash even when instruction counts match).
  - Keep `--report` `schema_version` (3) and JSON schema unchanged.
- **Verification**:
  - Add an x86_64 Linux integration test in `crates/cargo-swole/tests/integration/run.rs` running `swole sim --program ... --report ...` twice consecutively and asserting identical `env` hashes (and identical series labels in `--out`), plus a negative control changing a genuine setup input (e.g., an env var or setup file the program reads) and asserting the `env` hash splits even when instruction counts are equal.

## Hosts

- linux - x86_64 Linux SwoleSim execution and `--program` reproduction

## Related

- [Support chdir and fchdir outside measured calls in SwoleSim](/quest/m1/swolesim-chdir.md) - also unblocks [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)
- [Synthesize deterministic sysinfo, capget, and startup queries for CPython and Node in SwoleSim](/quest/m1/swolesim-cpython-node-startup.md) - also unblocks [kixel-ai/rust2#1872](https://github.com/kixel-ai/rust2/pull/1872)

## Closes

- [#386](https://github.com/kixel-ai/swole/issues/386)
