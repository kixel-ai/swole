# [S] Agent-first profiling, triage, and host readiness

## Goal

`swole` gives coding agents single-command, machine-readable root-cause profiling across whole workspaces: per-benchmark hot functions with caller context in standalone `sim`, explicit visibility into Valgrind/SwoleSim-hidden CPU features and native-only rows, reliable allocation sites, actionable host readiness (`swole doctor` and degraded-host hints), and clean non-Linux and `sim` triage output.

Non-goals: modifying Valgrind's emulated CPU, supporting CodSpeed allocation sites, auto-mutating host sysctls or mounts, adding per-benchmark config knobs, or maintaining `bench` `cycles:pp` sampling, `alloc_profile` histograms, expanded single-run `findings`, or `tracefs` syscall summaries (dropped in [prune](/quest/m0/prune/README.md)).

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`):

- ✅ Track 1 (agent triage & real-world fixes): emit hot functions + caller edges in standalone `sim` `--report` with a concise stdout triage view, sample standalone `bench` with `cycles:pp` by default when the host allows it, list `sim` targets under Valgrind while surfacing native-only skipped rows and hidden CPU features, and fix the root causes of `sites::checked` off-by-one mismatches (rejected: opt-in `--profile` on standalone `bench`; failing loudly on native-only rows under Valgrind). The maintainer later dropped the planned `unmatched_alloc_sites` field on [#183](https://github.com/kixel-ai/swole/pull/183): a residual mismatch names no sites and warns on stderr with both counts, with no report schema change.
- ✅ Track 2 (host readiness & single-run investigation signals): ship read-only `swole doctor` (text + `--json`) plus inline stderr hints and structured `capabilities` in `--report`, add ranked single-run investigation `findings` to `diagnose.rs`, and collect log2 allocation size histograms + `realloc` growth counts in `allocs.rs` and `tracefs` syscall summaries in `bench` (rejected: text-only `swole doctor` without `--report` capabilities; deferring alloc histograms or tracefs syscall breakdown).

Epic closeout work (once all child quests merge):

- Run an end-to-end verification pass on a real `rind` or `moq` workspace exercising `swole doctor`, standalone `swole sim --report`, and standalone `swole bench --report` to confirm stdout triage is concise on large suites and `sim` repeatability tests still hold.
