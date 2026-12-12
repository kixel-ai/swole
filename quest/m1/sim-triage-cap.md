# [S] Bound standalone sim's stdout triage on large suites

## Goal

A standalone `swole sim` of a large suite prints stdout an agent can read whole: today it prints every benchmark's count and its hottest function, two lines a benchmark, so `rind`'s 572 benchmarks print about 1,150 lines (about 150 KiB) and `moq`'s whole workspace of 3,522 about 7,000, while `--report` already holds every row.

## Plan

- Above a fixed suite size, print the counts and hot functions of only the costliest benchmarks by estimated cycles (one opinionated cutoff, no flag), with one line naming how many were left out and that `--report` and `--all-details` hold them; `--all-details` keeps printing every row.
- Update `docs/reference.md` (Hot functions, Output) and the tests that read stdout's tables.

## Waiting

- Maintainer: should a standalone `sim` of a large suite stop printing one count line and one hot-function line per benchmark? Found by the agent-profiling verification ([#339](https://github.com/kixel-ai/swole/pull/339)): 112 `rind` benchmarks printed 230 lines; the documented shape scales linearly.
  - Cap at the costliest 50 (Recommended) - stdout stays a fixed size an agent reads whole, and `--report` and `--all-details` keep every row
  - Keep one line each - every count stays on stdout, which a `grep` already narrows, at about two lines a benchmark
