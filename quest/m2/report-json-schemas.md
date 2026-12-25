# [S] Ship formal JSON Schemas for report and doctor outputs with drift tests

## Goal

Machine consumers and coding agents have authoritative JSON Schema Draft 2020-12 definitions under `docs/schemas/` for `sim` `--report` (v3), `bench` `--report` (v4), and `doctor --json` (v2) (plus `inspect`/`list` v1 if [cli-json-stdout](/quest/m2/cli-json-stdout.md) has already landed), enforced by a zero-new-dependency structural drift test in `crates/cargo-swole/tests/integration/` against real CLI JSON outputs.

Non-goals: changing any existing `schema_version` or report field; adding external schema-validator crate dependencies to `Cargo.toml`; duplicating [cli-json-stdout](/quest/m2/cli-json-stdout.md) or [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship JSON Schema Draft 2020-12 files under `docs/schemas/` and validate real `sim`/`bench`/`doctor` JSON outputs against them with a lightweight in-test validator over `serde_json` (zero new dependencies) so schemas cannot drift from code (rejected: adding a heavy `jsonschema` crate dev-dependency; maintaining prose-only schema documentation in `docs/reference.md`).

Implementation guidance:

- **Schemas (`docs/schemas/`):**
  - `docs/schemas/sim-report-v3.schema.json`: models `schema_version: 3`, `mode: "sim"`, `fingerprint`, `host`, optional `base`, `capabilities` (referencing doctor v2 shape), `hidden_cpu_features`, `skipped_by_sim`, and `benchmarks` entries (`head`, optional `base`, `threaded`, optional `self_timed`, `env`, optional `base_env`, `variables`, `build_variables`, `files`, `text_bytes`, `alloc_sites`, `functions`, `findings`, and exact/sampled measure objects with `value`, `unit`, optional `lower`/`upper`, optional `pass`, optional `sampled`, plus additive `sim <base>` attribution fields if `sim-compare-report-attribution.md` has landed).
  - `docs/schemas/bench-report-v4.schema.json`: models `schema_version: 4`, `mode: "bench"`, `fingerprint`, `host`, `clock_resolution_ns`, optional `base`/`base_fingerprint`/`base_host`, `capabilities`, and `benchmarks` entries (`head`, optional `base`, `timers`, `windows` with `sample`/`call`+`reasons`/`own`, `text_bytes`, `findings`, and `change` with `value`, `lower`, `upper`, `unit: "head/base"`, `verdict: "unchanged" | "slower" | "faster" | "unresolved"`, and conditional `reason: "mixed_window" | "short_per_call_window"`).
  - `docs/schemas/doctor-v2.schema.json`: models `schema_version: 2`, optional `executable`, `degraded`, and `checks` entries (`name`, `state`, `affects`, `detail`, `unlocks`, `fix`).
  - If `cli-json-stdout.md` has landed before this quest starts, include `inspect-v1.schema.json` and `list-v1.schema.json` as well.
  - Leave published schema objects open to additive properties (do not set `additionalProperties: false` in the schema files), matching `AGENTS.md` and `docs/reference.md` so consumers validating against a schema version never fail when a later release adds new fields without bumping `schema_version`.
- **Zero-dependency structural drift test (`crates/cargo-swole/tests/integration/`):**
  - Parse each schema JSON via `serde_json` and verify against real outputs from `swole doctor --json`, `swole sim --report`, `swole sim <base> --report`, `swole bench --report`, and `swole bench <base> --report` (including exact, `~` sampled/threaded, throughput, and `unresolved` cases): required fields present, field types/enums/const values match, and enforce in the test itself that every emitted key on fixed objects is documented in the corresponding schema's `properties` (catching in-repo drift while keeping published schemas forward-compatible).
- **Docs:**
  - Link `docs/schemas/` from `docs/reference.md#output` (and `/llms.txt` if present).
  - Verify `just ci` passes cleanly.

## Related

- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - emits these schemas directly on stdout via `--json` and adds `inspect`/`list` v1
- [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md) - adds structured compare attribution fields to `sim` v3
- [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) - links `docs/schemas/` from `/llms.txt`
