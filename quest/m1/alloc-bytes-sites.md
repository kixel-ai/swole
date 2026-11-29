# [M] Name the sites behind a change in allocated bytes

## Goal

Beside the allocation sites `sim` names by allocation count, a benchmark's sites also carry the bytes each allocated, so a regression in `alloc_bytes` or `peak_live_bytes` whose `alloc_count` held, such as a buffer allocated with a larger capacity, arrives in a `<base>` compare with the sites whose bytes moved, in the CLI and in full in `--report`'s `alloc_sites`.

## Plan

Split out of the allocation sites' quest ([kixel-ai/swole#59](https://github.com/kixel-ai/swole/pull/59)), whose sites come from Callgrind's call counts into glibc's allocator: Callgrind sees no call's arguments, so it cannot split bytes by site.

Recommendations for the implementer:

- Keep `sim`'s counts and fingerprints as they are: nothing that attributes bytes may run inside a counted process.
- Whatever counts bytes by site checks them against the allocation pass's `alloc_bytes` for a call no other thread ran beside, as the count sites check against `alloc_count`, and leaves out the sites that do not add up rather than failing the run.

## Waiting

- Maintainer: How should swole find the bytes each allocation site allocated, given that Callgrind's call counts carry no sizes?
  - Drop it (Recommended) - count sites already move with nearly every allocation regression and the per-benchmark `alloc_bytes` shows the rest; no consumer has hit a bytes-only regression yet
  - A DHAT pass beside sim's allocation pass - exact bytes per stack under Valgrind, at a second Valgrind run per benchmark, about doubling `sim`'s time
  - Unwind in the allocation interposer - bytes by site in every mode, but a backtrace taken in `malloc` can allocate or deadlock, and release builds keep no frame pointers
