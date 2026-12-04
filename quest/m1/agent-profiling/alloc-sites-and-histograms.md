# [M] Fix alloc-site mismatches and collect allocation histograms

## Goal

`swole sim` preserves allocation sites without silently discarding hundreds of valid sites over an off-by-one call-count discrepancy, and every mode's allocation pass collects zero-extra-pass allocation size histograms and `realloc` growth/move counts so agents can spot tiny-allocation churn and missing `with_capacity` calls immediately.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`):

- ✅ Fix the root causes of `sites::checked` mismatches (`realloc(ptr, 0)` returning `NULL` and native-vs-Valgrind CPUID divergence in the `sim` allocation pass), and on any residual mismatch (such as a failed allocation returning `NULL`) keep the Callgrind sites in `--report` annotated with `unmatched_calls` plus a stderr warning instead of discarding all sites (rejected: keeping strict drop-all-sites on any count mismatch).
- ✅ Collect log2 allocation size buckets and `realloc` growth/move counts in `allocs.rs` / `heap.rs` (rejected: deferring allocation histograms to a later pass).

Implementation guidance:

- Investigate and fix the root causes of the Callgrind-vs-heap-pass mismatch seen on `rind` (246 Callgrind allocation calls vs 245 in the allocation pass):
  - First inspect `found.stacks` on the reproducing `rind` row to identify which exact stack holds the extra Callgrind call, checking C-dependency `realloc(ptr, 0)` calls (which return `NULL` on glibc and are not counted by `allocs.rs`), glibc internal allocations, and CPUID-dispatched paths rather than assuming one cause up front.
  - Handle Valgrind-only rows (for example, a portable fallback row registered only when ADX is absent under Valgrind, which is unregistered during native execution) before launching the native heap pass: either run the heap pass in the same registration context or detect rows missing from native discovery and report their heap data as unavailable instead of failing the run before `sites::checked` runs.
  - Preserve the v1 `alloc_sites` contract: keep `alloc_sites` strictly limited to matched allocations that partition `alloc_count`. If a residual discrepancy remains (such as an allocation call that returned `NULL`), emit a stderr warning naming both counts and record the Callgrind sites plus discrepancy (`callgrind_calls`, `alloc_count`, `unmatched_calls`) in a separate additive field (such as `unmatched_alloc_sites`) so existing v1 readers never count failed allocations as successful ones.
- In `allocs.rs`, `preload.rs`, `interpose.rs`, and `heap.rs`:
  - Track a small fixed array of log2 size buckets (e.g., `<=16B`, `<=64B`, `<=256B`, `<=1KiB`, `<=4KiB`, `<=64KiB`, `>64KiB`) and `realloc_count` / `realloc_moved_count` inside the existing lock in `Table` (no extra pass, negligible overhead).
  - Emit the histogram and `realloc` counts into `--report` (additive fields, `schema_version: 1`) so [single-run-findings](/quest/m1/agent-profiling/single-run-findings.md) can flag tiny-allocation bursts (`SmallVec`/stack candidates) and repeated `realloc` growth (`with_capacity` candidates).
- Keep the `swole` harness protocol additive and keep `sim` instruction/cycle fingerprints untouched (only the allocation interposer hash moves, which `heap::fingerprint` already tracks).

## Related

- [Surface Valgrind-hidden CPU features and native-only rows](/quest/m1/agent-profiling/valgrind-cpu-features.md) - shared CPUID-divergence surface
- [Emit ranked single-run investigation flags in stdout and reports](/quest/m1/agent-profiling/single-run-findings.md) - consumes size histograms and `realloc` growth counts
