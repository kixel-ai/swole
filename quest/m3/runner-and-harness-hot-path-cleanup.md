# [S] Eliminate runner per-job churn, perf fd duping, and heap-threads global spinlock

## Goal

Eliminate three concrete hot-path and multi-core scaling bottlenecks in `cargo-swole`, `crates/swole`, and `heap-threads.so` without changing CLI flags, schemas, fingerprints, or `SWOLE_PROTOCOL`:

1. Per-job sysfs (`cores::performance()`), `statvfs("/tmp")`, `canonicalize`, and redundant post-run `cargo metadata` churn in `swole sim`.
2. Per-read `dup()` (`try_clone()`) on perf FDs in `crates/swole` and `cargo-swole`, and false-sharing across adjacent static `Counter`/`Peak` (`Recorded`) values.
3. Single global spinlock serialization across all threads in `heap-threads.so` (`crates/cargo-swole/lock.rs`, `allocs.rs`) during multi-threaded `swole bench` heap passes.

Non-goals: changing `SWOLE_PROTOCOL`, `swole bench` doubling warmup, `cp --` launch staging, `serve()`'s out-of-window `/proc/self/task` live-thread checks (which catch raw `clone` and kernel `io_uring` workers that `threads.so` cannot interpose), `swolesim::relist()` CPUID-skip detection, or frozen `swole test` / `cargo.rs` / `compare.rs` resolver logic.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Fix concrete runner, harness, and `heap-threads.so` hot-path waste and multi-core spinlock contention cleanly in one `[S]` quest while keeping `serve()`'s `/proc/self/task` scans, `bench` warmup/staging, and `relist()` intact (rejected: gating `/proc/self/task` on `threads.so` which would miss raw `clone`/`io_uring` workers; weakening `bench` warmup or re-opening `cp --` direct-exec; leaving global `heap-threads.so` spinlock in place).

Implementation steps:

1. **Hoist invariant per-run work out of `swole sim` per-job loops (`crates/cargo-swole/src/lib.rs`, `swolesim/mod.rs`):**
   - Compute the host's performance-core CPU set (`cores::performance()`) once per run instead of re-reading `/sys/bus/event_source/devices/cpu_core/cpus` (or every `cpu*/cpu_capacity` on aarch64) on every job inside `sim_cpu()` (`lib.rs:2189`).
   - Hoist `noexec("/tmp")` (`statvfs`), `canonicalize(&program)`, and `canonicalize` of `LD_LIBRARY_PATH` entries per target/run instead of repeating them in `Launch::new` (`lib.rs:768`) on every job.
   - Reuse workspace crate metadata already gathered during `cargo::discover()` instead of spawning an extra `cargo metadata --format-version 1 --no-deps` subprocess after the run finishes (`lib.rs:1673`).

2. **Clean up perf FD reads and `Recorded` cache-line alignment (`crates/swole/src/perf.rs`, `recorded.rs`, `crates/cargo-swole/src/sampling.rs`):**
   - Eliminate `fd.try_clone()` (`dup` + `close`) on every perf counter read in `crates/swole/src/perf.rs:319-339` and `crates/cargo-swole/src/sampling.rs:1017-1024`: in `crates/swole` (which must **not** depend on `libc`, enforced by `justfile`'s `_lint-swole-dependencies`), declare `read` in the existing `extern "C"` block or wrap the descriptor in `ManuallyDrop<File>` (matching `observe.rs:437`).
   - Cache-line align (`#[repr(align(64))]`) `Recorded` (`crates/swole/src/recorded.rs`) so adjacent static `Counter`/`Peak` declarations cannot false-share a cache line in multithreaded benchmarks.

3. **Shard `heap-threads.so` off its single global spinlock (`crates/cargo-swole/allocs.rs`, `lock.rs`, `preload_bench.rs`):**
   - Replace the single global `Locked<Table>` spinlock serializing every `malloc`/`calloc`/`realloc`/`free` across all threads with a power-of-two sharded pointer table (e.g., 64 cache-line-padded shards hashed by pointer address) plus lock-free/sharded counters preserving exact global `allocs`, `bytes`, `live_bytes`, `retained_bytes`, and monotonic `peak_bytes`.
   - **Preserve window and `realloc` atomicity (`allocs.rs:308-312`):**
     - `swole_heap_start`, `swole_heap_stop`, and `swole_heap_read` must acquire **all** shard locks in fixed ascending index order `0..N` so a measurement window never observes a half-settled operation.
     - Cross-shard `realloc` (`resized`) must hold **both** source and destination shard locks in ascending index order (`min(a, b)` then `max(a, b)`) so a window can never open or close between releasing the old pointer and inserting the new pointer.
   - **Preserve `atfork` safety strictly:** `prepare()` acquires all shard locks in fixed ascending index order `0..N`, `parent()` releases them, and `child()` resets all shard locks cleanly.
   - Verify `#![no_std]` zero-libc-alloc constraints, `just _lint-preloads`, concurrent `fork()` + multi-threaded allocation/free stress tests, cross-thread `malloc`/`free`, and a dedicated concurrent cross-shard `realloc` vs `swole_heap_start`/`stop` window-atomicity test.

4. **Verify:**
   - Benchmark multi-threaded `heap-threads.so` scaling (4–16 threads allocating/freeing concurrently) and `moq`/`rind` `swole sim` + `swole bench` turnaround before and after.
   - Pass `nix develop --command quest gate just ci` (including `_lint-swole-dependencies` and cross-arch preload lints).

## Hosts

- linux
- x86_64
- aarch64

## Related

- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - touches `crates/cargo-swole/src/lib.rs`
