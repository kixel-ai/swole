# [M] Lease one core type on hybrid AMD hosts in bench

## Goal

On Linux hosts whose CPUs share one `cpu` PMU across heterogeneous core types (such as AMD Zen 5 / Zen 5c hybrids), `swole bench` identifies each CPU's core class while preserving `isolcpus` priority, leases only cores of the fastest eligible class for both sides of a run (and every copy of each side), and records the selected core class in the native host fingerprint.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#277](https://github.com/kixel-ai/swole/issues/277)):

- ✅ Track AMD hybrid single-core-class leasing in `m0` so `moq-dev/moq` can drop its custom `bench/kuic.py` `perf stat` pinning workaround (rejected: deferring to `m1`; leaving hybrid AMD pinning in consumer scripts).

Implementation guidance:

- Today `crates/cargo-swole/src/perf.rs` (`Pmu::find`) and `crates/cargo-swole/src/cores.rs` (`performance`) only filter to P-cores via Intel's `/sys/bus/event_source/devices/cpu_core/cpus`. On AMD hybrids (for example Ryzen AI 9 HX 370, where CPUs 0-3 are Zen 5 and 4-11 are Zen 5c), all CPUs share the `cpu` PMU, so `cores.rs` leases from the highest CPU index first (picking slower Zen 5c cores first) and mixes Zen 5 and Zen 5c across runs.
- Preserve isolated-core priority first (aligned with [isolated-bench-cores](/quest/m1/isolated-bench-cores.md)): intersect allowed CPUs with usable isolated CPUs when `/sys/devices/system/cpu/isolated` is non-empty (failing loudly if isolated CPUs exist on the host but none are usable, rather than silently falling back to shared CPUs), then classify the eligible CPUs by core type.
- Identify each CPU's core class using reliable per-CPU signals: prefer AMD CPUID leaf `0x80000026` core type where exposed, with sysfs `cpufreq/cpuinfo_max_freq` / `amd_pstate_highest_perf` / L3 cache size (`cache/index3/size`) as fallback when leaf `0x80000026` is unavailable. Select the fastest single class present in the eligible set (so if `isolcpus` sets aside only one class, lease that class; if it spans multiple classes, lease the fastest isolated class).
- Keep `swole quick` on all allowed CPUs (matching how Intel hybrid `quick` prefers the widest PMU for fast whole-workspace feedback).
- Record the selected core class (and how it was identified) in `fingerprint::Native` only when the host's shared-PMU CPUs are heterogeneous, so homogeneous hosts keep their existing native fingerprints and noise-floor caches intact. Update `docs/reference.md` to describe shared-PMU hybrid core selection and fingerprinting.
- Hold the same leased physical core across base, head, and every placement copy of a paired run.
- Test with synthetic sysfs/topology fixtures covering mixed AMD Zen 5 / Zen 5c, homogeneous AMD, existing Intel `cpu_core` / `cpu_atom`, isolated subsets, and an excluded isolation set that fails loudly.

## Closes

- [#277](https://github.com/kixel-ai/swole/issues/277)

## Related

- [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) - shares Linux core-selection and `isolcpus` priority in `cores.rs`
- [Multi-copy counter passes and placement spread in paired bench](/quest/m0/bench-icache-placement/counter-copies.md) - holds the leased core class across every placement copy
