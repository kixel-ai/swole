# [L] Audit build and CI cost

## Goal

Run the `cost` audit: `quest audit cost` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baseline: 2026-11-29, main at `8fb0079`.

- CI: one gating-free job, `check.yml`'s `check`, after each push to main on a hosted `ubuntu-24.04` runner: 155 s of `just ci` inside a 176 s run. That splits into about 37 s fetching the dev shell, 4 s clippy, 14 s building the tests, and the integration test binaries run one after another (`bench` 28.8 s, `inspect` 19.4 s, `run` 55.0 s). Push runs grew from about 108 s to 176 s between 2026-11-28 23:18 and 2026-11-29 20:46 UTC (20 push runs, plus 10 from pull requests before they stopped running CI). `release.yml` runs only on dispatch.
- Local, on the 32-core agent host at load 37 to 80, so compare only ratios: in interleaved runs, `just test` took 79 to 86 s through mbx with a warm cache and 209 to 235 s with plain cargo, the difference being the fixture builds the tests spawn, compiled cold in each test's own target directory. On a quiet host the gap is smaller: an earlier plain pass at unrecorded load timed the three binaries at about 24, 22 and 30 s. Through mbx, `bench`, `inspect` and `run` take about 24, 24 and 31 s. With plain cargo, a cold test build takes 13 s, clippy after it 11 s, and an incremental rebuild after one edit to `cargo-swole` takes 5 to 9 s. The slowest units are `cargo-swole`'s lib test (5.0 s), `object` (4.8 s) and `gimli` (3.3 s).
- Artifacts: the release `swole` and `cargo-swole` are the same 4.9 MB program under two names (3.8 MB text). The preloads they embed are `preload.so` 61 KB, `heap.so` 69 KB, `heap-threads.so` 12 KB and `threads.so` 5 KB.
- Rejected: caching the dev shell's Nix store on CI, and dropping `target/tmp`'s per-test directories from the cargo cache, which `scratch()` deletes at every run anyway. Both only speed up a free post-merge job that nothing waits on (37 s and at most the 6 s restore).
- Check first:
  - Whether the kixel.quest merge queue is live here (`.githooks/pre-push` is gone). Once it is, `check.yml` reruns the queue's `just ci` on the same tree, so delete it.
  - Whether `just test` runs through `swole test` yet (the [swole test epic](/quest/m1/test/README.md)'s last step). If it does, re-measure how much its parallel binaries and fused clippy saved.
  - Whether the dev shell's `cargo` is still mbx's shim (`nix develop --command command -v cargo`), and whether the fixture builds the tests spawn hit mbx's cache (the `mbx[cache]` line).

## Audit

- cost

## Scheduled

- 2026-12-06 - a week after the last run

## Required

- [m1](/quest/m1/README.md) - runs once per milestone
