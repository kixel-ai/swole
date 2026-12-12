# [S] Fuse clippy into test builds in justfile and CI

## Goal

Fuse `--config 'build.rustc-workspace-wrapper="clippy-driver"'` and `--config 'build.warnings="deny"'` into `justfile`'s host `just test` / `just doc` / `just ci` path and into `.github/workflows/check.yml`'s `macos` and `windows` jobs, eliminating the redundant separate host `cargo clippy` compilation pass while keeping `build.rs` preload warning enforcement, the cross-target `x86_64-pc-windows-msvc` clippy check, and child `swole test` integration fixtures intact.

Non-goals: moving Valgrind-spawning integration tests out of default `just ci` into a nightly lane (rejected in favor of keeping unconditional pre-merge `sim` repeatability until [SwoleSim](/quest/m1/swole-sim/README.md) deletes Valgrind); dropping `cargo-config2` (owned by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md)).

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ drop the Valgrind nightly-lane split from the retired `fast-ci-valgrind-and-clippy.md` quest and fuse clippy into test builds immediately in `m0` across `justfile`, `macos`, and `windows` rather than waiting for the `m0/test` epic wrap-up (rejected: splitting Valgrind tests out of `just ci` into a throwaway `nightly.yml` lane; leaving Unix clippy fusion deferred until `m0/test` finishes).

Decided 2026-12-12 (maintainer, `/quest-run`, recorded in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)'s `## Decisions`): ✅ keep `just test` and `check.yml`'s `macos` job on plain `cargo test` rather than `swole test`, since swole's own integration tests spawn `cargo`, `git`, and Valgrind and time the real clock (needing `--no-sandbox --real-time`, losing the sandbox, preload, and cache) and `just test --no-run` / `just test *args` would break, so this quest owns the clippy-fusion speedup (rejected: switching them onto `swole test` as the `m0/test` epic's closeout planned).

Implementation guidance:

- Pass `--config 'build.rustc-workspace-wrapper="clippy-driver"'` and `--config 'build.warnings="deny"'` on the outer `cargo` command line rather than via `RUSTC_WORKSPACE_WRAPPER` / `CARGO_BUILD_WARNINGS` environment variables (matching `swole test`'s `shared_args` in `crates/cargo-swole/src/test.rs:924-932`): environment variables inherit into child `swole test` fixture runs and trigger `test.rs:911`'s workspace-wrapper refusal or defeat `--no-clippy` and `--allow-warnings` tests, whereas `--config` flags stay scoped to the outer Cargo invocation.
- In `justfile`:
  - Pass both `--config` flags to `just test` AND `just doc` (a workspace wrapper changes workspace member artifact hashes, so applying the same `--config` flags to `just doc` prevents `cargo test --doc` from recompiling `swole`, `swole-macros`, and `cargo-swole` with plain `rustc`).
  - Preserve the existing `awk` gate (or equivalent check) on `^warning: cargo-swole@` in `just test` so warnings from the preload libraries `build.rs` compiles still fail the run, and update the comment at `crates/cargo-swole/build.rs:67` (which currently names `just check`).
  - Have `just ci` run the non-Rust lints and the cross-target `cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` check without running a second host `cargo clippy --all-targets` build before `just test`. Keep a standalone `just clippy` recipe working for callers that only want to lint.
- In `.github/workflows/check.yml`:
  - In `macos`, run the fused `just test` + `just doc` without a separate preceding `just clippy` step.
  - In `windows`, pass `--config 'build.rustc-workspace-wrapper="clippy-driver"' --config 'build.warnings="deny"'` to `cargo test --locked --workspace --all-targets` so Windows compiles and lints once without leaking env vars into child test processes.
- Verify `just ci` passes locally (including all `swole test` `--no-clippy` and `--allow-warnings` integration fixtures), confirm a deliberate clippy warning in a workspace crate or preload source still fails `just test`, and record the local wall/CPU speedup in the PR body.

## Related

- [#292](https://github.com/kixel-ai/swole/issues/292) - closed by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md) once both halves land
- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - companion `m0` CI/build speedup
