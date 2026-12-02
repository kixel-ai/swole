# [S] Fix three Linux-specific test assumptions and run supported tests on macOS CI

## Goal

The three Linux-specific assumptions breaking `cargo-swole`'s unit tests on macOS are fixed, and `.github/workflows/check.yml`'s `macos` job runs the supported test suites (`just test`, plus `just doc` if supported on macOS) beside `just clippy`, so regressions in native macOS `bench` and `swole test` surface on landing.

Non-goals: running Linux-only `sim`, `quick`, or `perf` tests on macOS.

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#117](https://github.com/kixel-ai/swole/issues/117)): ✅ fix the three verified Linux-specific test assumptions and enable supported tests in `check.yml`'s `macos` job (rejected: keeping `macos` CI clippy-only).

Culprits: [kixel-ai/swole#88](https://github.com/kixel-ai/swole/pull/88) (`inputs.rs:825` assumed `/etc` is not a symlink), [kixel-ai/swole#61](https://github.com/kixel-ai/swole/pull/61) (`cargo.rs:1915` passed GNU ld's `--as-needed` to the host linker), and commit `4d59d70` (`profile.rs:416` left a `/proc/self/maps` test ungated on non-Linux).

- `crates/cargo-swole/src/inputs.rs:825-828` (`names_the_host_paths_by_call_errno_and_target_leaving_out_the_run_and_the_build`): replace `/etc/static` with a non-symlinked/nonexistent directory such as `/cfg/static`, since macOS resolves `/etc` to `/private/etc` so `../nix/store/...` lands under `/private/nix/store/...`.
- `crates/cargo-swole/src/profile.rs:412-437` (`resolves_its_own_functions_and_the_kernel`): gate the `/proc/self/maps` test with `#[cfg(target_os = "linux")]`.
- `crates/cargo-swole/src/cargo.rs:1915, 1944-1945` (`merges_build_flags_and_includes_as_cargo_does`): replace `"-C", "link-arg=-Wl,--as-needed"` in both the fixture input (`:1915`) and expected-output assertions (`:1944-1945`) with a portable two-token `-C` flag (such as `"-C", "opt-level=1"` or `"-C", "debuginfo=1"`) that Apple `ld` accepts during `cargo::probe`.
- `.github/workflows/check.yml:53-68`: run `nix develop --command just test` (and `just doc` if all doctests pass on macOS) in the `macos` job beside `just clippy`. Keep the job read-only (`contents: read`) and verify on a real Apple Silicon macOS host (or workflow run) that all unit, `bench`, and `test` integration tests pass cleanly.

## Hosts

- macos - verifies the unit and integration test suites on native macOS

## Closes

- [#117](https://github.com/kixel-ai/swole/issues/117)

## Related

- [macOS test preload for deterministic RNG, clock, and sleep abort](/quest/m1/test/macos-preload.md) - adds deterministic macOS `swole test` preload coverage
