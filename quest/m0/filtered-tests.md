# [S] Keep test filters out of benchmark executables

## Goal

Make `just test swolesim_repeats_and_measures_heap_in_one_pass` succeed when the test passes. In [the observation refactor](https://github.com/kixel-ai/swole/pull/356), Cargo forwarded the filter to the harness-free `allocs` benchmark after the integration test passed. The benchmark rejected the argument and failed the recipe.

## Plan

Scope filtered runs to the Rust test harnesses in the justfile. Preserve the full unfiltered CI run of tests, benches and examples and the compile-only `just test --no-run` path. Verify the filter runs the selected test and propagates its failure, without relaxing the benchmark CLI.
