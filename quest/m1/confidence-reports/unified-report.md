# [M] Add swole report for unified sim+bench Markdown and HTML scorecards

## Goal

A new `swole report <report.json> [<other.json>...] [--html <file>]` subcommand combines one or more `--report` JSON files (such as a `sim <base>` report paired with a `bench <base>` report) into a clear PR or release-gate cost/benefit scorecard in Markdown (stdout) and optional self-contained HTML with inline charts, explicitly verifying whether deterministic `sim` and real-hardware `bench` agree.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ ship `swole report` over `--report` JSONs with Markdown by default and `--html <file>` for a self-contained chart page (rejected: Markdown-only without HTML; coupling `sim` and `bench` into one execution command).

Implementation guidance:

- Read `schema_version: 1` `--report` JSON files (`sim`, `quick`, `bench`, standalone or `<base>` compares) cleanly without re-running benchmarks.
- When both a `sim` compare and a paired `bench` compare are supplied for the same base/benchmarks:
  - Cross-check each moved benchmark's `sim` change (instructions / estimated cycles) against its paired `bench` wall-clock 95% confidence interval and badge agreement: e.g. `verified on silicon` when both move in the same direction past noise, vs `sim/hardware divergence` when `sim` claims a win/loss that `bench` contradicts (exposing Valgrind hidden-ISA fallbacks, alignment shifts, or OoO/memory-latency effects).
- Present a concise cost/benefit executive summary at the top:
  - Wins, regressions, unchanged count, biggest wall-clock and cycle deltas, allocation / retained-byte deltas, `.text` code-size delta, scaling class changes, and a **Trust & Host badge** summarizing measurement tier, isolated core vs shared, cpufreq governor, A/A noise floor, and Valgrind `hidden_cpu_features`.
  - Drill-down rows showing root cause (`likely cause`), top changed functions, and top changed allocation sites inline.
- With `--html <file>`, render a clean, self-contained HTML file (inline CSS/SVG charts, zero external CDN requests, dark/light responsive) suitable as a CI/release-gate artifact or human review attachment.
- Add unit and fixture tests covering `sim`-only, `bench`-only, combined `sim`+`bench` agreement and divergence detection, and self-contained HTML generation.

## Related

- [Emit hot functions and callers in standalone sim reports](/quest/m1/agent-profiling/sim-hot-functions.md) - supplies per-benchmark functions in `sim` reports
- [Add swole doctor and structured degraded-host hints](/quest/m1/agent-profiling/doctor.md) - supplies structured `capabilities` for the trust badge
- [Surface Valgrind-hidden CPU features and native-only rows](/quest/m1/agent-profiling/valgrind-cpu-features.md) - explains `sim`/hardware ISA divergence
