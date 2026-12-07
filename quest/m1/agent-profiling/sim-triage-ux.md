# [S] Fail fast on round-1 measured I/O and label self-timed sim/quick benchmarks

## Goal

`swole sim` validates round-1 `heap_input_error` (for every job) and measured-I/O errors (`unpinned`/`unwatched` for single-sample, non-repeated jobs) before launching repeat rounds `1..SAMPLES`, `sim` and `quick` explicitly label self-timed benchmarks (`FreshTimed` / `KeptTimed`) as including setup/teardown outside the benchmark's own clock, and every `swole` subcommand accepts `--help` / `-h` consistently.

Non-goals: refusing self-timed benchmarks in `sim` or `quick`; changing the existing exemption that allows sampled/repeated benchmarks (`again` / `taken.len() > 1`) to do host-dependent reads; adding `swole::untimed` regions inside a measured call (previously rejected in [kixel-ai/swole#97](https://github.com/kixel-ai/swole/issues/97)).

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Label self-timed benchmarks (`FreshTimed` / `KeptTimed`) in `sim` and `quick` stdout and `--report` as including setup/teardown outside their own clock rather than failing the run (rejected: refusing self-timed benchmarks in `sim`/`quick`, which breaks whole-workspace `swole sim` on consumers like `moq`; leaving them unlabeled).
- ✅ Validate round-1 exact-count `inputs` and `heap_input_error` in `sim` before running repeat rounds `1..SAMPLES` (fixing the multi-minute wasted repeat passes observed when a single-sample benchmark does measured file I/O in round 1), and accept `--help` / `-h` on all subcommands (`bench`, `sim`, `quick`, `inspect`, `bisect`, `list`, `fingerprint`) consistently with `doctor --help` and `test --help`.

Implementation guidance:

- **Fail-fast round-1 input checks (`crates/cargo-swole/src/lib.rs`):** immediately after computing `again` (`lib.rs:1837-1846`) and before `for round in 1..SAMPLES`:
  - Check `heap_input_error` across **every** round-1 job (including jobs in `again`, preserving `lib.rs:1929-1930, 2024-2025` where an untrusted heap pass always fails even when Callgrind repeats).
  - Check `unpinned` (`!trace.measured.is_empty()`) and `unwatched` (`job.watched() && !trace.window`) strictly for benchmarks whose job is NOT in `again` (matching the existing `taken.len() == 1` predicate at `lib.rs:1972,1978`, preserving the exemption for repeated jobs whose spread stands for host variance).
  - Collecting and failing on all of those round-1 errors together before the repeat loop avoids running 4 redundant Valgrind rounds over threaded/unwatched jobs whenever round 1 already failed.
- **Self-timed labeling (`crates/swole/src/lib.rs`, `crates/cargo-swole/src/lib.rs`, `metrics.rs`):** emit a lightweight marker from the harness during counted (`sim` / `quick`) runs when `sampler.self_timed()` is true (keeping `crates/swole` minimal per `AGENTS.md`). Record it as an additive `self_timed: true` boolean on the benchmark entry in `--report` (omitted when false) and annotate those benchmarks on stderr / triage output so agents never mistake setup/thread-spawn instructions for the timed inner loop.
- **Subcommand `--help` (`crates/cargo-swole/src/main.rs` / CLI parser):** handle `--help` / `-h` after any subcommand (`swole bench --help`, `swole sim --help`, `swole quick --help`, `swole inspect --help`, `swole bisect --help`, `swole list --help`, `swole fingerprint --help`) exiting 0 with usage instead of failing with `unknown argument --help`.
- Add tests triggering round-1 measured-I/O fail-fast (verifying repeat rounds do not run while a repeated threaded benchmark with measured I/O still succeeds), self-timed labeling in `sim`/`quick` `--report` and output, and `<subcommand> --help` exit status.
