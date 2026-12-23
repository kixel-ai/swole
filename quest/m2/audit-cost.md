# [L] Audit build and CI cost

## Goal

The merge gate, tests, builds, and shipped binaries each earn their cost, with regressions since the baseline below fixed or added as follow-ups. Compare like with like against that baseline (CI job timings, per-test and per-crate build times, incremental edit-to-signal latency, and artifact sizes), vetting each speedup or regression with `quest context perf`, and record the new baseline and rejected approaches here for the next run.

## Plan

Baseline: 2026-11-29, main at `8fb0079`.

- CI: one gating-free job, `check.yml`'s `check`, after each push to main on a hosted `ubuntu-24.04` runner: 155 s of `just ci`, dev shell fetch included, inside a 176 s run. That splits into about 31 s fetching the dev shell, 4.3 s clippy, 0.9 s for the other lints, 13.7 s building the tests, 0.7 s of unit tests, the integration test binaries one after another (`bench` 28.8 s, `inspect` 19.4 s, `run` 55.0 s), and 0.5 s of doc tests. Since [kixel-ai/swole#332](https://github.com/kixel-ai/swole/pull/332) those binaries are one `integration` binary whose modules' tests interleave, so compare only the whole integration run. Push runs grew from about 108 s to 176 s between 2026-11-28 23:18 and 2026-11-29 20:46 UTC (20 push runs, plus 10 from pull requests before they stopped running CI). `release.yml` runs only on dispatch.
- Local, on the 32-core agent host at load 37 to 80, so compare only ratios: in interleaved runs, `just test` took 79 to 86 s through mbx with a warm cache and 209 to 235 s with plain cargo, the difference being the fixture builds the tests spawn: the shared `*-target` directories under `target/tmp` persist, but the tests that build in their own scratch directory (`inspect`, `time-paired`, `time-select`, `unified-*`, `thread-watch`) compile cold every run. On a quiet host the gap is smaller: an earlier plain pass at unrecorded load timed the three binaries at about 24, 22 and 30 s. Through mbx, `bench`, `inspect` and `run` take about 24, 24 and 31 s. With plain cargo, a cold test build takes 13 s, clippy after it 11 s, and an incremental rebuild after one edit to `cargo-swole` takes 5 to 9 s. The slowest units are `cargo-swole`'s lib test (5.0 s), `object` (4.8 s) and `gimli` (3.3 s).
- Artifacts: the release `swole` and `cargo-swole` are the same 4.9 MB program under two names (3.8 MB text). The preloads they embed were then `preload.so` 61 KB, `heap.so` 69 KB, `heap-threads.so` 12 KB and `threads.so` 5 KB; [kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343) drops `preload.so` and `heap.so`'s `sim` variants.
- Rejected: caching the dev shell's Nix store on CI, and dropping `target/tmp`'s scratch directories from the cargo cache, which `scratch()` deletes at every run anyway (the shared `*-target` directories are worth keeping). Both only speed up a free post-merge job that nothing waits on (about 31 s, and at most the 6 s restore).
- Check first:
  - CI jobs now: Linux `just ci` runs only in the merge queue (`queue-build.yml`, through mbx on the self-hosted `public` runner), and `check.yml` keeps the macOS and Windows checks after each push. The baseline's `check` job is gone, so time the queue run as the new Linux baseline.
  - Re-measure how much [ci-clippy-fusion](https://github.com/kixel-ai/swole/pull/302)'s fused clippy and ci-collapse-targets ([kixel-ai/swole#332](https://github.com/kixel-ai/swole/pull/332))'s dropped wrapper test links saved. `just test` stays on plain `cargo test` rather than `swole test`, since swole's own integration tests spawn `cargo`, `git`, and Valgrind and time the real clock, so would need `--no-sandbox --real-time` (decided 2026-12-12 by the maintainer in `/quest-run`, recorded in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)'s `## Decisions`).
  - Whether the dev shell's `cargo` is still mbx's shim (`nix develop --command bash -c 'command -v cargo'`), and whether the fixture builds the tests spawn hit mbx's cache (the `mbx[cache]` line). Local `just ci` builds through mbx while `check.yml` uses plain cargo, so a failure only one of them shows points there.

## Role

- advice

## Scheduled

- 2026-12-06 - a week after the last run
