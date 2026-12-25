# [S] Remap Cargo registry paths by default in sim builds

## Goal

`swole` emits `--remap-path-prefix=<cargo_registry>=${cargo_registry}` (using the existing `cargo::REGISTRY` placeholder) as a fallback rustflag in `cargo::bench_flags()` and strips matching default remaps in `without_workspace_remaps()`, so `sim` binaries and instruction counts repeat identically across hosts with different `$HOME` / `CARGO_HOME` path lengths without requiring manual `RUSTFLAGS`.

Non-goals: overriding explicit caller-provided `--remap-path-prefix` flags in `RUSTFLAGS`; changing how `swole inspect` resolves `${cargo_registry}` (it already supports it).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ emit fallback `--remap-path-prefix=<cargo_registry>=${cargo_registry}` in `cargo::bench_flags()` and strip matching defaults in `without_workspace_remaps()` (rejected: leaving registry remapping to downstream `RUSTFLAGS` scripts; dropping).

Implementation guidance:

- **Default registry remap (`crates/cargo-swole/src/cargo.rs`):**
  - `cargo::REGISTRY` (`"${cargo_registry}"`) and `cargo::registry(dir)` (`<cargo_home>/registry`) already exist in `crates/cargo-swole/src/cargo.rs`, and `crates/cargo-swole/src/inspect.rs` (`registry()`) already resolves `${cargo_registry}` back to `<cargo_home>/registry` for source-line attribution.
  - Extend `remap(workspace)` / `bench_flags(workspace)` so `Flags::fallback` appends `--remap-path-prefix=<registry>=${cargo_registry}` (and the canonicalized path if different and existing) alongside the workspace root remaps. Because these go in `Flags::fallback` (before environment `RUSTFLAGS`), any caller already setting `--remap-path-prefix=$CARGO_HOME=/cargo` (like `moq/sh/rs/instructions.sh`) still wins via rustc's last-match rule.
  - Also check `<cargo_home>/git` (git dependencies under `$CARGO_HOME/git/checkouts/...`): remap it to `${cargo_git}` if helpful and wire the matching lookup in `inspect.rs`, or document clearly if scoped strictly to `registry`.
  - **Fingerprint input (`crates/cargo-swole/src/fingerprint.rs`):** Because default registry remapping changes compiled-in `.rodata` path lengths (and therefore instruction/cache counts) compared to pre-change builds that did not set `RUSTFLAGS`, include the default remap scheme in the `sim` fingerprint (e.g. a canonical build-remap version input alongside `LAUNCH`/`CPUS`/`MEMORY`, never the host's raw `$CARGO_HOME` path) so pre- and post-change counts never collide in the same `metrics.json` series while hosts with different `$CARGO_HOME` paths share the exact same new fingerprint!
  - Verify `without_workspace_remaps()` (`crates/cargo-swole/src/cargo.rs`) strips identical fallback remaps from `HostFlags` so hosts with different `$CARGO_HOME` paths do not leak their raw path into `HostFlags`.
- **Docs & tests:**
  - Update `docs/reference.md` (removing the caveat that paths under Cargo's registry still vary across hosts).
  - Add an integration test building the same benchmark fixture (with a dependency panic path from a local/vendor or registry-style path under two different `CARGO_HOME` directories of different string lengths) and proving `swole sim` produces identical fingerprints and identical instruction counts across both `CARGO_HOME` locations, plus confirming `swole inspect` still resolves `${cargo_registry}` source paths and caller `RUSTFLAGS` remaps still override fallback remaps.
- Downstream context: once released, `moq` (`sh/rs/instructions.sh`, `flake.nix`), `moq.pro` (`rs/fuzz.sh`), and `rust2` can drop their manual `RUSTFLAGS="--remap-path-prefix=$CARGO_HOME=/cargo"` workarounds.

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
