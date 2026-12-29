# [S] Enable bench heap allocation and thread-detection preloads on aarch64 Linux

## Goal

`swole bench` on `aarch64-unknown-linux-gnu` counts heap allocations (`alloc_count`, `alloc_bytes`, `peak_live_bytes`, `retained_bytes`, `setup_bytes`) and detects short-lived threads via `threads.so` and `heap-threads.so`, matching `x86_64-unknown-linux-gnu` and macOS with no extra dependencies or privileges.

Non-goals: adding `swole sim`, `swole inspect`, or hardware PMU counters on `aarch64` Linux, or adding Windows heap DLL injection.

## Plan

Decided 2026-12-29 (agent, under the maintainer's post-[#549](https://github.com/kixel-ai/swole/pull/549) directive to reconsider over-pruned compounding work and decide autonomously): ✅ enable the existing architecture-independent Linux `bench` preloads (`preload_bench.rs`, `preload_linux.rs`, `allocs.rs`, `lock.rs`) on `aarch64-unknown-linux-gnu`, closing an unnecessary platform gap on ARM64 Linux hosts (rejected: leaving aarch64 Linux without `bench` heap allocations and exact thread detection).

1. **Build `threads.so` and `heap-threads.so` on `aarch64-unknown-linux-gnu` (`crates/cargo-swole/build.rs`):**
   - `preload_bench.rs`, `preload_linux.rs`, `allocs.rs`, and `lock.rs` contain no x86-64-specific code, `build.rs` already builds `test-preload.so` (which includes `preload_linux.rs`) on `aarch64-unknown-linux-gnu` via `rust-lld`, and `crates/swole/src/lib.rs:526,568` already enables `hooks()` and `started()` on all Unix/Linux targets.
   - Update `crates/cargo-swole/build.rs:34` so `"aarch64-unknown-linux-gnu"` builds `TEST`, `("threads.so", "preload_bench.rs", &[])`, and `("heap-threads.so", "preload_bench.rs", &["--cfg=heap"])` just like `"x86_64-unknown-linux-gnu"`.
   - Update the module doc comment at the top of `crates/cargo-swole/preload_bench.rs` to reflect both `x86_64` and `aarch64` GNU Linux.
2. **Widen the runner `cfg` gates and update messages (`crates/cargo-swole/src/preload.rs`, `crates/cargo-swole/src/bench.rs`, `crates/cargo-swole/src/perf.rs`):**
   - In `crates/cargo-swole/src/preload.rs:10-46`, widen `HEAP_THREADS` and `preload::threads()` from `all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")` to `all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"), target_env = "gnu")` (and update the fallback `cfg` and error message at `preload.rs:44` accordingly).
   - In `crates/cargo-swole/src/bench.rs:116`, widen the `preload::threads` `cfg!` check to include `target_arch = "aarch64"` so `bench` detects short-lived threads for CPU widening on ARM64 Linux instead of logging `"thread coverage unknown"`; update the no-interposer message at `bench.rs:225`, comment at `bench.rs:2403`, and unit test gate at `bench.rs:2719`.
   - In `crates/cargo-swole/src/perf.rs:302-312`, keep `COUNTS` gated to `x86_64` Linux (hardware PMU counters on `aarch64` stay out of scope) while updating the `COUNTS` doc comment and `Perf::probe()`'s unsupported reason so neither claims `threads.so` is built for `x86_64` Linux alone.
3. **Update docs and tests:**
   - Update `README.md:142` and `docs/reference.md:20,731,1133` so they reflect that `bench` preloads `threads.so` and counts heap allocations on GNU `x86_64` and `aarch64` Linux (and counts heap allocations on macOS, not on Windows).
   - Widen the unit test gates in `crates/cargo-swole/src/heap.rs:300,307,344` (`mod test;`, `allocation_pass_rejects_failed_launch_exit_and_throughput`, and `native_pass_runs_one_copy_of_an_executable_relinked_mid_pass`) and the integration test assertions in `crates/cargo-swole/tests/integration/bench.rs:310,328,1014` to include `all(target_os = "linux", target_arch = "aarch64", target_env = "gnu")`.
   - Run `just ci` on an `aarch64-unknown-linux-gnu` host (such as `azure-arm`) to verify `threads.so` and `heap-threads.so` build cleanly and pass all heap/threaded `bench` tests natively, plus verify `x86_64` Linux and Windows cross-clippy.

## Hosts

- linux
- aarch64

## Related

- [Eliminate warm preload lock contention, fix Windows sweep race, and wire new fixture tests](/quest/m2/cache-lock-and-fixture-hygiene.md) - shares `crates/cargo-swole/src/preload.rs`
- [Split crates/cargo-swole/src/bench.rs into focused submodules](/quest/m2/split-bench-module.md) - touches `bench.rs` / `bench/mod.rs`
