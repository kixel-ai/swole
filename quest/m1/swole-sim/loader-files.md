# [S] SwoleSim reports no files for a benchmark that reads none

## Goal

Under SwoleSim, a benchmark whose process reads nothing but the libraries it loads reports no `files`, as it did under Valgrind, whose preload never saw the dynamic loader. SwoleSim records every `openat`, `fstat` and `fstatat` the loader makes while searching for libraries (`glibc-hwcaps` directories, `ld.so.cache`, each search-path candidate) as one of the benchmark's file reads, so `counts_allocations_as_a_global_allocator_does`'s `arged[8]` row lists them and fails `clean["files"].is_null()` once setup-io lets the test get that far ([kixel-ai/swole#349](https://github.com/kixel-ai/swole/pull/349), on [kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)'s branch).

## Plan

Decided 2026-12-12 (maintainer, `/quest-run`, approving the coordinator's recommendation): ✅ keep the dynamic loader's library search in the SwoleSim series and leave it out of the reported `files` only, so a probe's result (which candidate was missing) stays an input and only the report matches Valgrind's (rejected: dropping it from the series as Valgrind's preload did, relying on the loaded libraries' digests).

- The calls come from the interpreter, whose code range `Observations::interpreter` already holds (`stat_value` skips its stats). Each library it loads enters the series by its digest (`Observations::library`), and the launch's `LD_LIBRARY_PATH` by its series hash.

## Hosts

- linux - x86_64 Linux syscalls

## Related

- [Switch swole sim default to SwoleSim](/quest/m1/swole-sim/cutover.md) - blocked by this
