# [M] Delete remote sim_cache and replace VFS statx replay with minimal measured-read guard

## Goal

Delete remote `mbx-cache` `sim` result caching (`crates/cargo-swole/src/sim_cache.rs`) and replace full VFS `statx`/mount-ID input replay (`crates/cargo-swole/src/reuse.rs`, `src/inputs.rs`, `trace.rs`, `stat.rs`, ~7.2k LOC) with a minimal measured-read guard (~100 LOC in `preload.rs` / `swolesim/observe.rs` that fails an exact `sim` count if `getenv` or file opens occur inside `swole_measuring`) plus a simple local cache keyed on `(fingerprint, binary_hash, benchmark_name)`, keeping `task_cache.rs` and `mbx.rs` strictly scoped to the temporary `swole test` bridge.

Non-goals: removing `swole test`'s own `mbx-cache` integration (stays frozen until `retire-swole-test` deletes `swole test`, `task_cache.rs`, and `mbx.rs` together); relaxing `AGENTS.md`'s rule that a measured call reading host env or files fails an exact `sim` run.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Delete remote `sim_cache.rs` and `sim-cache-build-script-chmod.md`, and replace full VFS `statx` replay (`reuse.rs`, `inputs.rs`, `trace.rs`, `stat.rs`) with a minimal measured-read guard (~100 LOC) + simple binary-hash local cache (rejected: deleting only remote `sim_cache.rs` while keeping local VFS `statx` replay; keeping both local reuse and remote `sim_cache.rs`). Zero repos set `SWOLE_SIM_ENV_KEY_FILE`, `moq` sets `MBX_DISABLE=1` for instructions, SwoleSim makes `sim` 10-29x faster, and VFS `statx` replay carried ~7.2k LOC with 4 documented soundness holes.

Implementation guidance:

- Delete `crates/cargo-swole/src/sim_cache.rs`, `crates/cargo-swole/stat.rs`, and `crates/cargo-swole/trace.rs`, and delete `SWOLE_SIM_ENV_KEY_FILE` and `sim`-side `mbx-cache` calls from `lib.rs` and `compare.rs` (leaving `task_cache.rs` and `mbx.rs` used only by `src/test/`).
- Replace `crates/cargo-swole/src/inputs.rs` and `crates/cargo-swole/src/reuse.rs` with:
  - a small measured-read check in `preload.rs` (and `swolesim/observe.rs`) that records or fails loudly when `getenv`/`secure_getenv` or file opens/stats happen while `swole_measuring` is active on a single-threaded exact `sim` pass (keeping tests that prove measured env/file reads still fail an exact `sim` run per `AGENTS.md`), and
  - a simple local `~/.cache/swole/results` cache keyed on `(fingerprint, binary_hash, libs_hash, benchmark_name)` (respecting `--no-cache` and skipping benchmarks with measured reads or threads).
- Update `docs/reference.md` (`What a benchmark reads` and `Reuse`), `crates/cargo-swole/build.rs` (remove `trace.rs` and `stat.rs`), and tests, and verify `just ci` passes.

## Required

- [Delete swole quick mode and learned noise floors](/quest/m0/prune/drop-quick-and-noise.md) - removes `quick`'s reuse path so caching serves `sim` alone
