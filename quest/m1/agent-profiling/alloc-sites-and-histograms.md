# [M] Fix alloc-site mismatches and collect allocation histograms

## Goal

`swole sim` preserves allocation sites without silently discarding hundreds of valid sites over an off-by-one call-count discrepancy, and every mode's allocation pass collects zero-extra-pass allocation size histograms and `realloc` growth/move counts so agents can spot tiny-allocation churn and missing `with_capacity` calls immediately.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`):

- ✅ Fix the root causes of `sites::checked` mismatches (`realloc(ptr, 0)` returning `NULL` and native-vs-Valgrind CPUID divergence in the `sim` allocation pass), and on any residual mismatch (such as a failed allocation returning `NULL`) keep the Callgrind sites in `--report` annotated with `unmatched_calls` plus a stderr warning instead of discarding all sites (rejected: keeping strict drop-all-sites on any count mismatch).
- ✅ Collect log2 allocation size buckets and `realloc` growth/move counts in `allocs.rs` / `heap.rs` (rejected: deferring allocation histograms to a later pass).

Implementation guidance:

- Investigate and fix the root causes of the Callgrind-vs-heap-pass mismatch seen on `rind` (246 Callgrind allocation calls vs 245 in the allocation pass):
  - `realloc(ptr, 0)` frees the block and returns `NULL` on glibc, which `allocs.rs` does not count as an allocation while Callgrind records a call to `realloc`. Account for `realloc` zero-size calls consistently (or track `realloc_zero` separately).
  - Under `sim`, the allocation pass currently runs natively on host CPUID while Callgrind runs under Valgrind's emulated CPUID; check whether runtime CPU-feature dispatch changes allocation counts between passes and align or flag it explicitly.
  - If a residual discrepancy still exists (for example, an allocation call that returned `NULL`), emit a clear stderr note naming both counts and retain `alloc_sites` in `--report` with an additive `alloc_sites_unmatched` / `unmatched_calls` field rather than dropping all sites.
- In `allocs.rs`, `preload.rs`, `interpose.rs`, and `heap.rs`:
  - Track a small fixed array of log2 size buckets (e.g., `<=16B`, `<=64B`, `<=256B`, `<=1KiB`, `<=4KiB`, `<=64KiB`, `>64KiB`) and `realloc_count` / `realloc_moved_count` inside the existing lock in `Table` (no extra pass, negligible overhead).
  - Emit the histogram and `realloc` counts into `--report` (additive fields, `schema_version: 1`) so [single-run-findings](/quest/m1/agent-profiling/single-run-findings.md) can flag tiny-allocation bursts (`SmallVec`/stack candidates) and repeated `realloc` growth (`with_capacity` candidates).
- Keep the `swole` harness protocol additive and keep `sim` instruction/cycle fingerprints untouched (only the allocation interposer hash moves, which `heap::fingerprint` already tracks).

## Related

- [Surface Valgrind-hidden CPU features and native-only rows](/quest/m1/agent-profiling/valgrind-cpu-features.md) - shared CPUID-divergence surface
- [Emit ranked single-run investigation flags in stdout and reports](/quest/m1/agent-profiling/single-run-findings.md) - consumes size histograms and `realloc` growth counts
