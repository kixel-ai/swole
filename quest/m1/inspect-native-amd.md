# [M] Ship swole inspect --native on AMD IBS

## Goal

`swole inspect --native` runs on AMD Zen hosts by decoding raw IBS op samples and weighting each by its tag-to-complete latency, with a sample count set from repeated runs and labels that say whether the shares are cycle shares or a latency diagnostic. Miss events stay out of scope.

## Plan

Decided 2026-12-04 (maintainer, [kixel-ai/swole#193](https://github.com/kixel-ai/swole/pull/193#issuecomment-7416889549)): ✅ ship `swole inspect --native` cycles-only, with line and instruction views, Intel (PEBS) first and AMD after repeated latency-weighted runs; no miss events in v1 (rejected: shipping with miss events; dropping native inspect).

Per [docs/native-inspect.md](/docs/native-inspect.md):

- Plain AMD `cycles:pp` tags the next op dispatched, so its profile tracks the op mix (a DRAM-missing load drew 8.5%). Decode `PERF_SAMPLE_RAW` `IbsOpData` and weight by tag-to-complete (99.3% on that load).
- Before shipping, run repeated latency-weighted measurements to set the sample count, and decide from them whether the weights may show as cycle shares or only as a latency diagnostic (overlapping ops share the weight: in the `div` loop the dependent `add`s inherit the divide's wait). Bring that choice to the maintainer.
- Label instruction shares as moving with load on the core's SMT sibling.
- Keep inspect-native's whole-CPU sampling, failing above paranoid 0 without `CAP_PERFMON`. (At paranoid 2 only the per-process `ibs_op/swfilt=1/u` opened in the spike, which this design does not use.)

## Hosts

- linux - requires Linux perf AMD IBS op sampling and `objdump`

## Required

- [Ship cycles-only swole inspect --native on Intel PEBS](/quest/m1/inspect-native.md) - the line and instruction views this adds AMD sampling to

## Related

- [#196](https://github.com/kixel-ai/swole/issues/196) - `bench`'s AMD hot-function table counts the same unweighted IBS samples
