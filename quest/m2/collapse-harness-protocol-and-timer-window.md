# [M] Centralize runner harness protocol and collapse Timer into TimingWindow

## Goal

Consolidate `cargo-swole`'s scattered harness environment variables, `PROTOCOL` version, and `swole <kind> ...` stdout line parsers into one `protocol` module, and eliminate the redundant `Timer` vs `TimingWindow` duality across `bench.rs`, the timed wire contract, and bench `--report` JSON before public announcement.

Non-goals: making `crates/swole` depend on `cargo-swole` (the harness stays tiny in `[dev-dependencies]` and keeps its own local constants); changing `sim` fingerprints or measurement semantics.

## Plan

Decided 2026-12-26 (maintainer prune review on PR #482, W8-P6): ✅ centralize runner-side harness protocol constants and line parsing in `protocol.rs`, collapse `bench::Timer` into `TimingWindow::is_own()`, stop emitting redundant `swole timer own <name>` on timed (`SWOLE_TIME=1`) runs, and drop `"timers"` from bench `--report` JSON before public announcement while keeping `crates/swole` independent of `cargo-swole` (rejected: keeping duplicate `"timers"`/`swole timer own` on timed runs for backwards compatibility, which contradicts `AGENTS.md`'s pre-announcement simplification rule; extracting a fourth shared protocol crate that would bloat `swole`'s `[dev-dependencies]`).

Implementation guidance:

- **Consolidate runner-side harness protocol into `crates/cargo-swole/src/protocol.rs`:**
  - Today, runner-side harness env vars, `PROTOCOL`, and `swole <kind> ...` line parsers are split across seven modules: `cargo.rs` (`HARNESS_ONLY`, `HARNESS_TIME`, `HARNESS_LIST`, `HARNESS_PROTOCOL`, `PROTOCOL`, `HARNESS_PROFILE`, `HARNESS_HEAP`, `HARNESS_ENV`, `HARNESS_RAN`, `HARNESS_LISTED_PROTOCOL`), `perf.rs` (`COUNTERS`, `INHERIT`, `ITERATIONS`, `OWN_TIMER`, `RUSAGE`, `LIBC`, `THREADED`, `COUNTED`), `bench.rs` (`SAMPLE`, `WALL_CLOCK`, `TIMING_WINDOW`, plus 9 inline `strip_prefix` chains in `Process::sample`), `heap.rs` (`ALLOCS`, `RETAINED`, `SETUP`, `BYPASSED`), `metrics.rs` (`THROUGHPUT`), `recorded.rs` (`RECORDED`), and `lib.rs` (`ONE_CPU`).
  - Move all runner-side `SWOLE_*` constants, `PROTOCOL`, `HARNESS_ENV`, `scrub()`, and a single typed `protocol::Record` enum + line parser (`parse_line(&[u8]) -> Result<Option<Record>, String>`) into `crates/cargo-swole/src/protocol.rs`.
  - Remove the cross-module coupling where `cargo::HARNESS_ENV` reaches into `perf::*` and `crate::ONE_CPU`, and replace `bench::Process::sample`'s 9 repetitive `strip_prefix` blocks and the separate whole-stdout rescans in `cargo.rs`, `perf.rs`, `heap.rs`, `metrics.rs`, and `recorded.rs` with typed pattern matching on `protocol::Record`.
  - Keep `crates/swole` independent (zero shared crate dependency); retain existing protocol-mismatch integration tests verifying both sides stay in lockstep.
- **Collapse `bench::Timer` into `TimingWindow` across harness, runner, and bench JSON:**
  - Currently `crates/swole/src/lib.rs` emits both `swole timer own <name>` and `swole window own` on timed runs, forcing `bench.rs` to track both `Timer` (`Wall | Own`) and `TimingWindow` (`Sample | Call | Own`) on `Process`, `Time`, and `alike()`, cross-check `(process.timer == Timer::Own) != (window == TimingWindow::Own)`, and serialize both `"timers"` and `"windows"` in bench `--report` JSON even though `TimingWindow::Own` already encodes the identical fact.
  - Stop emitting `swole timer own <name>` in `crates/swole/src/lib.rs` on timed (`SWOLE_TIME=1`) runs (keep `swole timer own <name>` on untimed `sim` and `SWOLE_COUNTERS` runs where no `swole window` record is emitted).
  - Delete `bench::Timer` and derive self-timed behavior directly from `TimingWindow::is_own()` across `Process`, `Time`, `alike()`, and table rendering.
  - Drop the redundant `"timers"` field from bench `--report` JSON (keeping `"windows"`), bump `BENCH_SCHEMA_VERSION` (`4` -> `5`), bump `PROTOCOL` (`2` -> `3`, or share `m2`'s pre-announcement protocol bump if already raised by [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md) / [sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467)), and update `docs/reference.md` and affected integration tests.
- **Verification:**
  - Unit tests on `protocol::parse_line` covering every record kind, malformed payloads, and non-UTF-8 benchmark output mixed with harness records.
  - Confirm `just ci` passes, including harness-protocol mismatch, bench `--report` schema, and self-timed `sim`/`bench` integration tests.

## Related

- [each-handoff-self-timed](/quest/m2/each-handoff-self-timed.md)
- [sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467)
- [cli-json-stdout](https://github.com/kixel-ai/swole/pull/461)
