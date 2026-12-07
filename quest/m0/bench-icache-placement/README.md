# Instruction-cache refills and multi-copy counter placement spread in bench

## Goal

`swole bench` measures validated vendor instruction-cache refill events beside generic `L1-icache-load-misses`, and on Linux paired `swole bench <base>` measures hardware counters across executable copies on the timing CPU set to report each side's direct between-copy placement spread separately from within-copy comparison bounds, closing [kixel-ai/swole#276](https://github.com/kixel-ai/swole/issues/276) so `moq`'s `kuic` benchmarks no longer need a separate `perf stat` wrapper.

## Plan

Split into two independently landable quests in this directory: one for validated vendor instruction-cache refill events in `perf.rs` (`bench` only), and one for running `REPLICAS` fresh binary copies per side for hardware counter passes in paired `bench <base>`.

## Closes

- [#276](https://github.com/kixel-ai/swole/issues/276)

## Related

- [Lease one core type on hybrid AMD hosts in bench](/quest/m0/bench-amd-hybrid-cores.md) - keeps every side and placement copy on one core type on hybrid AMD hosts
