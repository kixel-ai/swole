# [M] Fast linker support and Cargo config rustflags merging

## Goal

`swole` merges Cargo-configured `rustflags` (from `.cargo/config.toml`, included configs, `--config`, and environment) with its own flags instead of refusing to build, and auto-enables `rustc`'s bundled `rust-lld` linker on Linux across `quick`, `sim`, `bench`, and `test` whenever the caller did not configure a linker explicitly, keeping `mbx` cache keys unified with zero external linker dependencies.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`, from `moq-dev/moq#9896` follow-up #1):

- ✅ Merge `.cargo/config.toml` `rustflags` with `swole`'s flags instead of rejecting them, and auto-select bundled `rust-lld` only (zero external dependency, identical across Nix dev shells and `mbx` cache keys in `moq`, `moq.pro`, `studio`, `rind`, and `rust2`) when no explicit linker is configured (rejected: auto-selecting `mold` on Linux with `rust-lld` fallback; merging Cargo config `rustflags` without auto-selecting a fast linker; dropping).
- ✅ Follow-up #2 from `moq-dev/moq#9896` (shared polyglot check/lint/JS runner over `mbx-cache`) is dropped from `swole` and routed to `kixel-ai/quest`, which already owns `quest run` and `quest fmt` (rejected: adding a polyglot runner to `swole`).

Recommendations for the implementer:

- Replace the `Key::Rustflags` refusal in `crates/cargo-swole/src/cargo.rs` with reading the effective Cargo-configured `rustflags` (honoring Cargo's own precedence across `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, `target.<triple>.rustflags`, `build.rustflags`, and `--config`, including `include` files) and appending `swole`'s flags via `CARGO_ENCODED_RUSTFLAGS` so repo-configured linkers (such as `mold` or custom target flags) work without failing `swole`.
- When the target is Linux and neither Cargo config nor env specifies an explicit linker (`target.<triple>.linker`, `CARGO_TARGET_*_LINKER`, `-Clinker=`, `-Clinker-features=`, or `-Clink-arg=-fuse-ld=`), append `-Clinker-features=+lld` (verified against the active `rustc` once before building, failing loud if unsupported on a host that claims to support it or skipping cleanly on targets without bundled `rust-lld` such as macOS).
- Keep the linker flag identical across `quick`, `sim`, `bench`, and `swole test` so `mbx` cache keys stay shared across modes and repos. Because a different linker changes ELF section and PLT/GOT layout, record the active linker selection (or verify `sim` repeatability) and note any `sim` series shift when landing.
- Verify with fixture tests: a repo setting `[target.x86_64-unknown-linux-gnu] rustflags = ["-C", "link-arg=-fuse-ld=mold"]` or `[build] rustflags = [...]` passes through `swole` without hitting the guard and preserves its flags; a configless repo on Linux links with `rust-lld` across `quick`, `sim`, and `bench` without recompiling between modes; `sim` counts remain bit-exact across runs.

## Required

- [Unify build flags, path remapping, and compare head builds](/quest/m0/unified-build-flags.md) - consolidates `swole`'s `RUSTFLAGS` assembly into one shared build helper
