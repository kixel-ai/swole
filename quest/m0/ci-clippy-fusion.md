# [S] Fuse clippy into test builds in justfile and CI

## Goal

Fuse `--config 'build.rustc-workspace-wrapper="clippy-driver"'` and `--config 'build.warnings="deny"'` into `justfile`'s host `just test` / `just doc` / `just ci` path and into `.github/workflows/check.yml`'s `macos` and `windows` jobs, eliminating the redundant separate host `cargo clippy` compilation pass while keeping `build.rs` preload warning enforcement, the cross-target `x86_64-pc-windows-msvc` clippy check, and child `swole test` integration fixtures intact.

Non-goals: moving Valgrind-spawning integration tests out of default `just ci` into a nightly lane (rejected in favor of keeping unconditional pre-merge `sim` repeatability until [SwoleSim](/quest/m1/swole-sim/README.md) deletes Valgrind); dropping `cargo-config2` (owned by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md)).

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ drop the Valgrind nightly-lane split from the retired `fast-ci-valgrind-and-clippy.md` quest and fuse clippy into test builds immediately in `m0` across `justfile`, `macos`, and `windows` rather than waiting for the `m0/test` epic wrap-up (rejected: splitting Valgrind tests out of `just ci` into a throwaway `nightly.yml` lane; leaving Unix clippy fusion deferred until `m0/test` finishes).

Implementation guidance:

- Pass `--config 'build.rustc-workspace-wrapper="clippy-driver"'` and `--config 'build.warnings="deny"'` on the outer `cargo` command line rather than via `RUSTC_WORKSPACE_WRAPPER` / `CARGO_BUILD_WARNINGS` environment variables (matching `swole test`'s `shared_args` in `crates/cargo-swole/src/test.rs:924-932`): environment variables inherit into child `swole test` fixture runs and trigger `test.rs:911`'s workspace-wrapper refusal or defeat `--no-clippy` and `--allow-warnings` tests, whereas `--config` flags stay scoped to the outer Cargo invocation.
- In `justfile`:
  - Pass both `--config` flags to `just test` AND `just doc` (a workspace wrapper changes workspace member artifact hashes, so applying the same `--config` flags to `just doc` prevents `cargo test --doc` from recompiling `swole`, `swole-macros`, and `cargo-swole` with plain `rustc`).
  - Preserve the existing `awk` gate (or equivalent check) on `^warning: cargo-swole@` in `just test` so warnings from the preload libraries `build.rs` compiles still fail the run, and update the comment at `crates/cargo-swole/build.rs:67` (which currently names `just check`) and `quest/m2/audit-cost.md` (which still credits fused clippy solely to the `swole test` switch).
  - Have `just ci` run the non-Rust lints and the cross-target `cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` check without running a second host `cargo clippy --all-targets` build before `just test`. Keep a standalone `just clippy` recipe working for callers that only want to lint.
- In `.github/workflows/check.yml`:
  - In `macos`, run the fused `just test` + `just doc` without a separate preceding `just clippy` step.
  - In `windows`, pass `--config 'build.rustc-workspace-wrapper="clippy-driver"' --config 'build.warnings="deny"'` to `cargo test --locked --workspace --all-targets` so Windows compiles and lints once without leaking env vars into child test processes.
- Verify `just ci` passes locally (including all `swole test` `--no-clippy` and `--allow-warnings` integration fixtures), confirm a deliberate clippy warning in a workspace crate or preload source still fails `just test`, and record the local wall/CPU speedup in the PR body.

## Waiting

- Maintainer: Local `cargo` here is the mbx shim, and mbx 2.0.0 skips its cache entirely (`Cargo's compiler wrapper configuration cannot be resolved; running Cargo without the cache`) whenever `--config` sets `build.rustc-workspace-wrapper`. Measured on the agent host after a one-line edit to `crates/cargo-swole/src/lib.rs`, two-pass `clippy` + `test --no-run` + `doc` costs 43.3 s CPU (14.6 s wall), then 10.6 s CPU on the next edit with mbx's learned incremental, while the fused build costs 24.7 to 31.5 s CPU (7.5 to 10.7 s wall) every time; cold under plain cargo (CI), fusion cuts 82.4 s CPU / 19.0 s wall to 59.0 s / 10.9 s. The bypass also breaks `just test`: nested `swole bench --save-builds` runs go through mbx, which sets `CARGO_INCREMENTAL` and `PATH` the bypassed outer test process lacks, so `tests/bench.rs`'s `reuses_a_clean_commits_linked_benchmarks_with_its_package_fixtures` and `saves_builds_whose_cargo_env_names_a_dropped_linker_variable` fail with `unsupported launch variable`. How should fusion proceed?
  - Wait for mbx (Recommended) - park fusion until mbx caches a `--config` clippy-driver workspace wrapper as it already does `cargo clippy`'s `RUSTC_WORKSPACE_WRAPPER` (needs an issue on jdx/mr-boxington, outside the authorized orgs); local pre-push `just ci` is the dominant CPU consumer, so fusing now costs more than it saves
  - Fuse only in check.yml - pass the flags in the plain-cargo `macos` and `windows` jobs now and keep local `just ci` two-pass, splitting CI's commands from `just`'s
  - Fuse everywhere now - accept the local mbx regression and make the nested-`swole bench` env comparison tolerate an mbx-bypassed parent

## Related

- [#292](https://github.com/kixel-ai/swole/issues/292) - closed by [drop-cargo-config2](/quest/m1/drop-cargo-config2.md) once both halves land
- [swole test: configless deterministic Rust test runner](/quest/m0/test/README.md) - its wrap-up switches `just test` onto `swole test` once all children merge
- [Collapse cargo-swole test and wrapper binary targets](/quest/m0/ci-collapse-targets.md) - companion `m0` CI/build speedup
- [Parallelize and cache cargo-swole/build.rs preload builds](/quest/m0/ci-parallel-preloads.md) - companion `m0` CI/build speedup
