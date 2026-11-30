# [M] Drop the runner's handling of an older swole harness

## Goal

The runner keeps no path for a swole harness from another release, since it now refuses one before listing: what remains handles only what still varies, CodSpeed's crates and a program swole does not watch.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#67](https://github.com/kixel-ai/swole/pull/67)): ✅ keep this follow-up (rejected: drop).

- Each record a harness prints "so a runner that predates it ignores it" and each branch for "a harness too old to say" (about 30 comments across `cargo-swole/src` and the harness, such as `swole inherits`, `swole alone`, `swole profile inside clock`, and `heap.rs`'s pass from a harness too old to count) assumed the two could differ. Delete those that only an older swole harness reaches, and keep those CodSpeed's crates or an unwatched program still reach.
- Records whose only purpose was telling an old harness apart (such as `swole alone` beside `swole threaded`, or `swole inherits`) can collapse to one form on both sides at once, since they now ship together.
- Rewrite the README's promises for a side whose harness predates a feature (Bench, Off-CPU waits, Allocations' `retained_bytes`, Recorded counts), which the Compare section now flags as describing cross-release runs that no longer happen.
- Update the harness README's “How it runs” section alongside the protocol cleanup. Its profiling and thread records still explain how older harnesses behaved.
- Prove `sim`'s repeatability with the tests, as AGENTS.md requires.
