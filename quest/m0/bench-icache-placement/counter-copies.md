# [M] Measure paired bench hardware counters across executable copies for placement spread

## Goal

On Linux, paired `swole bench <base>` runs hardware counter passes across `REPLICAS` (4) fresh byte-identical copies of each side's executable, interleaved on the same timing CPU set, and reports each side's between-copy placement spread in its own field/report key separate from existing within-copy comparison bounds, while standalone `swole bench` and Windows counter passes stay on a single original executable.

## Plan

Decided 2026-12-07 (maintainer, `/quest-import`, [kixel-ai/swole#276](https://github.com/kixel-ai/swole/issues/276)):

- ✅ Run `REPLICAS` (4) fresh executable copies per side for hardware counter passes in paired Linux `swole bench <base>` and report each side's direct between-copy spread (inline A/A of identical copies) without adding a separate head-vs-head counter A/A pass or noise-floor cache (rejected: adding a separate counter A/A pass and noise-floor store like `timing.rs`; slowing standalone `bench` with 4 copies; keeping single-copy uncopied counter passes).

Implementation guidance:

- Paired timing (`crates/cargo-swole/src/bench.rs:85,538,824-853,2851`) already spawns `REPLICAS = 4` fresh binary copies per side on Unix via `Process::copied` and learns a timing A/A floor (`timing.rs`), whereas hardware counter passes (`bench.rs:1808`, `passes()`) still execute once directly on `job.command()` without copying the binary.
- Scope executable placement copies to Linux (`#[cfg(target_os = "linux")]`). On Windows, `Process::copied` (`bench.rs:2864-2867`) intentionally returns the original executable so injected DLLs load from beside it and Windows has no physical-core lease; keep Windows ETW counter passes launching the original executable once (and standalone `swole bench` on Linux at 1 copy, matching how timing runs `REPLICAS` only in paired mode).
- In paired Linux `bench <base>`, stage `REPLICAS` (4) byte-identical copies of `base` and `REPLICAS` (4) byte-identical copies of `head` (using `crate::copy`, removing copies once each side finishes so disk usage stays bounded) and interleave their counter passes on the exact timing CPU set (`cpus` from timing: the single leased timing CPU for narrow runs, and the full leased spread set for threaded runs, never forcing threaded workloads onto one physical core).
- Do not overload `Measure::spread` (which already carries within-copy repeatability for threaded rounds and repeated top-down passes, and drives `metrics::verdict`/`held` `SAMPLED` / `(within spread)` / `(beyond spread)` comparisons and `reuse.rs`/`bisect`). Instead, record the between-copy placement range in a separate dedicated field and `--report` key (for example `placement: { lower, upper }` on the reported measure) and show placement spread in stdout beside the counter summary, while preserving existing `Measure::spread` / `lower` / `upper` comparison semantics and keeping top-down shares computed from the mean so they still sum to one partition.
- Keep every counter's existing multiplexed/zero-count trust checks intact on every copy, failing loudly on any untrusted copy, and keep within-copy repeatability (for threaded and repeated top-down passes) distinct from between-copy placement spread.
- Update `docs/reference.md` (including the `--report` schema note for the new placement-spread key) and add Linux tests verifying that paired counter passes run across `REPLICAS` distinct copied executables on the timing CPU set, clean up staged copies, keep Windows single-copy behavior intact, and surface between-copy placement spread separately from `spread` in `--report` and stdout.

## Related

- [#276](https://github.com/kixel-ai/swole/issues/276) - epic README closes this issue once both children land
- [Count validated vendor instruction-cache refill events in bench](/quest/m0/bench-icache-placement/icache-refills.md) - sibling quest adding vendor icache refill events
- [Lease one core type on hybrid AMD hosts in bench](/quest/m0/bench-amd-hybrid-cores.md) - ensures every copy runs on the same core type on hybrid AMD hosts
