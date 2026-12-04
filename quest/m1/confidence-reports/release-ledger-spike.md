# [S] Spike a per-PR cost/benefit release ledger over merge commits

## Goal

Evaluate and document a practical design for generating a per-PR cost/benefit release ledger over a release range (`<prev-release>..<new-release>`), attributing every major win and regression in a release to its merge commit/PR using cached `sim` results (or Kixel Quest's per-merge `metrics.json` history) paired with endpoint `bench`, without reopening multi-benchmark bisect ([kixel-ai/swole#107](https://github.com/kixel-ai/swole/issues/107)).

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ run a measured spike before committing to a shipped release-ledger subcommand (rejected: skipping the spike; reviving multi-benchmark bisect in one walk).

Spike plan:

- Pick a real release window of 15 to 40 first-parent merge commits in `rind` or `moq`.
- Prototype two attribution strategies in a throwaway branch/script and compare wall-clock cost, cache hit rate, and signal quality:
  1. **History-first (Kixel Quest `metrics.json`)**: ingest existing per-commit `sim` metrics from merge-queue history, cross-check endpoints with paired `swole bench <prev-release>`, and group benchmark movements by merge commit/PR (cost/benefit: wall time, instructions/cycles, allocations, `.text`, PR title/link).
  2. **Local warm-worktree walk**: run `swole sim` across first-parent merge commits relying on content-addressed reuse (`reuse.rs` + `mbx-cache` from [sim-mbx-cache](/quest/m1/sim-mbx-cache.md)) so unchanged benchmarks cost zero Valgrind runs, measuring total runtime and incremental rebuild cost.
- Record concrete measurements, failure modes (stacked/partial changes, added/removed benchmarks, fingerprint changes across a release), and a clear build-vs-drop recommendation in `docs/release-ledger.md`.

## Related

- [Add swole report for unified sim+bench Markdown and HTML scorecards](/quest/m1/confidence-reports/unified-report.md) - presentation layer if promoted
- [Share sim counts through mbx-cache](/quest/m1/sim-mbx-cache.md) - accelerates local multi-commit walks
