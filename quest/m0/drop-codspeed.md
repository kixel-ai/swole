# [S] Drop CodSpeed compatibility

## Goal

swole runs only its own harness's benchmarks and programs that bracket theirs with Callgrind's client requests: it drops what it keeps for CodSpeed's crates and instrument hooks, `--cfg codspeed`, `CODSPEED_ISOLATED_BENCHMARK`, the `Metadata: ...` dump rule, and the `ADD_DESC` note, and its README, `docs/reference.md`, and the harness's README stop describing them.

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2, [kixel-ai/rust2#1031](https://github.com/kixel-ai/rust2/pull/1031)): ✅ no CodSpeed service, app, or code remains in any moq-dev or kixel-ai repository. This is swole's part of [rust2's CodSpeed epic](https://github.com/kixel-ai/rust2/blob/main/quest/m1/codspeed/README.md), moved here with the runner.

- A base before a consumer's rewrite still has only CodSpeed's benchmarks, which paired wall-clock timing against a base times as none today; once this lands, such a target prints Criterion's output, which swole reads as a target that lists no benchmark, so it still counts as none.
- Remove the reference to this quest from `docs/sim-backends.md` and keep the five-run cost scoped to the spike's historical measurements.
- Verified 2026-12-10: `moq-dev/moq`'s `quest/m9/bench-harness.md` is gone on `main`, and `codspeed-criterion-compat` and `criterion` are absent from `Cargo.lock` across `moq-dev/moq`, `kixel-ai/rind`, `moq-dev/kodecs`, and `moq-dev/moq.pro`, clearing the previous `moq-dev/moq` wait.
