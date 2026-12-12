# [M] Audit the docs

## Goal

All docs outside `quest/` (READMEs, `docs/`, comments, snippets, and export doc comments) match the code: check claims against source, CLI examples against `--help`, links with a GET, and crates.io facts through its API. Fix errors in the audit PR and record the audited commit as the next baseline.

## Plan

- Baseline: audited [40320d4](https://github.com/kixel-ai/swole/commit/40320d4f29c9a363c503524388b19044f1ca1186).
- Check first: compare `docs/reference.md`'s synopsis with the installed runner's `swole --help`, check install examples against the crates.io API, and run the harness README doctests with `just doc`.

## Role

- advice

## Scheduled

- 2026-12-06

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
