# [M] Ship runnable examples/demo and refresh README first screen

## Goal

An engineer landing on `kixel-ai/swole` sees a clear problem statement (and why SwoleSim replaces Valgrind, with production speedup figures linked once measured), a working `cargo binstall`-first cross-platform Quickstart (`sim` on x86_64 Linux, `bench` on macOS/Windows/aarch64), a first-screen link for coding agents, an updated comparison table (including Divan and built-in allocation attribution), and can clone and run the exact `examples/demo/` crate behind `README.md`'s `## See it` output in one command.

Non-goals: duplicating [agent-skill](/quest/m2/agent-skill.md)'s `skills/swole/SKILL.md` / `swole skill` implementation or [public-benchmarks](/quest/m2/public-benchmarks.md)'s full cross-tool benchmark suite.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ ship a standalone `examples/demo/` crate (in `workspace.exclude` so it does not slow default workspace builds) with `checksum`, `fields`, `dispatch`, and `tokio_echo` plus a one-command temp-git replay script, regenerate `README.md`'s `## See it` from it, refresh `README.md`'s first screen and comparison table, and gate [announce-swole](/quest/m2/announce-swole.md) on this quest (rejected: keeping unrunnable hand-trimmed demo output; making `examples/demo` a default workspace member that slows `just ci`).

Implementation guidance:

- **Runnable demo (`examples/demo/`):**
  - Add `exclude = ["examples/demo"]` to root `Cargo.toml` so `examples/demo/` stays a self-contained copyable crate (pointing to `swole = { path = "../../crates/swole" }` or patchable for local runs) without slowing default workspace builds.
  - Implement four compact benchmarks demonstrating `swole`'s strengths:
    - `checksum`: cache-friendly sequential scan vs strided cache-thrashing variant triggering `memory-bound (LL MPKI ...)` and a crisp `swole inspect checksum <base>` disassembly diff.
    - `fields`: zero-allocation `&str` split vs per-field `.to_owned()` `String` allocation triggering the `Sites behind each allocation change` table.
    - `dispatch`: predictable vs unpredictable branch triggering `branch mispredicts`.
    - `tokio_echo`: current-thread Tokio loopback TCP echo (`Builder::new_current_thread()`) demonstrating deterministic async network counts under SwoleSim.
  - Add `examples/demo/demo.sh` that copies the demo into a temporary git repo, commits the baseline, applies the regression to the working tree, and runs `swole sim HEAD`, `swole inspect checksum HEAD`, and `swole bench HEAD` against that baseline commit (falling back cleanly to `swole bench HEAD` off x86_64 Linux), showcasing uncommitted working-tree comparison and verifying all outputs cleanly.
  - Add a smoke test (or `just` verification step documented in the PR) confirming `examples/demo` builds and runs cleanly against workspace `swole`.
- **README first-screen refresh (`README.md`):**
  - Add a tight 2-sentence problem statement above the bullets explaining why wall-clock CI breaks coding-agent loops and why SwoleSim replaces Valgrind (explicitly labeling any numbers cited from `docs/sim-backends.md` as prototype measurements, or deferring numeric speedup claims until `public-benchmarks.md` supplies production numbers).
  - Regenerate `## See it` verbatim from `examples/demo/demo.sh` and link directly to `examples/demo/` so readers can reproduce it locally.
  - Add a one-line first-screen pointer for coding agents linking `llms.txt` / `docs/agent-workflow.md` (aligning cleanly with `agent-skill.md`'s `swole skill` / `skills/swole/SKILL.md` link).
  - Reorder `## Quickstart` to lead with `cargo binstall cargo-swole` (with `cargo install --locked cargo-swole` and `nix run github:kixel-ai/swole --` immediately below), annotate `swole sim` (x86_64 Linux) alongside `swole bench` (macOS / Windows / aarch64 Linux) so non-Linux users do not hit a dead-end error on their first command, and show a meaningful benchmark using `setup` / `bytes` instead of a one-instruction `to_le_bytes()`.
  - Update `## Compared` to add **Divan** and a row for **Built-in heap allocations + alloc-site attribution**, and ensure `swole test`/`swole check` stay out of the public `## Commands` table (coordinating cleanly with `agent-skill.md`).

## Related

- [announce-swole](/quest/m2/announce-swole.md) - gated on this quest
- [agent-skill](/quest/m2/agent-skill.md) - also updates `README.md`
- [public-benchmarks](/quest/m2/public-benchmarks.md) - supplies production benchmark summary linked from `README.md`
- [llms-txt-cookbook-migration](/quest/m2/llms-txt-cookbook-migration.md) - adds `llms.txt` and `docs/migrating.md` linked from `README.md`
