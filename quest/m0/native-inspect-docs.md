# [S] Native hardware inspection and AMD IBS attribution

## Goal

`swole inspect --native` profiles real-hardware benchmarks (including AVX-512/IFMA/SHA-NI kernels that Valgrind 3.27 cannot execute) at the source-line and annotated `objdump` instruction level on Intel PEBS and AMD IBS, and `swole bench`'s AMD hot-function profile is empirically validated against cross-function stall misattribution. Non-goal: miss events (`LLC-load-misses`, `branch-misses`) in v1 or silent fallback to non-precise `cycles`.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ promote this closeout quest from `quest/m1/native-inspect/README.md` to `m0` now that all child implementation quests (Intel PEBS in [#230](https://github.com/kixel-ai/swole/pull/230) and AMD IBS in [#266](https://github.com/kixel-ai/swole/pull/266)) have merged, while keeping [SwoleSim](/quest/m1/swole-sim/README.md) in `m1` (rejected: leaving this docs closeout in `m1`).

Finish the rollout by updating `README.md`, `docs/reference.md`, and `docs/agent-workflow.md` to document `swole inspect --native` (Intel PEBS and AMD IBS capabilities, privilege requirements, and caveats), and file a follow-up issue for the maintainer to try and promote `swole inspect --native`.
