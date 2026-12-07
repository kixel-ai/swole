# [M] SwoleSim callers, source lines, and allocation-site stacks

## Goal

Under `SWOLE_SIM_BACKEND=swolesim`, SwoleSim emits full attribution matching what `swole sim`, `swole sim <base>`, and `swole inspect` read from Callgrind today: per-function caller edges with inclusive costs, per-line and per-instruction costs via DWARF for `swole inspect`, and allocation-site call stacks with size histograms from the single-pass allocator hooks.

Non-goals: adding native hardware sampling (`inspect --native` stays untouched); changing `--report` JSON schemas.

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): achieve full attribution parity with Callgrind before cutover.

Implementation guidance:

- **Shadow call stack for callers and inclusive costs:** maintain a shadow call stack in the simulator fed by translated `call`/`ret` (and tail-call/stack-unwind reconciliation via RSP) so every `DUMP_STATS_AT` records both self costs and caller-to-callee inclusive edges matching `callgrind.rs`'s `Detail` and `Hot` model.
- **Source lines and instruction PCs for `swole inspect`:** when `inspect` requests line/instruction granularity, record per-PC event costs in the simulator and resolve executed PCs lazily at dump time via DWARF (`gimli`/`addr2line`) and ELF symbols so `swole inspect <bench>` and `swole inspect <bench> <base>` produce line and disassembly tables without Valgrind.
- **Allocation-site call stacks:** capture the shadow call stack on every instrumented allocator entry in SwoleSim's single-pass heap hooks and emit the same allocation-site counts, size histograms, and `realloc` growth counts that `sites.rs` / `heap.rs` currently collect via a second Valgrind pass.
- Verify:
  - standalone `sim` hot functions, caller edges, and `compare` attribution match Callgrind's top functions and call chains on `swole` fixtures,
  - `swole inspect` resolves source lines and hot instructions on a fixture benchmark under `SWOLE_SIM_BACKEND=swolesim`,
  - allocation sites match exact call stacks and histograms (including zero-drift `sites` check) without a separate heap pass.

## Hosts

- linux - x86_64 Linux translator attribution

## Required

- [Core SwoleSim translator, single-pass heap, and opt-in sim integration](/quest/m1/swole-sim/core.md) - supplies the translator, trace stream, and allocator hooks

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
