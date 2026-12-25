# [S] Eliminate spurious preload rebuilds, serial non-Cargo lints, and double macOS Nix startups

## Goal

Local inner-loop iterations and CI runs avoid unnecessary rebuilds and duplicate shell startups: `cargo-swole/build.rs` watches only `build.rs` plus the preload sources built for the active target and skips recompiling unchanged `.so`/`.dylib` artifacts, `just _lint` overlaps fast non-Cargo linters, and `check.yml`'s macOS job enters `nix develop` once instead of twice.

Non-goals: modifying any compiled preload library's output bytes (proving zero preload byte drift); changing `just clippy` (alternating `just clippy` and `just test` does not invalidate Cargo units, and `cargo check` vs `cargo test` never share unit hashes); switching `just test` off plain `cargo test` (already decided in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)); narrowing `tokio` dev-dependency features (already rejected in [audit-cost](/quest/m3/audit-cost.md)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ fix the verified `build.rs` rerun/rebuild scope, serial non-Cargo `_lint` checks, and macOS `check.yml` double `nix develop` startup in one `[S]` `m2` quest while leaving `just clippy` untouched and preserving the rejected `tokio` feature-narrowing decision in `audit-cost.md` (rejected: leaving `build.rs` watching all 7 sources across all targets; changing `just clippy` to `cargo check` + `lint_flags`, which does not share `cargo test` units; keeping two separate `nix develop` invocations on macOS CI).

Implementation guidance:

- **Target- and library-scoped preload builds (`crates/cargo-swole/build.rs`):**
  - Always emit `cargo::rerun-if-changed=build.rs` on every target (including Windows, since emitting zero `rerun-if-changed` directives causes Cargo to rerun `build.rs` on every file change in the package, which would dirty Windows cross-clippy on every edit).
  - Emit `cargo::rerun-if-changed=<source>` only for the preload source files actually built for `TARGET` (e.g., on `x86_64-unknown-linux-gnu`: `preload.rs`, `allocs.rs`, `test_shim.rs`, `pinned.rs`, `lock.rs`; on `aarch64-unknown-linux-gnu`: `preload.rs`, `test_shim.rs`, `pinned.rs`, `lock.rs`; on `*-apple-darwin`: `interpose.rs`, `test_interpose.rs`, `allocs.rs`, `pinned.rs`, `lock.rs`; only `build.rs` on Windows) so editing macOS interposers never triggers Linux `-O3` cdylib rebuilds and binary relinks.
  - Record a per-library input stamp in `OUT_DIR` (hashing only that library's own source files + compiler version/target/flags) and skip re-running `rustc` when the output already exists and its stamp matches, so editing `test_shim.rs` does not rebuild `threads.so` or `heap-threads.so` and editing `allocs.rs` does not rebuild `test-preload.so` or `threads.so`.
  - Verify the built `.so`/`.dylib` bytes in `target/*/build/cargo-swole-*/out/` are bit-for-bit identical before and after this change.
- **Overlap fast non-Cargo `_lint` checks (`justfile`):**
  - Run the fast independent checks in `_lint` (`cargo fmt --check`, `cargo shear`, `actionlint`, license checks, pinned-action `yq` check, `tombi format --check`, `nixfmt --check`, `quest check`) concurrently with Windows cross-clippy (or with each other), preserving strict fail-fast exit codes and readable failure output.
- **Single `nix develop` invocation on macOS CI (`.github/workflows/check.yml`):**
  - Combine lines 59–60 (`nix develop --command just test` and `nix develop --command just doc`) into one `nix develop --command bash -euo pipefail -c 'just test && just doc'` step so macOS CI avoids paying a second ~39 s Nix dev-shell startup.
- **Verification:** Measure incremental edit-to-signal latency (`touch crates/cargo-swole/interpose.rs` followed by `just test --no-run`, and `touch crates/cargo-swole/test_shim.rs` verifying only `test-preload.so` rebuilds) per `quest context perf`, verify zero preload `.so` byte changes, and run `just ci`.

## Related

- [audit-cost](/quest/m3/audit-cost.md) - records baseline build/CI timings
- [retire-swole-test](/quest/m2/retire-swole-test.md) - will later delete the `test_shim`/`test_interpose` entries from `build.rs`
