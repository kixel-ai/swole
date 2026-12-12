# [M] Retire swole test and swole check once vango test reaches parity

## Goal

Remove `swole test`, `swole check`, and their test-only preload shims and `mbx-cache` plumbing (`test-preload.so`, `test-interpose.dylib`, `test_shim.rs`, `test_interpose.rs`, `src/test.rs`, `src/test/*`, `src/task_cache.rs`, `src/mbx.rs`, and their tests and docs) once `kixel-ai/rust2`'s `vango test` takes over Rust test execution and caching across `moq`, `rind`, and `rust2`, returning `swole` to its benchmarking charter (`sim`, `bench`, `inspect`, `doctor`).

Non-goals: touching `swole`'s benchmarking modes, benchmark `preload.so` fingerprints, or `crates/swole`; removing `swole test` before downstream consumers have migrated onto `vango test`.

## Plan

Decided 2026-12-09 (maintainer, [kixel-ai/swole#294](https://github.com/kixel-ai/swole/issues/294)): ✅ fold `swole test` and single-binary workspace test linking into `vango` (`kixel-ai/rust2` `m2`), keeping `swole test` (finished in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)) as the immediate Rust test-cache bridge until `vango test` reaches parity.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ track the post-`vango` retirement in `m2` waiting on `vango test` parity across consumers (rejected: leaving `#294` untracked in `quest/`).

Implementation guidance:

- Once `vango test` replaces `swole test` and `swole check` across `moq-dev/moq`, `kixel-ai/rind`, and `kixel-ai/rust2` (swole's own `just test` and CI stay on plain `cargo test`, never `swole test`, per the maintainer's 2026-12-12 `/quest-run` decision recorded in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325), so need no switch):
  - Retire the test-only `swole doctor` probes in `crates/cargo-swole/src/doctor.rs` (`crate::test::sandbox` and `crate::test::cache::io_uring`, bumping `doctor::SCHEMA_VERSION` if removing reported checks breaks readers).
  - Delete `crates/cargo-swole/src/test.rs`, `crates/cargo-swole/src/test/`, `crates/cargo-swole/src/task_cache.rs`, `crates/cargo-swole/src/mbx.rs`, `crates/cargo-swole/src/cargo/test_targets.rs`, `crates/cargo-swole/test_shim.rs`, `crates/cargo-swole/test_interpose.rs`, `crates/cargo-swole/tests/integration/common/mbx.rs`, their `build.rs` entries, test-only dependencies no longer used by benchmarking (`landlock`, `mbx-cache-protocol`, `ureq`, `semver`, and `cargo-config2` if still present; keep `blake3`, `memchr`, and `memmap2` used by `fingerprint.rs` and `swolesim`), and `swole test` / `swole check` sections in `README.md`, `AGENTS.md`, and `docs/reference.md`. (Because [simplify-sim-cache-and-reuse](/quest/m0/prune/simplify-sim-cache-and-reuse.md) deletes `sim_cache.rs` and keeps shared Cargo/build-script helpers outside `src/test/`, no `crate::test` extraction is needed.)
  - Verify `sim` fingerprints and `just ci` stay green with zero benchmark regressions.

## Waiting

- kixel-ai/rust2: `vango test` reaches parity and replaces `swole test` and `swole check` across `moq-dev/moq`, `kixel-ai/rind`, and `kixel-ai/rust2`; check that none of those repositories' `justfile`s or CI workflows invoke `swole test` or `swole check`.

## Closes

- [#294](https://github.com/kixel-ai/swole/issues/294)

## Related

- [moq-dev/moq `quest/0.22.0/swole-test-rollout.md`](https://github.com/moq-dev/moq/blob/main/quest/0.22.0/swole-test-rollout.md), [kixel-ai/rind#1864](https://github.com/kixel-ai/rind/issues/1864), [kixel-ai/rust2#1685](https://github.com/kixel-ai/rust2/issues/1685) - the downstream `swole test` adoptions `vango test` later replaces
