# [S] Fix the macOS panic-line test

## Goal

`test::tests_keep_panic_lines_with_small_debug_info_and_honor_explicit_profiles` passes on macOS: a failing test built with `swole test`'s small debug info prints a backtrace `at src/lib.rs:2:` line there, as it does on Linux, or the test states why macOS differs.

## Plan

Found while validating [kixel-ai/swole#353](https://github.com/kixel-ai/swole/pull/353): on `main` (b4eb4e3) on mini (aarch64 macOS, `nix develop`), it fails at `crates/cargo-swole/tests/integration/test.rs:315`: the report has the panic's `src/lib.rs:2:15` but no backtrace frame line. The fixture compiles with `-C debuginfo=line-tables-only -C split-debuginfo=unpacked`, so check first whether the backtrace symbolizer finds the unpacked `.o` debug info from where the test runs (sandbox, scratch directory, or `mbx` target path).

## Hosts

- macos
