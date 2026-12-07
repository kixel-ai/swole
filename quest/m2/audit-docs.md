# [M] Audit the docs

## Goal

Run the `docs` audit: `quest audit docs` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

- Baseline: audited [40320d4](https://github.com/kixel-ai/swole/commit/40320d4f29c9a363c503524388b19044f1ca1186).
- Check first: compare `docs/reference.md`'s synopsis with the installed runner's `swole --help`, check install examples against the crates.io API, and run the harness README doctests with `just doc`.

## Audit

- docs

## Scheduled

- 2026-12-06

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
