# [M] Add structured change, cause, and attribution to sim compare --report and deduplicate staging

## Goal

`swole sim <base> --report <file>` (and by extension `cli-json-stdout.md`'s `swole sim <base> --json`) includes structured `change` (per-measure deltas and ratios), `cause` (from `diagnose`), `moved_functions` (from `attribution`), and `moved_sites` as additive fields on `sim`'s `schema_version: 3` JSON so agents can triage regressions without scraping Markdown stdout, and `cargo-swole`'s three duplicated executable-staging helpers (`Staged`, `Copied`, `Launch`) are consolidated into one.

Non-goals: duplicating [cli-json-stdout](/quest/m2/cli-json-stdout.md)'s `--json` stdout flag or `inspect --json`; changing existing `sim` v3 fields (new fields keep `schema_version: 3` per `AGENTS.md`); enabling `--out` on `sim <base>`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ emit structured `change`, `cause`, `moved_functions`, and `moved_sites` on `sim <base>` `--report` JSON as additive fields (keeping `schema_version: 3` and full compatibility with [cli-json-stdout](/quest/m2/cli-json-stdout.md)), and consolidate the duplicated binary-staging helpers inside `cargo-swole` (rejected: leaving agents to scrape Markdown stdout for `sim <base>` attribution; dropping).

Implementation guidance:

- **Structured `sim <base>` `--report` fields (`crates/cargo-swole/src/metrics.rs`, `compare.rs`, `attribution.rs`, `diagnose.rs`, `sites.rs`):**
  - Currently `metrics::report()` (`crates/cargo-swole/src/metrics.rs:365-445`) explicitly omits `findings` and `functions` when `base.is_some()`, emitting only raw `base` and `head` maps even though `compare.rs` already computes per-measure deltas, likely causes (`diagnose`), moved functions (`attribution`), and moved alloc sites (`sites`) for Markdown stdout.
  - Pass or compute those structured compare outputs inside `metrics::report()` when `base.is_some()` and emit per-benchmark additive JSON fields:
    - `change`: map of measure name → `{ "delta": <num>, "ratio": <num>, "unit": <str> }` (omitting non-finite ratios cleanly when base is 0). For sampled (`threaded`) `sim` benchmarks (where Markdown marks `~` and compares spreads per `docs/reference.md:743-745` and `crates/cargo-swole/src/metrics.rs:613-624`), also include `"sampled": true` and emit `"verdict": "within_spread" | "beyond_spread"` only when **both** sides have spreads (omitting `verdict` when only one side is sampled/has a spread), so agents reading JSON never mistake scheduler noise for an exact regression.
    - `cause`: structured likely cause object (kind + summary/details) matching what Markdown prints, omitted when none moved.
    - `moved_functions`: array of `{ "name", "object", "base", "head", "delta" }` from `attribution` (top movers matching Markdown attribution), plus a `first_run: true` indicator (on the benchmark or wrapper object) when the benchmark is threaded/sampled (mirroring `crates/cargo-swole/src/attribution.rs:41-47`'s `(first run)` label).
    - `moved_sites`: array of moved allocation sites when heap attribution changed (carrying the same `first_run` semantics for threaded benchmarks).
  - Because all new fields are strictly additive and no existing `sim` v3 field changes meaning or disappears, keep `SCHEMA_VERSION = 3` (per `AGENTS.md` and `metrics.rs:25`).
- **Deduplicate executable staging (`crates/cargo-swole/src/heap.rs`, `bench.rs`, `lib.rs`):**
  - Consolidate the three separate temporary-copy/staging abstractions (`Staged` in `heap.rs`, `Copied` in `bench.rs`, and `Launch` in `lib.rs`) into a single shared staging helper that preserves the `cp`-child `ETXTBSY` invariant (from [kixel-ai/swole#182](https://github.com/kixel-ai/swole/pull/182)) and RAII cleanup on drop.
  - Verify `compare::compare` vs `Checkout` reuse where clean without colliding with [compare-shared-worktree](/quest/m2/compare-shared-worktree.md).
- **Docs & tests:**
  - Update `docs/reference.md` to document the new `sim <base>` `--report` fields (`change`, `cause`, `moved_functions`, `moved_sites`).
  - Add unit and integration tests asserting `sim <base> --report` JSON contains accurate `change`, `cause`, `moved_functions`, and `moved_sites` on exact single-threaded benchmarks, two-sided sampled threaded benchmarks (`sampled: true`, `within_spread`/`beyond_spread`, and `first_run`), and one-sided sampled benchmarks (`sampled: true` with `verdict` omitted), and confirm standalone `sim --report` remains unchanged.
- Downstream context: combined with [cli-json-stdout](/quest/m2/cli-json-stdout.md), `moq` (`bench/kuic.py`) and `rattle2` (`snek/src/rs/inspect.rs`) can stop scraping Markdown output.

## Related

- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - emits this `--report` schema directly via `--json` stdout
- [compare-shared-worktree](/quest/m2/compare-shared-worktree.md) - also touches `compare.rs`
