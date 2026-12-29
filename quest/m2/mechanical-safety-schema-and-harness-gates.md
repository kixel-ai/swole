# [S] Enforce unsafe safety docs, schema versions, harness deps, and refusal tests mechanically

## Goal

Replace prose-only `AGENTS.md` guardrails with mechanical `just ci` gates: `clippy::undocumented_unsafe_blocks` is enabled workspace-wide, `crates/swole`'s minimal `[dev-dependencies]` graph is checked automatically, golden JSON schema tests guard every emitted `schema_version` (`sim` v4, `bench` v6, `doctor` v4, `list` v1, `inspect` v1), and non-PMU untrusted-measurement refusals are tracked through an exhaustively tested catalog.

Non-goals: bumping any `schema_version` or `SWOLE_PROTOCOL`, refactoring `unsafe` code beyond adding truthful `// SAFETY:` comments, or changing runtime benchmark behavior.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ turn prose rules in `AGENTS.md` into mechanical `just ci` checks (`undocumented_unsafe_blocks`, `crates/swole` dependency budget, golden JSON schema-version guards, and exhaustive untrusted-refusal test coverage) so regressions fail CI automatically instead of relying on reviewer vigilance (rejected: keeping these rules as prose only).

1. **Enable `clippy::undocumented_unsafe_blocks` across the workspace (`Cargo.toml`, `crates/`):**
   - Add `undocumented_unsafe_blocks = "warn"` under `[workspace.lints.clippy]` in `Cargo.toml` (denied in CI by `-D warnings` and `build.warnings="deny"`).
   - Audit and document the remaining undocumented `unsafe` blocks across `crates/swolesim`, `crates/cargo-swole`, and `crates/swole` with accurate, specific `// SAFETY:` invariants (fixing any latent soundness bug uncovered during the audit).
   - Verify preload sources compiled via `crates/cargo-swole/build.rs` or document them consistently too.
2. **Enforce `crates/swole`'s minimal dependency budget in `just _lint` / tests:**
   - Add a fast check (unit test or `just _lint` script reading `Cargo.lock` / `cargo metadata`) asserting `crates/swole`'s direct dependencies stay strictly `["inventory", "swole-macros"]` and never pull `serde`, `libc`, `swolesim`, or `cargo-swole` into consumer `[dev-dependencies]`.
3. **Add golden JSON schema contract tests for all five report schemas:**
   - Add unit/integration tests covering `sim` (`schema_version: 4`), `bench` (`schema_version: 6`), `doctor` (`schema_version: 4`), `list` (`schema_version: 1`), and `inspect` (`schema_version: 1`) that snapshot the exact set of emitted top-level and nested keys and field types per `schema_version`.
   - Any removal or type/meaning change to an existing field fails the test loudly with a message instructing the author to bump the corresponding `SCHEMA_VERSION` constant and update the snapshot (adding new optional fields keeps the version and updates only the key list).
4. **Catalog and exhaustively test non-PMU untrusted-measurement refusals:**
   - Enumerate every non-PMU untrusted-measurement refusal path (e.g., empty body, constant-folded body, zero instructions, unpinned file/env/kernel read in measured call, unpinned kernel file read in setup, incompatible `SWOLE_PROTOCOL`, `harness = true`, duplicate benchmark names, wrong measured benchmark, `self_timed` unconsumed `Iterations` or zero duration, conflicting `Counter`/`Peak` unit/aggregation, recorded value overflow, static binary under `bench` heap pass, unverified/mixed mapped libc) in a typed `UntrustedRefusal` enum or test table and assert every non-PMU variant has a live triggering test.
5. **Validate:**
   - Run `just ci` in `nix develop` (including Windows cross-clippy).

## Related

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - touches `crates/swolesim` exports
- [Prune legacy shims, Valgrind module names, and inline harness tests](/quest/m2/prune-legacy-shims-and-valgrind-names.md) - touches `crates/swole` and `crates/cargo-swole`
