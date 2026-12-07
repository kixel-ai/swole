# [M] Lease one core type on hybrid AMD hosts in bench

## Goal

On Linux hosts whose CPUs share one `cpu` PMU across heterogeneous core types (such as AMD Zen 5 / Zen 5c hybrids), `swole bench` identifies each CPU's core class within the eligible candidate set, leases only cores of the fastest eligible class for both sides of a run (reusing the timing CPU set across every counter copy), and records the selected core class in the native host fingerprint while leaving homogeneous hosts unchanged.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#277](https://github.com/kixel-ai/swole/issues/277)):

- ✅ Track AMD hybrid single-core-class leasing in `m0` so `moq-dev/moq` can drop its custom `bench/kuic.py` `perf stat` pinning workaround (rejected: deferring to `m1`; leaving hybrid AMD pinning in consumer scripts).

Implementation guidance:

- Today `crates/cargo-swole/src/perf.rs` (`Pmu::find`) and `crates/cargo-swole/src/cores.rs` (`performance`) only filter to P-cores via Intel's `/sys/bus/event_source/devices/cpu_core/cpus`. On AMD hybrids (for example Ryzen AI 9 HX 370, where CPUs 0-3 are Zen 5 and 4-11 are Zen 5c), all CPUs share the `cpu` PMU, so `cores.rs` leases from the highest CPU index first (picking slower Zen 5c cores first) and mixes Zen 5 and Zen 5c across runs.
- Keep this quest scoped to classifying core types within the candidate CPU set `Pmu::find` / `performance` already selects (do not duplicate [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md)'s `/sys/devices/system/cpu/isolated` whole-core filtering and loud-failure logic here). Structure the selector so whole-core isolation filtering runs before core-class classification once [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) lands, meaning if isolated whole cores span only one class, that class is kept, and if they span multiple classes, the fastest isolated class is chosen.
- Identify each CPU's core class using AMD CPUID leaf `0x80000026` (Extended CPU Topology heterogeneous core type). Do not fall back to `cpuinfo_max_freq`, `amd_pstate_highest_perf`, or `cache/index3/size` when leaf `0x80000026` is absent or reports a single core type: homogeneous AMD CPUs (such as Zen 3 with `amd-pstate` prefcore ranking or X3D dual-CCD parts) vary in those values across identical core types and must remain classified as homogeneous so their CPU pool, native fingerprint, and timing noise-floor caches stay unchanged.
- Keep `swole quick` on all allowed CPUs (matching how Intel hybrid `quick` prefers the widest PMU for fast whole-workspace feedback).
- Record the selected core class (and that it came from CPUID `0x80000026`) in `fingerprint::Native` only when the host's shared-PMU CPUs are heterogeneous, so homogeneous hosts keep their existing native fingerprints and noise-floor caches intact. Update `docs/reference.md` to describe shared-PMU hybrid core selection and fingerprinting.
- Reuse the timing CPU set across base, head, and every placement copy of a paired run: the single leased timing CPU for narrow single-threaded runs, and the full leased spread set (restricted to the selected core class) for threaded runs.
- Test with synthetic topology/CPUID fixtures covering mixed AMD Zen 5 / Zen 5c, homogeneous AMD (including varying `amd_pstate_highest_perf` / `cpuinfo_max_freq` / L3 sizes without leaf `0x80000026` heterogeneity), existing Intel `cpu_core` / `cpu_atom`, and pre-filtered single-class vs multi-class candidate subsets.

## Closes

- [#277](https://github.com/kixel-ai/swole/issues/277)

## Related

- [Host-isolated cores for bench](/quest/m1/isolated-bench-cores.md) - whole-core `isolcpus` filtering runs on the candidate set ahead of AMD core-class selection
- [Measure paired bench hardware counters across executable copies for placement spread](/quest/m0/bench-icache-placement/counter-copies.md) - reuses the leased timing CPU set across every placement copy
