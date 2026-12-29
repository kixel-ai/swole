# [M] Diagnose the 4% varint gap and fold the bench counter pass into the timed process

## Goal

Single-threaded Linux `swole bench` runs collect hardware performance counters from the already-warmed `SWOLE_TIME` process via a terminal `SWOLE_PROTOCOL` v4 `count <iterations>` command—eliminating a redundant setup, process launch, and teardown per benchmark—once the ~4% `varint` folded-vs-separate instruction count discrepancy from [docs/bench-execution-spike.md](/docs/bench-execution-spike.md) is explained and proven exact.

Non-goals: changing the public `#[bench]` source API, replacing `cp --` executable staging (rejected in `#542`), folding the separate heap interposer pass, blocking `v0.5.0` or [announce-swole](/quest/m2/announce-swole.md), or shipping folded counters if warm-vs-cold hardware counts turn out to be fundamentally biased or open disabled descriptors perturb timing.

## Plan

Decided 2026-12-29 (agent, under the maintainer's post-[#549](https://github.com/kixel-ai/swole/pull/549) directive to reconsider over-pruned compounding work and decide autonomously): ✅ pursue the folded `bench` counter pass from [#542](https://github.com/kixel-ai/swole/pull/542) (`49.8%` timed+counter subprocess reduction, `~21%` of the 9.4–9.6 s standalone run, and `8.7%` of the 60.23 s paired run on setup-heavy `moq` session; `46%` steady-state subprocess reduction on `rind` AES-GCM) gated on diagnosing the 4% `varint` discrepancy and proving zero descriptor perturbation first, landing post-`v0.5.0` via `SWOLE_PROTOCOL` 3→4 (unblocked from [announce-swole](/quest/m2/announce-swole.md), matching the 2026-12-28 policy). Bumping `SWOLE_PROTOCOL` cleanly to v4 with a `!` conventional-commit minor bump (`0.6.0`) is preferred over v3 runtime negotiation because `crates/swole/src/lib.rs:689-696`'s v3 `serve()` rejects every non-numeric stdin line and `AGENTS.md` favors clean pre-announcement protocol upgrades over negotiation shims (rejected: abandoning folded counters without diagnosing the 4% gap; shipping protocol v4 before explaining the gap or before `v0.5.0` publishes; adding v3 negotiation shims).

1. **Diagnose `#542`'s 4% `varint` folded-vs-separate discrepancy first:**
   - Reproduce the `moq` `varint` gap recorded in `docs/bench-execution-spike.md` (`5,220.7` separate vs `5,010.8` / `4,968.8` folded, referencing the `spike/bench-launch` tag at `6ef562c7`) and isolate the exact root cause: check the **960 KiB argument/environment launch padding & stack layout** (`SWOLE_TIME` carries 960 KiB padding while separate `SWOLE_COUNTERS` runs unpadded per `docs/reference.md:736`), iteration count/batching differences, `prctl` enable/disable boundaries, extra warmup calls, lazy PLT/glibc initialization, and descriptor inheritance.
   - **Hard soundness gate:** proceed to step 2 only if the discrepancy is a fixable bug or boundary mismatch that resolves to consistent counts between separate and folded passes AND an A/A descriptor-perturbation check with ≥20 paired runs on `varint` and `aes-gcm` confirms no systematic timing shift from holding open disabled perf descriptors during timing. If warm-vs-cold execution inherently shifts hardware counts in an unfixable way or open descriptors perturb timing, record the root-cause proof in `docs/bench-execution-spike.md` and stop without landing protocol v4.
2. **Implement `SWOLE_PROTOCOL` v4 terminal `count <iterations>` (`crates/swole`, `crates/cargo-swole`):**
   - Bump `SWOLE_PROTOCOL` from 3 to 4 (post-`v0.5.0`, using a `!` conventional-commit PR title for the `0.6.0` minor bump; no `#[bench]` source API change) and document the new `count <iterations>` command in `docs/reference.md`.
   - On Linux hosts with available perf counters, open disabled calling-thread perf descriptors on the single-threaded `SWOLE_TIME` process (`bench/`), verify every descriptor reads strictly `0` before the terminal `count <iterations>` sample begins (failing loud on any counter leak during timing), and emit the standard `swole counted` record after timing settles.
   - Keep late-thread and every-thread handling fail-closed: if `Activity::ran_since` observes another thread during `count <iterations>`, discard the calling-thread-only count and fall back cleanly to the existing separate every-thread (`SWOLE_INHERIT=1`) pass. Keep multi-threaded benchmarks, non-Linux hosts, and hosts without perf counters on their existing paths unchanged.
   - Ensure clean interaction with recorded `Counter`/`Peak` readings (resetting around the terminal count without double-reporting) and the separate heap interposer pass.
3. **Validate:**
   - Add unit and integration tests covering protocol v4 `count <iterations>`, zero-before-count leak refusal, late-worker thread fallback to every-thread counting, recorded counter isolation, and counter agreement against separate counting.
   - Run `just ci` in `nix develop`.

## Hosts

- linux
- x86_64

## Required

- [Publish swolesim's initial crates.io release](/quest/m2/publish-swolesim-initial.md) - ensures `v0.5.0` ships before `SWOLE_PROTOCOL` v4 lands in `crates/swole`
- [Split crates/cargo-swole/src/bench.rs into focused submodules](/quest/m2/split-bench-module.md) - decomposes `bench.rs` (after pre-`v0.5.0` fixes) ahead of protocol v4 process orchestration changes

## Related

- [Fix bench clock-overhead probe and verdict edge cases](/quest/m2/bench-verdict-and-clock-probe-fixes.md) - transitively required before `split-bench-module` and `publish-swolesim-initial`
