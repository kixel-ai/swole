# [M] Default swole bench builds to line-tables-only debuginfo and debugless build-overrides via Cargo profile config

## Goal

`swole`'s benchmark builds (`quick`, `sim`, `bench`, `inspect`, `bisect`) replace `-Cdebuginfo=limited -Cstrip=none` in `RUSTFLAGS` with Cargo `--config` defaults on the active profile (`debug = "line-tables-only"`, `strip = "none"`, and `build-override.debug = false`), overriding `Cargo.toml` unless the caller explicitly sets a key via CLI `--config` or `CARGO_PROFILE_*` env, leaving `opt-level`, `lto`, and `codegen-units` to `Cargo.toml`, and failing loudly if host `RUSTFLAGS` (or an explicit profile override) strips symbols or disables debuginfo, while preserving attribution parity across `sim`, `inspect`, `inspect --native`, and `sites`.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Debuginfo: move `swole` bench builds from `-Cdebuginfo=limited` to `debug = "line-tables-only"` plus `build-override.debug = false` (matching `swole test` and `moq`'s `[profile.profiling]`, and letting proc-macros and build scripts share hashes across test and bench builds) after verifying attribution parity (rejected: leaving benches on `-Cdebuginfo=limited`).
- ✅ Optimization profile: leave `opt-level`, `lto`, and `codegen-units` to `Cargo.toml` so `swole` benchmarks the codegen the repo ships (rejected: forcing `lto = "thin"` and default CGUs; disabling LTO in `swole quick` only).
- ✅ Mechanism and precedence: move `debug`, `strip`, and `build-override.debug` out of `CARGO_ENCODED_RUSTFLAGS` into Cargo `--config profile.<active>.*` (overriding `Cargo.toml` such as `moq`'s `[profile.release] strip = "symbols"` and `rind`'s `[profile.bench] debug = true`, while backing off on explicit caller CLI `--config` or `CARGO_PROFILE_*` env), and fail loudly if host `RUSTFLAGS` strips symbols or sets `-Cdebuginfo=0`/`none` (rejected: keeping `-Cdebuginfo=line-tables-only -Cstrip=none` in `RUSTFLAGS`, which emits duplicate `-Cdebuginfo=` flags against Cargo's profile).
- ✅ Milestone: place in `quest/m1/` beside `quest/m1/test/` (rejected: `quest/m0/`; separate `m1` epic).

Implementation guidance:

- Determine the active Cargo profile for `cargo bench` from `build.args` (before `--`): `bench` by default (and for `--release`, verify Cargo's `cargo bench --release` profile mapping in a test), or `<name>` when `--profile <name>` / `--profile=<name>` is passed.
- Remove `-Cdebuginfo=limited` and `-Cstrip=none` from `FLAGS` in `crates/cargo-swole/src/cargo.rs` (keeping `--cfg=codspeed` in `RUSTFLAGS`).
- Pass `--config profile.<active>.debug="line-tables-only"`, `--config profile.<active>.strip="none"`, and `--config profile.<active>.build-override.debug=false` to `cargo bench` unless the caller explicitly set that key via CLI `--config` or `CARGO_PROFILE_<UPPER_PROFILE>_*` env (reusing the profile-override helper shared with [build-profile](/quest/m1/test/build-profile.md)).
- Fail loudly before running measurements when an untrusted debug/strip configuration would break attribution:
  - Host `RUSTFLAGS` (from env or Cargo config, already resolved by `cargo::rustflags` / `probe`) sets `-Cstrip=` to anything other than `none` or sets `-Cdebuginfo=` to `0` or `none`.
  - Caller CLI `--config` or `CARGO_PROFILE_*` explicitly sets `debug` to `false`/`0`/`none` or `strip` to anything other than `false`/`none`.
  - Follow `AGENTS.md`: add a test triggering each error path.
- Verify attribution parity and repeatability under the dev shell's Valgrind, `addr2line`, and `objdump`:
  - Confirm `line-tables-only` preserves Callgrind per-function and caller attribution in `sim`, `addr2line` inline-frame resolution in `sites.rs` and `profile.rs`, and source-line + disassembly output in `inspect` (and `inspect --native` where supported). If `rustc`'s `line-tables-only` drops any DWARF record a mode genuinely depends on (for example inlined-subroutine DIEs), stop and surface that finding as a decision before weakening attribution.
  - Confirm `sim` cross-checkout repeatability tests pass; note in `docs/reference.md` that removing `-Cdebuginfo=limited -Cstrip=none` from `RUSTFLAGS` and switching to `line-tables-only` changes bench binary bytes and pre-build cache keys once while leaving non-`ALLOC` simulated instruction/cycle counts unaffected.
- Check `crates/cargo-swole/src/bench_builds.rs` and `sim_cache.rs` so exported/cached bench builds record the effective profile overrides consistently.
- Update `docs/reference.md`.

## Related

- [Default swole test to line-tables-only debuginfo and debugless build-overrides](/quest/m1/test/build-profile.md)
