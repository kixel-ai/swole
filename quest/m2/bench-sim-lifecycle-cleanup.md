# [S] Prevent leaked processes, deadlocks, and wedged compare worktrees

## Goal

Error returns and `SIGINT`/`SIGTERM` interruptions across `swole bench`, `swole sim`, `swole inspect`, and `swole compare` terminate child processes cleanly, remove `/tmp/swole-*` and compare scratch indexes, recover partial compare worktrees, write `--out`/`--report` atomically, and never deadlock forked children in the heap preload.

Non-goals: introducing arbitrary execution timeouts; modifying `cores.rs`'s existing `/dev/shm/swole-bench.lock` wait notice or `0o644` permissions; adding defensive overflow checks to `dlsym` bootstrap allocation or rewriting worker thread panic handling; modifying `sim` fingerprints or `threads.so` bytes; changing `compare`'s worktree-sharing cache key (owned by [compare-shared-worktree](/quest/m2/compare-shared-worktree.md)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated; trimmed 2026-12-26): ✅ fix the concrete lifecycle, Ctrl-C cleanup, wedged-worktree, atomic-output, and heap-preload `atfork` deadlock bugs in one focused `[S]` `m2` quest without adding arbitrary timeouts or speculative `dlsym` bootstrap checks (rejected: leaving `bench::Process` without `Drop`, leaving Ctrl-C to orphan `swole __swolesim` workers and `/tmp/swole-*`, or leaving `lock.rs`'s `TABLE.forked()` unwired).

Implementation guidance:

- **Benchmark child & signal cleanup (`crates/cargo-swole/src/bench.rs`, `lib.rs`, `swolesim/mod.rs`):**
  - Implement `Drop` on `bench::Process` to `kill()` and `wait()` the child whenever `finish()` was not called, eliminating leaked pinned benchmark processes on early `?` returns in `Process::start` and `inspect --native`'s `sample`.
  - Add `SIGINT`/`SIGTERM` handling for `sim` and `bench` runs so interrupting swole terminates active `swole __swolesim` workers and benchmark child processes and removes `/tmp/swole-*` launch copies before exiting.
  - Clean `work()` (`jobs-*`) on non-job errors via an RAII guard (keeping it only when a job error explicitly names its path per `docs/reference.md`).
- **Compare scratch index & wedged worktree recovery (`crates/cargo-swole/src/compare.rs`):**
  - Guard `compare::tree`'s scratch index file with a drop guard so failed `git add` / `git write-tree` runs never leak `~/.cache/swole/<repo>.index-<pid>`.
  - In `compare::checkout`, handle a leftover partial/empty `tree` directory that exists *without* `.git` (from a crashed prior `git worktree add`) by removing and recreating it cleanly instead of failing forever with `already exists`.
- **Atomic output files (`crates/cargo-swole/src/metrics.rs`):**
  - Write `--out` and `--report` files via a sibling temporary file + `rename` so interruptions never leave truncated JSON.
- **Heap preload `fork()` safety (`crates/cargo-swole/preload.rs`, `lock.rs`):**
  - Register `__register_atfork` (calling `TABLE.forked()`, already implemented in `lock.rs`) in `preload.rs`'s `--cfg heap` init so a multithreaded benchmark that forks while another thread holds `allocs::TABLE` cannot deadlock in the child.
  - Verify `threads.so` stays byte-identical (since `heap` changes touch only `heap-threads.so`, which `sim` does not use).
- **Tests:** Add unit and integration tests for `bench::Process` drop cleanup on error, partial compare worktree recovery (directory without `.git`), scratch index cleanup on git failure, atomic metrics write, and multithreaded `fork()` under the heap preload.

## Related

- [compare-shared-worktree](/quest/m2/compare-shared-worktree.md) - shares `compare.rs`
