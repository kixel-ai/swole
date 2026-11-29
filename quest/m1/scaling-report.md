# [S] Scaling classes in --report and metrics.json

## Goal

`--report` records each sweep's fitted complexity class (and, with `<base>`, the base's), so a consumer reads a class regression from the report rather than only from the printed [scaling table](/README.md#scaling).

## Plan

The table shipped first, and a new `--report` field is a schema change, so this waits on the maintainer's call on its shape.

## Waiting

- Maintainer: where do the classes go in `--report`?
  - A new top-level `scaling` object keyed by benchmark and measure (Recommended) - a new field keeps `SCHEMA_VERSION`, and reads apart from per-benchmark measures
  - A `scaling` entry in each case's measures - repeats a sweep's class on every size's case
  - Leave the report as it is - the table alone shows it
