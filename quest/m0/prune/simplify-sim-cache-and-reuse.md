# [M] Delete remote sim_cache and local sim result caching, keeping measured-read guard and series hashing

## Goal

Delete remote `mbx-cache` `sim` result caching (`crates/cargo-swole/src/sim_cache.rs`) and local `sim` result caching (`~/.cache/swole/results`, `sim`'s `--no-cache`, `crates/cargo-swole/src/reuse.rs`, and cache-replay evidence in `inputs.rs` and `trace.rs`), while preserving the measured-read guard (failing an exact `sim` run if `getenv`, file opens/stats, or `getcwd` occur inside `swole_measuring`) and the full `sim` series identity (`Env::hash`: setup `getenv` values, build-script env vars, loaded-library digests, opened host-file content digests, and host path/metadata digests), keeping `task_cache.rs`, `mbx.rs`, and the Cargo/loader helpers used by surviving callers intact.

Non-goals: removing `swole test`'s own `mbx-cache` integration (stays frozen until `retire-swole-test` deletes `swole test`, `task_cache.rs`, and `mbx.rs` together); relaxing `AGENTS.md`'s rule that a measured call reading host env, files, or `getcwd` fails an exact `sim` run or that setup inputs capable of moving a count (including host libraries and opened host files) enter the series identity.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan` and round-1 review):

- ✅ Delete remote `sim_cache.rs` and `quest/m1/sim-cache-build-script-chmod.md`, and drop local `sim` result caching (`~/.cache/swole/results` and `sim`'s `--no-cache`) completely rather than replacing `reuse.rs` with a binary-hash local cache (rejected: binary-hash local cache skipping setup readers; keeping full local VFS `statx` replay; keeping both local reuse and remote `sim_cache.rs`). A binary-hash cache without full setup-input revalidation can replay stale counts as exact when a setup fixture or env var changes without changing the binary; with SwoleSim cutting `sim` runtime 5-29x, deleting local `sim` caching eliminates the stale-cache surface entirely while preserving full series-identity hashing so cross-host exactness holds.

Implementation guidance:

- Delete `crates/cargo-swole/src/sim_cache.rs`, `crates/cargo-swole/src/reuse.rs`, and `sim`'s `--no-cache` option and `~/.cache/swole/results` replay paths in `lib.rs` and `compare.rs` (leaving `task_cache.rs` and `mbx.rs` scoped strictly to `src/test/`).
- Preserve all surviving shared helpers in benchmarking-owned modules (never moving them into `src/test/`, which `retire-swole-test` deletes wholesale):
  - keep `Artifact`, `ArtifactDirs`, `build_script_output`, and `Units` in `cargo.rs` (or the trimmed `inputs.rs`) so both `sim` series hashing and `src/test/packages.rs` continue to share them, and
  - move `tool_dir`, `glibc_loader`, `library_command`, and `library_paths` (used by `src/fingerprint.rs` and `src/patch.rs`) out of `reuse.rs` into `fingerprint.rs` or `cargo.rs`.
- Trim `inputs.rs`, `trace.rs`, and `swolesim/observe.rs` to drop cache-replay-only machinery (`statx` field-mask/mount-ID replay evidence, descriptor replay checks, `fork`/`socket` replay-skip flags, and `~/.cache/swole/results` serialization) while keeping:
  - the measured-read guard failing an exact single-threaded `sim` run when `getenv`/`secure_getenv`, file opens/stats, or `getcwd` occur inside `swole_measuring` (preserving existing measured-read tests in `crates/cargo-swole/tests/integration/run.rs`),
  - full `Env::hash` series identity (setup `getenv` values, build-script env vars, loaded-library digests, opened regular host-file content digests, and host path/metadata digests, keeping `stat.rs` where `swolesim/dispatch.rs` uses it), and
  - minimal churn in Valgrind's `trace.rs` since `quest/m1/swole-sim/cutover.md` deletes Valgrind's preload at cutover.
- Update `docs/reference.md` (remove `Reuse`, trim replay wording in `What a benchmark reads`) and historical `Reuse` links in `docs/sim-backends.md` and `docs/release-ledger.md`, and verify `just ci` passes.

## Required

- [Delete swole quick mode and learned noise floors](/quest/m0/prune/drop-quick-and-noise.md) - removes `quick`'s reuse path so no other mode uses `~/.cache/swole/results`
