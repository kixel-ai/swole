# [S] Move Valgrind tests to nightly/release and fuse Windows clippy

## Goal

Cut local `just ci` and post-merge Windows CI wall and CPU time by eliminating Windows's redundant `cargo clippy` + `cargo test` double build in `.github/workflows/check.yml` (where `swole test` is unavailable), and deciding with the maintainer whether to split Valgrind-spawning integration tests out of default `just ci` into a new scheduled nightly and release lane.

Non-goals: duplicating Unix `justfile` / `macos` clippy fusion (owned by the promoted [swole test](/quest/m0/test/README.md) epic wrap-up, which replaces `just test` with fused `swole test`), moving non-Valgrind native `bench`/`quick` tests (`tests/bench.rs`) out of default `just test`, removing `cargo-config2` from the dependency graph ([kixel-ai/swole#292](https://github.com/kixel-ai/swole/issues/292)), or collapsing `cargo-swole`'s 12 test/bin targets ([kixel-ai/swole#290](https://github.com/kixel-ai/swole/issues/290)).

## Plan

Evidence from the cost audit ([quest/m2/audit-cost.md](/quest/m2/audit-cost.md)):
- Serial integration tests dominate `just ci` (~103 s total on CI, including the Valgrind-spawning tests driven through `crates/cargo-swole/tests/common/callgrind.rs` across `inspect.rs`, `run.rs` `sim` cases, `bisect.rs`, and `scaling.rs`; note `bench.rs` runs natively and spawns no Valgrind).
- Clippy itself took ~4.3 s on CI (~11 s locally). Unix clippy fusion is already owned by [quest/m0/test/README.md](/quest/m0/test/README.md)'s wrap-up, whereas `.github/workflows/check.yml`'s `windows` job cannot use `swole test` (Unix-only) and currently runs `cargo clippy --locked --workspace --all-targets -- -D warnings` followed by `cargo test --locked --workspace --all-targets`.

Implementation guidance:

- Windows clippy fusion (unblocked once the Valgrind decision below settles, or landable independently):
  - In `.github/workflows/check.yml`'s `windows` job, fuse `RUSTC_WORKSPACE_WRAPPER=clippy-driver` + `CARGO_BUILD_WARNINGS=deny` into `cargo test --locked --workspace --all-targets` so Windows compiles and lints the workspace once instead of twice (noting [quest/m2/audit-cost.md](/quest/m2/audit-cost.md) plans to keep only cross-platform post-merge checks after the merge queue lands).
  - Leave Unix (`justfile` and `macos`) clippy fusion to [quest/m0/test/README.md](/quest/m0/test/README.md) so `justfile` is reworked once rather than twice.
- Valgrind test lane (gated on the maintainer decision in `## Waiting` below):
  - Define the Valgrind lane by tests that actually invoke `tests/common/callgrind.rs` (`inspect.rs`, `run.rs` `sim` cases, `bisect.rs`, `scaling.rs`), keeping all native `bench`/`quick` tests (`bench.rs` and non-Valgrind `run.rs` cases) in default `just test`.
  - If moving Valgrind tests off default `just ci`: add a dedicated `just test-valgrind` recipe, add a new read-only scheduled `.github/workflows/nightly.yml` (and invoke `just test-valgrind` on `release.yml`, since `swole` currently has no `nightly.yml` and `check.yml` is slated for retirement once the merge queue lands), update `AGENTS.md`'s repeatability rule to document when `just test-valgrind` must run pre-merge (for `sim`/preload/Callgrind edits), and update [quest/m1/swole-sim/cutover.md](/quest/m1/swole-sim/cutover.md) to run both lanes during parity verification.
  - If keeping Valgrind `sim` repeatability tests in `just ci`: skip the lane split and rely on [quest/m0/test/README.md](/quest/m0/test/README.md)'s parallel batch execution + `mbx-cache` test caching to cut wall time without weakening the landing gate.

## Waiting

- Maintainer: `.githooks/pre-push` and the merge queue gate `main` on `just ci`, and `AGENTS.md` relies on Valgrind-spawning tests (`tests/common/callgrind.rs` across `inspect.rs`, `run.rs` `sim`, `bisect.rs`, `scaling.rs`) to prove `sim` repeatability before landing. Should we move Valgrind-spawning tests out of default `just ci` into a new `.github/workflows/nightly.yml` + `release.yml` + `just test-valgrind` (requiring `just test-valgrind` before landing `sim`/preload changes), or keep them in `just ci` and rely on `swole test`'s parallel batches and `mbx-cache`?
  - Move Valgrind tests to nightly/release and require just test-valgrind on sim/preload changes (Recommended) - cuts local `just ci` CPU and wall time immediately for non-sim work while keeping a scheduled nightly + release safety net and pre-merge check on sim edits
  - Keep Valgrind tests in default just ci and rely on swole test parallelism and caching - preserves unconditional pre-merge `sim` repeatability gating with zero extra workflows, trading away immediate wall-time relief until `swole test` finishes

## Related

- [swole test: configless deterministic Rust test runner](/quest/m0/test/README.md) - owns Unix clippy fusion, parallel test execution, and cross-host test caching
- [Audit build and CI cost](/quest/m2/audit-cost.md) - tracks CI wall time across platforms
