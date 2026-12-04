# Human confidence, PR scorecards, and release-gate reports

## Goal

Reviewers and release gates get clear, trustworthy before/after performance evidence combining deterministic `sim` and silicon-validated paired `bench` (explicitly checking whether `sim` and hardware agree), plus culprit attribution on `swole bisect` and a measured spike for per-PR release-range cost/benefit ledgers.

Non-goals: reopening multi-benchmark bisect in one commit walk ([kixel-ai/swole#107](https://github.com/kixel-ai/swole/issues/107)), hosting a third-party dashboard service, or coupling `sim` and `bench` execution into one monolithic run.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`):

- ✅ Add a composable `swole report` subcommand over `--report` JSON inputs outputting Markdown by default plus `--html <file>` for self-contained visual scorecards, add `--report` and culprit function/allocation-site attribution to `swole bisect`, and run a measured spike for a per-PR release-range ledger over merge commits (rejected: Markdown-only without `--html`; dropping the per-PR release-ledger spike).

Epic closeout work (once all child quests merge):

- Generate a real before/after `swole report` (Markdown and `--html`) on a `rind` or `moq` change comparing `sim` and paired `bench` reports to confirm divergence detection, cost/benefit clarity, and clean standalone rendering.
