# [M] Retire swole test and swole check once vango test reaches parity

## Goal

Remove `swole test`, `swole check`, and their test-only preload shims (`test-preload.so`, `test-interpose.dylib`, `test_shim.rs`, `test_interpose.rs`, `src/test.rs`, `src/test/*`, and their tests and docs) once `kixel-ai/rust2`'s `vango test` takes over Rust test execution and caching across `moq`, `rind`, and `rust2`, returning `swole` to its benchmarking charter (`quick`, `sim`, `bench`, `inspect`, `bisect`, `doctor`, `report`).

Non-goals: touching `swole`'s benchmarking modes, benchmark `preload.so` fingerprints, or `crates/swole`; removing `swole test` before downstream consumers have migrated onto `vango test`.

## Plan

Decided 2026-12-09 (maintainer, [kixel-ai/swole#294](https://github.com/kixel-ai/swole/issues/294)): ✅ fold `swole test` and single-binary workspace test linking into `vango` (`kixel-ai/rust2` `m2`), keeping `swole test` (`quest/m0/test/`) as the immediate Rust test-cache bridge until `vango test` reaches parity.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ track the post-`vango` retirement in `m2` waiting on `vango test` parity across consumers (rejected: leaving `#294` untracked in `quest/`).

Implementation guidance:

- Once `vango test` replaces `swole test` and `swole check` across `moq-dev/moq`, `kixel-ai/rind`, `kixel-ai/rust2`, and `kixel-ai/swole`'s own `justfile` / workflows:
  - Switch `swole`'s own `just test` / CI off `swole test` onto `vango test` (or plain `cargo` where `vango` does not apply).
  - First extract the shared benchmark-cache primitives that `crates/cargo-swole/src/sim_cache.rs` imports from `crate::test` (`crate::test::cache::{Roots, current, unsettled}` and `crate::test::packages::{Built, Request}`) into a runner-level cache module, and retire the test-only `swole doctor` probes in `crates/cargo-swole/src/doctor.rs` (`crate::test::sandbox` and `crate::test::cache::io_uring`, bumping `doctor::SCHEMA_VERSION` if removing reported checks breaks readers).
  - Then delete `crates/cargo-swole/src/test.rs`, `crates/cargo-swole/src/test/`, `crates/cargo-swole/test_shim.rs`, `crates/cargo-swole/test_interpose.rs`, their `build.rs` entries, test-only dependencies no longer used by `sim_cache` or benchmarking (check `landlock` and `cargo-config2` if still present), and `swole test` / `swole check` sections in `README.md`, `AGENTS.md`, and `docs/reference.md`.
  - Verify `sim_cache` replay, `sim` fingerprints, and `just ci` stay green with zero benchmark regressions.

## Waiting

- kixel-ai/rust2: `vango test` reaches parity and replaces `swole test` and `swole check` across `moq-dev/moq`, `kixel-ai/rind`, and `kixel-ai/rust2`; check that none of those repositories' `justfile`s or CI workflows invoke `swole test` or `swole check`.

## Closes

- [#294](https://github.com/kixel-ai/swole/issues/294)

## Related

- [swole test: configless deterministic Rust test runner](/quest/m0/test/README.md) - the bridge implementation this quest retires once `vango test` takes over
