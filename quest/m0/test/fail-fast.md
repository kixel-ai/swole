# [S] Schedule freshly built test binaries first and default swole test to fail-fast

## Goal

`swole test` dispatches batches of freshly compiled or relinked test binaries (`fresh == false` in Cargo's `compiler-artifact` messages, breaking ties and ordering `fresh == true` binaries by descending executable `mtime`) before older untouched binaries when `--shuffle` is not set, and defaults to fail-fast at batch dispatch (stopping workers from taking new batches after the first failing batch while letting already-running batches finish so passing ones still cache, with `--no-fail-fast` to run every batch), so broken edits on large workspaces fail in seconds instead of running untouched test binaries.

Non-goals: killing already-running batch process groups on first failure; skipping in-batch crash/timeout resumption (an already-dispatched batch continues to resume its remaining tests after a crash or timeout as settled in [quest/m0/test/README.md](/quest/m0/test/README.md)); altering per-binary `CACHED_BATCHES` test membership (which preserves `mbx-cache` batch keys); changing `--shuffle` randomization or zero-retry / solo-rerun state-leak detection.

## Plan

Decided 2026-12-08 (maintainer, `/quest-plan`):

- ✅ Goal: add fresh-first batch scheduling and fail-fast in `swole test`, alongside loaded-ELF binary hashing in [elf-digest](/quest/m0/test/elf-digest.md) (rejected: loaded-ELF hashing only; fresh-first/fail-fast only; drop).
- ✅ Fail-fast default: default `swole test` to fail-fast at batch dispatch (matching `cargo nextest` and reclaiming CPU on broken local edits) and add `--no-fail-fast` to run all batches (rejected: running all batches by default with opt-in `--fail-fast`).
- ✅ In-flight batches: on the first `Verdict::Failed`, stop taking new batches from the queue and let already-running batches finish so passing results still populate local and `mbx-cache` caches without cancellation races (rejected: killing in-flight batch process groups immediately).
- ✅ Milestone: place in `quest/m0/test/` so default CLI behavior settles before epic wrap-up and consumer adoption (rejected: placing outside `quest/m0/test/`).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs`:
  - Parse `--no-fail-fast` in `Options` (`fail_fast: bool`, default `true`), and document it in `USAGE` and `docs/reference.md`.
  - Capture `fresh: bool` (`message["fresh"].as_bool().unwrap_or(false)`) in `Artifact` (`fn artifact`, line 820) and carry it onto `Binary` along with the executable's `mtime` (when available).
  - In `batches()` (lines 1549 to 1572), keep each binary's `CACHED_BATCHES` chunk membership strictly unchanged (so `mbx-cache` batch keys stay identical). When `options.shuffle.is_none()`, partition/order binaries with freshly built (`fresh == false`) ahead of untouched (`fresh == true`), ordering within each group by descending executable `mtime` so a binary just rebuilt by `swole check` still dispatches before older untouched binaries, then round-robin within the freshly built group before dispatching the untouched group. When `--shuffle <seed>` is set, `shuffle_order(&mut batches, seed)` continues to randomize dispatch order as before. On pre-build `packages::replay` (lines 647 to 702), every batch replays from the test cache without running Cargo, so fresh-first ordering is a no-op.
  - In the worker loop (lines 553 to 586), when `options.fail_fast` is true and a batch returns any `Verdict::Failed` (in addition to `result.is_err()`), set `next.store(batches.len(), Ordering::SeqCst)` and break so workers stop pulling new batches while any in-flight batches finish and cache their passing outcomes.
  - Keep `run_batch`'s in-batch crash/timeout resumption and solo-retry state-leak detection unchanged so an already-dispatched batch still fulfills the crash-resume contract in `quest/m0/test/README.md` and `USAGE`.
  - Leave `packages::Request` and batch cache keys unchanged (`--no-fail-fast` only affects stopping on failure; a passing run executes and caches the exact same batches either way).
  - Report skipped/unrun batches clearly in the summary line when fail-fast stopped early (for example noting how many batches were skipped after the first failure, and that `--no-fail-fast` runs them all).
- Cover with tests:
  - Fresh-first ordering: with two test binaries where one is fresh (`fresh == true`) and one is rebuilt (`fresh == false`), and also when both are `fresh == true` with different executable `mtime`s (as after `swole check`), the newer/rebuilt binary's batches are dispatched first while preserving exact per-binary batch membership.
  - Fail-fast default: with `--jobs 1` and multiple batches where the first batch fails, later batches are not dispatched and the summary reports the failure without running them; with `--no-fail-fast`, all batches run and every failure is reported.
  - In-flight caching: a passing batch already running beside a failing batch still completes and caches its pass.
  - Existing in-batch crash/timeout resumption tests continue to pass on the default path; update the full-suite multi-binary assertion in `crates/cargo-swole/tests/test.rs:267` to pass `--no-fail-fast` so it continues asserting that separate integration and custom-harness binaries run beside a failing library binary.
  - `--shuffle` continues to randomize batch dispatch order.

## Related

- [Hash loaded ELF segments instead of debuginfo for swole test binary digests](/quest/m0/test/elf-digest.md)
