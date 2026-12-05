# [L] Ship cycles-only swole inspect --native on Intel PEBS

## Goal

`swole inspect --native` profiles one benchmark on real hardware with precise `cycles:pp` samples and shows its hottest source lines and an annotated `objdump` of its hottest functions with per-instruction sample shares, so code Valgrind cannot run (such as rind's AVX-512 IFMA `global_asm!` kernel, on an Intel host with AVX-512 IFMA; Arrow Lake has none) is profiled at the line and instruction level. Intel PEBS ships first. The mode fails loudly on a host without a precise PMU, and refuses AMD explicitly (when the `ibs_op` PMU exists) until [inspect-native-amd](/quest/m1/inspect-native-amd.md) lands: AMD's `cycles:pp` opens through IBS, but unweighted it tracks the op mix, not the stalls. Miss events are out of scope.

## Plan

Decided 2026-12-04 (maintainer, [kixel-ai/swole#193](https://github.com/kixel-ai/swole/pull/193#issuecomment-7416889549)): ✅ ship `swole inspect --native` cycles-only, with line and instruction views, Intel (PEBS) first and AMD after repeated latency-weighted runs; no miss events in v1 (rejected: shipping with miss events; dropping native inspect).

Per [docs/native-inspect.md](/docs/native-inspect.md):

- Reuse `profile.rs`'s whole-CPU `cycles:pp` sampling, the harness's start and stop around its clock, and the resolver that walks inlined frames (lines take the innermost inlined frame outside Rust's standard library, as functions already do).
- Add a per-line rollup and an annotated `objdump` view of the hottest functions, like `inspect`'s Callgrind view. The instruction view is the core feature: `asm!` blocks resolve to one line and `global_asm!` has no line table.
- Default to about 20k samples (1 s at period 250,007), which kept each top-10 line within about 0.5 to 1 percentage point across runs on most rows (mostly AMD data; Intel RustCrypto RSA stayed near 2 points even at 50k samples).
- Open the precise event explicitly and fail if it cannot open; never fall back to non-precise `cycles` (perf's `cycles:P` does so silently).
- Check for the `ibs_op` PMU at setup and fail with a pointer to inspect-native-amd, since AMD's `cycles:pp` opens and would otherwise ship the unweighted IBS profile the spike rejected.
- Whole-CPU sampling needs `perf_event_paranoid` at most 0 or `CAP_PERFMON`; fail the run above that, with the error `Sampling::probe` already gives (never skip as `bench`'s optional profile does). Per-process `cycles:ppu` at paranoid 2 was untested in the spike and stays out.
- Label native line and instruction shares as able to move with load, never as exact.
- Verify on an Intel host (the spike used Arrow Lake) against a synthetic `div` or DRAM-chase loop whose stalling instruction is known.

## Hosts

- linux - requires Linux perf precise sampling (Intel PEBS) and `objdump`

## Related

- [Profile hot functions on standalone bench runs](/quest/m1/agent-profiling/bench-standalone-profile.md) - shares `profile.rs`'s `cycles:pp` path
