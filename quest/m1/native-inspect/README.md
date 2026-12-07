# [S] Native hardware inspection and AMD IBS attribution

## Goal

`swole inspect --native` profiles real-hardware benchmarks (including AVX-512/IFMA/SHA-NI kernels that Valgrind 3.27 cannot execute) at the source-line and annotated `objdump` instruction level on Intel PEBS and AMD IBS, and `swole bench`'s AMD hot-function profile is empirically validated against cross-function stall misattribution. Non-goal: miss events (`LLC-load-misses`, `branch-misses`) in v1 or silent fallback to non-precise `cycles`.

## Plan

Once all children merge, finish the epic by updating `README.md`, `docs/reference.md`, and `docs/agent-workflow.md` to document `swole inspect --native` (Intel PEBS and AMD IBS capabilities, privilege requirements, and caveats), and file a follow-up issue for the maintainer to try and promote `swole inspect --native`.
