# [M] Ship cycles-only swole inspect --native on Intel PEBS

## Goal

`swole inspect --native <bench>` profiles a single benchmark on Intel PEBS hardware with precise `cycles:pp` samples and prints both the hottest source lines and an annotated `objdump` disassembly of the hottest functions with per-instruction sample shares (including no-line-table `global_asm!` kernels), labeled as able to move with load and SMT siblings, while failing loud without a precise PMU, when `<base>` is passed, or on AMD hosts until IBS lands. Non-goal: miss events, `<base>` paired native diffing, or silent fallback to non-precise `cycles`.

## Plan

Decided 2026-12-04 (maintainer, [kixel-ai/swole#193](https://github.com/kixel-ai/swole/pull/193#issuecomment-7416889549)): ✅ ship `swole inspect --native` cycles-only with line and instruction views, Intel PEBS first (refusing AMD until [AMD IBS](/quest/m1/native-inspect/amd-ibs.md) lands), no miss events in v1 (rejected: shipping with miss events; dropping native inspect).

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ single-run `swole inspect --native <bench>` only in v1, failing loud if `<base>` is passed with `--native` (rejected: adding `<base>` side-by-side native diffing in v1).

Implementation guidance (see [docs/native-inspect.md](/docs/native-inspect.md)):

- Reuse `profile.rs`'s whole-CPU `cycles:pp` sampling, `cores::reserve`, harness clock start/stop bracketing, PID filtering, scheduling/loss/throttle fail-closed checks, and `addr2line` inlined-frame resolver (skipping Rust stdlib frames so lines resolve to the innermost non-stdlib frame).
- Default to ~20k samples (1 s timed window at period 250,007, separate from `bench`'s 250 ms `PROFILED`), reporting sample count and labeling native line/instruction shares as able to move with load and SMT siblings.
- Extend `profile::Object` to return `(file, line)` and mapped object / ELF address alongside function name so `inspect.rs`'s `objdump` disassembly view handles both the benchmark binary and shared-object mappings, and keep unresolved sample weight visible rather than renormalizing it away.
- Relax `inspect.rs:225-230`'s `known == 0` line-table error under `--native` so `global_asm!` kernels with no line table (such as `rind`'s IFMA kernel) still render their annotated instruction view.
- Open the precise event explicitly (`precise_ip == 2`) and fail loud (never falling back to non-precise `cycles`) when there is no precise PMU, when the precise event cannot open, when `perf_event_paranoid > 0` without `CAP_PERFMON` (reusing `Sampling::probe`'s error), or when `ibs_op` exists (refusing AMD with a pointer to [kixel-ai/swole#211](https://github.com/kixel-ai/swole/issues/211)). Add a test triggering every failure path plus coverage for a no-line-table symbol and a shared-object mapping.
- Validate on an Intel PEBS host (`desktop`, pinned P-core; check E-core behavior separately before claiming equivalence) through swole's timed window on a synthetic `div` or DRAM-chase loop, verifying the stalling instruction takes most samples.

## Hosts

- linux - requires Linux perf Intel PEBS (`cycles:pp`) and `objdump`

## Closes

- [#210](https://github.com/kixel-ai/swole/issues/210)

## Related

- [Ship latency-weighted swole inspect --native on AMD IBS](/quest/m1/native-inspect/amd-ibs.md) - removes the AMD `ibs_op` refusal once latency weighting is validated
