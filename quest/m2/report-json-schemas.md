# [S] Ship formal JSON Schemas for report, doctor, inspect, and list outputs with drift tests

## Goal

Machine consumers and coding agents have authoritative JSON Schema Draft 2020-12 definitions under `docs/schemas/` for `sim` `--report` (v3, including compare attribution), `bench` `--report` (v4), `doctor --json` (v3, post-`objdump` retirement), `inspect --json` (v1), and `list --json` (v1), enforced by a zero-new-dependency structural drift test in `crates/cargo-swole/tests/integration/` against real CLI JSON outputs.

Non-goals: changing any `schema_version` or report field; adding external schema-validator crate dependencies to `Cargo.toml`; duplicating [cli-json-stdout](/quest/m2/cli-json-stdout.md) or [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship JSON Schema Draft 2020-12 files under `docs/schemas/` and validate real CLI JSON outputs against them with a lightweight in-test validator over `serde_json` (zero new dependencies) so schemas cannot drift from code (rejected: adding a heavy `jsonschema` crate dev-dependency; maintaining prose-only schema documentation in `docs/reference.md`).

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ require [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) (`doctor` v3), [cli-json-stdout](/quest/m2/cli-json-stdout.md) (`inspect`/`list` v1), and [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md) (`sim <base>` attribution fields) so `docs/schemas/` ships once against the final `m2` JSON surface without shipping a soon-broken `doctor-v2.schema.json` or failing the in-repo drift test (rejected: authoring `doctor-v2.schema.json` and conditional schemas before those three quests settle).

Implementation guidance:

- **Schemas (`docs/schemas/`):**
  - `docs/schemas/sim-report-v3.schema.json`: models `schema_version: 3`, `mode: "sim"`, `fingerprint`, `host`, optional `base`, `capabilities` (matching `doctor` v3 shape), `hidden_cpu_features`, `skipped_by_sim`, and `benchmarks` entries (`head`, optional `base`, `threaded`, optional `self_timed`, `env`, optional `base_env`, `variables`, `build_variables`, `files`, `text_bytes`, `alloc_sites`, `functions`, `findings`, exact/sampled measure objects with `value`, `unit`, optional `lower`/`upper`, optional `pass`, optional `sampled`, plus `sim <base>` `change`, `cause`, `moved_functions`, and `moved_sites`).
  - `docs/schemas/bench-report-v4.schema.json`: models `schema_version: 4`, `mode: "bench"`, `fingerprint`, `host`, `clock_resolution_ns`, optional `base`/`base_fingerprint`/`base_host`, `capabilities` (matching `doctor` v3 shape), and `benchmarks` entries (`head`, optional `base`, `timers`, `windows` with `sample`/`call`+`reasons`/`own`, `text_bytes`, `findings`, and `change` with `value`, `lower`, `upper`, `unit: "head/base"`, `verdict: "unchanged" | "slower" | "faster" | "unresolved"`, and conditional `reason: "mixed_window" | "short_per_call_window"`).
  - `docs/schemas/doctor-v3.schema.json`: models `schema_version: 3`, optional `executable`, `degraded`, and `checks` entries (`name`, `state`, `affects`, `detail`, `unlocks`, `fix`, excluding the retired `objdump` check).
  - `docs/schemas/inspect-v1.schema.json` and `docs/schemas/list-v1.schema.json`: model `schema_version: 1` outputs emitted by `swole inspect --json` (SwoleSim standalone/compare and `--native`) and `swole list --json`.
  - Leave published schema objects open to additive properties (do not set `additionalProperties: false` in the schema files), matching `AGENTS.md` and `docs/reference.md` so consumers validating against a schema version never fail when a later release adds new fields without bumping `schema_version`.
- **Zero-dependency structural drift test (`crates/cargo-swole/tests/integration/`):**
  - Parse each schema JSON via `serde_json` and verify against real outputs from `swole doctor --json`, `swole list --json`, `swole inspect --json` (standalone and `<base>`, plus unit fixture for `--native`), `swole sim --report`, `swole sim <base> --report`, `swole bench --report`, and `swole bench <base> --report` (including exact, `~` sampled/threaded, throughput, and `unresolved` cases): required fields present, field types/enums/const values match, and enforce in the test itself that every emitted key on fixed objects is documented in the corresponding schema's `properties` (catching in-repo drift while keeping published schemas forward-compatible).
- **Docs:**
  - Link `docs/schemas/` from `docs/reference.md#output`.
  - Verify `just ci` passes cleanly.

## Required

- [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) - retires `objdump` and bumps `doctor::SCHEMA_VERSION` from 2 to 3
- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - adds `inspect --json` and `list --json` v1 schemas validated here
- [sim-compare-report-attribution](/quest/m2/sim-compare-report-attribution.md) - adds `sim <base>` `change`, `cause`, `moved_functions`, and `moved_sites` fields validated in `sim-report-v3.schema.json`

## Related

- [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) - links `docs/schemas/` from `/llms.txt`
