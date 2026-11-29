# [M] Fast linker support and Cargo config rustflags merging

## Goal

`swole` merges Cargo-configured `rustflags` (from `.cargo/config.toml`, included configs, `--config`, and environment) with its own flags instead of refusing to build, and auto-enables `rustc`'s bundled `rust-lld` linker on Linux targets where `rustc` does not already default to `rust-lld` and the flag is stable, whenever the caller did not configure a linker explicitly, keeping `mbx` cache keys unified with plain `cargo` and zero external linker dependencies.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`, from `moq-dev/moq#9896` follow-up #1):

- ✅ Merge `.cargo/config.toml` `rustflags` with `swole`'s flags instead of rejecting them, and auto-select bundled `rust-lld` only (zero external dependency, identical across Nix dev shells and `mbx` cache keys in `moq`, `moq.pro`, `studio`, `rind`, and `rust2`) when no explicit linker is configured and the target does not already link with `rust-lld` by default (rejected: auto-selecting `mold` on Linux with `rust-lld` fallback; merging Cargo config `rustflags` without auto-selecting a fast linker; dropping).
- ✅ Follow-up #2 from `moq-dev/moq#9896` (shared polyglot check/lint/JS runner over `mbx-cache`) is dropped from `swole` and routed to `kixel-ai/quest`, which already owns `quest run` and `quest fmt` (rejected: adding a polyglot runner to `swole`).

Recommendations for the implementer:

- Replace the `Key::Rustflags` refusal in `crates/cargo-swole/src/cargo.rs` with reading the effective Cargo-configured `rustflags` (honoring Cargo's own precedence across `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, `target.<triple>.rustflags`, `build.rustflags`, and `--config`, including `include` files) and appending `swole`'s flags via `CARGO_ENCODED_RUSTFLAGS` so repo-configured linkers (such as `mold` or custom target flags) work without failing `swole`.
- Normalize `-C <opt>`, `-C<opt>`, `--codegen <opt>`, and `--codegen=<opt>` across the resolved flags before checking whether a linker is explicitly configured (matching `linker=`, `linker-features=`, `link-arg=-fuse-ld=`, `link-arg=--ld-path=`, and `link-args=` containing `-fuse-ld=` or `--ld-path=`, alongside `target.<triple>.linker` and `CARGO_TARGET_*_LINKER`) so two-token Cargo config forms such as `["-C", "link-arg=-fuse-ld=mold"]` are never overridden.
- Only append `-Clinker-features=+lld` on Linux targets where `rustc` does not already link with `rust-lld` by default and `-Clinker-features=+lld` is stable without unstable options (for example, `rustc 1.98.1` already defaults to `rust-lld` on `x86_64-unknown-linux-gnu`, so appending `+lld` there is redundant and would split `mbx` and Cargo artifacts from plain `cargo build`/`cargo test`).
- Keep the effective linker flags identical across `quick`, `sim`, `bench`, and `swole test` so `mbx` cache keys stay shared across modes and repos. Because a different linker changes ELF section and PLT/GOT layout, include the linker selection in build/cache keys and verify `sim` repeatability on any target where the linker changes.
- Extend `rustflags` in `crates/cargo-swole/src/cargo.rs`, the one place `quick`, `sim`, and `bench` assemble the build's flags (it refuses a config that sets rustflags today, which this quest replaces with merging); `swole test` takes the same function.
- Update `README.md`'s `rustflags` section (which currently documents refusing `.cargo/config.toml` `build.rustflags` / `target.*.rustflags`) to describe the merged behavior.
- Verify with fixture tests: a repo setting `[target.x86_64-unknown-linux-gnu] rustflags = ["-C", "link-arg=-fuse-ld=mold"]` (two-token form) or `[build] rustflags = [...]` passes through `swole` without hitting the guard and keeps its configured linker intact; on `x86_64-unknown-linux-gnu` (`rustc 1.98.1`), `swole` does not append redundant `-Clinker-features=+lld` and shares `mbx` artifacts with plain `cargo`; `sim` counts remain bit-exact across runs.
