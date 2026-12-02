# [XS] Expand only the selected benchmark function's arguments in a measured process

## Goal

When `SWOLE_BENCH` selects a single benchmark case in a measured process, `crates/swole` expands only the `#[bench]` function(s) whose static base name matches that case, rather than running every function's `args` generator in the binary. Full name, duplicate, and throughput validation still runs during `SWOLE_LIST=1` discovery and standalone `cargo bench`, keeping sibling `args` generators from polluting the selected benchmark's input trace, `env` hash, reuse invalidation, or pre-setup heap layout.

Non-goals: a separate research study of long-lived Valgrind daemons (`docs/sim-backends.md` already covers startup overhead).

## Plan

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#108](https://github.com/kixel-ai/swole/issues/108)): ✅ scope tightly to filtering `inventory::iter::<Bench>` by static `Bench::base()` before expanding `args` when `SWOLE_BENCH` is set, dropping the long-lived Valgrind study (rejected: bundling a rind startup / long-lived Valgrind study; leaving all `args` expanded on every measured run).

- In `crates/swole/src/lib.rs:191-235`, read `SWOLE_BENCH` (`ONLY`) before calling `(bench.cases)()`. When `only` is set, filter `inventory::iter::<__private::Bench>` to items where `only == base` or `only.strip_prefix(&base)` starts with `'['` and ends with `']'`. Match *all* matching `Bench` items (not just the first) so duplicate `#[bench]` functions sharing `(file, module, name)` are still caught, and verify the selected function actually produces the requested case.
- Keep expanding all functions during `SWOLE_LIST=1` (`cargo::discover`) and standalone `cargo bench` (`only == None`) so invalid names, duplicates, and non-positive throughputs across the whole binary are still caught upfront.
- Note that dropping sibling `args` allocations changes pre-setup allocator state in multi-benchmark binaries once when this lands, which is strictly better isolation (editing bench A's `args` stops perturbing bench B's `sim` count).
- Verify with tests:
  - A sibling benchmark whose `args` generator panics or reads an env var/file does not run or pollute the input trace when another benchmark is selected via `SWOLE_BENCH`, while `SWOLE_LIST=1` still runs all generators and catches duplicates.
  - Exact `sim` counts still repeat bit-exactly across checkout paths under the dev shell's Valgrind.

## Closes

- [#108](https://github.com/kixel-ai/swole/issues/108)
