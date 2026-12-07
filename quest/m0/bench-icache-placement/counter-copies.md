# [M] Measure paired bench hardware counters across executable copies for placement spread

## Goal

Paired `swole bench <base>` runs hardware counter passes across `REPLICAS` (4) fresh byte-identical copies of each side's executable, interleaved on the same leased physical core, and reports each side's median counter values and direct between-copy placement spread (separating within-copy repeatability from between-copy spread where applicable) in `--report` and stdout, while standalone `swole bench` stays at a single copy.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#276](https://github.com/kixel-ai/swole/issues/276)):

- ✅ Run `REPLICAS` (4) fresh executable copies per side for hardware counter passes in paired `swole bench <base>` and report each side's direct between-copy spread (inline A/A of identical copies) without adding a separate head-vs-head counter A/A pass or noise-floor cache (rejected: adding a separate counter A/A pass and noise-floor store like `timing.rs`; slowing standalone `bench` with 4 copies; keeping single-copy uncopied counter passes).

Implementation guidance:

- Paired timing (`crates/cargo-swole/src/bench.rs:85,538,824-853,2851`) already spawns `REPLICAS = 4` fresh binary copies per side via `Process::copied` and learns a timing A/A floor (`timing.rs`), whereas hardware counter passes (`bench.rs:1808`, `passes()`) still execute once directly on `job.command()` without copying the binary.
- In paired `bench <base>`, stage `REPLICAS` (4) byte-identical copies of `base` and `REPLICAS` (4) byte-identical copies of `head` (using `crate::copy`, cleaning up copies as each side finishes so disk usage stays bounded) and interleave their counter passes on the same leased physical core (matching the core held for timing).
- Keep standalone `swole bench` at 1 copy per benchmark, consistent with how timing runs `REPLICAS` only in paired mode.
- Aggregate each side's counter values across its `REPLICAS` copies as median plus between-copy spread (`spread` / `(min, max)` on each `Measure` and derived ratios such as CPI and icache refills per instruction), keeping every counter's existing multiplexed/zero-count trust checks intact per copy and failing loudly on any untrusted copy.
- Ensure threaded benchmarks (which already repeat `SAMPLES` rounds with inherited counters) keep within-copy repeatability distinct from between-copy spread, rather than silently substituting repeated runs of a single binary placement for between-copy spread.
- Update `docs/reference.md` and add tests verifying that paired counter passes run across `REPLICAS` distinct copied executables, clean up staged copies, and surface between-copy spread in `--report` and stdout.

## Related

- [#276](https://github.com/kixel-ai/swole/issues/276) - epic README closes this issue once both children land
- [Count validated vendor instruction-cache refill events in bench](/quest/m0/bench-icache-placement/icache-refills.md) - sibling quest adding vendor icache refill events
- [Lease one core type on hybrid AMD hosts in bench](/quest/m0/bench-amd-hybrid-cores.md) - ensures every copy runs on the same core type on hybrid AMD hosts
