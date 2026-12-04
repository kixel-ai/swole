# [M] Spike native hardware swole inspect --native

## Goal

Prototype and evaluate a native hardware-sampling mode for `swole inspect` (`swole inspect --native`) that maps precise AMD IBS / Intel PEBS samples (`cycles:pp`, `LLC-load-misses:pp`, `branch-misses:pp`) directly to source lines and `objdump` disassembly, documenting accuracy, sample density, overhead, and privilege limits in `docs/native-inspect.md` so we can decide whether to ship it.

## Plan

Decided 2026-12-03 (maintainer, `/quest-plan`): ✅ run a measured spike for `swole inspect --native` (rejected: skipping native inspect; building a full production mode without measuring PEBS/IBS line-level skid and miss-event portability on AMD and Intel first).

Spike plan:

- `swole inspect` today runs under Valgrind Callgrind, which hides modern ISA features (ADX, AVX-512, SHA-NI) and uses a fixed cache/branch model rather than real out-of-order hardware.
- Prototype mapping `cycles:pp` (already probed by `perf::Sampling`) plus precise miss events (`LLC-load-misses:pp` / `branch-misses:pp`, or AMD IBS op load-latency/branch-mispredict bits) to DWARF line tables (`addr2line`) and `objdump` instructions in a throwaway branch.
- Test on both AMD Zen 4/5 (IBS op) and Intel (PEBS) against real `rind` benchmarks (including ADX-accelerated `ring` RSA-2048 and Graviola rows that Valgrind distorts or hides).
- Record in `docs/native-inspect.md`:
  - Minimum sample count and duration needed for stable line/instruction attribution.
  - Skid behavior on AMD IBS vs Intel PEBS for tight loops and inlined Rust functions.
  - Which miss events open cleanly without kernel/microarchitecture-specific tables.
  - Clear recommendation on whether to promote `swole inspect --native` to a shipped quest.

## Hosts

- linux - requires Linux perf precise sampling (AMD IBS / Intel PEBS) and `objdump`

## Related

- [Surface Valgrind-hidden CPU features and native-only rows](/quest/m1/agent-profiling/valgrind-cpu-features.md) - motivates native inspection when Valgrind hides host ISA features
- [Profile hot functions on standalone bench runs](/quest/m1/agent-profiling/bench-standalone-profile.md) - reuses `profile.rs` `cycles:pp` infrastructure
