# [M] Delete remote sim_cache and local sim result caching, keeping measured-read guard and setup-read series hashing

## Goal

Delete remote `mbx-cache` `sim` result caching (`crates/cargo-swole/src/sim_cache.rs`) and local `sim` result caching (`~/.cache/swole/results`, `sim`'s `--no-cache`, `crates/cargo-swole/src/reuse.rs`, `stat.rs`, and `statx`/mount-ID replay in `inputs.rs` and `trace.rs`), keeping only the measured-read guard (failing an exact `sim` run if `getenv`, file opens/stats, or `getcwd` occur inside `swole_measuring`) plus lightweight setup-read series hashing (so setup env/host-path differences still split `sim` series per `AGENTS.md`), while keeping `task_cache.rs`, `mbx.rs`, and the small Cargo/loader helpers used by surviving callers intact.

Non-goals: removing `swole test`'s own `mbx-cache` integration (stays frozen until `retire-swole-test` deletes `swole test`, `task_cache.rs`, and `mbx.rs` together); relaxing `AGENTS.md`'s rule that a measured call reading host env, files, or `getcwd` fails an exact `sim` run or that setup inputs capable of moving a count split the series.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan` and round-1 review):

- ✅ Delete remote `sim_cache.rs` and `quest/m1/sim-cache-build-script-chmod.md`, and drop local `sim` result caching (`~/.cache/swole/results` and `sim`'s `--no-cache`) completely rather than replacing `reuse.rs` with a binary-hash local cache (rejected: binary-hash local cache skipping setup readers; keeping full local VFS `statx` replay; keeping both local reuse and remote `sim_cache.rs`). A binary-hash cache without full setup-input revalidation can replay stale counts as exact when a setup fixture or env var changes without changing the binary; with SwoleSim cutting `sim` runtime 5-29x, deleting local `sim` caching eliminates the stale-cache surface entirely while keeping lightweight setup-read series hashing so cross-host exactness holds.

Implementation guidance:

- Delete `crates/cargo-swole/src/sim_cache.rs`, `crates/cargo-swole/stat.rs`, and `sim`'s `--no-cache` option and `~/.cache/swole/results` replay paths in `lib.rs` and `compare.rs` (leaving `task_cache.rs` and `mbx.rs` scoped strictly to `src/test/`).
- Move the surviving shared helpers before deleting `inputs.rs` and `reuse.rs`:
  - move `Artifact`, `ArtifactDirs`, and `build_script_output` (used by `src/test/packages.rs`) into `src/test/` (where `retire-swole-test` will later delete them), and
  - move `tool_dir`, `glibc_loader`, `library_command`, and `library_paths` (used by `src/fingerprint.rs` and `src/patch.rs`) into `fingerprint.rs` or `cargo.rs`.
- Replace `inputs.rs`, `reuse.rs`, and `trace.rs` with a minimal observation module (~300-400 LOC across `preload.rs` and `swolesim/observe.rs`) that:
  - fails an exact single-threaded `sim` run when `getenv`/`secure_getenv`, file opens/stats, or `getcwd` occur inside `swole_measuring` (preserving the existing measured-read tests in `tests/run.rs`), and
  - hashes setup-time `getenv` values and non-ignored host path lookups (plus build-script env vars) into the benchmark's series identity without maintaining `statx` field masks, mount IDs, content digests for replay, or `~/.cache/swole/results`.
- Update `crates/cargo-swole/build.rs`, `docs/reference.md` (remove `Reuse`, trim `What a benchmark reads`), and tests, and verify `just ci` passes.

## Required

- [Delete swole quick mode and learned noise floors](/quest/m0/prune/drop-quick-and-noise.md) - removes `quick`'s reuse path so no other mode uses `~/.cache/swole/results`
