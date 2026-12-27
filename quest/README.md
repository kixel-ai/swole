# swole: configless Rust benchmarking

## Goal

`swole` (`kixel-ai/swole`) is a configless Rust benchmark tool (`swole` harness + `cargo-swole` CLI) whose single compiled binary serves two core roles: `swole sim` for deterministic cross-host merge gating with simulated cycles and per-function attribution (replacing CodSpeed, counted under SwoleSim, swole's own x86_64 translator), and `swole bench` for paired hardware validation with basic hardware counters, alongside `swole inspect` (SwoleSim and `--native` PEBS/IBS line/assembly attribution), published on crates.io.

Non-goals: per-benchmark configuration knobs; delaying `moq`'s and `rind`'s CodSpeed removal; chasing cross-host bit-exactness in `bench` (`sim` alone owns cross-host exact repeatability); full randomized stack/env layout across paired samples (Mytkowicz/Stabilizer); a macOS `kpc` privileged helper; Windows ETW counters or DLL heap injection; privileged `tracefs` off-CPU/syscall tracing or whole-socket uncore/RAPL energy; or keeping `swole quick` as a separate third mode.

## Plan

Decided 2026-11-25 (maintainer, `/quest-plan` in kixel-ai/rust2):

- ✅ Goal: configless, standalone-branded Rust benchmark tool with deterministic simulation (replacing CodSpeed) and native full-counter benchmarking probing the host once at setup, plus per-function attribution (rejected: keeping `rust2-bench` name; incremental upgrades over `run`/`--perf`/`time`; dropping).
- ✅ Name: `swole` with `swole` (tiny harness lib + `swole-macros`) and `cargo-swole` (CLI runner shipping `swole` and `cargo-swole`), published to crates.io (rejected: `gains`, `barpath`, `tonnage`, `deadlift`; single combined crate; no crates.io publish).
- ✅ Repository: split into public `MIT OR Apache-2.0` `kixel-ai/swole` right after [kixel-ai/rust2#1033](https://github.com/kixel-ai/rust2/pull/1033) merges (rejected: keeping in `rust2`; creating before it; `GPL-3.0-only`).
- ✅ Three modes on one compiled binary: `swole quick [<base>]` (1× native single-shot perf + heap allocs, host-fingerprinted), `swole sim [<base>]` (Valgrind Callgrind + cache/branch cycle simulation + per-function attribution, CodSpeed replacement, reserving exact repeatability for workloads that demonstrate it and reporting repeat-run spread for threaded or unverified cases), and `swole bench [<base>]` (paired multi-iteration native + all probed host counters), plus an m1 research spike on faster deterministic simulation (QEMU TCG / DynamoRIO) (rejected: 3 modes without the m1 fast-sim spike; 2 modes where `quick` defaults to Valgrind with `--native`).
- ✅ Scope in this epic: capability probe + `CAP_PERFMON` + L2/L1 perf + OS `rusage`, `preload` heap allocation counters, Callgrind per-function attribution, deterministic simulated cycles in `sim`, L0 uncore/RAPL energy + L-1 off-CPU/futex/IBS-PEBS, exclusive cores for `bench`, and first publish to crates.io.
- ✅ Deferred to m1: scaling/complexity detection (shipped), learned A/A noise floors (shipped), and faster simulation spike.
- ✅ Dropped: Git-diff benchmark selection, since a run builds every bench binary anyway (decided 2026-11-29 after closing [kixel-ai/swole#58](https://github.com/kixel-ai/swole/pull/58)); randomized stack/env layout across paired samples (Mytkowicz/Stabilizer) and macOS `kpc` privileged helper.

m0: `moq` and `rind` are the named consumers, and neither blocks its CodSpeed removal on these upgrades beyond the repository move. (rust2 numbered these milestones m2 and m3; here they are m0 and m1.)

Decided 2026-11-25 (maintainer, [kixel-ai/rust2#1041](https://github.com/kixel-ai/rust2/pull/1041)): ✅ swole moves from `kixel-ai/rust2`'s `bench/runner/` to this repository, keeping its history, filtered to the runner's and these quests' paths, with bare `#N` references rewritten to `kixel-ai/rust2#N`.

Decided 2026-11-26 (maintainer, `/quest-plan` while taking over [kixel-ai/swole#5](https://github.com/kixel-ai/swole/pull/5)):

- ✅ Clarify the root goal and `AGENTS.md` around the three-role model (`quick` local whole-workspace spot-check, `sim` deterministic merge gate, `bench` paired hardware validation + active root-cause diagnosis) with `sim` alone owning cross-host bit-exactness (rejected: keeping current goal with `quick` pursuing exactness; dropping).
- ✅ Drop `quick-accuracy` (1-in-40M interrupt subtraction in `quick`) and expand threaded inherited counters to both `quick` and `bench` so `swole quick` runs whole workspaces without failing on threaded/async benches (rejected: deferring `quick-accuracy` to m1; keeping PR #5's follow-ups as written).
- ✅ Split `deep-perf` into three quests: native attribution and off-CPU/futex contention stayed in m0, while uncore/RAPL energy was initially deferred (and dropped on 2026-12-10 alongside `offcpu` and `bench` `profile.rs`, below) (rejected: keeping all three in m0; keeping `deep-perf` combined).
- ✅ Plan new m0 capabilities: derived diagnostics & bottleneck summary (done), hot-loop inspect mode + function `.text` size (done), optional `#[bench]` throughput + `--report` schema version before 0.1.0 (done), and a self-hosted PMU CI runner (deleted 2026-11-27, below). Plan warm-worktree local bisect (done) and adaptive `bench` stopping (done) in m1 (rejected: tail latency `p50`/`p95`/`p99` + `/proc/self/io` counters for now).

Decided 2026-11-27 (maintainer, `/quest-run`): ✅ delete the self-hosted PMU CI runner quest (rejected: provisioning a `swole-ci` self-hosted runner). Public repositories run no PR checks, since agents run them locally; the only synchronous gate is kixel.quest's self-hosted merge queue, and GitHub-hosted runners serve async work such as nightlies and releases.

Decided 2026-11-27 (maintainer, `/quest-plan` in `kixel-ai/rust2`): ✅ add `swole test` (done, [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)), a configless deterministic Rust test runner replacing `cargo nextest` and `rust2-watchdog` (closing [kixel-ai/rust2#1079](https://github.com/kixel-ai/rust2/pull/1079)), to `m1` so it does not delay `m0`'s `0.1.0` publish or CodSpeed removal (rejected: narrower runner-only scope; dropping). `crates/swole` stays benchmark-only and benchmark `preload.so` fingerprints stay untouched.

Updated 2026-12-10 ([kixel-ai/swole#298](https://github.com/kixel-ai/swole/pull/298)): promoted `quest/m1/test/` to `quest/m0/test/` so `swole test` (`elf-digest`, `build-profile`, `check`, `all-targets`, `fail-fast`) ships quickly as the immediate Rust test-cache bridge until `vango` (`kixel-ai/rust2` `m2`, tracked in retire-swole-test) takes over test execution.

Decided 2026-12-12 (maintainer, `/quest-run`, closing the `swole test` epic in [kixel-ai/swole#325](https://github.com/kixel-ai/swole/pull/325)): ✅ keep swole's own `just test` and `check.yml`'s `macos` job on plain `cargo test` (its integration tests would need `--no-sandbox --real-time`, and [ci-clippy-fusion](https://github.com/kixel-ai/swole/pull/302) and ci-collapse-targets ([kixel-ai/swole#332](https://github.com/kixel-ai/swole/pull/332)) own those speedups), add no follow-up to announce `swole test` (a bridge retire-swole-test removes, which [announce-swole](/quest/m2/announce-swole.md) excludes), and track downstream adoption in moq-dev/moq's `quest/0.22.0/swole-test-rollout.md`, [kixel-ai/rind#1864](https://github.com/kixel-ai/rind/issues/1864), and [kixel-ai/rust2#1685](https://github.com/kixel-ai/rust2/issues/1685) (rejected: switching `just test` onto `swole test`; a `Maintainer (action):` announce follow-up).

Decided 2026-12-26 (maintainer): ✅ drop `quest/m2/retire-swole-test.md` because `kixel-ai/rust2` (and `vango test`) is archived and being retired; keep `swole test` / `swole check` active with no scheduled retirement quest and remove the `quest` label from [kixel-ai/swole#294](https://github.com/kixel-ai/swole/issues/294) (superseding the 2026-12-10 decision to track `vango`-triggered retirement in `m2`).

Decided 2026-12-26 (maintainer): ✅ drop all recurring audit quests (`quest/m3/audit-code.md`, `quest/m3/audit-cost.md`, `quest/m3/audit-deps.md`, `quest/m3/audit-docs.md`, `quest/m3/audit-instructions.md`) and the empty `quest/m3/` milestone as part of retiring recurring audits across Quest repositories.

Decided 2026-11-28 (maintainer, `/quest-run`, from what [moq-dev/moq#9854](https://github.com/moq-dev/moq/pull/9854)'s move from Criterion lost): ✅ plan the heap a call still holds when it returns (`retained_bytes`) and counts a benchmark records itself (`swole::Counter`) in m0 (rejected: a `swole::untimed` region inside a call, which only moq-json `window::push` wanted and which `sim` cannot exclude exactly).

Decided 2026-12-01 (maintainer, `/quest-plan`): ✅ add native Windows `bench` to m1 (landed by [#244](https://github.com/kixel-ai/swole/pull/244)): wall clock and process usage, hardware counters through ETW when elevated, and heap allocations through an injected DLL, while `quick`, `sim`, and `swole test` fail on Windows naming what they need (rejected: WSL; macOS-level `bench` parity alone; dropping Windows).

Decided 2026-12-01 (maintainer, `/quest-import`):

- ✅ Reaffirm rejecting `swole::untimed` ([kixel-ai/swole#97](https://github.com/kixel-ai/swole/issues/97), closed as not planned): excluding an inline closure inside a measured call has heavy cross-pass costs across Callgrind (cache/branch warming still perturbs simulated cycles and `TOGGLE_COLLECT` is process-wide), native perf passes (two `prctl` syscalls per toggle, TLS active-meter state on the hot path, and conflicts with `offcpu.rs`'s window-count invariant), heap tracking (new pause/resume hooks across Linux, macOS, and Windows plus `live`-byte underflow), and harness size in `crates/swole` (rejected: adding `swole::untimed` with documented exactness limits).
- ✅ Drop multi-benchmark bisect in one commit walk ([kixel-ai/swole#107](https://github.com/kixel-ai/swole/issues/107), closed as not planned): premature complexity ahead of `moq`'s m3 batch-count work; revisit only if bisecting benchmarks one at a time proves to be a real bottleneck in practice (rejected: adding per-benchmark interval scheduling and partial-failure reporting to `bisect.rs` now).

Decided 2026-12-03 (maintainer, `/quest-plan`):

- ✅ Track parallel `sim` `ETXTBSY` ([kixel-ai/swole#178](https://github.com/kixel-ai/swole/issues/178)) as an `m0` release blocker in `sim-copy-etxtbsy` (rejected: deferring to `m1`).
- ✅ Add agent-profiling (done) in `m1`: standalone `sim` hot functions + caller edges + one-line-a-benchmark stdout triage (capped at the 50 costliest benchmarks on large suites), Valgrind-under-listing + `hidden_cpu_features` + `skipped_by_valgrind` reporting, `sites::checked` root-cause fix (its planned `unmatched_alloc_sites` fallback later dropped by the maintainer on [#183](https://github.com/kixel-ai/swole/pull/183)), and read-only `swole doctor` (text + `--json`, closing [kixel-ai/swole#160](https://github.com/kixel-ai/swole/issues/160)) + degraded-host hints in `--report` (the `findings`, `alloc_profile` histograms, `bench` `cycles:pp` sampling, and `tracefs` syscall summary pieces were later dropped on 2026-12-10 in the prune epic ([#345](https://github.com/kixel-ai/swole/pull/345))).
- ✅ Add confidence-reports in `m1`: `--report` + culprit attribution on `swole bisect` and the release-ledger spike landed; `swole report` (`unified-report.md`) and `swole bisect` were later dropped on 2026-12-10 in the prune epic ([#345](https://github.com/kixel-ai/swole/pull/345)).
- ✅ Add readme-ai-first (done, [docs/reference.md](/docs/reference.md) and [docs/agent-workflow.md](/docs/agent-workflow.md)) (splitting `README.md`'s deep spec into `docs/reference.md`, focusing `README.md` on visual polish with minimal prose, and shipping `docs/agent-workflow.md`) and inspect-native-spike (done, [docs/native-inspect.md](/docs/native-inspect.md)) (evaluating PEBS/IBS `swole inspect --native`) in `m1` (rejected: keeping the monolithic `README.md`; leaving README marketing as rough stubs; skipping the native inspect spike).

Decided 2026-12-04 (maintainer, [kixel-ai/swole#182](https://github.com/kixel-ai/swole/pull/182#issuecomment-7416716278)):

- ✅ Fix `sim-copy-etxtbsy` with per-job launches whose copies a `cp` child process writes, so swole never holds a writable descriptor a sibling's fork could inherit, keeping `/tmp` use bounded by `--jobs` (rejected: pre-staging every launch before workers start, as that quest's plan said).

Decided 2026-12-04 (maintainer, [kixel-ai/swole#193](https://github.com/kixel-ai/swole/pull/193#issuecomment-7416889549)):

- ✅ Ship `swole inspect --native` cycles-only, with line and instruction views, Intel PEBS first in [kixel-ai/swole#210](https://github.com/kixel-ai/swole/issues/210) and AMD after repeated latency-weighted runs in [kixel-ai/swole#211](https://github.com/kixel-ai/swole/issues/211); no miss events in v1 (rejected: shipping with miss events; dropping native inspect).
