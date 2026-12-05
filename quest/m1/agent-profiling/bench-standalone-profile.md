# [S] Profile hot functions on standalone bench runs

## Goal

Standalone `swole bench` (without `<base>`) samples precise CPU cycles (`cycles:pp`) by default whenever the host supports precise sampling (`CAP_PERFMON` or `kernel.perf_event_paranoid <= 0`), writing per-benchmark hot `functions` into `--report` and surfacing top functions in stdout triage.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ sample standalone `bench` by default when the host supports `cycles:pp` (rejected: opt-in `--profile` flag, which goes against configless defaults and leaves standalone `bench` blind to native-hardware hot functions where Valgrind differs from silicon).

Implementation guidance:

- Today `bench.rs` only runs `profile::arm` / `cycles:pp` when `base.is_some()` and a paired benchmark's time changed.
- Run the same single-side `profile` pass on standalone `bench` when `sampling` probed cleanly, skipping self-timed (`own`) benchmarks as paired `bench` already does.
- Write each benchmark's `functions` into `--report` under `"head"` (matching paired `bench`'s `profile::report` shape, keeping `schema_version: 1`) and print a concise top-functions triage table on stdout.
- Keep `bench`'s timing and counter passes completely isolated from the sampling pass, and keep fail-closed checks for dropped samples, throttling, or filled ring buffers.
- Print the stdout triage through `hot::triage` (`crates/cargo-swole/src/hot.rs`), which standalone `sim` already uses, so both modes share one layout.
- When the host lacks `cycles:pp` privilege or PMU support, emit a single concise note explaining why (reusing the host probe reason).

## Hosts

- linux - `cycles:pp` sampling uses Linux perf (AMD IBS / Intel PEBS)

## Related

- [Add swole doctor and structured degraded-host hints](/quest/m1/agent-profiling/doctor.md) - remediation hint when `cycles:pp` is unavailable
