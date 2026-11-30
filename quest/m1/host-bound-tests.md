# [S] Keep a short threaded benchmark's native count within its bound of Valgrind's

## Goal

`counts_with_perf_counters_what_valgrind_does` in `crates/cargo-swole/tests/run.rs` holds on every host with perf counters, not only by the margin a given build happens to leave.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#74](https://github.com/kixel-ai/swole/pull/74)): ✅ keep this follow-up (rejected: drop).

- The test's other failure, the environment hash on a host that sets `DEBUGINFOD_URLS`, is fixed by https://github.com/kixel-ai/swole/pull/87: Valgrind ran the host's `debuginfod-find` under the preload.
- At `8fb0079` on fedora `spawned[1000]` counted 12531 natively against 13034 under Valgrind (0.961 against the 0.97 to 1.03 bound). [#67](https://github.com/kixel-ai/swole/pull/67) moved Valgrind's count by 229 instructions (native by 36) and the test passes now at 12495 against 12805 (0.976), so the failure is latent, not fixed.
- The 229 sit in glibc's malloc (`_int_malloc`, `__libc_malloc2`, `unlink_chunk`) in the thread's first allocations, which branch on the heap's layout, and Valgrind lays the heap out differently from the hardware's run and from each build. Thread start is about a quarter of this 1000-spin call, so it alone moves the ratio by 2 to 4%.
- Neither bracket covers different work in the two modes, so swole's code is not wrong; the bound's premise is, for a call this short. Closing it changes the test's requirement (a longer spin, a bound in instructions, or comparing only the spins), which is a maintainer's choice.

## Waiting

- Maintainer: how should the test hold `spawned[1000]` robustly, its native and Valgrind counts differing by the thread start's allocator work, 2 to 4% of its count, which no bracket can remove
  - Spin 10_000 instead of 1000 in the fixture (Recommended) - thread start falls under 1% of the call and the 3% bound holds with margin
  - Bound the gap in instructions, as the single-threaded counts are - keeps the 1000 case, but is a looser premise for the 100_000 one
  - Drop `spawned[1000]` from the comparison - loses the one short threaded case

## Hosts

- linux - the failures reproduce on fedora, an AMD IBS host
