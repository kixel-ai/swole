# [S] Auto-enable rust-lld where rustc does not default to it

## Goal

`swole` appends `-Clinker-features=+lld` to its build's rustflags on Linux targets where `rustc` does not already link with `rust-lld` by default and the flag is stable, whenever the effective rustflags and Cargo's linker settings name no linker, keeping `mbx` cache keys unified with plain `cargo` and zero external linker dependencies.

## Plan

Decided 2026-11-28 (maintainer, `/quest-plan`, from `moq-dev/moq#9896` follow-up #1):

- ✅ Merge `.cargo/config.toml` `rustflags` with `swole`'s flags instead of rejecting them, and auto-select bundled `rust-lld` only (zero external dependency, identical across Nix dev shells and `mbx` cache keys in `moq`, `moq.pro`, `studio`, `rind`, and `rust2`) when no explicit linker is configured and the target does not already link with `rust-lld` by default (rejected: auto-selecting `mold` on Linux with `rust-lld` fallback; merging Cargo config `rustflags` without auto-selecting a fast linker; dropping).
- ✅ Follow-up #2 from `moq-dev/moq#9896` (shared polyglot check/lint/JS runner over `mbx-cache`) is dropped from `swole` and routed to `kixel-ai/quest`, which already owns `quest run` and `quest fmt` (rejected: adding a polyglot runner to `swole`).

Shipped as an interim step on 2026-11-29, ahead of the second half (the rejected option above, taken with the append deferred; see the PR that shipped it): giving `swole`'s own flags around the `rustflags` Cargo's configuration gives the build, which `probe` in `crates/cargo-swole/src/cargo.rs` asks Cargo for through a throwaway crate's build script, and putting the build's rustflags in the fingerprint. What remains is the append, which has no target to fire on yet. Found while implementing (2026-11-29, `rustc 1.98.1`): `-Clinker-features=+lld` is unstable on every target (`requires -Z unstable-options`), and `x86_64-unknown-linux-gnu`, the only Linux target `swole` builds for here, already links with `rust-lld` through `-fuse-ld=lld -B<sysroot>/lib/rustlib/<triple>/bin/gcc-ld`. Confirmed by the maintainer 2026-11-29 (https://github.com/kixel-ai/swole/pull/61#issuecomment-7269280605): wait for the flag to stabilize rather than ship machinery that never fires or a stable spelling that splits `mbx` caches (rejected: `-Clink-arg=-fuse-ld=lld -Clink-arg=-B<sysroot>/.../gcc-ld`, which puts a toolchain's store path in every build's flags; appending it on nightly only).

When it stabilizes:

- Decide per target at setup from what `rustc` does, not a list: build an empty program with `--print link-args`, and append `-Clinker-features=+lld` only where the output lacks `-fuse-ld=lld` and `rustc` accepts the flag without unstable options. Where `rustc` already defaults to `rust-lld`, appending is redundant and would split `mbx` and Cargo artifacts from plain `cargo build`/`cargo test`.
- A linker counts as configured when any of these names one: `target.<triple>.linker` or `target.'cfg(..)'.linker` in the merged config, `CARGO_TARGET_<TRIPLE>_LINKER`, or the resolved rustflags (read after normalizing `-C <opt>`, `-C<opt>`, `--codegen <opt>`, and `--codegen=<opt>`) holding `linker=`, `linker-features=`, `link-arg=-fuse-ld=`, `link-arg=--ld-path=`, or `link-args=` containing `-fuse-ld=` or `--ld-path=`. `probe` already reports the flags Cargo resolves, two-token forms such as `["-C", "link-arg=-fuse-ld=mold"]` included, and its build script can also dump `RUSTC_LINKER`, the linker Cargo resolved from `target.<triple>.linker`, `target.'cfg(..)'.linker`, and `CARGO_TARGET_<TRIPLE>_LINKER`, so no linker-key merge is written.
- Keep the flags identical across `sim`, `bench`, and `swole test`, and verify `sim` repeatability on any target where the linker changes: a different linker moves ELF section and PLT/GOT layout.

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move from `m0` to `m2` so the upstream `-Clinker-features` stabilization wait stops blocking `m0` closure and `m1` audits (rejected: deleting; keeping in `m0`).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ move from `m2` to `m3` alongside the other post-`v0.5.0` long-horizon items so `m2` stays focused on `v0.5.0`, live fixes, soundness verification, and near-term platform parity (rejected: keeping in `m2`).

## Waiting

- rust-lang/rust: stabilize `-Clinker-features`; check that `rustc -Clinker-features=+lld -o /dev/null x.rs` on the pinned toolchain stops printing `is unstable`
