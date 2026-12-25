# [M] Add --filter, auto-prune Cargo targets, and fail loud on harness = true

## Goal

Users and agents can select benchmarks inline on `swole sim`, `swole bench`, and `swole list` via repeatable `--filter <pattern>` alongside `--benchmarks <file|->`, `swole` automatically prunes Cargo `-p`/`--bench` targets via `cargo metadata` when selected names carry `<file>::...` prefixes (unless `-p`/`--bench` was explicitly passed), and discovery fails loud when a Cargo benchmark target in a crate depending on `swole` is missing `harness = false`.

Non-goals: duplicating [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md)'s direct forwarding of `-p`/`--bench`/`--features`/`--manifest-path`; replacing `--benchmarks <file>`'s strict exact-match CI/bisect contract; auto-enabling opt-in Cargo `required-features`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ add repeatable `--filter <pattern>` (substring/exact matcher shared with `inspect`) alongside `--benchmarks <file|->`, auto-prune Cargo `-p`/`--bench` targets via `cargo metadata` for `<file>::...` prefixes, and fail loud when a `swole`-depending crate has a `harness = true` bench target that prints no `swole protocol` line (rejected: replacing `--benchmarks` with a single overloaded `--benchmarks <pattern|@file|->` flag; dropping).

Implementation guidance:

- **Inline `--filter` and `--benchmarks -` (`crates/cargo-swole/src/lib.rs`, `crates/cargo-swole/src/inspect.rs`):**
  - Add repeatable `--filter <pattern>` (and `--filter=<pattern>`) to `Options::parse` for `sim`, `bench`, and `list`, reusing the substring/exact matching semantics from `inspect::pick` (matching any benchmark whose name contains at least one filter pattern, failing if a pattern matches zero benchmarks unless `--allow-missing` is set on standalone `sim`).
  - Allow `--benchmarks -` to read exact benchmark names from stdin alongside `--benchmarks <file>`.
  - Define and test clean interaction if both `--benchmarks` and `--filter` are passed (e.g. reject combining them with a clear message, or intersect cleanly; rejecting combination keeps exact-list vs fuzzy-filter unambiguous).
- **Automatic Cargo target pruning (`crates/cargo-swole/src/cargo.rs`):**
  - Before invoking `cargo bench --benches`, when the caller supplied `--benchmarks` or `--filter` and did not explicitly pass `-p`/`--package`/`--bench`/`--workspace` in Cargo args, check whether every selector names a file path component (`<path>::...`):
    - For exact `--benchmarks` names, match each `<path>` against the exact workspace-relative normalized `src_path` of bench targets from `cargo metadata --no-deps --format-version 1`.
    - For substring `--filter` patterns carrying `<path>::...`, keep **every** bench target whose normalized workspace-relative `src_path` **ends with** `<path>` (for example, `--filter benches/encode.rs::` keeps both root `benches/encode.rs` and member `crates/net/benches/encode.rs`, avoiding silent omissions). If any `--filter` lacks `::` or matches no target, fall back to full `--benches`.
  - **Feature-unification guard:** Cargo unifies dependency features across selected packages, so narrowing `-p <pkg>` can change compiled code and exact `sim` counts under the same fingerprint if another default workspace member enables extra features on a shared dependency. Before adding `-p <pkg>`, verify (via `cargo tree` / metadata feature resolution, as `compare.rs` already queries) that the narrowed package selection resolves the exact same dependency features as the default workspace selection; if features would differ, do **not** drop packages via `-p` (either keep the default package set and narrow `--bench <target>` alone where Cargo preserves features, or skip pruning for that invocation) so `sim` counts remain bit-exact under the same fingerprint.
  - In compare mode, resolve per tree cleanly and fall back to full `--benches` if a selector does not match a known bench target so missing-name errors still report clearly.
- **Fail loud on missing `harness = false` (`crates/cargo-swole/src/cargo.rs`):**
  - Currently `crates/cargo-swole/src/cargo.rs` prints a stderr note (`lists no benchmark through swole's harness, so adds none`) and silently skips targets that emit no `swole protocol` line.
  - Cross-check any skipped bench target against `cargo metadata`: if its package lists `swole` in dependencies/dev-dependencies and the target has `harness: true` (or its source references `swole`), fail the run with an actionable error naming the target and `Cargo.toml` (`benchmark target <name> in <pkg> has harness = true; add harness = false to its [[bench]] entry`), while still allowing genuinely non-`swole` bench targets (e.g. external harnesses) in crates that do not depend on `swole`.
- Update `USAGE`, `docs/reference.md`, and `docs/agent-workflow.md`.
- Add unit and integration tests covering repeatable `--filter`, `--benchmarks -` (stdin), suffix-matching `--filter benches/foo.rs::` across multiple crates, auto-pruned single-target builds (verifying unrelated bench targets in other packages are not built when features are unchanged), skipping `-p` pruning when another default member unifies extra features onto a shared dependency (verifying exact `sim` counts stay identical to an unpruned run), compare mode with target pruning, and failing loud on a `swole` crate's bench target with `harness = true`.
- Downstream context: once landed and released, `moq` (`sh/rs/instructions.sh`), `rind` (`admin/bench-report`), and `rattle2` (`snek/src/rs/bench.rs`) can delete their temp-file `--benchmarks` writers and regex target-pruning wrappers.

## Related

- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md) - also updates CLI flag parsing in `lib.rs` and `inspect.rs`
- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
