# [S] Refresh README first screen, Quickstart, and See it output

## Goal

An engineer landing on `kixel-ai/swole` sees a concise problem statement (why deterministic simulation beats wall-clock CI for coding agents and why SwoleSim replaces Valgrind), a `cargo binstall`-first cross-platform Quickstart (`sim` on x86_64 Linux, `bench` on macOS/Windows/aarch64), a first-screen pointer to `swole skill` / `skills/swole/SKILL.md`, an updated `## Compared` table (including Divan and built-in allocation attribution), and regenerated `## See it` output reflecting the settled `m2` harness and `SWOLE_BENCH_FN` counts.

Non-goals: duplicating [agent-skill](/quest/m2/agent-skill.md)'s `skills/swole/SKILL.md` / `swole skill` implementation; building and maintaining a standalone `examples/demo/` crate or multi-tool `benchmarks/` suite.

## Plan

Decided 2026-12-26 (maintainer, delegated prune): ✅ trim this quest from a standalone `examples/demo/` crate + replay script to a focused `[S]` `README.md` refresh sequenced after [sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467) and [agent-skill](/quest/m2/agent-skill.md), while keeping [announce-swole](/quest/m2/announce-swole.md) gated on it (rejected: maintaining an excluded `examples/demo/` crate and shell replay harness alongside existing fixture benchmarks and `README.md`).

Implementation guidance:

- **README first-screen refresh (`README.md`):**
  - Add a tight 2-sentence problem statement above the bullets explaining why wall-clock CI breaks coding-agent loops and why SwoleSim replaces Valgrind (explicitly labeling any speedup figures cited from `docs/sim-backends.md` as prototype measurements).
  - Regenerate `## See it` from a real `swole sim HEAD` + `swole inspect` run against the settled `m2` `#[bench]` API (`swole::black_box`, `setup`, `bytes`/`items`) and post-`SWOLE_BENCH_FN` counts.
  - Keep a one-line first-screen pointer for coding agents linking `swole skill` / `skills/swole/SKILL.md` and `docs/agent-workflow.md`.
  - Reorder `## Quickstart` to lead with `cargo binstall cargo-swole` (with `cargo install --locked cargo-swole` and `nix run github:kixel-ai/swole --` immediately below), annotate `swole sim` (x86_64 Linux) alongside `swole bench` (macOS / Windows / aarch64 Linux) so non-Linux users do not hit a dead-end error on their first command, and show a meaningful benchmark using `setup` / `bytes` instead of a one-instruction `to_le_bytes()`.
  - Update `## Compared` to add **Divan** and a row for **Built-in heap allocations + alloc-site attribution**, keeping `swole test`/`swole check` out of the public `## Commands` table.

## Required

- [agent-skill](/quest/m2/agent-skill.md) - lands `swole skill` / `skills/swole/SKILL.md` and settles the harness/CLI API demonstrated in `README.md`

## Related

- [sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467) - settles exact `sim` instruction counts before regenerating `README.md`'s `## See it`
- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
