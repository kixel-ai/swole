# [M] Ship runnable examples/demo and refresh README first screen

## Goal

An engineer landing on `kixel-ai/swole` sees a clear problem statement (and why SwoleSim replaces Valgrind, with production speedup figures linked once measured), a working `cargo binstall`-first cross-platform Quickstart (`sim` on x86_64 Linux, `bench` on macOS/Windows/aarch64), a first-screen link for coding agents, an updated comparison table (including Divan and built-in allocation attribution), and can clone and run the exact `examples/demo/` crate behind `README.md`'s `## See it` output in one command.

Non-goals: duplicating [agent-skill](/quest/m2/agent-skill.md)'s `skills/swole/SKILL.md` / `swole skill` implementation or [public-benchmarks](/quest/m2/public-benchmarks.md)'s full cross-tool benchmark suite.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship a standalone `examples/demo/` crate (in `workspace.exclude` so it does not slow default workspace builds) with `checksum`, `fields`, `dispatch`, and `tokio_echo` plus a one-command temp-git replay script, regenerate `README.md`'s `## See it` from it, refresh `README.md`'s first screen and comparison table, and gate [announce-swole](/quest/m2/announce-swole.md) on this quest (rejected: keeping unrunnable hand-trimmed demo output; making `examples/demo` a default workspace member that slows `just ci`).

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ sequence this quest after [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md), [remap-cargo-registry](/quest/m2/remap-cargo-registry.md), and [agent-skill](/quest/m2/agent-skill.md) so `examples/demo/` uses the final `#[bench]` API (`swole::black_box`, constant `bytes`/`items`), regenerated `README.md` `## See it` counts reflect post-`SWOLE_BENCH_FN` numbers, and `README.md` links the real `swole skill` / `skills/swole/SKILL.md` without dead links (leaving `/llms.txt` and `docs/migrating.md` links for [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) to add once those files exist, and keeping [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) independent of `announce-swole.md` per [#449](https://github.com/kixel-ai/swole/pull/449)) (rejected: regenerating `## See it` counts before `sim-function-scoped-counting` shifts them or adding broken links to uncreated docs).

Implementation guidance:

- **Runnable demo (`examples/demo/`):**
  - Add `exclude = ["examples/demo"]` to root `Cargo.toml` so `examples/demo/` stays a self-contained copyable crate (pointing to `swole = { path = "../../crates/swole" }` or patchable for local runs) without slowing default workspace builds.
  - Implement four compact benchmarks demonstrating `swole`'s strengths using the settled `m2` harness API (`swole::black_box`, `setup`, `bytes`/`items`):
    - `checksum`: cache-friendly sequential scan vs strided cache-thrashing variant triggering `memory-bound (LL MPKI ...)` and a crisp `swole inspect checksum <base>` disassembly diff.
    - `fields`: zero-allocation `&str` split vs per-field `.to_owned()` `String` allocation triggering the `Sites behind each allocation change` table.
    - `dispatch`: predictable vs unpredictable branch triggering `branch mispredicts`.
    - `tokio_echo`: current-thread Tokio loopback TCP echo (`Builder::new_current_thread()`) demonstrating deterministic async network counts under SwoleSim.
  - Add `examples/demo/demo.sh` that copies the demo into a temporary git repo, commits the baseline, applies the regression to the working tree, and runs `swole sim HEAD`, `swole inspect checksum HEAD`, and `swole bench HEAD` against that baseline commit (falling back cleanly to `swole bench HEAD` off x86_64 Linux), showcasing uncommitted working-tree comparison and verifying all outputs cleanly.
  - Add a smoke test (or `just` verification step documented in the PR) confirming `examples/demo` builds and runs cleanly against workspace `swole`.
- **README first-screen refresh (`README.md`):**
  - Add a tight 2-sentence problem statement above the bullets explaining why wall-clock CI breaks coding-agent loops and why SwoleSim replaces Valgrind (explicitly labeling any numbers cited from `docs/sim-backends.md` as prototype measurements, or deferring numeric speedup claims until `public-benchmarks.md` supplies production numbers).
  - Regenerate `## See it` verbatim from `examples/demo/demo.sh` and link directly to `examples/demo/` so readers can reproduce it locally.
  - Keep a one-line first-screen pointer for coding agents linking `swole skill` / `skills/swole/SKILL.md` and `docs/agent-workflow.md` (`llms-txt-cookbook-migration.md` adds `/llms.txt` and `docs/migrating.md` links once those files land).
  - Reorder `## Quickstart` to lead with `cargo binstall cargo-swole` (with `cargo install --locked cargo-swole` and `nix run github:kixel-ai/swole --` immediately below), annotate `swole sim` (x86_64 Linux) alongside `swole bench` (macOS / Windows / aarch64 Linux) so non-Linux users do not hit a dead-end error on their first command, and show a meaningful benchmark using `setup` / `bytes` instead of a one-instruction `to_le_bytes()`.
  - Update `## Compared` to add **Divan** and a row for **Built-in heap allocations + alloc-site attribution**, keeping `swole test`/`swole check` out of the public `## Commands` table.

## Required

- [sim-function-scoped-counting](/quest/m2/sim-function-scoped-counting.md) - settles exact `sim` instruction counts before regenerating `README.md`'s `## See it`
- [remap-cargo-registry](/quest/m2/remap-cargo-registry.md) - settles default `sim` build flags before regenerating `README.md`'s `## See it`
- [agent-skill](/quest/m2/agent-skill.md) - lands `swole skill` / `skills/swole/SKILL.md` and settles the harness/CLI API demonstrated in `examples/demo/` and `README.md`

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) - removes external `objdump` note from `README.md` independently
- [public-benchmarks](/quest/m2/public-benchmarks.md) - supplies production benchmark summary linked from `README.md`
- [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) - adds `/llms.txt` and `docs/migrating.md` and links them from `README.md`
