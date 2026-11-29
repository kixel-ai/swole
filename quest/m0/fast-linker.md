# [S] Auto-enable rust-lld where rustc does not default to it

## Goal

`swole` appends `-Clinker-features=+lld` to its build's rustflags on Linux targets where `rustc` does not already link with `rust-lld` by default and the flag is stable, whenever the effective rustflags and Cargo's linker settings name no linker, keeping `mbx` cache keys unified with plain `cargo` and zero external linker dependencies.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`, from `moq-dev/moq#9896` follow-up #1): select bundled `rust-lld` only, never `mold` (rejected: auto-selecting `mold` on Linux with `rust-lld` fallback; dropping).

Merging Cargo-configured `rustflags` with `swole`'s own already shipped (`config_rustflags` in `crates/cargo-swole/src/cargo.rs`); what remains is the append, which has no target to fire on yet. Found while implementing (2026-11-29, `rustc 1.98.1`): `-Clinker-features=+lld` is unstable on every target (`requires -Z unstable-options`), and `x86_64-unknown-linux-gnu`, the only Linux target `swole` builds for here, already links with `rust-lld` through `-fuse-ld=lld -B<sysroot>/lib/rustlib/<triple>/bin/gcc-ld`. Recommendation, awaiting the maintainer: wait for the flag to stabilize rather than ship machinery that never fires or a stable spelling that splits `mbx` caches (rejected: `-Clink-arg=-fuse-ld=lld -Clink-arg=-B<sysroot>/.../gcc-ld`, which puts a toolchain's store path in every build's flags).

When it stabilizes:

- Decide per target at setup from what `rustc` does, not a list: build an empty program with `--print link-args`, and append `-Clinker-features=+lld` only where the output lacks `-fuse-ld=lld` and `rustc` accepts the flag without unstable options. Where `rustc` already defaults to `rust-lld`, appending is redundant and would split `mbx` and Cargo artifacts from plain `cargo build`/`cargo test`.
- A linker counts as configured when any of these names one: `target.<triple>.linker` or `target.'cfg(..)'.linker` in the merged config, `CARGO_TARGET_<TRIPLE>_LINKER`, or the resolved rustflags (read after normalizing `-C <opt>`, `-C<opt>`, `--codegen <opt>`, and `--codegen=<opt>`) holding `linker=`, `linker-features=`, `link-arg=-fuse-ld=`, `link-arg=--ld-path=`, or `link-args=` containing `-fuse-ld=` or `--ld-path=`. `config_rustflags` already resolves the flags, two-token forms such as `["-C", "link-arg=-fuse-ld=mold"]` included.
- Keep the flags identical across `quick`, `sim`, `bench`, and `swole test`, and verify `sim` repeatability on any target where the linker changes: a different linker moves ELF section and PLT/GOT layout.

## Waiting

- rust-lang/rust: stabilize `-Clinker-features`; check that `rustc -Clinker-features=+lld -o /dev/null x.rs` on the pinned toolchain stops printing `is unstable`
