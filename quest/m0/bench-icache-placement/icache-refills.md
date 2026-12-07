# [S] Count validated vendor instruction-cache refill events in bench

## Goal

`swole bench` counts validated vendor instruction-cache refill events beside generic `L1-icache-load-misses` where the host PMU supports them (starting with AMD Zen 4 and Zen 5 `ic_cache_fill_l2` and `ic_cache_fill_sys`), reports them separately from generic L1i misses (and marks unsupported or unscheduled events unavailable, never zero), and keeps `swole quick` unchanged at its single 6-event pass.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#276](https://github.com/kixel-ai/swole/issues/276)):

- ✅ Count vendor instruction-cache refill events in `bench` only, keeping `quick` at its 1-pass / 6-event set (rejected: adding them to `quick`, which would push AMD Zen 4/5 from 1 pass to 2 passes on its 6 programmable counters and roughly double whole-workspace `quick` runtime).

Implementation guidance:

- Extend `crates/cargo-swole/src/perf.rs` alongside the existing AMD Zen 4/5 `Zen::of` + `sysfs()` event definitions to probe and count AMD `ic_cache_fill_l2:u` (`event=0x82`) and `ic_cache_fill_sys:u` (`event=0x83`) in `bench` (keeping generic `L1-icache-load-misses:u` as its own separate metric).
- Only report refill events on validated vendor/CPU mappings (do not guess unverified aliases on other architectures). Omit unsupported or unschedulable refill events during probing only (leaving them absent/unavailable rather than reporting zero); once admitted by the probe, keep all normal measurement trust checks intact, including failing the run if multiplexing occurs during measurement.
- Derive a clear instruction-cache refills-per-instruction (or MPKI) diagnostic in `diagnose.rs` when both refill events and `instructions:u` are present, without conflating it with generic `L1-icache-load-misses`.
- Update `docs/reference.md` to document the vendor refill metrics, and validate on an AMD Zen 4/5 host against `perf stat` on a single benchmark row, plus unit tests covering event encoding, Zen 4/5 vs non-AMD selection, and absent-event handling.

## Related

- [#276](https://github.com/kixel-ai/swole/issues/276) - epic README closes this issue once both children land
- [Measure paired bench hardware counters across executable copies for placement spread](/quest/m0/bench-icache-placement/counter-copies.md) - reports between-copy placement spread on these refill counts
