# [S] Default swole test to line-tables-only debuginfo and debugless build-overrides

## Goal

On default `dev`/`test` builds, `swole test` passes Cargo `--config` overrides setting `profile.dev.debug = "line-tables-only"`, `profile.test.debug = "line-tables-only"`, and `profile.dev.build-override.debug = false` so test binaries keep `file:line` panic backtraces without full DWARF bloat and build dependencies share one hash across test and lint builds. Each override wins over `Cargo.toml` by default, backs off whenever the caller explicitly sets the relevant key (or `dev.debug`, which `test` inherits) via CLI `--config` or `CARGO_PROFILE_*` environment variables, and leaves `--release`, custom `--profile`, and dependency `opt-level` untouched.

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan` and review of [kixel-ai/swole#285](https://github.com/kixel-ai/swole/pull/285)):

- ✅ Debuginfo: default `swole test` to `debug = "line-tables-only"` and `build-override.debug = false` (matching what `moq` and `rind` currently hand-roll in `Cargo.toml` to shrink artifacts, speed up linking, and stop `libc` / `aws-lc-sys` build-deps from compiling twice), while leaving `swole` bench builds on `-Cdebuginfo=limited -Cstrip=none` in `RUSTFLAGS` (rejected: `debug = false` dropping panic backtrace lines; changing bench builds to `line-tables-only` or Cargo profile config).
- ✅ Precedence and cache alignment: inject via Cargo `--config profile.<name>.<key>=...` so `rustc` receives the exact same flags as a repo's `Cargo.toml` (keeping `mbx` compile cache keys identical without duplicate `-Cdebuginfo=` flags), overriding `Cargo.toml` unless the caller explicitly sets that key (or `dev.debug` for inherited `test.debug`) via CLI `--config` or `CARGO_PROFILE_*` env (rejected: backing off on `Cargo.toml`; overriding unconditionally).
- ✅ Dependency optimization: leave `profile.dev.package.*` `opt-level` to `Cargo.toml` so `mbx` cache keys stay aligned with plain `cargo` and targeted overrides like `moq`'s SIMD crates and `rind`'s `ctgrind` crates stay intact (rejected: defaulting `profile.dev.package."*".opt-level` to 1 or 2).
- ✅ Milestone: originally placed in `quest/m1/test/` so it lands before the `swole test` epic wrap-up and consumer adoption (rejected: `quest/m0/` outside the epic; separate `m1` epic); promoted with the `test/` epic to `quest/m0/test/` on 2026-12-10.

Implementation guidance:

- Detect whether `options.cargo` (before `--`) targets the default `dev`/`test` profile: skip injecting `dev`/`test` debug overrides when `--release`, `-r`, `--profile <name>`, or `--profile=<name>` (for any `<name>` other than `dev` or `test`) is passed, so release test runs do not gain debuginfo.
- Inspect caller overrides via CLI `--config` (supporting dotted keys and nested TOML tables in `options.cargo` before `--`) and Cargo's environment bindings (`CARGO_PROFILE_DEV_DEBUG`, `CARGO_PROFILE_TEST_DEBUG`, `CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG`, `CARGO_PROFILE_TEST_BUILD_OVERRIDE_DEBUG`):
  - Inject `--config profile.dev.debug="line-tables-only"` only if the caller did not set `profile.dev.debug`.
  - Inject `--config profile.test.debug="line-tables-only"` only if the caller set neither `profile.dev.debug` nor `profile.test.debug`, so an explicit `CARGO_PROFILE_DEV_DEBUG=true` (or `--config profile.dev.debug=true`) flows through Cargo's `test` profile inheritance unmasked.
  - Inject `--config profile.dev.build-override.debug=false` only if the caller did not set `profile.dev.build-override.debug` (or `profile.test.build-override.debug`).
- Include the effective debug-override state (whether `swole` injected defaults vs caller CLI/env overrides) in `packages::Request` (`crates/cargo-swole/src/test/packages.rs`) so a cached run built with `line-tables-only` does not replay for a `CARGO_PROFILE_DEV_DEBUG=true` run or vice versa.
- Update `USAGE` in `crates/cargo-swole/src/test.rs` and `docs/reference.md`.
- Cover with tests:
  - A workspace without `[profile.dev]` (and one with `[profile.dev] debug = true` in `Cargo.toml`) builds with `line-tables-only` and `build-override.debug = false`, and a panicking test still prints `file:line` in its backtrace.
  - Explicit `CARGO_PROFILE_DEV_DEBUG=true` (alone, inherited by `test`), `CARGO_PROFILE_TEST_DEBUG=true`, and `--config profile.dev.debug=true` override `swole`'s default and do not reuse a `line-tables-only` pre-build cache entry.
  - `--release` and `--profile=release` leave release profile debug settings alone.

## Related

- [Default swole test to compiling benches and examples alongside --tests while running only tests](/quest/m0/test/all-targets.md)
