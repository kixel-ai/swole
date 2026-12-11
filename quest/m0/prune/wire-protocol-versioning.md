# [S] Replace exact crate-version lockstep with wire protocol versioning

## Goal

Replace exact crate-version matching (`SWOLE_VERSION`) between `cargo-swole` and `crates/swole` with an integer wire protocol version (`SWOLE_PROTOCOL=1`), bumped only when the stdout/env contract between runner and harness breaks, so `<base>` comparisons and downstream `Cargo.lock`/`flake.lock` bumps keep working across non-breaking `swole` releases.

Non-goals: breaking backwards safety when the wire protocol genuinely changes (mismatched `SWOLE_PROTOCOL` still fails loudly before measuring anything); changing benchmark names or `metrics.json` format.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Replace exact crate-version lockstep (`SWOLE_VERSION`) with an integer wire protocol version (`SWOLE_PROTOCOL=1`), bumped only on breaking wire changes (rejected: keeping exact crate-version matching). Today every `swole` patch bump breaks `<base>` comparisons and forces custom Dependabot and CI workarounds across `moq`, `moq.pro`, `kodecs`, and `rind`.

Implementation guidance:

- Define a shared `PROTOCOL: u32 = 1` constant (tested against a single expectation in both `crates/swole` and `crates/cargo-swole`).
- In `crates/swole/src/lib.rs`, replace `SWOLE_VERSION` checking and `swole version <crate_version>` listing output with `SWOLE_PROTOCOL` checking and `swole protocol <n>` output, failing loudly with both protocol numbers and upgrade instructions on mismatch.
- In `crates/cargo-swole/src/cargo.rs` (and `lib.rs`/`bench.rs`/`compare.rs`), pass `SWOLE_PROTOCOL` and validate `swole protocol <n>` during discovery instead of comparing `CARGO_PKG_VERSION`.
- Update `README.md`, `docs/reference.md`, and `crates/swole/README.md` to document protocol versioning instead of exact release lockstep.
- Add tests confirming a matching `SWOLE_PROTOCOL` succeeds across differing crate metadata and a mismatched `SWOLE_PROTOCOL` fails loudly before running any benchmark.

## Required

- [Remove Windows ETW broker and DLL injection, keeping wall-clock bench](/quest/m0/prune/windows-etw-and-injection.md) - removes `swole windows-told` / `swole windows` harness records before locking `SWOLE_PROTOCOL=1`
- [Delete scaling curve fitting, swole bisect, and alloc_profile histograms](/quest/m0/prune/drop-scaling-bisect-alloc-profile.md) - removes `alloc_profile` harness records before locking `SWOLE_PROTOCOL=1`
- [Delete off-CPU tracefs tracing and bench cycles:pp function sampling](/quest/m0/prune/drop-privileged-bench-profiling.md) - settles surviving `SWOLE_PROFILE` wire behavior before locking `SWOLE_PROTOCOL=1`
- [Simplify bench perf counters to plain read() over basic hardware events](/quest/m0/prune/simplify-perf-counters.md) - removes `<rdpmc>+<read>` counter-handoff syntax before locking `SWOLE_PROTOCOL=1`
