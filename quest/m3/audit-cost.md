# [L] Audit build and CI cost

## Goal

The merge gate, tests, builds, and shipped binaries each earn their cost, with regressions since the baseline below fixed or added as follow-ups. Compare like with like against that baseline (CI job timings, per-test and per-crate build times, incremental edit-to-signal latency, and artifact sizes), vetting each speedup or regression with `quest context perf`, and record the new baseline and rejected approaches here for the next run.

## Plan

Baseline: 2026-12-22, main at `662d6d4` (with the fixes landed in this audit).

- CI (forge history, no CPU limiter profiled on hosted runners):
  - Merge gate (`queue.yml` -> `queue-build.yml`, self-hosted `public` Linux x86_64 runner with `mbx`): 19 ok / 1 non-ok across 20 runs (`70-166 s`, median `95 s`; latest pre-fix run `51276275697` `125 s`, `117.1 s` of `just ci`). Pre-fix split across `51276275697` (`117.1 s`) and `50581933719` (`81 s`): `nix develop` startup `7.5-12.6 s`, Windows cross-clippy `2.5-7.2 s`, other `_lint` `2.7-4.0 s` (`taplo` `1.2 s`, replaced by `tombi` in [kixel-ai/swole#423](https://github.com/kixel-ai/swole/pull/423)), fused test build `0.7-17.9 s`, `cargo-swole` unit tests `22.8-23.2 s` (regressed from `0.7 s` in 2026-11-29 due to `probes_offline_when_the_build_is_offline_or_frozen` sleeping in Cargo's default `net.retry = 3` backoff; fixed here), `integration` binary `36.0-55.2 s` (`swolesim_repeats_and_measures_heap_in_one_pass` finished last, `10.9 s` past every other test; fixed here; fixture builds hit `mbx` with `997-1,098` hits saving `4m 25s-6m 48s` of compiler work; `51276275697` also saw a transient `504` on `127.0.0.1:8339/v1/blobs:pack-upload`), doc tests `1.0-1.4 s`.
  - `check.yml` (post-merge on `main`, plain cargo with `actions/cache` on `target`): Linux `check` (`285-415 s`) was dropped by [kixel-ai/swole#420](https://github.com/kixel-ai/swole/pull/420). `macos` (`macos-15`, 6 sampled runs): `242-362 s` (median `~312 s`; in `50582087677` (`242 s`): `actions/nix` `28 s`, `173 MB` cache restore `4 s`, `nix develop` `39 s`, fused test build `18.1 s`, unit tests `34.0 s` with the same `probes_offline` retry sleep, 21 integration tests `107.9 s`, doc tests `2.3 s`). `windows` (`windows-2025`, 6 sampled runs): `78-109 s` (median `~100 s`; in `50582087677`: `135 MB` cache restore `4 s`, `rustup` `16.5 s`, fused test build `23.1 s`, unit tests `8.6 s`, 4 integration tests `11.2 s`; intermittent failures on `windows::tests::lists_a_running_thread_and_forgets_it_once_joined` tracked in [kixel-ai/swole#424](https://github.com/kixel-ai/swole/issues/424) / [kixel-ai/swole#425](https://github.com/kixel-ai/swole/issues/425)). Push triggers ignore `quest/**` and `docs/**` here.
  - `nix-cache.yml` (push + schedule): `ubuntu-latest` `92-140 s`, `ubuntu-24.04-arm` `77-90 s` (push scoping and weekly cron in [kixel-ai/swole#422](https://github.com/kixel-ai/swole/pull/422)).
  - `binaries.yml` (push + tags + daily schedule): `13-26 s` (median `18 s`).
  - `release.yml` (path-scoped push + dispatch): `129-197 s` (failing in `crabx-dry-run` on glibc 2.28 `gettid`, fixed in [kixel-ai/swole#422](https://github.com/kixel-ai/swole/pull/422)).
- Local (24-core `desktop` Ubuntu host at load 24-37; `nix develop --command bash -c 'command -v cargo'` confirmed on `mbx` shim `/home/kixelated/.local/share/mbx/bin/cargo`):
  - Plain cargo builds (vs 2026-11-29 baseline of `13 s` cold test + `11 s` clippy = `24 s`): cold fused `test --no-run` ([kixel-ai/swole#302](https://github.com/kixel-ai/swole/pull/302) + [kixel-ai/swole#332](https://github.com/kixel-ai/swole/pull/332)) takes `12.78 s` (`137` units; a separate `clippy` after it takes `5.63 s`, saving `~11 s` / `46%` vs unfused); incremental fused `test --no-run` after touching `crates/cargo-swole/src/lib.rs` takes `6.32 s` (within `5-9 s` baseline, already linting), incremental `clippy` `5.34 s`. Slowest cold units: `cargo-swole` lib test `7.39 s` (was `5.0 s`), `cargo-swole` lib `5.90 s`, `object 0.40.0` `2.84 s` (duplicate via `addr2line`), `object 0.41.1` `2.71 s`, `tokio 1.54.2` `2.60 s`, `iced-x86 1.22.0` `2.49 s`, `gimli 0.34.0` `1.62 s`, `integration` test `1.40 s`.
  - `_lint`: Windows cross-clippy `4.05 s`, `taplo` `2.20 s` (replaced by `tombi` in `#423`), `fmt` `0.39 s`, `quest check` `0.19 s`, `nixfmt` `0.14 s`, `cargo shear` `0.10 s`, `cargo sort` `0.04 s`, `actionlint` `0.02 s`.
  - Test timings & fixes (5 alternating A/B trials via `quest gate`, 0 errors): `cargo-swole` unit tests (318 tests) dropped from `23.25 s` [22.45, 25.52] to `2.86 s` [1.83, 4.46] (`-20.39 s` / `8.1x`) via `CARGO_NET_RETRY=0` in `probes_offline_when_the_build_is_offline_or_frozen`; `integration::run::swolesim_repeats_and_measures_heap_in_one_pass` dropped from `21.44 s` [21.13, 21.85] to `7.01 s` [5.92, 9.16] (`-14.43 s` / `3.1x`) by batching its 21 passing + 3 repeat benchmarks into 2 `swole sim` runs, deduping `overflow`, and running its 13 failure checks across 4 threads. Full warm-`mbx` `integration` (105 tests) pre-fix took `57.55 s`; slowest remaining individual tests are `run::hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` (`17.46 s`), `bench::reports_windows_and_unresolved_verdicts_end_to_end` (`11.92 s`), `bench::pairs_a_base_commit_with_the_working_tree` (`11.46 s`), `test::trusts_the_exit_over_what_a_hidden_run_printed` (`7.51 s`), and `run::builds_one_binary_for_every_mode_whatever_the_checkout_path` (`7.12 s`).
- Artifacts:
  - Release `swole` and `cargo-swole`: `9.5 MB` each (`7.50 MB` `size` text, `5.70 MB` `.text`, `2.05 MB` `.symtab`+`.strtab`, `661 KB` `.rodata`, `415 KB` `.eh_frame`), up from `4.9 MB` (`3.8 MB` text) in 2026-11-29 due to SwoleSim (`iced-x86` `373 KB` + translator/dispatcher), `swole test`/`check` (`ureq`/`http`/`blake3`/`landlock` + `test-preload.so`), and `core`/`alloc` monomorphizations (`2.98 MB`). Embedded preloads: `test-preload.so` `64 KB` (new), `heap-threads.so` `12 KB`, `threads.so` `4.2 KB` (`preload.so` `61 KB` and `heap.so` `69 KB` dropped by [kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)).
  - Nix `cargo-swole` runtime closure: shrank from `1.4 GiB` (retaining `rust-minimal-1.98.1` via un-remapped `rust-src` panic strings + `binutils-wrapper`) to `101.9 MiB` (`-92.7%` / `13.7x`) via `RUSTFLAGS = "--remap-path-prefix=${toolchain}=/rustc"`, `disallowedReferences = [ toolchain ]`, and `pkgs.binutils-unwrapped`.
- Rejected:
  - Caching the dev shell's Nix store on CI, and dropping `target/tmp`'s scratch directories from the cargo cache (`scratch()` already deletes them on pass; shared `*-target` dirs are worth keeping on `check.yml`'s `macos`/`windows` jobs).
  - Hardlinking or symlinking `cargo-swole` to `swole` to halve the 2x `9.5 MB` binary footprint: `perf.rs` and `doctor.rs` require distinct executables (inodes) so `setcap cap_perfmon=ep swole` grants capabilities to `swole` alone while `cargo-swole` stays unprivileged for `LD_PRELOAD` launches.
  - Persisting `time-paired`, `time-select`, and `time-windows` target directories under `common::tmpdir()`: each adds `~75-90 MB` (`~240 MB` total) to macOS CI's `173 MB` `actions/cache` for a non-gating post-merge job, while Linux `Queue` and local builds already hit `mbx` across scratch dirs.
  - Stripping `.symtab`/`.strtab` (`~2.05 MB`) via `strip = "symbols"`: breaks readable panic backtraces in shipped binaries (debuginfo is already omitted/stripped).
  - Narrowing `tokio` dev-dependency features from `"full"`: `tokio` builds in `2.60 s` off the critical path behind `cargo-swole`'s `5.90 s` + `7.39 s` units.
- Check first:
  - Verify post-merge `Queue` (`queue-build.yml`), `Check` (`macos`), and `nix-cache` timings reflect the unit-test (`~20 s`), `swolesim` integration (`~10-14 s`), and Nix closure (`1.4 GiB` -> `101.9 MiB`) wins, plus `#422` (`nix-cache` scoping + `Release` glibc 2.28 fix) and `#423` (`tombi`).
  - Whether `just test` still stays on plain `cargo test` (decided 2026-12-12 in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)) and whether [retire-swole-test](/quest/m2/retire-swole-test.md) has landed to shed `swole test` binaries/deps (`ureq`, `landlock`, `mbx-cache-protocol`, `test-preload.so` `64 KB`) and test time.
  - Whether `nix develop --command bash -c 'command -v cargo'` is still `mbx`'s shim and fixture builds still hit `mbx`'s cache without recurring `504` pack-upload timeouts.

## Role

- advice

## Scheduled

- 2026-12-29 - a week after the last run

## Required

- [m2](/quest/m2/README.md) - runs once per milestone
