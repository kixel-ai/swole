# [XS] Fail a measurement when swole::Counter overflows

## Goal

`swole::Counter::add` detects `u64` overflow inside a measurement window, preserves the overflow error across subsequent additions, and fails the measurement naming the counter across `sim`, `quick`, and `bench`, while keeping genuine zero counts valid and reportable.

Non-goals: widening `swole::Counter` to `u128`.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#118](https://github.com/kixel-ai/swole/issues/118)): ✅ detect `u64` overflow in `swole::Counter::add` and fail the measurement naming the counter (rejected: keeping unchecked wrapping `fetch_add`).

Culprit: [kixel-ai/swole#57](https://github.com/kixel-ai/swole/pull/57) (`crates/swole/src/recorded.rs:79` used unchecked `self.count.fetch_add(n, Ordering::Relaxed)` which wraps modulo `2^64` silently; in `bench`, counters reset once per sample rather than per call, so even moderate per-call counts can wrap across many iterations).

- In `crates/swole/src/recorded.rs:72-84, 118-141, 187-208`, add `Misuse::Overflow = 3` to the existing lock-free `MISUSED` / `MISUSED_BY` mechanism (which `recorded::check()` already validates at the end of every count and timed sample).
- In `Counter::add`, check `let prev = self.count.fetch_add(n, Ordering::Relaxed); if prev.checked_add(n).is_none() { misuse(Misuse::Overflow, self); }`. This stays lock-free (no CAS loop), fires even under concurrent multi-threaded adds (any non-negative sum reaching `>= 2^64` has an atomic step where `prev.checked_add(n)` is `None`), and preserves the error across later additions.
- Also check `crates/cargo-swole/src/recorded.rs:60`, where `value as f64` currently truncates `u64` counts `> 2^53` before `metrics::whole` checks `< 9e15`: keep exact `u64` values (or fail loudly on `> 2^53` when exact precision is required) so no exact count loses low bits silently.
- Add tests covering:
  - Single-call overflow (`TOTAL.add(u64::MAX); TOTAL.add(1);`) and follow-up additions after overflow failing the run naming `audit_total` (per `AGENTS.md`'s rule that every fail-closed error has a test that triggers it).
  - A genuine zero count (`TOTAL.add(0)` or unused registered counter if applicable) remaining valid and exported as `0`.

## Closes

- [#118](https://github.com/kixel-ai/swole/issues/118)
