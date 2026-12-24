# [M] Add JSON stdout output across sim, bench, inspect, and list

## Goal

Every benchmarking subcommand (`swole sim`, `swole bench`, `swole inspect` including `--native`, and `swole list`) supports `--json` to print machine-readable JSON directly to stdout (matching `swole doctor --json`), while keeping existing text/Markdown defaults and `--report <file>` intact so agents need neither Markdown scraping nor temp-file choreography.

Non-goals: replacing or removing `--report <file>` (CI jobs use `--report <file>` to keep Markdown logs alongside a JSON artifact); changing existing `--report` JSON schemas (`sim` v3, `bench` v4) or `metrics.json`.

## Plan

Decided 2026-12-23 (maintainer, `/quest-plan`): ✅ add `--json` (stdout) across `sim`, `bench`, `inspect`, and `list`—reusing the existing `--report` JSON schema for `sim` and `bench`, adding `schema_version: 1` JSON for `inspect` and `list`, and keeping `--report <file>` alongside it (rejected: replacing `--report <file>` with `--json` everywhere; adding only `--report -` and `list --json`).

Implementation guidance:

- **`sim` and `bench` (`crates/cargo-swole/src/lib.rs`, `compare.rs`, `bench.rs`, `metrics.rs`)**:
  - Add `--json` to `Options::parse` for `Mode::Sim` and `Mode::Bench` (standalone and `<base>` compare).
  - Emit the exact same JSON document that `--report <file>` writes to stdout, suppressing the Markdown stdout report while keeping progress/hints on stderr.
  - Decide cleanly (and test) interaction with `--report <file>` and `--all-details`: e.g. reject `--json` combined with `--all-details` (which only controls Markdown stdout), and allow `--json` alongside `--report <file>` or `--out <file>` cleanly (or document the exact rule).
- **`list` (`crates/cargo-swole/src/lib.rs`)**:
  - Add `--json` to `swole list` outputting a `schema_version: 1` JSON object containing `protocol` and `benchmarks` (sorted benchmark names, plus any skipped/target metadata `list` already knows). Keep default line-per-benchmark output untouched (`rind`'s `admin/bench-report` parses it).
- **`inspect` (`crates/cargo-swole/src/inspect.rs`, `crates/cargo-swole/src/inspect/native.rs`)**:
  - Add `--json` to `swole inspect` (both SwoleSim standalone/compare and `--native`), outputting a `schema_version: 1` JSON object carrying the structured data `inspect` already computes before `render()`: benchmark name, mode (`sim` or `native`), base/head totals (cycles, instructions, samples, host/sampler metadata for `--native`), hot functions (with code bytes and base/head deltas), hot source lines, and annotated disassembly / diff entries.
  - Keep progress lines on stderr so stdout is pure valid JSON parseable directly by `jq`.
- Update `USAGE`, subcommand `--help` text, and `docs/reference.md` with the exact schemas and `schema_version` fields.
- Add unit and integration tests covering `--json` on `list`, `sim` (standalone and compare, asserting byte/value equality with `--report <file>`), `bench` (standalone and compare), and `inspect` (SwoleSim standalone and compare; and unit tests for `--native` JSON rendering since hosted CI lacks a PMU).

## Related

- [announce-swole](/quest/m2/announce-swole.md)
- [agent-skill](/quest/m2/agent-skill.md)
- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md)
