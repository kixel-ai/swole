# [M] Test the fail-closed paths native tests never reach

## Goal

Each path that fails a run instead of reporting an untrusted measurement has a test that triggers it, wherever the failure does not need a PMU or tracefs. The `tests` audit's 2026-11-29 coverage run found these untested:

- `cores.rs` replay of a governor journal: the owner check before opening a journal and the owner re-check on the opened file (a journal another user owns must not be replayed), and the signal handler's restore.
- `bench.rs` counting passes: a harness that threads in a timing pass but not its counting pass (`too_old`), and a counting pass whose throughput differs from timing's, missing included.
- `heap.rs` `once`: a counting pass that exits non-zero, cannot start, or declares another throughput than the measuring pass.
- `lib.rs` `one`: a job that should measure itself alone but measured others, and one that recorded counts of a benchmark Valgrind counted nothing of.
- `profile.rs` `Samples::add` and the unmapped and unnamed paths of `resolve`.

## Plan

- Drive each from the process boundary it sits at where one exists (a fake harness script, a journal file the test owns, a stdout transcript); prove the test fails when its guard is removed, as the `valgrind_reads_no_options_from_its_environment_or_directory` test was.
- Leave the `cores.rs` journal tests until the CPU-lease work lands, since it rewrites that file.

## Required

- [Spread floor](/quest/m1/bench-spread-floor.md) - rewrites `cores.rs`'s leases, where the journal tests belong
