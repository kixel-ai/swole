# [M] Add compile-time reserved checks, Counter::max, and typed units

## Goal

`swole::Counter` rejects reserved swole measure names at compile time in `const fn`, and supports non-additive peak/maximum recording (`Counter::max`) plus typed units (`count`, `ns`, `bytes`) so maxima and latencies are aggregated with `max` instead of silently averaged across `bench` iterations.

Non-goals: adding a second top-level metric type (`swole::Peak`); full latency histograms or percentile estimation in the harness; changing the lock-free `OPEN` recording window semantics for detached background threads (which `crates/swole/src/recorded.rs:29-30` documents).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ keep one `swole::Counter` type with `Counter::new` (additive sum/iter) and `Counter::max` (peak across iterations) plus typed units, validate reserved measure names at compile time in `const fn`, drop epoch scoping (keeping `OPEN` lock-free as documented in `recorded.rs:29-30`), and gate [announce-swole](/quest/m2/announce-swole.md) on this breaking harness/wire change (rejected: a separate `swole::Peak` type; adding a captured scope handle passed to every worker add; keeping runtime-only reserved-name checks and additive-only averaging).

Implementation guidance:

- **Compile-time reserved-name validation (`crates/swole/src/recorded.rs`, `crates/cargo-swole/src/recorded.rs`):**
  - Move the reserved measure names (`instructions`, `time`, `throughput`, `alloc_churn`, `alloc_count`, `alloc_bytes`, `peak_bytes`, `retained_bytes`, `setup_bytes`) into `const fn` validation inside `crates/swole/src/recorded.rs` (checked with byte-slice equality in `const fn`) so `Counter::new("instructions")` or `Counter::max("alloc_count")` is a compile error (`compile_fail` doctest).
  - Keep a defensive check in `cargo-swole/src/recorded.rs` against duplicate/colliding measures and add a shared test asserting the harness's reserved list covers every measure name `cargo-swole` emits (per `quest context`: test shared invariants rather than "mirrors X" comments).
- **Non-additive `Counter::max` and typed units (`crates/swole/src/recorded.rs`, `crates/cargo-swole/src/recorded.rs`, `metrics.rs`, `bench.rs`):**
  - Support aggregation mode (`Sum` vs `Max`) and unit (`count`, `ns`, `bytes`) on `Counter` via clean `const fn` constructors (e.g. `Counter::new(name)` and `Counter::max(name)` with const unit builder methods `.in_ns()` / `.in_bytes()` or a `Unit` enum — avoiding `foo_with_x` sprawl).
  - On `Max` counters, recording updates the atomic with `fetch_max(..., Ordering::Relaxed)` so within a multi-iteration `bench` sample the harness captures the true peak across all iterations in that sample, and the runner aggregates `Max` counters without dividing by `iterations` (taking each sample's recorded peak directly instead of `total / iterations`).
  - Carry aggregation kind and unit on the `swole recorded` wire line (raising `SWOLE_PROTOCOL` by one unless it was already raised since the last published `swole-v*` release per `docs/reference.md`, and using a `feat!:` conventional PR title), validate them in `cargo-swole/src/recorded.rs`, and preserve the declared unit (`count`, `ns`, `bytes`) in Markdown tables, `--report` JSON, and `metrics.json` series.
- **Docs & tests:**
  - Update `crates/swole/README.md`, `crates/swole/src/recorded.rs` doctests (adding `compile_fail` for reserved names), and `docs/reference.md`.
  - Add unit and integration tests covering compile-time rejection of reserved names, `Counter::max` under multi-iteration `bench` (verifying peak is NOT divided by `iterations`) and `sim`, and typed units (`ns`, `bytes`, `count`) in `--report` and `metrics.json`.
- Downstream context: once released, `kodecs` (`kodecs-h264-reference/benches/encode.rs`: `latency_max_ns`, `delay_frames_max`) and `moq` (`moq-relay/benches/relay_reconnect_burst.rs`: `peak_handshakes_10ms`, `detect_ms`, `recovery_ms`, `total_ms`) can switch to `Counter::max` and real time units, fixing silent multi-iteration averaging corruption.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
