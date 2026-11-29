# [S] Narrow diff scope with traced benchmark inputs

## Goal

A change to a file outside every package, such as a `js/` or `docs/` tree in a polyglot repository, selects only the benchmarks whose traced inputs include it, instead of the whole suite, and a plain `swole sim` or `swole quick` after such a change builds and measures only those.

## Plan

- Plain `quick` and `sim` already select by package graph and Cargo dep-info, and fall back to the whole suite for a changed file no package or earlier build owns (`crates/cargo-swole/src/scope.rs`, `affected`), since a benchmark may scan a fixture at runtime. On [moq](https://github.com/moq-dev/moq) a change under `js/` therefore selects everything.
- Once the preload records the files each benchmark reads, keep them beside its Callgrind footprint, and let a changed file no recorded list holds select nothing, where every benchmark was recorded. A benchmark never recorded keeps the whole-suite fallback.
- Measure on moq: a `js/`-only change builds and runs no benchmark, and a fixture edit selects the benchmark that scans it.

## Required

- [Fingerprint the environment a sim count reads](/quest/m0/env-fingerprint.md) - the preload bump that traces the filesystem inputs a count reads
