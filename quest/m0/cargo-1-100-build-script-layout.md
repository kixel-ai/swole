# [S] Support Cargo 1.100+ build-script layout

## Goal

Benchmark discovery, `--save-builds` input resolution, and `swole test` package caching work cleanly on Cargo 1.100+ (Build Dir Layout v2) as well as older Cargo versions, resolving build-script stdout from both `run/stdout` and legacy `output` in one shared helper. Non-goal: bumping swole's own pinned `1.98.1` toolchain.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ fix Cargo 1.100 Build Dir Layout v2 compatibility in `m0` so consumers on current stable Cargo (such as `rind`'s hosted native job) do not fail hard on discovery (rejected: closing as unsupported while swole pins `1.98.1`).

Implementation guidance:

- Extract one shared helper (e.g. `inputs::build_script_output(out_dir: &Path)`) and wire it into all three build-script stdout readers:
  1. `crates/cargo-swole/src/inputs.rs:1000-1004` (`Units::note`, used by `sim`, `quick`, `bench`, `list`, `inspect`, `bisect`),
  2. `crates/cargo-swole/src/cargo.rs:2148-2156` (`NativeInputs::resolve`, used by `bench --save-builds`), and
  3. `crates/cargo-swole/src/test/packages.rs:390-402` (`Built::note`, used by `swole test` and `sim_cache`, missed by the original issue).
- Resolve `run/stdout` if present, else `output` beside `out`, at the point the file is read (note `inputs.rs:1004` records the path for a later read), falling back only on `NotFound` (never silently ignoring unreadable/invalid data or missing logs when neither exists). Preferring `run/stdout` deterministically avoids stale-file ambiguity in an upgraded `target/` without relying on mtimes.
- Test end-to-end against an actual Cargo 1.100+ toolchain with and without `--target` to verify whether `inputs.rs` (`deps/`, `build-script-*.d`, `copied_from`, `tmp/`) or `test/packages.rs` have any other Build Dir Layout v2 breakage, and fix any found in the same PR.
- Add tests covering both `run/stdout` and legacy `output` layouts with a dependency build script and explicit `--target`, asserting both benchmark discovery and recorded build-script directives, plus a missing-log failure test.

## Closes

- [#180](https://github.com/kixel-ai/swole/issues/180)
