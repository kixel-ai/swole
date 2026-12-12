# [S] Bound standalone sim's stdout triage on large suites

## Goal

A standalone `swole sim` of a large suite prints stdout an agent can read whole: today it prints every benchmark's count and its hottest function, two lines a benchmark, as measured, 230 lines (29 KiB) for 112 `rind` benchmarks; by the same shape, an estimated 1,150 for `rind`'s 572 and 7,000 for `moq`'s 3,522 (which Valgrind cannot count whole today), while `--report` already holds every row.

## Plan

Decided 2026-12-12 (maintainer, `/quest-run`): ✅ cap stdout at the costliest 50 benchmarks, so stdout stays a fixed size an agent reads whole while `--report` and `--all-details` keep every row (rejected: keeping one count line and one hot-function line per benchmark).

- Above 50 benchmarks, print the counts and hot functions of only the 50 costliest by estimated cycles (one opinionated cutoff, no flag), with one line naming how many were left out and that `--report` and `--all-details` hold them; `--all-details` keeps printing every row.
- Update `docs/reference.md` (Hot functions, Output) and the tests that read stdout's tables.
