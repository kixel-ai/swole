# [S] Add --report and culprit attribution to swole bisect

## Goal

`swole bisect` supports `--report <file>` (machine-readable JSON of the bisect walk and verdict) and prints the culprit commit's function and allocation-site diff (`culprit^` vs `culprit`) directly below the bisect table, so agents and humans immediately see *why* the first bad commit regressed without running a second compare command.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ add `--report` and culprit function/allocation-site attribution to `swole bisect` (rejected: leaving `bisect` with only a bare commit/count table; reopening multi-benchmark bisect [kixel-ai/swole#107](https://github.com/kixel-ai/swole/issues/107)).

Implementation guidance:

- During `bisect.rs`, both `first - 1` (`culprit^`) and `first` (`culprit`) are already measured as `Counts` (with full `functions`, `sites`, `details`, and `text` in `sim` mode). Retain those two `Counts` rather than discarding everything except the single `Reading` scalar.
- Print `diagnose::cause`, `attribution::table`, and `attribution::sites` for the bisected benchmark between `first - 1` and `first` right below the bisect commit table.
- Accept `--report <file>` on `swole bisect` (removing the current rejection in `bisect.rs:130`), writing a structured JSON report (`schema_version: 1`, `mode: "bisect"`, `culprit`, `predecessor`, `benchmark`, `measure`, `steps`, and the `base`/`head` attribution diff).
- Extend `crates/cargo-swole/tests/bisect.rs` to verify both stdout culprit attribution and `--report` JSON output.

## Related

- [Add swole report for unified sim+bench Markdown and HTML scorecards](/quest/m1/confidence-reports/unified-report.md) - consumes structured reports
