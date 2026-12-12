# [XS] Try and promote swole inspect --native

## Goal

The maintainer has tried `swole inspect --native` on real hardware and promoted it, now that it profiles benchmarks Valgrind cannot run (AVX-512, IFMA, SHA-NI) at the source-line and annotated `objdump` instruction level on Intel PEBS and AMD IBS, as [docs/reference.md](/docs/reference.md#inspect) documents.

## Plan

Added by [kixel-ai/swole#321](https://github.com/kixel-ai/swole/pull/321), which documented it. The maintainer writes the promotion; agents leave copy as a stub. Notes on what to cover:

- What it shows: each function's, source line's, and instruction's share of precise cycle samples, the three hottest symbols disassembled, including `global_asm!` code with no line table.
- Intel PEBS shares are of cycles; AMD IBS shares are of sampled tag-to-complete latency, which find where ops wait rather than partition cycles.
- It needs `perf_event_paranoid` at most 0 or `CAP_PERFMON` on swole, and fails rather than sample imprecise cycles.

## Waiting

- Maintainer (action): run `swole inspect --native <benchmark>` on an AVX-512 benchmark in rind or kodecs on an Intel and an AMD host (verify each prints line and disassembly shares, labeled latency on AMD), then post about it wherever you promote your projects, or fold it into [Try and announce swole](/quest/m2/announce-swole.md).
