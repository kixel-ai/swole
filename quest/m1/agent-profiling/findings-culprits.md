# [M] Attach culprit functions and allocation sites to findings

## Goal

Single-run findings in `swole` (`--report` JSON and stdout triage) carry the top 1-3 event-matched culprit functions or allocation sites whenever the run collected matching attribution, and `hot-code-bloat` recognizes multi-function instruction-cache clusters (top <= 3 functions summing >= 50% of I1 misses) instead of requiring a single function to exceed 50%.

Non-goals: bumping `--report` `schema_version` (keep existing `schema_version: 1` for `sim`/`quick` and `schema_version: 2` for `bench` via an optional additive field); guessing culprits from unrelated events (such as blaming cycle-heavy functions for branch misses or high-count small allocators for `realloc-moves`); ELF symtab ICF disambiguation on Valgrind `alloc_sites` (dropped because agents already see the workspace caller and [swole-sim](/quest/m1/swole-sim/README.md) is replacing Valgrind).

## Plan

Decided 2026-12-07 (maintainer, `/quest-plan`):

- ✅ Add an optional additive `culprits` array on `Finding` in `--report` (omitted when empty, keeping existing `schema_version` values intact) and include the top 1-3 culprit function or allocation-site names directly in `Finding::summary` (rejected: putting culprits only in prose `summary` with no machine-readable field; bumping `schema_version` for an additive field).
- ✅ Generalize `hot-code-bloat` from one function >= 50% of I1 misses to up to 3 top functions summing >= 50% of I1 misses (catching multi-function hot loops such as unrolled P-384 verify routines).
- ✅ Drop ELF symtab ICF disambiguation on Callgrind `alloc_sites` (rejected: cross-checking ELF symtab addresses against Valgrind's demangled strings).

Implementation guidance:

- **Finding struct and report schema (`diagnose.rs`):** add `pub culprits: Vec<Culprit>` to `Finding` (serialized as `"culprits"` only when non-empty), where each entry records the symbol name, optional caller or callee (`calling` for `alloc_sites`, top caller for runtime helpers when Callgrind caller edges exist), and its share or allocation count so agents can jump straight to the source site without re-joining raw `functions` / `alloc_sites`.
- **Event-matched attribution wiring (`diagnose.rs`, `lib.rs`, `bench.rs`, `metrics.rs`):**
  - Allocation findings: `alloc_sites` counts calls per site (without per-site byte sizes or resize outcomes) and exists only under `sim`. Attach top 1-3 `alloc_sites` to `alloc-count` in `sim`, and leave `culprits` empty for `alloc-churn`, `tiny-allocs`, and `realloc-moves` (and in `bench`) until per-site byte/size/resize evidence is collected, so high-count small allocations are never blamed for `realloc-moves`.
  - Runtime hot-function findings (`copy-heavy`, `allocator-cpu`, `siphash-heavy`): in `sim`, attach the top 1-3 workspace callers invoking those runtime helpers from Callgrind caller edges. In native `bench` (`profile.rs:482` records flat samples without caller stacks), attach the sampled runtime helper symbol itself with no caller field.
  - Instruction-cache findings (`hot-code-bloat` / `l1i-misses`): in `sim`, rank functions by Callgrind `I1 misses` and trigger `hot-code-bloat` when the top 1-3 functions hold >= 50% of I1 misses, listing all of them in `culprits` and `summary`.
  - Other CPU findings: in `sim`, attach the top 1-3 functions ranked by the finding's own Callgrind event (`LL misses`, `D1 misses`, `branch mispredicts`). In native `bench`, attach `cycles:pp` hot functions only to cycle-based findings (`low-ipc` and top-down stalls), leaving `culprits` empty on miss-event findings (`ll-misses`, `l1d-misses`, `l1i-misses`, `branch-misses`) whose event `cycles:pp` does not attribute.
- Keep stdout triage concise (cap inline summary culprit names cleanly so wide tables stay readable) and verify `sim` repeatability tests and report-schema tests pass with additive `culprits`.

## Required

- [Calibrate findings accuracy, top-down stalls, and hot-function signals](/quest/m1/agent-profiling/findings-signal.md) - adds the top-down and symbol-based findings in `diagnose.rs` that this quest attaches culprits to
