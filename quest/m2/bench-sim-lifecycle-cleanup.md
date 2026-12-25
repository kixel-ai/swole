# [M] Prevent leaked processes, deadlocks, and wedged state across bench, sim, compare, and preload

## Goal

Error returns, worker panics, and `SIGINT`/`SIGTERM` interruptions across `swole bench`, `swole sim`, `swole inspect`, and `swole compare` cleanly terminate child processes, remove scratch files and work directories, recover partial compare worktrees, write `--out`/`--report` atomically, and never deadlock forked children in the heap preload.

Non-goals: introducing arbitrary execution timeouts that could kill legitimately long benchmarks; modifying `cores.rs`'s existing `/dev/shm/swole-bench.lock` wait notice or `0o644` permissions (`cores.rs:122-163` already warns before blocking and calls `fchmod`, and multi-user read-only opens cannot write holder PIDs); modifying `sim` fingerprints or `threads.so` bytes; changing `compare`'s worktree-sharing cache key (owned by [compare-shared-worktree](/quest/m2/compare-shared-worktree.md)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ fix process/workdir/index leaks, `SIGINT`/`SIGTERM` cleanup, partial-worktree recovery, atomic JSON output, and heap-preload `atfork` safety in one `m2` quest without adding arbitrary wall-clock benchmark timeouts or touching `cores.rs`'s existing lock behavior (rejected: adding hardcoded benchmark timeouts that could fail slow suites; recording PIDs in the multi-user `0o644` lock file; leaving `bench::Process` without `Drop`).

Implementation guidance:

- **Benchmark child & worker cleanup (`crates/cargo-swole/src/bench.rs`, `lib.rs`, `swolesim/mod.rs`):**
  - Implement `Drop` on `bench::Process` (`bench.rs:2282`) to `kill()` and `wait()` the child whenever `finish()` was not called, eliminating leaked pinned benchmark processes on early `?` returns in `Process::start` (`bench.rs:2419-2455`) and `inspect --native`'s `sample` (`bench.rs:839-870`).
  - Add `SIGINT`/`SIGTERM` handling for `sim` and `bench` runs so interrupting swole terminates active `swole __swolesim` workers and benchmark child processes and cleans `/tmp/swole-*` launch copies before exiting.
  - Wrap `work()` (`jobs-*`, `lib.rs:1347,1638`, `bench.rs:224`, `inspect.rs:222`, `inspect/native.rs:69`) in an RAII guard that removes the directory on success and on non-job errors (keeping it only when a job error explicitly names its path per `docs/reference.md`), and convert worker panics in `lib.rs:1707` into clean errors instead of `.expect()` aborting cleanup.
- **Compare scratch index & wedged worktree recovery (`crates/cargo-swole/src/compare.rs`):**
  - Guard `compare::tree`'s scratch index file (`compare.rs:68,860-883`) with a drop guard so failed `git add` / `git write-tree` runs never leak `~/.cache/swole/<repo>.index-<pid>`.
  - In `compare::checkout` (`compare.rs:1008-1011`), handle a leftover partial/empty `tree` directory that exists *without* `.git` (from a crashed prior `git worktree add`) by removing and recreating it cleanly instead of failing forever with `already exists`.
- **Atomic output files (`crates/cargo-swole/src/metrics.rs`):**
  - Write `--out` and `--report` files via a sibling temporary file + `rename` (`metrics.rs:301`) so interruptions never leave truncated JSON.
- **Heap preload `fork()` and bootstrap safety (`crates/cargo-swole/preload.rs`, `lock.rs`):**
  - Register `__register_atfork` (calling `TABLE.forked()`, already implemented in `lock.rs:38-41`) in `preload.rs`'s `--cfg heap` init so a multithreaded benchmark that forks while another thread holds `allocs::TABLE` cannot deadlock in the child.
  - Use checked arithmetic in `preload.rs`'s `bootstrap(size)` (`preload.rs:791-795`) so huge sizes during `dlsym` init refuse cleanly instead of wrapping.
  - Verify `threads.so` stays byte-identical (since `heap` changes touch only `heap-threads.so`, which `sim` does not use).
- **Tests:** Add unit and integration tests for `bench::Process` drop cleanup on error, partial compare worktree recovery (directory without `.git`), scratch index cleanup on git failure, atomic metrics write, and multithreaded `fork()` under the heap preload.

## Related

- [compare-shared-worktree](/quest/m2/compare-shared-worktree.md) - shares `compare.rs`
- [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md) - touches staging and report writing
