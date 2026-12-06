# [S] Make sim estimated cycles independent of CARGO_TARGET_DIR

## Goal

`swole sim` produces identical estimated cycles (not only identical instruction and allocation counts) for byte-identical benchmark binaries across checkouts with different `CARGO_TARGET_DIR` paths, while preserving identical dynamic library resolution. Non-goal: dropping or reordering libraries that the benchmark actually needs.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ fix remaining cross-target-dir `sim` estimated-cycle drift in `m0` so `sim`'s two headline series (`instructions` and `estimated cycles`) both repeat across checkouts (rejected: accepting cycle drift across target directories).

Implementation guidance:

- First verify on the 6-row `rind` witness (holding binary SHA-256 and resolved libraries fixed while varying `CARGO_TARGET_DIR`) whether the drift comes from Cargo's captured `LD_LIBRARY_PATH` alone or also from C build scripts (`aws-lc-sys`/`ring`) embedding `OUT_DIR` into `.rodata` (shifting `.text`/`.rodata` alignment).
- Confirmed gaps on `main`:
  - `crates/cargo-swole/src/cargo.rs:109-126` and `crates/cargo-swole/src/lib.rs:2107-2137, 2324-2358` pass Cargo's `LD_LIBRARY_PATH` (`<target_dir>/release/deps:...`) verbatim into Valgrind without normalizing it; `ld-linux-x86-64.so.2`'s `_dl_init_paths` then shifts loader/heap cache-line alignment and Callgrind `D1mr`/`D1mw`.
  - `cargo::unused_rpaths` (`cargo.rs:341-374`) is wired into `swole test` but not into `cargo::build` (`cargo.rs:1950-1991`), allowing Nix dev-shell builds to bake checkout-length-dependent `DT_RUNPATH` entries into benchmark ELFs.
- Normalize `LD_LIBRARY_PATH` for `sim` (for example dropping `CARGO_TARGET_DIR` entries that resolve no `DT_NEEDED` shared library, and staging any needed target-dir `.so` into the normalized `/tmp/swole-<16 hex>` launch directory), wire `unused_rpaths` into `cargo::build`, and bump `fingerprint::LAUNCH` (`fingerprint.rs:33-36`) if launch layout changes.
- Add a regression test asserting identical `instructions` and `estimated_cycles` across two different-length `CARGO_TARGET_DIR` paths (including a test exercising a needed shared library). If binary SHA-256 differs due to C `OUT_DIR` embeds, surface that separately rather than silently injecting invasive C compiler flags.

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#179](https://github.com/kixel-ai/swole/issues/179)

## Related

- [Eliminate sim instruction and cycle drift on fresh rind Rustls runs](/quest/m0/sim-rustls-repeatability.md) - same-checkout instruction and cycle drift
