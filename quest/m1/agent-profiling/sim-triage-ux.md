# [S] Fail fast on round-1 measured I/O and label self-timed sim/quick benchmarks

## Goal

`swole sim` validates round-1 measured-I/O and heap-input errors before launching repeat rounds `1..SAMPLES`, `sim` and `quick` explicitly label self-timed benchmarks (`FreshTimed` / `KeptTimed`) as including setup/teardown outside the benchmark's own clock, and every `swole` subcommand accepts `--help` / `-h` consistently.

Non-goals: refusing self-timed benchmarks in `sim` or `quick`; adding `swole::untimed` regions inside a measured call (previously rejected in [kixel-ai/swole#97](https://github.com/kixel-ai/swole/issues/97)).

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Label self-timed benchmarks (`FreshTimed` / `KeptTimed`) in `sim` and `quick` stdout and `--report` as including setup/teardown outside their own clock rather than failing the run (rejected: refusing self-timed benchmarks in `sim`/`quick`, which breaks whole-workspace `swole sim` on consumers like `moq`; leaving them unlabeled).
- ✅ Validate round-1 `inputs` and `heap_input_error` in `sim` before running repeat rounds `1..SAMPLES` (fixing the multi-minute wasted repeat passes observed when a benchmark does measured file I/O in round 1), and accept `--help` / `-h` on all subcommands (`bench`, `sim`, `quick`, `inspect`, `bisect`, `list`, `fingerprint`) consistently with `doctor --help` and `test --help`.

Implementation guidance:

- **Fail-fast round-1 input checks (`crates/cargo-swole/src/lib.rs`):** move the round-1 `inputs` validation and `heap_input_error` check ahead of `for round in 1..SAMPLES` so any benchmark that performed disallowed measured I/O or unpinned input reads fails right after round 1 (still collecting and reporting every round-1 failure together) without running 4 redundant Valgrind rounds over threaded/unwatched jobs. Re-check any additional reads from rounds `1..SAMPLES` afterward as before.
- **Self-timed labeling (`crates/swole/src/lib.rs`, `crates/cargo-swole/src/lib.rs`, `metrics.rs`):** emit a lightweight marker from the harness during counted (`sim` / `quick`) runs when `sampler.self_timed()` is true (keeping `crates/swole` minimal per `AGENTS.md`). Record it as an additive `self_timed: true` boolean on the benchmark entry in `--report` (omitted when false) and annotate those benchmarks on stderr / triage output so agents never mistake setup/thread-spawn instructions for the timed inner loop.
- **Subcommand `--help` (`crates/cargo-swole/src/main.rs` / CLI parser):** handle `--help` / `-h` after any subcommand (`swole bench --help`, `swole sim --help`, `swole quick --help`, `swole inspect --help`, `swole bisect --help`, `swole list --help`, `swole fingerprint --help`) exiting 0 with usage instead of failing with `unknown argument --help`.
- Add tests triggering round-1 measured-I/O fail-fast (verifying repeat rounds do not run), self-timed labeling in `sim`/`quick` `--report` and output, and `<subcommand> --help` exit status.
