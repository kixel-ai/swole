# [M] Spike warm base worktree for sim compare

## Goal

Determine with measured build/run turnaround and bit-exact repeatability evidence on `moq` and `rind` whether `swole sim <base>` can keep `<base>` untouched in its shared compare worktree and build the working tree in `.` (matching `swole bench <base>` and `swole inspect <bench> <base>`), eliminating double-checkout mtime stomping and base recompilation across iterative coding-agent edits without losing cross-directory `sim` bit-exactness.

Non-goals: modifying or deleting the frozen Cargo/compare resolver heuristics in `crates/cargo-swole/src/cargo.rs`, `crates/cargo-swole/src/compare.rs`, or `crates/cargo-swole/src/cargo/prune.rs`; adding a persistent `sim` result cache; shipping the production rewrite before the spike verdict lands; or gating [announce-swole](/quest/m2/announce-swole.md).

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ Scope this spike strictly to the warm `base` worktree for `swole sim <base>`, keeping the 2026-12-27 freeze on `cargo.rs`/`compare.rs` resolver heuristics intact (rejected: also spiking deletion of `compare::activated()` and `cargo/prune.rs`'s double-`cargo tree` checks).
- ✅ Run a measured spike first on `moq` and `rind` before rewriting `compare.rs`, keeping [announce-swole](/quest/m2/announce-swole.md) unblocked (rejected: rewriting `compare.rs` directly without measuring path-length drift first).

Why spike this:

- Today [compare::compare](/crates/cargo-swole/src/compare.rs) checks out `<base>` into `~/.cache/swole/compare/<repo>`, builds and counts it, then overwrites the **same** worktree with a snapshot of the working tree and builds/counts `head` there. On an agent's next edit (`swole sim HEAD`), checking out `<base>` again stomps mtimes and forces Cargo to recompile both sides—and never shares `target/` with `.` (unlike `swole bench HEAD` and `swole inspect <bench> HEAD`, which already use `Checkout::new` to keep `<base>` warm and build `head` in `.`).
- The single-worktree design exists only because compiled-in paths (`env!("CARGO_MANIFEST_DIR")`, `OUT_DIR`, `cwd`) can otherwise differ in byte length between the worktree and `.`, shifting heap/stack addresses and cache misses even with `--remap-path-prefix`, `/tmp/swole-0000000000000000`, and `.lib/` aliases ([docs/sim-backends.md](/docs/sim-backends.md)).

Spike plan (prototype kept off `main` at a `spike/sim-warm-worktree` Git tag):

1. **Baseline vs. warm-base turnaround:** Measure 1st-iteration and 2nd-iteration (1-line edit in a library crate) wall-clock time of `swole sim HEAD` on `moq` and `rind`, comparing current single-worktree `compare` against keeping `<base>` untouched in `Checkout` and building `head` in `.`.
2. **Audit remaining cross-directory count drift:** Compare `sim` counts of byte-equivalent commits built in two directories of different path lengths (e.g., short vs. +40-char workspace path) across `crates/swole/benches/fixture.rs`, `moq`, and `rind` to catalog every remaining source of drift (`CARGO_MANIFEST_DIR`, `OUT_DIR`, `cwd`, `build.rs`-baked strings, `target` dir length).
3. **Evaluate root-cause mitigations:**
   - Test SwoleSim virtualizing workspace-root / `cwd` paths and/or runner-pinned `CARGO_MANIFEST_DIR` vs. allocating a compare worktree path whose byte length matches `.` (or failing loud when a binary embeds diverging literal paths).
   - Verify whether two checkouts of different path lengths achieve **bit-exact** 13-event, heap, and site parity with zero false regressions on `moq` and `rind`.
4. **Go/no-go criteria and report:** Record measured 1st/2nd-iteration speedups, the exact list of path leaks found, which mitigation closes them cleanly (without hidden drift), and a clear go/no-go recommendation in `docs/sim-compare-worktree.md` (keep throwaway code off `main`, tagged `spike/sim-warm-worktree`).

## Hosts

- linux - `swole sim` runs on x86_64 Linux
- x86_64 - SwoleSim translates x86_64 binaries

## Related

- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked by this spike
