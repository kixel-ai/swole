# [M] Calibrate findings accuracy, top-down stalls, and hot-function signals

## Goal

`swole`'s single-run `findings` in `crates/cargo-swole/src/diagnose.rs` surface real hardware stalls on wide out-of-order CPUs, flag dominant runtime hot-function bottlenecks (`copy-heavy`, `allocator-cpu`, `siphash-heavy`) from cycle-based profiles, and stop over-firing on Callgrind's branch predictor, sub-microsecond warm-bench MPKI counts, and wrong `itlb-misses` guidance.

Non-goals: automatic cross-benchmark sibling comparisons (such as `rind` vs `aws-lc-rs`); Valgrind-only workarounds superseded by [swole-sim](/quest/m1/swole-sim/README.md); per-benchmark threshold configuration knobs.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Fire top-down hardware findings (`frontend-bound`, `memory-bound`, `core-bound`, `bad-speculation`, plus level-2 splits) directly once slot share exceeds `20%`, keeping `low-ipc` as the fallback when no top-down breakdown is available (rejected: keeping the `IPC < 1.0` prerequisite, which hides 25%-30% stalls on wide Zen 5 / Lion Cove cores running at IPC 1.5-2.6; raising the IPC gate to a higher width-dependent number).
- ✅ Add symbol-based hot-function findings for copy/zeroing (`copy-heavy`: `memcpy`/`memmove`/`memset` >= 15% cycle share), allocator CPU (`allocator-cpu`: `malloc`/`calloc`/`realloc`/`free` / `_int_malloc` / `_int_free` >= 15% cycle share), and Rust stdlib SipHash (`siphash-heavy`: `core::hash::sip::` / `DefaultHasher` / `BuildHasher::hash_one` >= 10% cycle share) from cycle-based function profiles (rejected: copy/allocator only without SipHash; skipping symbol-based findings).
- ✅ Raise `sim`'s `branch-misses` threshold to `15%` miss rate / `15` MPKI while keeping hardware `bench` at `5%` / `5` MPKI, add a minimum-misses / minimum-instructions floor to warm `bench` `mpki()`, and lower `realloc-moves` from `> 16` to trigger at `>= 8` moved reallocations (rejected: suppressing `branch-misses` in `sim` entirely; leaving `sim` at `5%` and `realloc-moves` at `> 16`).
- ✅ Fix `itlb-misses` advice text (culprit PR [kixel-ai/swole#239](https://github.com/kixel-ai/swole/pull/239)) from data-TLB guidance (`"back hot data with huge pages"`) to instruction-TLB guidance (code layout, hot-cold splitting, or huge code pages).

Implementation guidance:

- **Top-down stalls (`diagnose.rs`):** evaluate the `20.0%` threshold against eligible level-1 buckets (`frontend-bound`, `backend-bound`, `bad-speculation`) using each bucket's conservative lower bound (`Span::least`) BEFORE narrowing to level-2 children. Pick the strongest qualifying level-1 bucket and narrow to its larger level-2 child (`fetch-latency`/`fetch-bandwidth`, `memory-bound`/`core-bound`, `branch-mispredicts`/`machine-clears`) only when that child also exceeds `20.0%`, so a qualifying parent (such as 30% `frontend-bound` split 12%/18% across fetch latency and fetch bandwidth) is never dropped. Score `impact` as `least / 20.0`, and fall back to `low-ipc` (`IPC < 1.0`) when no top-down breakdown exists or when IPC is below `1.0` without any top-down bucket past `20.0%`.
- **Symbol-based hot-function findings (`diagnose.rs` + `Single<'a>`):** apply the cycle-share thresholds (`15%` / `10%`) strictly to cycle-based profiles: Callgrind estimated cycles in `sim` and Intel PEBS `cycles:pp` samples in `bench`. Do not apply cycle-share thresholds to AMD IBS dispatch-op counts (`bench`) or tag-to-complete latency-weighted samples (`inspect --native`, landed in [kixel-ai/swole#266](https://github.com/kixel-ai/swole/pull/266), which can double-count overlapping stalls across concurrent operations); leave AMD IBS out of symbol-based findings unless a separately calibrated, explicitly labeled rule is added. Match runtime helper symbols across libc/musl/MSVC variants (e.g. `__memcpy_avx_unaligned_erms`, `__memset_avx2_unaligned_erms`, `_int_malloc`) and Rust stdlib SipHash paths (`core::hash::sip::`, `DefaultHasher`, `core::hash::BuildHasher::hash_one`, since `Sip13Rounds` is `#[inline]` and does not appear as a standalone symbol).
- **Threshold calibration (`diagnose.rs`):**
  - Split `branch-misses` thresholds between simulated counts (`sim`: `15.0%` / `15.0` MPKI) and hardware counts (`bench`/`quick`: `5.0%` / `5.0` MPKI).
  - Add a minimum misses floor in `mpki()` for warm (`!single.cold`) hardware `bench` runs (requiring enough per-call or total measured misses across the sample window so ~100 ns benchmarks with a handful of misses do not fire `l1i-misses` or `ll-misses`).
  - Set `flag::MOVED = 7` (since `past()` uses strict `least > threshold` at `diagnose.rs:678`) so `>= 8` moved reallocations triggers `realloc-moves` (catching single-`Vec` `O(log n)` growth).
  - Separate `dtlb-misses` (`"touch fewer pages, or back hot data with huge pages"`) from `itlb-misses` (`"code spans too many pages: split cold paths out or shrink hot functions"`).
- Add unit tests in `diagnose.rs` covering wide-IPC top-down stalls (IPC > 1.5 with >= 20% frontend/memory bound, plus 30% `frontend-bound` split 12%/18% across level-2 children), all three symbol-based findings (and verifying non-cycle dispatch profiles do not trigger cycle-share findings), `sim` vs `bench` `branch-misses` thresholds, sub-microsecond warm `bench` MPKI gating, `realloc-moves` firing at 8 moves and not at 7, and `itlb-misses` wording.
