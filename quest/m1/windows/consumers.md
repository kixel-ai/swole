# [S] Verify paired native Windows bench reports in moq and rind

## Goal

Paired native `swole bench <base> --out metrics.json --report report.json` runs cleanly end-to-end on real benchmarks in both `moq` and `rind` on `x86_64` Windows, with both sides referencing the intended revisions and benchmark names, timings on both sides, and available Windows process metrics reported with the right units. Any multi-crate Windows path or report issues it exposes in `swole` are fixed.

Non-goals: blocking [Windows build](/quest/m1/windows/build.md) on external-repo portability fixes.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#104](https://github.com/kixel-ai/swole/issues/104)): ✅ add a consumer verification quest under `quest/m1/windows/` so `moq` and `rind` (named first consumers in `AGENTS.md`) exercise native Windows `bench` beyond swole's own fixtures (rejected: relying on swole's fixtures alone).

- Check known multi-crate Windows path hazards spotted in the current codebase:
  - `Bench::base()` (`crates/swole/src/lib.rs:777-782`) uses raw `file!()`, which produces `\` separators on Windows and can split benchmark names or `--benchmarks` filters across OSes (nothing normalizes `file!()` separators today, since `relative()` at `:1505-1512` only rejects absolute paths; `Bench::base()` or the macro must map `\` to `/`).
  - `std::fs::canonicalize` on Windows prepends `\\?\`, which can break `--remap-path-prefix` matching (`crates/cargo-swole/src/cargo.rs:263-276`), `git worktree add` (`crates/cargo-swole/src/compare.rs:731`), and `strip_prefix` (`crates/cargo-swole/src/compare.rs:701`).
- In each of `moq` and `rind`, pick a benchmark shared by two revisions that build on Windows and run `swole bench <base> --out metrics.json --report report.json`.
- Verify that `base` and `head` refer to the intended revisions and benchmark name, both `metrics.json` and `report.json` contain timings for both sides, and `report.json` names the available Windows process metrics with the right units (`--out metrics.json` exports timings, allocations, and recorded counters, not process usage).
- Record the revisions, benchmark selection, and outcome in the PR so a maintainer can reproduce both comparisons.

## Hosts

- windows - runs paired `swole bench` on `moq` and `rind` on native x86_64 Windows

## Required

- [Windows build](/quest/m1/windows/build.md) - a runner that builds and times on Windows

## Closes

- [#104](https://github.com/kixel-ai/swole/issues/104)

## Related

- [Windows hardware counters](/quest/m1/windows/counters.md) - adds ETW hardware counters when elevated
- [Windows heap allocations](/quest/m1/windows/allocs.md) - adds allocation counts through the injected DLL
