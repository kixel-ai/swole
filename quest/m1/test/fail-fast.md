# [S] Schedule freshly built test binaries first and default swole test to fail-fast

## Goal

`swole test` dispatches batches of freshly compiled or relinked test binaries (`fresh == false` in Cargo's `compiler-artifact` messages) before untouched (`fresh == true`) binaries when `--shuffle` is not set, and defaults to fail-fast (stopping new batch dispatch on the first failing test while letting already-running batches finish so passing ones still cache, with `--no-fail-fast` to run every batch), so broken edits on large workspaces fail in seconds instead of running untouched test binaries.

Non-goals: killing already-running batch process groups on first failure; altering per-binary `CACHED_BATCHES` test membership (which preserves `mbx-cache` batch keys); changing `--shuffle` randomization or zero-retry / solo-rerun state-leak detection.

## Plan

Decided 2026-12-08 (maintainer, `/quest-plan`):

- ✅ Goal: add fresh-first batch scheduling and fail-fast in `swole test`, alongside loaded-ELF binary hashing in [elf-digest](/quest/m1/test/elf-digest.md) (rejected: loaded-ELF hashing only; fresh-first/fail-fast only; drop).
- ✅ Fail-fast default: default `swole test` to fail-fast (matching `cargo nextest` and reclaiming CPU on broken local edits) and add `--no-fail-fast` to run all batches (rejected: running all batches by default with opt-in `--fail-fast`).
- ✅ In-flight batches: on the first `Verdict::Failed`, stop taking new batches from the queue and let already-running batches finish so passing results still populate local and `mbx-cache` caches without cancellation races (rejected: killing in-flight batch process groups immediately).
- ✅ Milestone: place in `quest/m1/test/` so default CLI behavior settles before epic wrap-up and consumer adoption (rejected: placing outside `quest/m1/test/`).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs`:
  - Parse `--no-fail-fast` in `Options` (`fail_fast: bool`, default `true`), and document it in `USAGE` and `docs/reference.md`.
  - Capture `fresh: bool` (`message["fresh"].as_bool().unwrap_or(false)`) in `Artifact` (`fn artifact`, line 820) and carry it onto `Binary`.
  - In `batches()` (lines 1549 to 1572), keep each binary's `CACHED_BATCHES` chunk membership strictly unchanged (so `mbx-cache` batch keys stay identical), and when `options.shuffle.is_none()`, order freshly built binaries (`fresh == false`) ahead of untouched binaries (`fresh == true`) before interleaving/dispatching (round-robining fresh binaries first, then untouched binaries). When `--shuffle <seed>` is set, `shuffle_order(&mut batches, seed)` continues to randomize dispatch order as before.
  - In the worker loop (lines 553 to 586), when `options.fail_fast` is true and a batch returns any `Verdict::Failed` (in addition to `result.is_err()`), set `next.store(batches.len(), Ordering::SeqCst)` and break so workers stop pulling new batches while any in-flight batches finish and cache their passing outcomes.
  - Inside a single batch (`run_batch`), when `options.fail_fast` is true and a test crashes or hangs, skip resuming the remaining unrun tests of that failed batch (while still running the solo-retry of a failing test that ran after earlier tests in the same process so shared-state leaks are still reported); under `--no-fail-fast`, keep resuming remaining tests in the batch after a crash or hang as before.
  - Leave `packages::Request` and batch cache keys unchanged (`--no-fail-fast` only affects stopping on failure; a passing run executes and caches the exact same batches either way).
  - Report skipped/unrun batches clearly in the summary line when fail-fast stopped early (for example noting how many batches were skipped after the first failure, and that `--no-fail-fast` runs them all).
- Cover with tests:
  - Fresh-first ordering: with two test binaries where one is fresh (`fresh == true`) and one is rebuilt (`fresh == false`), the rebuilt binary's batches are dispatched first while preserving exact per-binary batch membership.
  - Fail-fast default: with `--jobs 1` and multiple batches where the first batch fails, later batches are not dispatched and the summary reports the failure without running them; with `--no-fail-fast`, all batches run and every failure is reported.
  - In-flight caching: a passing batch already running beside a failing batch still completes and caches its pass.
  - `--shuffle` continues to randomize batch dispatch order.

## Related

- [Hash loaded ELF sections instead of debuginfo for swole test binary digests](/quest/m1/test/elf-digest.md)
