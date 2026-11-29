# [M] Diff-scoped benchmark selection and Callgrind footprint ordering

## Goal

Plain `swole quick` and `swole sim` select benchmarks affected since the Git base, including untracked changes and reverse dependencies. Both print the base they used. Callgrind footprints put likely affected benchmarks first, including all selected benchmarks whose untimed setup may have changed.

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Include diff-scoped benchmark selection in the `swole` epic to cut agent and developer iteration time on large workspaces like `moq`.

Decided with the maintainer during automatic-scope planning:

- ✅ Give `test`, `sim`, and `quick` automatic scope. Keep `bench` a full hardware run by default. This saves iteration time while preserving release measurements (rejected: tests only, sim and tests only, automatic scope for all modes, and dropping automatic scope).
- ✅ Resolve the base locally. An explicit base takes precedence, then a base supplied by the merge queue or CI, then the current branch's configured Git upstream. For an upstream or PR target use its merge base with HEAD. Honor a queue's pinned base commit. Trust every configured upstream, including a branch's own published copy, so release branches and stacked branches need no naming conventions. Document that agents should track the intended integration branch when setting up worktrees (rejected: remote PR lookup, guessing a default branch, and rejecting same-name upstreams).
- ✅ Report the chosen base before building, e.g. `Base: origin/release (upstream), merge base a1b2c3d`. For a supplied SHA, show its source and commit. Send this status to stderr so machine-readable output stays usable. If automatic resolution fails, exit before Cargo and explain how to set the upstream, supply a base, or request the full workspace. This prevents an expensive accidental full run.
- ✅ On a repeated `quick`, measure the branch's affected benchmarks fresh. An empty diff against a valid base gives a full spot-check (rejected: using the last successful quick run as the baseline). Report this choice alongside the base.
- Keep scope distinct from comparison. An inferred base selects work on the current tree. The existing positional benchmark base still requests a two-sided comparison. Honor explicit benchmark lists and program invocations, and allow `--all` to select the full workspace independently of Git. On a valid empty diff, `sim` covers the full requested suite, reusing verified exact counts when available and measuring the rest. Plain `test` verifies uncovered work as specified in its runner quest. An empty diff alone certifies no result.
- Ship the change of default with the README, root quest goal, and AGENTS.md describing the new scope. Migrate full-report callers in moq, rind, and rust2 when updating their swole pin: use `sim --all --out metrics.json` with their existing Cargo target filters. Check moq’s nightly and each applicable caller from a detached checkout and compare the emitted benchmark set with its previous full report. Keep explicit bisect lists scoped to the requested names.
- Verify a same-name upstream after push, a stack tracking its parent, an untracked file, and an unresolved upstream with no Cargo invocation. Check the reported base and scope. Measure selection overhead and warm edit-to-result time on moq and rind.

Recommendations for the implementer:

- Compute affected benchmark targets conservatively from `cargo metadata`'s workspace dependency graph: any package containing a file that differs between `<base>` and the same working-tree snapshot the runner builds and counts (as `compare` does), plus all workspace reverse dependencies; plain `git diff <base>` is not enough, since it omits untracked files such as a new `benches/*.rs` Cargo auto-discovers or a fixture an existing benchmark scans; the snapshot's diff drives the package selection, the reverse-dependency expansion, and the workspace fallback. Fall back to the full workspace whenever any changed file could affect benchmarks and cannot be proven confined to a known package's build inputs—including files outside member directories (such as a workspace-root module loaded via `#[path]` or shared fixture files), root `Cargo.toml`, `Cargo.lock`, `build.rs`, or proc-macro crates. Because untimed setup runs before Callgrind instrumentation starts (e.g. `moq`'s `producer_tick` setup helpers), Callgrind footprints alone cannot safely exclude a benchmark in an affected package.
- Extend `callgrind.rs`'s per-function parser (which keeps only each function's self cost by name, and reads no files) to cache each benchmark's executed source files (`fl=`) and demangled function paths (`fn=`) under `~/.cache/swole/` keyed by repository and commit/tree, and prioritize benchmarks whose cached footprints directly intersect the diff to run first within the selected set.
- Print how many benchmarks were selected vs skipped by package graph, and how many directly matched Callgrind footprints, before running.
- Prove soundness with a fixture workspace containing two independent crates plus a shared crate and an untimed setup helper: editing an independent crate runs only its benchmarks, editing a shared crate selects its reverse dependents (ordered with footprint hits first), and editing a helper used only in untimed setup still runs the benchmark that calls it in setup.
