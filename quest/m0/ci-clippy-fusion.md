# [S] Fuse clippy into test builds in justfile and CI

## Goal

Fuse `RUSTC_WORKSPACE_WRAPPER=clippy-driver` and `CARGO_BUILD_WARNINGS=deny` into `justfile`'s host `just test` / `just ci` path and into `.github/workflows/check.yml`'s `macos` and `windows` jobs, eliminating the redundant separate host `cargo clippy` compilation pass while keeping `build.rs` preload warning enforcement and the cross-target `x86_64-pc-windows-msvc` clippy check intact.

Non-goals: moving Valgrind-spawning integration tests out of default `just ci` into a nightly lane (rejected in favor of keeping unconditional pre-merge `sim` repeatability until [SwoleSim](/quest/m1/swole-sim/README.md) deletes Valgrind); dropping `cargo-config2` (owned by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md)).

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ drop the Valgrind nightly-lane split from the retired `fast-ci-valgrind-and-clippy.md` quest and fuse clippy into test builds immediately in `m0` across `justfile`, `macos`, and `windows` rather than waiting for the `m0/test` epic wrap-up (rejected: splitting Valgrind tests out of `just ci` into a throwaway `nightly.yml` lane; leaving Unix clippy fusion deferred until `m0/test` finishes).

Implementation guidance:

- In `justfile`:
  - Fuse `RUSTC_WORKSPACE_WRAPPER=clippy-driver` and `CARGO_BUILD_WARNINGS=deny` into `just test` (preserving the existing `awk` gate or equivalent check on `^warning: cargo-swole@` so warnings from the preload libraries `build.rs` compiles still fail the run).
  - Have `just ci` run the non-Rust lints and the cross-target `cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` check without running a second host `cargo clippy --all-targets` build before `just test`. Keep a standalone `just clippy` recipe working for callers that only want to lint.
- In `.github/workflows/check.yml`:
  - In `macos`, run the fused `just test` + `just doc` without a separate preceding `just clippy` step.
  - In `windows`, fuse `RUSTC_WORKSPACE_WRAPPER=clippy-driver` + `CARGO_BUILD_WARNINGS=deny` into `cargo test --locked --workspace --all-targets` so Windows compiles and lints once instead of twice.
- Verify `just ci` passes locally, confirm a deliberate clippy warning in a workspace crate or preload source still fails `just test`, and record the local wall/CPU speedup in the PR body.

## Related

- [#292](https://github.com/kixel-ai/swole/issues/292) - closed by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md) once both halves land
- [swole test: configless deterministic Rust test runner](/quest/m0/test/README.md) - its wrap-up switches `just test` onto `swole test` once all children merge
- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - companion `m0` CI/build speedup
- [Parallelize and cache cargo-swole/build.rs preload builds](/quest/m0/ci-parallel-preloads.md) - companion `m0` CI/build speedup
