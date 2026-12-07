# [S] Resolve --features per side in paired runs

## Goal

In paired runs (`swole sim <base>`, `swole quick <base>`, `swole bench <base>`, and `swole inspect <bench> <base>`), `compare::select` resolves `--features` against each side's own workspace manifests so a `package/feature` (or `package?/feature`) is passed only to a side whose selected package or dependency declares it, and a `--bench` target whose `required-features` a side cannot satisfy is treated as absent on that side, while a typo or feature absent on both sides still fails the run.

Non-goals: approximating Cargo feature syntax with regexes or dropping features that both sides lack; supporting per-side `--features` under Cargo's legacy resolver 1 (which `compare::select` already refuses).

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#258](https://github.com/kixel-ai/swole/issues/258)):

- ✅ Resolve features per side from Cargo's own metadata rather than hand-parsing `Cargo.toml` (rejected: leaving consumers like [moq-dev/moq#9854](https://github.com/moq-dev/moq/pull/9854) to work around manifest renames manually; name-only heuristics that miss `dep:` suppression or implicit optional-dependency features).
- ✅ Treat `--bench <name>` targets whose `required-features` a side cannot satisfy after side-specific feature filtering as missing on that side, printing why on stderr, so a head-only benchmark requiring a head-only feature pairs cleanly as head-only rather than failing the base build (rejected: leaving `--bench` filtering unaware of `required-features`).

Implementation guidance:

- Extend `cargo::Members` in `crates/cargo-swole/src/cargo.rs` to record, from `cargo metadata --format-version 1 --no-deps`, each workspace member's declared feature names (`package["features"]`, which Cargo itself populates with both explicit `[features]` and non-suppressed implicit optional-dependency features) and each benchmark target's `required-features`.
- If a `dep/feature` (or `dep?/feature`) targets a non-workspace dependency absent from `--no-deps`, resolve its package features via full `cargo metadata --format-version 1` only when needed, so the common workspace-member case stays fast on `--no-deps`. Never drop a feature when metadata fails to resolve; surface the error loudly.
- In `compare::select` (`crates/cargo-swole/src/compare.rs`), apply the same package selection used for target discovery, then drop only verified side-specific features (logging each dropped feature on stderr and recording it in `Selection::lacks`, so a feature absent on both sides still fails the paired run).
- Keep unchanged pairs on the same effective feature set so paired builds and A/A timing floors are never silently mixed across different features.
- Also evaluate bare `--features foo` against the selected packages' declared features on that side (and default features unless `--no-default-features` is passed) when checking target `required-features`.
- Add unit and fixture integration tests covering:
  - a feature renamed across base and head (`noq` on base, `quic` on head),
  - a head-only feature (`bench`) paired with a head-only `--bench` target declaring `required-features = ["bench"]`,
  - a default-enabled feature and an optional dependency whose implicit feature is suppressed via `dep:`,
  - a typo absent on both sides, confirming the paired run still fails.

## Closes

- [#258](https://github.com/kixel-ai/swole/issues/258)
