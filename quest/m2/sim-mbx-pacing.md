# [S] Pace swole sim workers through mbx reserve

## Goal

`swole sim` and its SwoleSim `relist` pass coordinate worker execution with `mbx reserve --cpus 1` whenever `mbx`'s scheduler is enabled (`scheduler.enabled = true`) and `MBX_SCHED_DISABLE` is unset (while `swole test` continues requiring both `scheduler.enabled = true` and `scheduler.tests = true`), and `cargo::discover` bounds its native target-listing thread pool to `available_parallelism()`, preventing multi-agent CPU thrashing and RSS spikes on shared hosts.

Non-goals: adding new CLI flags or config knobs; changing `--jobs` semantics, `sim` counts, or fingerprints; integrating `swole bench` with `mbx` (handled separately in [Unblock swole-bench lock serialization](/quest/m2/bench-lock-and-test-isolation.md)); or changing behavior on hosts where `mbx` is not installed.

## Plan

Why this matters:

- `swole test` already paces parallel test batches through `mbx reserve` (`crates/cargo-swole/src/test.rs`, `mbx()`), whereas `swole sim` unconditionally defaults to `available_parallelism()` (`crates/cargo-swole/src/lib.rs`, `measure()`), `Discovered::relist` spawns `available_parallelism()` SwoleSim workers (`crates/cargo-swole/src/cargo.rs`), and `cargo::discover` spawns an unbounded thread per benchmark target (`crates/cargo-swole/src/cargo.rs`).
- Each SwoleSim worker allocates a 256 MiB code-cache `memfd` mapped twice (`RW` + `RX`), a 16 MiB anonymous scratch region per guest thread, a 64 MiB guest stack, an 8 MiB simulated LL tag table, and ELF symbolizer `mmap`s (`crates/cargo-swole/src/swolesim/{state,mem,sim,symbols}.rs`). Four concurrent agents running `swole sim` on a 16-core host can launch up to 64 SwoleSim workers simultaneously, spiking RAM and thrashing CPU.

Implementation plan:

1. **Share `mbx` scheduler discovery:** Lift `test.rs`'s `mbx()` probe (`crates/cargo-swole/src/test.rs:791-805`, `docs/reference.md:225`) into a shared helper (e.g., `crates/cargo-swole/src/mbx.rs`) that checks `MBX_SCHED_DISABLE`, locates `mbx`, and queries `mbx settings get`: keep `swole test` gated on both `scheduler.enabled` and `scheduler.tests`, and gate `swole sim` (and `relist`) on `scheduler.enabled` alone (documenting this in `docs/reference.md` beside `swole test`'s `mbx` pacing note).
2. **Pace SwoleSim worker launches:** When `mbx` scheduling is active, launch each `swolesim::count` worker and `Discovered::relist` worker through `mbx reserve --cpus 1 -- <swole> __swolesim ...` (matching `swole test`'s `mbx reserve --cpus 1` reservation, preserving interrupt/process-group cleanup via `lifecycle::Child`, and keeping `--jobs` as the per-run concurrency ceiling).
3. **Bound native listing:** Replace `cargo::discover`'s unbounded `targets.len()` thread fan-out with a worker pool bounded by `available_parallelism().min(targets.len())`.
4. **Verify:** Add unit/integration tests covering `scheduler.enabled` vs. `scheduler.tests` gating (verifying `swole test` still honors `scheduler.tests` while `swole sim` honors `scheduler.enabled`), `mbx reserve --cpus 1` wrapping with a stub `mbx` script on `PATH`, `MBX_SCHED_DISABLE=1` bypass, and bit-exact `sim` repeatability unchanged; run `just ci`.

## Hosts

- linux - `swole sim` runs on x86_64 Linux
- x86_64 - SwoleSim translates x86_64 binaries

## Related

- [Spike SwoleSim zygote fork-server and trace simulator fast path](/quest/m2/spike-swolesim-zygote-and-fast-sim.md) - complementary per-binary translation/RSS reduction
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked
