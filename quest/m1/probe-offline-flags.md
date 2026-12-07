# [XS] Forward offline mode to cargo::probe_with_env's scratch check

## Goal

`cargo::probe_with_env` honors offline Cargo builds by forwarding `--offline` to its scratch `cargo check` whenever the user's Cargo arguments include `--offline` or `--frozen` (without passing `--locked` or `--frozen` to the lockless scratch manifest), verified by an offline test with a `.cargo/config.toml` Git `[patch]`.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#279](https://github.com/kixel-ai/swole/issues/279)):

- ✅ Fix `probe_with_env` offline forwarding in `m1` (rejected: closing as not planned).

Found during review of [kixel-ai/swole#268](https://github.com/kixel-ai/swole/pull/268) (pre-existing on `main`):

- `crates/cargo-swole/src/cargo.rs:820-862` (`probe_with_env`) writes a zero-dependency scratch `swole-probe` crate with no `Cargo.lock` and runs `cargo check` in the workspace directory `dir`, forwarding only `--config` and `--target`.
- Because Cargo reads `dir/.cargo/config.toml`, a `[patch]` entry pointing at a Git repository causes the scratch `cargo check` to attempt a network fetch even when the user passed `--offline` or `--frozen` (verified locally).
- Do not forward literal `--locked` or `--frozen` directly to `swole-probe`, because the scratch crate has no `Cargo.lock` and Cargo rejects `--locked`/`--frozen` when creating a lockfile. Instead, pass `--offline` to the scratch `cargo check` whenever `args` (before `--`) contains `--offline` or `--frozen`, leaving `--locked` enforcement on the real workspace build intact and documenting why in `probe_with_env`.
- Add a unit/integration test configuring a cached local Git `[patch]` in `.cargo/config.toml` with networking unavailable (or a dead remote URL) and `--offline` / `--frozen`, asserting `probe_with_env` succeeds and the real workspace `Cargo.lock` stays untouched.

## Closes

- [#279](https://github.com/kixel-ai/swole/issues/279)
