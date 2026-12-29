# [M] Spike bench launch-copy elimination and merged counter pass

## Goal

Determine with measured wall-time, disk-I/O, and paired A/A statistical evidence on real `moq` and `rind` benchmarks whether `swole bench` can (1) replace its per-sample full-binary `cp --` of unstripped debuginfo executables (`Launch::native`) without introducing page-coloring bias in paired confidence intervals, and (2) fold `SWOLE_COUNTERS` into the already-warmed `SWOLE_TIME` process (evaluating a minimal `SWOLE_PROTOCOL` v4 command without changing the `#[bench]` source API) to cut wall time and align hardware counters with the timed process layout.

Non-goals: shipping production changes to `crates/cargo-swole/src/bench.rs` or `crates/swole/src/lib.rs` yet, splitting `bench.rs`'s 3,929-LOC layout before the spike verdict lands, changing the `#[bench]` Rust source API, relaxing paired confidence-interval guarantees (`ALPHA`), or gating [announce-swole](/quest/m2/announce-swole.md).

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ Run a measured spike first on `moq` and `rind` before rewriting `bench.rs`'s launch/pass architecture, keeping [announce-swole](/quest/m2/announce-swole.md) unblocked (rejected: rewriting `bench.rs` directly without A/A variance proof).
- ✅ Allow evaluating a minimal `SWOLE_PROTOCOL` v4 command for folding `SWOLE_COUNTERS` into the timed process while keeping the public `#[bench]` source API untouched (rejected: restricting the spike strictly to zero wire-protocol changes).
- ✅ Defer splitting `bench.rs` into smaller modules until this spike's verdict settles the target architecture (rejected: refactoring `bench.rs` in parallel first).

Why spike this:

- For each paired benchmark (`swole bench <base>`), `bench.rs` currently spawns a calibration pair (kills and respawns on 1 CPU if single-threaded), then spawns 10–20+ fresh pairs where `Launch::native` runs external `cp --` on the full `-Cdebuginfo=limited -Cstrip=none` executable (often 50–150 MB each → 2–4+ GB copied per benchmark), pads the environment to 960 KiB, and runs full setup + doubling warmup inside every process—which forced PR `#520` to extend `SETUP_CAP` to 15 s.
- Afterwards, `bench.rs` launches separate processes per side for `SWOLE_COUNTERS` (1×, or 5× if threaded) and `SWOLE_HEAP`, paying setup and doubling warmup again and counting hardware events on a different process layout than the timed samples.

Spike plan (prototype kept off `main` at a `spike/bench-launch` Git tag):

1. **Profile current `bench` overhead:** Break down wall time and bytes copied across `cp --`, 960 KiB env padding, setup, doubling warmup, timed samples, `SWOLE_COUNTERS`, and `SWOLE_HEAP` on heavy-setup 50–150 MB `moq` and `rind` benchmark binaries.
2. **Test alternatives to per-sample full-binary `cp --`:**
   - Run repeated paired A/A comparisons (identical base and head across multiple builds/layouts, including code-alignment-sensitive loops) comparing:
     - (a) current per-sample full-binary `cp --`;
     - (b) direct exec of the built binary under host ASLR (zero copies);
     - (c) Linux `memfd_create` or a single stripped-text copy / stripped-per-sample copy (excluding unmapped DWARF sections).
   - Measure false-positive verdict rate, median confidence-interval width, wall time, and disk writes for each variant; note macOS and Windows portability implications.
3. **Test folding `SWOLE_COUNTERS` into `SWOLE_TIME`:**
   - Prototype inheriting disabled perf FDs in the timed process and sending a `count <n>` command over stdin (minimal `SWOLE_PROTOCOL` v4 extension) at the end of an already-warmed timed process, versus keeping separate counter processes.
   - Verify zero timing perturbation while counters are disabled, zero multiplexing regressions, correct late-thread detection (`threads.so` + `widen`), and measured wall-time savings on setup-heavy benchmarks.
4. **Go/no-go criteria and report:** Record the breakdown, A/A false-positive rates, interval widths, speedup numbers, and a clear go/no-go recommendation for each of (1) launch-copy replacement and (2) merged counter pass in `docs/bench-execution-spike.md` (keep throwaway code off `main`, tagged `spike/bench-launch`).

## Hosts

- linux - `perf` counters and `Launch::native` `cp` measurement on x86_64 Linux
- x86_64 - matches `swole bench` hardware counter host

## Related

- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked by this spike
