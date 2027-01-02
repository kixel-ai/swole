# [M] Rewrite profile attribution, diagnostics, metrics.json, and report emitters in Rattle

## Goal

Move the simulation profile model, hot-function/alloc-site attribution, regression root-cause diagnostics, Kixel Quest `metrics.json` writer, and all JSON/Markdown report emitters from `crates/cargo-swole/src/{profile.rs, attribution.rs, hot.rs, sites.rs, diagnose.rs, metrics.rs, bench/report.rs, inspect/json.rs}` (plus test-only `src/schema.rs` contract validation) into a proven native Rattle crate `rattle/swole_report` (eliminating `serde`/`serde_json` from report serialization), materialized via `snek rs materialize` and verified byte-for-byte against every `src/schema/*.json` contract snapshot.

Non-goals: changing any `schema_version`, JSON field name/meaning, Markdown table layout, `CYCLES` weights, or Quest `metrics.json` limits (`8 MiB`, `1024`-char name, `64`-char measure, `WHOLE_LIMIT = 9e15`); porting atomic temp-file rename I/O in `metrics::write` (stays a 20-line host wrapper until Wave 3).

## Plan

1. **Create `rattle/swole_report` (`#![never_panics]`, `#![total]`, `specs/Allows.antt`):**
   - Depend directly on `rattle/swole_protocol` (fingerprint, protocol, recorded, and shared JSON codec types) and `rattle/swole_stats` (`Estimate`, `Verdict`, `UnresolvedReason`, `TimingWindow`, `CallReasons`) so zero duplicate DTO types exist across Wave 2 crates.
   - Port encapsulated `Costs` ([#631](https://github.com/kixel-ai/swole/pull/631)), 13-event `EVENTS` cycle math, `Function`/`Callers`/`Detail` attribution (`profile.rs`, `attribution.rs`), `hottest` ranking (`hot.rs`), and allocator callstack collapsing (`sites.rs`).
   - Port `diagnose.rs` (`derive` MPKI/branch-miss rates, `busy`, `kernel_share`, `sim_cause`/`cause` regression classifier, single-run `findings`).
   - Port `metrics.rs` (`Throughput`, `SimCompareGuard`, `File`/`Sample`/`Point` with proven enforcement of Kixel Quest's size/length/integer bounds), `bench/report.rs`, `inspect/json.rs`, and the structural JSON-shape validator of `schema.rs` using `rattle/swole_protocol`'s proven JSON emitter/parser so `swole_report` has zero `serde`/`serde_json` dependency.
2. **Materialize & cut over:**
   - Emit via `mir2rs`, replace the Rust modules in `crates/cargo-swole/src/` with thin callers of `swole_report`, and delete the replaced Rust code.
3. **Verify:**
   - Every golden schema snapshot in `crates/cargo-swole/src/schema/*.json`, `metrics/test.rs`, `bench` / `sim` / `inspect` / `doctor` / `list` integration tests, `snek prove --check`, `snek tv`, and `nix develop --command quest gate just ci` pass with zero schema diffs.

## Required

- [snek-workspace-bootstrap](/quest/m4/snek-workspace-bootstrap.md) - establishes `snek.toml`, `rattle/`, and CI proving gates
- [rattle-protocol-fingerprint-and-cli](/quest/m4/rattle-protocol-fingerprint-and-cli.md) - provides shared `SWOLE_PROTOCOL`, fingerprint, recorded, and JSON codec types
- [rattle-bench-stats-and-verdicts](/quest/m4/rattle-bench-stats-and-verdicts.md) - provides `Estimate`, `Verdict`, and window types rendered by `bench/report.rs`
