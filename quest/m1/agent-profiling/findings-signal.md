# [M] Calibrate findings accuracy, top-down stalls, and hot-function signals

## Goal

`swole`'s single-run `findings` in `crates/cargo-swole/src/diagnose.rs` surface real hardware stalls on wide out-of-order CPUs, flag dominant runtime hot-function bottlenecks (`copy-heavy`, `allocator-cpu`, `siphash-heavy`), and stop over-firing on Callgrind's branch predictor, sub-microsecond warm-bench MPKI counts, and wrong `itlb-misses` guidance.

Non-goals: automatic cross-benchmark sibling comparisons (such as `rind` vs `aws-lc-rs`); Valgrind-only workarounds superseded by [swole-sim](/quest/m1/swole-sim/README.md); per-benchmark threshold configuration knobs.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Fire top-down hardware findings (`frontend-bound`, `memory-bound`, `core-bound`, `bad-speculation`, plus level-2 splits) directly once slot share exceeds `20%`, keeping `low-ipc` as the fallback when no top-down breakdown is available (rejected: keeping the `IPC < 1.0` prerequisite, which hides 25%-30% stalls on wide Zen 5 / Lion Cove cores running at IPC 1.5-2.6; raising the IPC gate to a higher width-dependent number).
- ✅ Add symbol-based hot-function findings for copy/zeroing (`copy-heavy`: `memcpy`/`memmove`/`memset` >= 15% cycle share), allocator CPU (`allocator-cpu`: `malloc`/`calloc`/`realloc`/`free` / `_int_malloc` / `_int_free` >= 15% cycle share), and Rust stdlib SipHash (`siphash-heavy`: `Sip13Rounds` / `RandomState::hash_one` >= 10% cycle share) from `sim` and `bench` function profiles (rejected: copy/allocator only without SipHash; skipping symbol-based findings).
- ✅ Raise `sim`'s `branch-misses` threshold to `15%` miss rate / `15` MPKI while keeping hardware `bench` at `5%` / `5` MPKI, add a minimum-misses / minimum-instructions floor to warm `bench` `mpki()`, and lower `realloc-moves` from `> 16` to `>= 8` (rejected: suppressing `branch-misses` in `sim` entirely; leaving `sim` at `5%` and `realloc-moves` at `16`).
- ✅ Fix `itlb-misses` advice text (culprit PR [kixel-ai/swole#239](https://github.com/kixel-ai/swole/pull/239)) from data-TLB guidance (`"back hot data with huge pages"`) to instruction-TLB guidance (code layout, hot-cold splitting, or huge code pages).

Implementation guidance:

- **Top-down stalls (`diagnose.rs`):** evaluate `bound(measures)` directly when `warm` holds and any top-down stall bucket's conservative lower bound (`Span::least`) exceeds `20.0%` (scoring `impact` as `least / 20.0`, preferring level-2 splits when present). Fall back to `low-ipc` (`IPC < 1.0`) when no top-down breakdown exists or when IPC is below `1.0` without a single top-down bucket above `20%`.
- **Symbol-based hot-function findings (`diagnose.rs` + `Single<'a>`):** pass the benchmark's resolved hot functions (from `sim` Callgrind functions and `bench` PEBS/IBS samples) into `Single<'a>`, sum self-cycle shares across matching symbols per category, and emit `copy-heavy`, `allocator-cpu`, and `siphash-heavy` when the category's share exceeds its threshold. Guard matching cleanly against libc/musl/MSVC variants (e.g. `__memcpy_avx_unaligned_erms`, `__memset_avx2_unaligned_erms`, `_int_malloc`, `core::hash::sip::Sip13Rounds`).
- **Threshold calibration (`diagnose.rs`):**
  - Split `branch-misses` thresholds between simulated counts (`sim`: `15.0%` / `15.0` MPKI) and hardware counts (`bench`/`quick`: `5.0%` / `5.0` MPKI).
  - Add a minimum misses floor in `mpki()` for warm (`!single.cold`) hardware `bench` runs (for example requiring at least a small per-call miss count or total measured misses across the sample window so ~100 ns benchmarks with a handful of misses do not fire `l1i-misses` or `ll-misses`).
  - Lower `flag::MOVED` so `realloc-moves` triggers at `>= 8` moved reallocations (catching single-`Vec` `O(log n)` growth).
  - Separate `dtlb-misses` (`"touch fewer pages, or back hot data with huge pages"`) from `itlb-misses` (`"code spans too many pages: split cold paths out or shrink hot functions"`).
- Add unit tests in `diagnose.rs` covering wide-IPC top-down stalls (IPC > 1.5 with >= 20% frontend/memory bound), all three symbol-based findings, `sim` vs `bench` `branch-misses` thresholds, sub-microsecond warm `bench` MPKI gating, `realloc-moves` at 8 moves, and `itlb-misses` wording.
