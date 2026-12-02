# [S] Scaling classes in --report and metrics.json

## Goal

`--report` records each sweep's fitted complexity class (and, with `<base>`, the base's), so a consumer reads a class regression from the report rather than only from the printed [scaling table](/README.md#scaling).

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#72](https://github.com/kixel-ai/swole/pull/72)): ✅ keep this follow-up (rejected: drop).

Decided 2026-11-29 (maintainer, on the scaling PR): ✅ a new top-level `scaling` object in `--report`, keyed by benchmark and measure, which keeps `SCHEMA_VERSION` as a new field does (rejected: leaving the shape to the implementer; dropping). The table shipped first.

Carry through the explicit `unfitted` state from [scaling-unfitted](/quest/m1/scaling-unfitted.md) so sweeps matching none of `O(1)..O(n^2)` export as unfitted rather than forcing a bogus complexity class.

## Required

- [Allow scaling sweeps to report that no supported class fits](/quest/m1/scaling-unfitted.md) - defines the unfitted state before exporting scaling classes in `--report`
