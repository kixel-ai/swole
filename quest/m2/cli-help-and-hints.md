# [S] Add per-subcommand --help, --flag=value, early inspect guard, and cold-start hints

## Goal

Every benchmarking subcommand (`sim`, `bench`, `inspect`, `list`, `fingerprint`) prints tailored `--help` text listing only its own valid options and two copyable examples, swole's value-taking flags accept `--flag=value`, `swole inspect` fails immediately off x86_64 Linux instead of checking out `<base>` and building first, and the most frequent cold-start CLI mistakes fail with targeted recovery hints.

Non-goals: duplicating cargo-flag-passthrough (direct `-p`/`--bench`/`--features` forwarding and flexible `<base>` ordering, already landed in [#460](https://github.com/kixel-ai/swole/pull/460)) or [inline-filter-target-prune](/quest/m2/inline-filter-target-prune.md) (`--filter` and fail-loud `harness = true`); rewriting `swole help <subcommand>`, `-j`/`-p` shorthand messages, `inspect::pick` truncation, or protocol-mismatch prose.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`; consolidated 2026-12-26 with `--flag=value` and upfront off-Linux `swole inspect` guard from dropped `cli-arg-flexibility-and-guards.md`): ✅ split `USAGE` into focused per-subcommand `--help` pages for `sim`, `bench`, `inspect`, `list`, and `fingerprint`, accept `--flag=value` on existing value-taking options, guard `swole inspect` upfront off x86_64 Linux before `Checkout::new`/`cargo::discover`, and add targeted recovery hints on invalid `<base>`, off-Linux `sim`, and all-non-swole target discovery (rejected: keeping one global `USAGE` blob; keeping a separate CLI wording polish quest).

Implementation guidance:

- **Per-subcommand `--help` (`crates/cargo-swole/src/lib.rs`, `crates/cargo-swole/src/inspect.rs`):**
  - Replace the shared `USAGE` fallback in `cli()` for `sim`, `bench`, `inspect`, `list`, and `fingerprint` with focused per-subcommand usage text:
    - `swole sim --help`: lists only `sim` flags (`--filter`, `--benchmarks`, `--allow-missing`, `--json`, `--report`, `--out`, `--all-details`, `--jobs`, `--build`, `--program`, and forwarded Cargo selectors `-p`/`--bench`/`--features`/`--all-features`/`--no-default-features`/`--manifest-path`), with two examples (`swole sim`, `swole sim main`).
    - `swole bench --help`: omits `sim`-only flags (`--jobs`, `--allow-missing`, `--build`, `--program`), includes `--filter`, `--benchmarks`, `--json`, `--report`, `--out`, `--all-details`, and forwarded Cargo selectors, with two examples (`swole bench`, `swole bench main --report bench.json`).
    - `swole inspect --help`: documents `<benchmark> [<base>]`, `--native <benchmark>` (explicitly noting `--native` takes no `<base>`), `--json`, forwarded Cargo selectors, and omits the retired `objdump` note, with examples.
    - `swole list --help` (including `--filter` and `--json`) and `swole fingerprint --help`: concise single-purpose usage and example.
  - Describe `--json` / `--report <file>` as the primary structured per-benchmark JSON interface, and describe `--out <file>` neutrally as fingerprinted `metrics.json` time-series export (removing unexplained `Kixel Quest` references from `--help` while keeping `docs/reference.md`'s ingestion-limit notes accurate).
- **`--flag=value` support & upfront off-Linux `swole inspect` guard (`crates/cargo-swole/src/lib.rs`, `test.rs`, `inspect.rs`):**
  - Accept `--flag=value` on swole's value-taking options (`--benchmarks=`, `--out=`, `--report=`, `--jobs=`, `--build=`, `--program=` in `lib.rs`; `--timeout=`, `--jobs=`, `--shuffle=` in `test.rs`).
  - Guard non-`--native` `swole inspect` at the top of `inspect::inspect` before `Checkout::new` or `cargo::discover` on `#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]`, naming `swole inspect` and pointing users to `swole bench` (not `swole inspect --native`, which also requires x86_64 Linux PEBS/IBS).
- **Actionable cold-start error hints:**
  - `crates/cargo-swole/src/compare.rs` (`Repo::open`): when `git rev-parse --verify --end-of-options <base>^{commit}` fails, append a clear hint explaining that positional `<base>` is a git commit and naming `--filter <pattern>` (or `--benchmarks <file|->`) for selecting benchmarks by name.
  - `crates/cargo-swole/src/lib.rs` (`SIM_HOST`): update the non-x86_64-Linux `sim` error to point users to `swole bench` for paired wall-clock timing on the current host.
  - `crates/cargo-swole/src/cargo.rs` / `lib.rs` / `bench.rs`: when discovery skips one or more non-swole `[[bench]]` targets and the run ends with zero swole benchmarks, name the skipped targets in the error and hint `harness = false` + `swole::main()`.
- **Tests (`crates/cargo-swole/tests/integration/help.rs`, `run.rs`, `test.rs`):**
  - Assert `swole bench --help` omits `--program`/`--allow-missing`, `swole inspect --help` mentions `--native` and `--json` without `objdump`, each subcommand starts with `usage: swole <cmd>`, `--flag=value` parses across `sim`/`bench`/`test`, the off-Linux `inspect` guard triggers before checkout/build, and invalid-`<base>` / all-non-swole-target hints appear.

## Required

- [inline-filter-target-prune](/quest/m2/inline-filter-target-prune.md) - adds `--filter` named in per-subcommand `--help` and the invalid-`<base>` recovery hint
- [cli-json-stdout](/quest/m2/cli-json-stdout.md) - adds `--json` documented in per-subcommand `--help`
