# [S] Allow scaling sweeps to report that no supported class fits

## Goal

`crates/cargo-swole/src/scaling.rs` checks goodness of fit using a symmetric ratio/log-error criterion so sweeps that match none of the supported classes (`O(1)` through `O(n^2)`, such as exponential `O(2^n)`, cubic `O(n^3)`, decreasing, or discontinuous curves) report an explicit `unfitted` state instead of being forced into a bogus class like `O(1)`. Paired scaling comparisons display transitions such as `O(n) -> unfitted` without claiming `improved` or `regressed`, and suppress verdicts when either side is unfitted.

Non-goals: adding `O(n^3)` or `O(2^n)` complexity classes.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#115](https://github.com/kixel-ai/swole/issues/115)):

- ✅ Add a goodness-of-fit bound so scaling sweeps that fit no supported class report unfitted and suppress invalid paired class-change verdicts (rejected: continuing to force every sweep into `O(1)..O(n^2)`).
- ✅ Show an explicit `unfitted` state in single-run and paired scaling tables (and in future [scaling-report](/quest/m1/scaling-report.md) `--report` output), showing e.g. `O(n) -> unfitted` without an `improved`/`regressed` verdict, using a symmetric ratio/log error criterion so super-quadratic growth cannot sneak into `O(1)` (rejected: omitting unfitted sweeps from the table, which hides regressions like `O(n) -> O(n^3)`).

Culprit: [kixel-ai/swole#72](https://github.com/kixel-ai/swole/pull/72) (`crates/cargo-swole/src/scaling.rs:94-95, 123-130` had no residual-error ceiling and ranked models by one-sided relative RSS `((y_hat - y)/y)^2`, where underestimating huge points is capped at `1.0` per point while overestimating small points is unbounded, causing `O(2^n)` to classify as `O(1)`).

- Replace `Option<Class>` (or wrap `Class`) in `fit()` with an explicit `Fit::Class(Class) | Fit::Unfitted` (keeping `None` only when there are too few distinct sizes, `< 10x` span, or non-positive/non-finite observations).
- Guard model acceptance with a symmetric goodness-of-fit check (such as max or RMS `|ln(y_hat / y)|` on positive predictions, choosing a tolerance that accepts realistic cache-tier or `Vec`-doubling steps in `O(1)..O(n^2)` sweeps while decisively rejecting `O(n^3)`, `O(2^n)`, decreasing, and step-discontinuous curves). Verify the objective does not allow `Class::Constant` to beat higher classes by pinning to small points.
- Update single-run and paired `scaling::table` formatting: single-run prints `unfitted`; paired prints `O(n) -> unfitted` / `unfitted -> O(n)` with no `regressed`/`improved` verdict, and suppresses verdicts when both sides are unfitted.
- Add unit and integration tests covering exponential (`1 << bits`), cubic (`n^3`), decreasing, and paired `O(n) -> O(2^n)` sweeps while verifying existing `O(1)`, `O(log n)`, `O(n)`, `O(n log n)`, and `O(n^2)` fixtures still classify identically.

## Closes

- [#115](https://github.com/kixel-ai/swole/issues/115)

## Related

- [Scaling classes in --report and metrics.json](/quest/m1/scaling-report.md) - exports the same `Fit` result in `--report`
