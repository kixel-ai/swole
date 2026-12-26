# [S] Split preload.rs by role and remove empty placeholder artifacts from build.rs

## Goal

Split `crates/cargo-swole/preload.rs` into dedicated bench and test preload entry files with zero `allow(dead_code)` suppressions, stop `crates/cargo-swole/build.rs` from generating empty 0-byte placeholder `.so` files in `OUT_DIR` on unsupported targets, and name macOS's embedded interposer `.dylib` consistently.

Non-goals: changing runtime behavior, preload ABI symbols, reproducible link flags (`-Clinker=rust-lld -Clinker-flavor=ld.lld -Cstrip=debuginfo`), or `sim` fingerprints (SwoleSim does not use `preload.rs`).

## Plan

Decided 2026-12-26 (maintainer prune review on PR #482, W8-P6): ✅ keep this small, concrete cleanup deleting `#![cfg_attr(threads, allow(dead_code))]` and fake 0-byte `.so` placeholder artifacts from `build.rs`.

Implementation guidance:

- **Split `crates/cargo-swole/preload.rs` by role:**
  - Today `crates/cargo-swole/preload.rs` packs three distinct `cdylib` builds (`test-preload.so`, `threads.so`, `heap-threads.so`) into one file suppressed by `#![cfg_attr(threads, allow(dead_code, reason = "only the thread count is live"))]`, where `threads.so` compiles only the small `pthread_create`/`thrd_create` + `swole_threads_started` interposer while the rest of the file is heap accounting or test-shim code.
  - Split into dedicated entry files (keeping shared helpers `allocs.rs`, `test_shim.rs`, `pinned.rs`, `lock.rs` included only where used):
    - `crates/cargo-swole/preload_test.rs` -> `test-preload.so` (Linux `swole test` preload: `test_shim.rs`, `pinned.rs`, `lock.rs`, and test interposers).
    - `crates/cargo-swole/preload_bench.rs` -> `threads.so` (thread counting alone) and, under `--cfg=heap`, `heap-threads.so` (adding `allocs.rs` and `lock.rs` only under `#[cfg(heap)]`), removing `#![cfg_attr(threads, allow(dead_code))]` completely.
  - Update `crates/cargo-swole/build.rs`'s `cargo::rerun-if-changed=` list to match the new entry files.
- **Stop writing fake 0-byte `.so` artifacts in `build.rs`:**
  - Today `build.rs` writes empty placeholder files (`empty("test-preload.so")`, `empty("threads.so")`, `empty("heap-threads.so")`) on macOS, aarch64 Linux, and Windows solely so `crates/cargo-swole/src/preload.rs` can unconditionally `include_bytes!(concat!(env!("OUT_DIR"), "/..."))`, and writes macOS's Mach-O interposer under the misleading filename `heap-threads.so`.
  - Remove `empty(...)` from `build.rs`, name macOS's `OUT_DIR` artifact `heap-threads.dylib` (matching `test-interpose.dylib`), and `#[cfg(...)]`-gate each `include_bytes!` in `crates/cargo-swole/src/preload.rs` so each target only embeds the libraries it actually builds.
- **Verification:**
  - Confirm `just ci` passes with zero preload compiler warnings (recall `justfile` fails on `warning: cargo-swole@`), including the Windows cross-clippy check (`--target x86_64-pc-windows-msvc`).
  - Confirm `bench` thread detection, `bench` heap allocation pass, and `swole test` preload integration tests pass unchanged.

## Related

- [drop-unused-test-cross-and-time-warp](/quest/m2/drop-unused-test-cross-and-time-warp.md)
