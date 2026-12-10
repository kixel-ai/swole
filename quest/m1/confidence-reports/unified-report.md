# [M] Add swole report for unified sim+bench Markdown and HTML scorecards

## Goal

A new `swole report <report.json> [<other.json>...] [--html <file>]` subcommand combines one or more `--report` JSON files (such as a `sim <base>` report paired with a `bench <base>` report) into a clear PR or release-gate cost/benefit scorecard in Markdown (stdout) and optional self-contained HTML with inline charts, explicitly verifying whether deterministic `sim` and real-hardware `bench` agree.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ ship `swole report` over `--report` JSONs with Markdown by default and `--html <file>` for a self-contained chart page (rejected: Markdown-only without HTML; coupling `sim` and `bench` into one execution command).

Implementation guidance:

- Read `--report` JSON files (`schema_version: 1` for `quick`, `schema_version: 1` or `2` for `sim`, `schema_version: 2` for `bench`, and independently versioned `capabilities` v1/v2, standalone or `<base>` compares, including merged sharded `bench` reports) cleanly without re-running benchmarks; [SwoleSim cutover](/quest/m1/swole-sim/cutover.md) moves `sim` and `doctor`/`capabilities` from v1 to v2 (`skipped_by_valgrind` -> `skipped_by_sim`, `valgrind_cpu_features` -> `sim_cpu_features`), so accept v2 (and v1 if this lands before cutover).
- Record the measured source snapshot identity (e.g., git tree/snapshot SHA of the measured head, plus base commit SHA) as an additive field in `sim`, `quick`, and `bench` `--report` JSON so `swole report` can verify both modes measured the exact same source state.
- When both a `sim` compare and a paired `bench` compare are supplied:
  - Verify that both reports share the same `base` and measured head source snapshot identity; withhold cross-mode badges (noting the mismatch or missing snapshot identity) if they differ or either is unavailable.
  - Cross-check each moved benchmark's `sim` change (instructions / estimated cycles) against the suite-wide `bench` verdict (not the raw unadjusted 95% interval alone, which can exclude no change in large suites even when the suite-wide verdict is unchanged), displaying the raw interval as supporting evidence and leaving reports without a verdict unverified. Badge agreement (`verified on silicon`) vs disagreement (`sim/hardware divergence`, exposing Valgrind hidden-ISA fallbacks, alignment shifts, or OoO/memory-latency effects).
- Present a concise cost/benefit executive summary at the top:
  - Wins, regressions, unchanged count, biggest wall-clock and cycle deltas, allocation / retained-byte deltas, `.text` code-size delta, scaling class changes, and a **Trust & Host badge** summarizing measurement tier, core isolation (`isolated core` / `shared` when recorded in the report's `capabilities` JSON, or `unknown` when the report lacks recorded isolation evidence, since `isolated_cores` in `swole doctor` is tracked in [doctor-isolated-cores](/quest/m2/doctor-isolated-cores.md)), cpufreq governor, A/A noise floor, and `sim` `hidden_cpu_features`.
  - Drill-down rows showing root cause (`likely cause`), top changed functions, and top changed allocation sites inline.
- With `--html <file>`, render a clean, self-contained HTML file (inline CSS/SVG charts, zero external CDN requests, dark/light responsive) suitable as a CI/release-gate artifact or human review attachment.
- Add unit and fixture tests covering `sim`-only, `bench`-only, combined `sim`+`bench` snapshot mismatch withholding, suite-wide verdict agreement and divergence detection, and self-contained HTML generation.
