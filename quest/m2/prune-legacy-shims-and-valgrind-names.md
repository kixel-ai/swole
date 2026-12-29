# [S] Prune legacy shims, Valgrind module names, and inline harness tests

## Goal

Remove post-Valgrind naming ghosts (`crates/cargo-swole/src/callgrind.rs` and `crates/swole/src/lib.rs`'s `mod valgrind`), prune stale pre-Windows harness compatibility wording/logic while preserving Windows Cargo `src_path` normalization, move `crates/swole/src/lib.rs`'s 643 lines of inline `#[cfg(test)]` into a separate `test.rs` file (per Rust crate hygiene), and audit whether `crates/swole-macros` can drop `syn`'s `"full"` feature to speed up every consumer's dev builds.

Non-goals: dropping Callgrind client-request protocol support for `swole sim --program`, removing Cargo's resolver-1 guard (`members.legacy` in `cargo.rs`/`compare.rs`) or Cargo's stable build-dir layout (`BuildLayout::Legacy` in `inputs.rs`), or changing public CLI/harness/report behavior.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ clean up surviving Valgrind naming ghosts, stale pre-Windows harness compat text, inline harness tests, and `swole-macros` compile weight while keeping `#525` (`swole test`/`swole check` stay shipped as-is in `cargo-swole`) (rejected: re-opening `extract-test`; leaving Valgrind module names and 643 lines of inline `crates/swole/src/lib.rs` tests in place).

1. **Rename post-Valgrind internal modules:**
   - Rename `crates/cargo-swole/src/callgrind.rs` (which owns SwoleSim's `Costs`, `EVENTS`, `Benchmark`, `Functions`, `Callers`, and `Detail`) to a SwoleSim-native name (e.g., `costs.rs` or `profile.rs`) and update internal imports/comments while keeping documented Callgrind event names (`Ir`, `Dr`, `Dw`, etc.) and `--program`'s Callgrind client-request docs intact.
   - Rename `mod valgrind` in `crates/swole/src/lib.rs:1759` to `mod client` (or `mod sim`), since it issues `SWOLE_BENCH_FN`, `SWOLE_SETUP`, `SWOLE_SAMPLER`, `SWOLE_SIM`, and `SWOLE_HEAP_PROBE` alongside `DUMP_STATS_AT`.
2. **Clean up stale pre-Windows harness compatibility wording (`crates/cargo-swole/src/cargo.rs`, `docs/reference.md`):**
   - `SWOLE_PROTOCOL` v3 already rejects harnesses older than Windows support; remove the stale pre-Windows harness compatibility explanation in `docs/reference.md:754-756` and `crates/cargo-swole/src/cargo.rs:1352-1355` while keeping `cargo::key()` / `portable()` where Cargo's `src_path` on Windows or user-supplied Windows paths contain `\`.
3. **Move `crates/swole/src/lib.rs` inline tests to `crates/swole/src/test.rs`:**
   - Move `crates/swole/src/lib.rs:1817-2459` into `#[cfg(test)] mod test;` (`crates/swole/src/test.rs`, matching `iterations/test.rs` and `throughput/test.rs`) so downstream dev builds compiling `swole` parse less source and edits to harness unit tests stay separated from runtime code.
4. **Audit `syn`'s `"full"` feature in `crates/swole-macros`:**
   - Check whether `crates/swole-macros/src/lib.rs` can parse the benchmark function signature + opaque body tokens and attribute expressions without `syn`'s `"full"` feature (or with a strictly smaller feature set); if dropping `"full"` works cleanly without losing any compile-time diagnostic or syntax support (closures, expressions, attributes), apply it and record the clean compile-time delta in the PR; if closure/expr parsing genuinely requires `"full"`, document why concisely in `crates/swole-macros/Cargo.toml`.
5. **Validate:**
   - Run `just ci` in `nix develop` (including doc tests and Windows cross-clippy).

## Related

- [Enforce unsafe safety docs, schema versions, harness deps, and refusal tests mechanically](/quest/m2/mechanical-safety-schema-and-harness-gates.md) - checks `crates/swole` dependency budget
- [Split cargo.rs, compare.rs, and tests/integration/run.rs into focused submodules](/quest/m2/split-cargo-compare-and-run-tests.md) - also touches `crates/cargo-swole/src/cargo.rs`
