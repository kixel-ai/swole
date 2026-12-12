# [S] Prune unused and over-engineered features

## Goal

Cut unused, privileged, and over-engineered features from `swole` and simplify the surviving core (`#[bench]` harness, `sim`, paired `bench`, and `inspect`) to roughly half its 84k LOC before announcement, while preserving every workflow `moq`, `rind`, `moq.pro`, `kodecs`, and `rust2` depend on today.

Non-goals: breaking existing `#[bench]` benchmark sources; dropping Kixel Quest `metrics.json` output; regressing `sim` determinism on single-threaded benchmarks; deleting `swole test` ahead of `vango test` parity (tracked in [retire-swole-test](/quest/m2/retire-swole-test.md)); or deleting [SwoleSim](/quest/m1/swole-sim/README.md).

## Plan

Epic closeout work (once all child quests merge): verify `just ci` stays green, confirm `README.md`, `AGENTS.md`, `docs/reference.md`, and `docs/agent-workflow.md` describe only the surviving two-mode (`sim` and `bench`) surface, and check that `moq`, `rind`, `moq.pro`, `kodecs`, and `rust2` benchmark workflows remain compatible.
