# [M] Remove Windows ETW broker and DLL injection, keeping wall-clock bench

## Goal

Delete Windows' elevated ETW hardware-counter broker (`crates/cargo-swole/src/etw.rs`, `crates/cargo-swole/src/etw/*`, `crates/cargo-swole/tests/integration/etw.rs`), suspended-process PE import-table DLL heap injection (`crates/cargo-swole/src/inject.rs`, `crates/cargo-swole/inject.rs`, `build.rs`'s Windows `inject.rs` compilation), and ETW/TLS-callback plumbing in `crates/swole/src/windows.rs`, keeping minimal wall-clock-only `swole bench` on Windows (~50 LOC) and stripping unused `windows-sys` features.

Non-goals: dropping Windows compilation or wall-clock `swole bench` completely; touching Linux or macOS `bench` behavior.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`):

- ✅ Delete Windows ETW broker and DLL injection (~5.5k LOC), keeping minimal wall-clock-only `swole bench` on Windows (~50 LOC) (rejected: dropping Windows support completely; keeping Windows ETW counters and DLL heap injection as-is).

Implementation guidance:

- Delete `crates/cargo-swole/src/etw.rs`, `crates/cargo-swole/src/etw/`, `crates/cargo-swole/src/inject.rs`, `crates/cargo-swole/inject.rs`, and `crates/cargo-swole/tests/integration/etw.rs`.
- Remove Windows `inject.rs` compilation from `crates/cargo-swole/build.rs` (write an empty placeholder or gate Windows heap pass cleanly).
- Slim `crates/cargo-swole/src/windows.rs`, `crates/swole/src/windows.rs`, and `crates/cargo-swole/tests/integration/windows.rs` to minimal wall-clock timing and process launch, removing ETW edge waits, TLS thread-notification callbacks, `swole windows-told` / `swole windows` harness records, elevated-token brokering, and DLL injection.
- Remove Windows ETW/edge-share branches from `bench.rs`, `perf.rs`, `diagnose.rs`, `doctor.rs`, `metrics.rs`, and `lib.rs`, and prune unused `windows-sys` features from `crates/cargo-swole/Cargo.toml` and `crates/swole/Cargo.toml`.
- Update `docs/reference.md` and `crates/swole/README.md` so Windows documents wall-clock `bench` without ETW counters or DLL heap injection.
- Verify `just check` (including `cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`) and `just test` pass.

## Related

- [Clean up non-Linux host/doctor diagnostics](/quest/m1/agent-profiling/non-linux-diagnostics.md) - follows up on non-Linux `doctor` and `Native::describe` cleanup after Windows ETW removal
