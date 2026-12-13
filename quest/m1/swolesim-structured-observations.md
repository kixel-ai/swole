# [M] SwoleSim reports its observations as structured data

## Goal

`sim` reads what SwoleSim observed from typed fields on its report, not from the Valgrind preload's flat-text trace format, and keeps none of the trace's Valgrind-only states. Found by `/quest-review` on the cutover ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)), which deleted the checks that could no longer fire but left the format they read.

- `swolesim/observe.rs` serializes its observations onto `Report` as records, and `inputs::Trace::parse` with its Valgrind-only branches (`fopen`, `statx_cwd`, `faccessat_fd`, quota stack stripping, `full`, `window`, `end`, and `measured` lines) goes.
- `Trace::measured` and `Trace::window`, which SwoleSim pins (it fails a measured call's read where it happens and always opens a window), go with them, as do `Opened::allocation_exact` and `extend_observations`' parameter for it, which only tests set, and `caveats()`' branch for a count sampled without a seen thread, which only a threaded job's repeat can produce.
- `noexec()` and `doctor`'s `tmp_exec` check go if `sim` and `bench` no longer need `/tmp` executable: SwoleSim loads a guest image by reading it and maps its code cache through `memfd_create`, so first confirm `bench`'s launch never execs from `/tmp`; removing the check bumps `doctor`'s `schema_version`.

## Plan

Keep every observation's meaning and the env hash it feeds: a fixture's series must not move, which `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` and the moq/rind repeatability scripts in #343's `## Validation` check.

## Hosts

- linux - SwoleSim runs on x86_64 Linux
