# [S] Add per-subcommand --help and actionable cold-start CLI hints

## Goal

Every benchmarking subcommand (`sim`, `bench`, `inspect`, `list`, `fingerprint`) prints tailored `--help` text listing only its own valid options and two copyable examples (without unexplained internal jargon), and the three most frequent cold-start CLI mistakes fail with targeted recovery hints instead of raw Git errors or dead ends.

Non-goals: duplicating [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md) (direct `-p`/`--bench`/`--features` forwarding) or [inline-filter-target-prune](/quest/m2/inline-filter-target-prune.md) (`--filter` and fail-loud `harness = true` for `swole`-depending crates); changing `swole test` or `swole check`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ split `USAGE` into focused per-subcommand `--help` pages for `sim`, `bench`, `inspect`, `list`, and `fingerprint`, neutralize `--out`'s help description so `--report` is clearly the primary structured JSON interface, and add targeted recovery hints on invalid `<base>` commit resolution, off-Linux `sim` invocation, and all-non-swole benchmark discovery (rejected: keeping one global `USAGE` blob across all benchmarking subcommands).

Implementation guidance:

- **Per-subcommand `--help` (`crates/cargo-swole/src/lib.rs`, `crates/cargo-swole/src/inspect.rs`):**
  - Replace the shared `USAGE` fallback in `cli()` for `sim`, `bench`, `inspect`, `list`, and `fingerprint` with focused per-subcommand usage text:
    - `swole sim --help`: lists only `sim` flags (`--benchmarks`, `--allow-missing`, `--report`, `--out`, `--all-details`, `--jobs`, `--build`, `--program`, plus `--json`/`--filter` if landed), with two examples (`swole sim`, `swole sim main`).
    - `swole bench --help`: omits `sim`-only flags (`--jobs`, `--allow-missing`, `--build`, `--program`), with two examples (`swole bench`, `swole bench main --report bench.json`).
    - `swole inspect --help`: documents `<benchmark> [<base>]` and `--native <benchmark>` (explicitly noting `--native` takes no `<base>`), with examples.
    - `swole list --help` and `swole fingerprint --help`: concise single-purpose usage and example.
  - Describe `--report <file>` as the primary structured per-benchmark JSON report, and describe `--out <file>` neutrally as fingerprinted `metrics.json` time-series export (removing unexplained `Kixel Quest` references from `--help` while keeping `docs/reference.md`'s ingestion-limit notes accurate).
- **Actionable cold-start error hints:**
  - `crates/cargo-swole/src/compare.rs` (`Repo::open`): when `git rev-parse --verify --end-of-options <base>^{commit}` fails, append a clear hint explaining that positional `<base>` is a git commit and naming `--benchmarks <file>` (or `--filter <pattern>` once landed) for selecting benchmarks by name.
  - `crates/cargo-swole/src/lib.rs` (`SIM_HOST`): update the non-x86_64-Linux `sim` error to point users to `swole bench` for paired wall-clock timing on the current host.
  - `crates/cargo-swole/src/cargo.rs` / `lib.rs` / `bench.rs`: when discovery skips one or more non-swole `[[bench]]` targets and the run ends with zero swole benchmarks, name the skipped targets in the error and hint `harness = false` + `swole::main()` (complementing `inline-filter-target-prune.md`'s fail-loud check on crates that already depend on `swole`).
- **Tests (`crates/cargo-swole/tests/integration/help.rs`, `run.rs`):**
  - Assert `swole bench --help` does not mention `--program` or `--allow-missing`, `swole inspect --help` mentions `--native`, and each subcommand prints focused usage starting with `usage: swole <cmd>`.
  - Add integration tests for the invalid-`<base>` benchmark-name hint and the all-non-swole-target discovery hint.

## Related

- [cargo-flag-passthrough](/quest/m2/cargo-flag-passthrough.md) - also updates CLI flag parsing and help text
- [inline-filter-target-prune](/quest/m2/inline-filter-target-prune.md) - adds `--filter` and fail-loud `harness = true`
- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - adds `--json` to `sim`, `bench`, `inspect`, `list`
