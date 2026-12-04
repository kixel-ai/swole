# [M] Split README spec to docs and reposition as AI-first

## Goal

Move the ~1,000-line deep technical specification out of `README.md` into `docs/reference.md`, restructure `README.md` as a clean, visually appealing landing page positioned around AI-native benchmarking (minimal prose, strong visual hierarchy, real output snapshots, and crisp tables), and ship a concise AI-agent profiling playbook in `docs/agent-workflow.md`.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ split `README.md` into a pretty, minimal-prose landing page + `docs/reference.md` + `docs/agent-workflow.md` (rejected: keeping the 1,234-line monolith in `README.md`; leaving marketing sections as rough stubs; skipping the agent playbook).

Follows the global AI-native principle (2026-12-03): tools, CLIs, and APIs are built for agents first; marketing materials (`README.md` top fold and announcement) are for humans and optimize for visual polish and appeal with minimal prose rather than exhaustive technical accuracy (which lives in `docs/reference.md`).

Implementation guidance:

- Move the deep implementation spec sections from `README.md` (fingerprint internals, `statx`/reuse invariants, path-hash edge cases, preload syscall intercepts, top-down PMU event math, Windows ACL details) into `docs/reference.md`. Update every reference pointing at moved `README.md` sections so no links or diagnostics break:
  - Runtime error strings in `crates/cargo-swole/src/perf.rs:345`, `crates/cargo-swole/src/offcpu.rs:176`, and `crates/cargo-swole/src/cores.rs:782` (pointing at `docs/reference.md` or `swole doctor`).
  - `AGENTS.md` line 1 (linking `docs/reference.md` and `docs/agent-workflow.md` beside `README.md` so agents read the accurate technical spec rather than only the marketing landing page).
  - `/README.md#...` anchors in `crates/swole/README.md`, `quest/README.md`, `quest/m1/sim-mbx-cache.md`, `quest/m1/noise-floors.md`, `docs/sim-backends.md`, and code comments.
- Restructure `README.md` (~120 to 200 lines) with visual polish over walls of text:
  - **Minimal, punchy hero & value prop**: clean tagline, badges/visual header, and tight scannable points on AI-first benchmarking (deterministic local `sim`, fast native `quick`, silicon-verified paired `bench`, zero config, zero SaaS), keeping prose minimal.
  - **Real output showcase**: concise, readable captured output showing a `<base>` compare table with `likely cause`, allocation sites, and `swole inspect` hot lines.
  - **10-line quickstart & 3-mode table**: install, minimal `#[bench]` example, and a compact table of `quick`, `sim`, `bench`, `inspect`, `bisect`, `doctor`, and `report`.
  - **Tool comparison matrix**: crisp side-by-side table (`swole` vs Criterion, CodSpeed, iai-callgrind/gungraun, and cargo-flamegraph).
  - Clean links to `docs/reference.md`, `docs/agent-workflow.md`, and `crates/swole/README.md`.
- Write `docs/agent-workflow.md`: a tight, copy-pasteable playbook/snippet for `AGENTS.md` showing coding agents the exact optimization loop (`swole doctor` -> `swole sim --report` -> `swole inspect` -> edit -> `swole quick <base>` -> `swole sim <base>` -> `swole bench <base>` -> `swole report`).
- Keep every doctested example in `crates/swole/README.md` passing `cargo test --doc`.

## Related

- [Try and announce swole](/quest/m1/announce-swole.md) - launch announcement after README refresh
- [Add swole doctor and structured degraded-host hints](/quest/m1/agent-profiling/doctor.md) - referenced in agent playbook
- [Add swole report for unified sim+bench Markdown and HTML scorecards](/quest/m1/confidence-reports/unified-report.md) - referenced in agent playbook
