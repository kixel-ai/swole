# [S] Revert SwoleSim zygote fork-server while keeping #600 lifecycle and CPU fixes

## Goal

Remove the SwoleSim pre-case zygote fork-server added in [#574](https://github.com/kixel-ai/swole/pull/574) and its zygote-specific hardening from [#600](https://github.com/kixel-ai/swole/pull/600), restoring direct fresh-worker execution for `swole sim` while preserving `#600`'s non-zygote fixes (allocator/environment hook lifecycle eviction on `munmap`/`mprotect` and hybrid P-core CPU selection).

Non-goals: reverting `#600`'s hook eviction or hybrid CPU selection; changing `swole sim` counts, `BACKEND`, or fingerprints; adding a replacement fork/snapshot cache.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after 35h `main` audit):

- ✅ Revert the SwoleSim zygote fork-server (`#574` and `#600`'s zygote parts) while keeping `#600`'s hook-eviction and hybrid-CPU fixes. Production measurements in [docs/sim-backends.md](/docs/sim-backends.md) missed the 20% default-`--jobs` gate on 4 of 5 workloads (regressing `swole` fixture by `-15.5%` and `moq kio` by `-10.7%`, with only `+1.0%` on `rind` TLS and `+7.4%` on `moq-json/codec`), zygote is disabled whenever `mbx` is active, has zero unit test coverage on AArch64, and imposes ~1,000+ LOC of fork-barrier invariants, `Pool`/`Condvar` scheduling, and pipe-spoofing state across `swolesim` and `cargo-swole` (rejected: keeping zygote and fixing its bugs; keeping zygote as-is).

Implementation steps:

1. **Delete `swolesim` zygote machinery:**
   - Remove `crates/swolesim/src/zygote.rs`, `crates/swolesim/src/zygote/test.rs`, and the `mod zygote;` / `SWOLE_ZYGOTE_FILE` / `child_failed` plumbing in `crates/swolesim/src/implementation.rs`.
   - Remove zygote-only helpers: `mem::snapshot` (`crates/swolesim/src/mem.rs`), `jit::isolate` (`crates/swolesim/src/jit.rs`), `fds::Table::restream` (`crates/swolesim/src/fds.rs`), `observe::Observations::launch_value` (`crates/swolesim/src/observe.rs`), `Dbt::{forked, file_descriptors_are_safe_for_zygote, has_counted}` and the `zygote::barrier` call in `crates/swolesim/src/dispatch/mod.rs`.
   - Audit and remove pipe-spoofing helpers added solely to mask zygote's file-backed child stdout/stderr from fresh workers' pipes (`vfile::{stream_stat, stream_statfs}`, `own_link("pipe:[0]")`, and `F_GETFL` stream-flag masking in `crates/swolesim/src/dispatch/syscall.rs` / `vfile.rs`)—keeping any stream virtualization that `#601` relies on for fresh workers.
   - Keep `#600`'s non-zygote fixes intact: hook eviction on guest unmap/remap/protect and hybrid P-core CPU selection.

2. **Delete `cargo-swole` zygote scheduler and fixtures:**
   - Remove `batch`, `BatchResult`, `BatchSpec`, `child_status`, and `failed_batch` from `crates/cargo-swole/src/swolesim/mod.rs`.
   - Simplify `run()` in `crates/cargo-swole/src/lib.rs` by deleting `Pool`, `group_widths`, the `_zygote` flag, `zygote_served` threaded re-run pass, and the `zygote_groups_share_the_cpus_there_are` unit test, restoring the clean single worker pool.
   - Remove `crates/swole/benches/zygote_fallback.rs`, its `[[bench]]` entry in `crates/swole/Cargo.toml`, and zygote-specific tests in `crates/cargo-swole/tests/integration/run.rs` (keeping any hook-eviction or hybrid-CPU regression tests from `#600`).

3. **Docs and verification:**
   - Update `docs/sim-backends.md` to record the reverted production verdict (citing the 2026-12-30 production recheck table and why the zygote was removed) and remove any zygote mentions from `docs/reference.md`.
   - Verify `BACKEND`, `EVENTS`, `POLICY`, and single-run `sim` counts remain unchanged on x86-64 and AArch64 (`nix develop --command quest gate just ci`, plus spot-check on `moq-dev/moq` and `kixel-ai/rind`).

## Hosts

- linux
