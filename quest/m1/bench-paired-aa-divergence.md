# [M] Eliminate paired bench build and launch bias on identical sources

## Goal

Paired `swole bench <base>` eliminates swole-caused build-path and launch differences between base and head on identical sources, reproducing the `moq-dev/kodecs` `kodecs-opus/celt-*` A/A divergence (+2.2% to +2.4% with tight intervals while `libopus-1.6.1-simd/*` in the same binary stayed near 0%) and fixing any path-dependent build or launch disparity swole introduces without changing the 2% per-case verdict rule.

Non-goals: restoring the removed A/A noise-floor calibration or suite-wide multiple-testing correction from before [kixel-ai/swole#324](https://github.com/kixel-ai/swole/pull/324); widening the 2% practical cutoff; or guaranteeing zero noisy single-case outliers on shared GitHub-hosted VMs without downstream sharding/confirmation.

## Plan

Decided 2026-12-13 (maintainer, `/quest-import`, [#370](https://github.com/kixel-ai/swole/issues/370)): ✅ reproduce the hosted A/A divergence on the Opus cases and eliminate path-dependent build or launch differences between base and head in paired `bench`, keeping the 2% verdict rule unchanged (rejected: widening the cutoff or restoring suite-level verdict machinery; closing without investigating the per-build shift).

Implementation guidance:

- Isolate the bias first on the two tight `kodecs-opus/celt-*` cases (`kodecs-opus-harness/benches/opus.rs::decode[kodecs-opus/celt-auto]` and `decode[kodecs-opus/celt-fb-stereo/24k]`) beside a near-zero `libopus-1.6.1-simd/*` control from the same harness on `ubuntu-latest` (or a matching Linux x86_64 host):
  1. Pair one built executable against itself through `swole bench`'s normal launch path (padded env, fresh copies, 4 replicas). Because `swole bench <base>` currently always checks out and builds the base in compare's worktree and runs each side in its own package directory, separate the launch effect from the build effect using a temporary test/reproduction hook (or copying the same built binary into both sides) rather than plain `swole bench HEAD`, noting that the two sides' working directories also differ.
  2. Build the same revision independently under compare's worktree (`~/.cache/swole/...`) and the working checkout, compare the two binaries' `.text`/`.rodata`/linked inputs (note `swole bench` currently builds base in `Checkout::dir` with `--target-dir=<worktree>/target` and head in `.`, unlike `swole sim <base>` which builds both sides in one worktree, so unremapped paths like `env!("CARGO_MANIFEST_DIR")`, `OUT_DIR`, or `cc` build-script outputs can differ), and swap which build is treated as head to confirm whether the shift follows the build or the launch.
- Eliminate every swole-caused divergence the diagnosis uncovers:
  - If the shift follows the two-directory build, unify how paired `bench` builds base and head (for example, building both in the same worktree path while staging base's benchmark executables and preserving each side's runtime fixtures and launch environment, or normalizing remaining unremapped build paths) so identical sources produce matching timed code and `.rodata` layout.
  - If the shift follows the launch path (such as differing `CARGO_MANIFEST_DIR`, working directory, or launch environment between base and head), fix the launch disparity while preserving `bench`'s padded stack alignment and per-replica executable copies.
  - If any remaining shift persists after swole's build paths and launch environment match (for example, compiler or linker nondeterminism outside swole's control), record the measurements and file a follow-up rather than altering the 2% verdict rule.
- Add an automated test verifying the fixed path/launch invariant, and validate on a complete hosted A/A run of `moq-dev/kodecs`'s matrix (every case once, no timed-out shards) plus an injected slowdown control so [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177) can re-test gating once swole ships the fix.

## Closes

- [#370](https://github.com/kixel-ai/swole/issues/370)
