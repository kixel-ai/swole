# [XS] Try and announce swole

## Goal

The maintainer has tried `swole` from crates.io on a real workspace and announced it, now that `swole`, `swole-macros`, and `cargo-swole` are published.

## Plan

Decided 2026-12-10 (maintainer, `/quest-plan`): ✅ move from `m1` to `m2` so this maintainer action stops blocking `m1` closure and `m2` audits, and update its stale `0.1.2` release reference (rejected: keeping in `m1`; deleting).

Decided 2026-12-17 (maintainer, /quest-run): ✅ hold announcement until a post-SwoleSim crates.io release ships (rejected: draft announcement now before release, drop). Verification of crates.io v0.2.0 hit `swole: valgrind is not on PATH` against the SwoleSim README and yanked `serde 1.0.229` in its lockfile.

Decided 2026-12-17 (maintainer, /quest-run): ✅ fold `quest/m2/promote-native-inspect.md` into this quest after AMD Ryzen 9 9950X AVX-512/IBS verification passed on `rind` (`aes128_gcm::rind[16KB]` printed function, source-line, and `vaesenc` disassembly shares labeled latency) and skip bare-metal Intel PEBS verification since `azure-x64` exposes no PMU and `windows` is Windows 11 (rejected: wait for bare-metal Intel Linux hardware, drop without folding).

Decided 2026-12-24 (maintainer, `/quest-plan`): ✅ gate announcement on the pre-announcement breaking harness/protocol quests ([sim-function-scoped-counting](https://github.com/kixel-ai/swole/pull/467), lazy throughput ([#469](https://github.com/kixel-ai/swole/pull/469)), [each-handoff-self-timed](https://github.com/kixel-ai/swole/pull/464), and [counter-max-units-const](https://github.com/kixel-ai/swole/pull/465)) so the cleaned-up API ships before announcing (rejected: leaving `## Required` unchanged and announcing before those breaking changes land; keeping `sample-defer-drop`, which was dropped after review showed guard deadlocks and allocation working-set bias).

Decided 2026-12-25 (maintainer, `/quest-plan`): ✅ also gate announcement on the three public storefront and harness-API polish quests ([registry-release-metadata](https://github.com/kixel-ai/swole/pull/466), [rustdoc-and-black-box](https://github.com/kixel-ai/swole/pull/474), and [runnable-demo-and-readme](https://github.com/kixel-ai/swole/pull/514)) so GitHub metadata, `Latest` release, `docs.rs/swole`, `swole::black_box`, and the runnable README demo are clean before announcing, while keeping the remaining DX/docs/benchmark/eval quests unblocked in `m2` (rejected: announcing with stale Valgrind GitHub metadata, a 2-sentence `docs.rs/swole` page, and a non-runnable README demo; gating announcement on every `m2` docs/eval quest).

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated reconciliation): ✅ add [swolesim-syscall-mem-safety](https://github.com/kixel-ai/swole/pull/462) (fixes guest `brk(u64::MAX)` memory unmapping and translator SIGSEGVs), [remap-cargo-registry](https://github.com/kixel-ai/swole/pull/470) (ships the single pre-announcement `sim` fingerprint shift alongside `sim-function-scoped-counting`), and [inline-filter-target-prune](https://github.com/kixel-ai/swole/pull/463) (`--filter` and fail-loud `harness = true`, now required by `agent-skill`) to `## Required` while preserving [#449](https://github.com/kixel-ai/swole/pull/449)'s decision to keep [inspect-iced-x86-disasm](https://github.com/kixel-ai/swole/pull/471) independent of announcement and keeping the remaining `m2` polish, benchmark, eval, and Nix quests unblocked (rejected: announcing with a known `brk(u64::MAX)` memory-safety bug or shifting `sim` fingerprints again right after announcement; overriding `#449`'s settled independence of `inspect-iced-x86-disasm`).

Decided 2026-12-26 (PR #482 review, W8-P6): ✅ gate announcement on the two pre-announcement breaking cleanup quests ([drop-unused-test-cross-and-time-warp](https://github.com/kixel-ai/swole/pull/492) and [collapse-harness-protocol-and-timer-window](https://github.com/kixel-ai/swole/pull/486)) so `--cross`/`--time-warp` removal, the timed `PROTOCOL` cleanup, and bench report schema v5 (`"timers"` removal) ship before announcing, while keeping the two internal cleanups (`split-preload-sources-and-simplify-build` and `collapse-test-cache-and-build-inputs`) unblocked (rejected: announcing before removing redundant `"timers"` JSON and unused test modes).

Decided 2026-12-28 (afk, /quest-afk): ✅ gate announcement on the five pre-announcement breaking anti-misuse quests ([sim-reject-constant-folded](https://github.com/kixel-ai/swole/pull/533), [bench-compile-time-guards](https://github.com/kixel-ai/swole/pull/532), [peak-type-and-counter-consistency](https://github.com/kixel-ai/swole/pull/531), [bench-honest-verdicts-and-clock-overhead](https://github.com/kixel-ai/swole/pull/535), and [sim-honest-comparison-verdicts](https://github.com/kixel-ai/swole/pull/534)), following the 2026-12-24 and 2026-12-26 policy so `Counter::max` removal (`swole::Peak`), compile-time `Future`/dual-throughput guards, constant-folded rejection, and report schema v4/v6 ship before announcing (rejected: leaving announcement unblocked before breaking public API/CLI/schema changes; gating only on harness API changes while breaking report schemas post-announcement).

Decided 2026-12-29 (maintainer, `/quest-plan` after 24h PR audit): ✅ gate announcement on the two pre-`v0.5.0` cleanup quests ([bench-verdict-and-clock-probe-fixes](https://github.com/kixel-ai/swole/pull/558) and [swolesim-boundary-and-release-gate](https://github.com/kixel-ai/swole/pull/557)) before publishing `swolesim` and `v0.5.0` (rejected: leaving announcement and `v0.5.0` unblocked; reverting `#522`; dropping).

Decided 2026-12-31 (orchestrator, `/quest-plan` after read-only bug hunt): ✅ gate publish-swolesim-initial and announcement on the remaining memory-safety, zygote, and cache-poisoning quests ([swolesim-zygote-and-lifecycle-safety](https://github.com/kixel-ai/swole/pull/600), [swolesim-guest-memory-and-syscall-safety](https://github.com/kixel-ai/swole/pull/587), and test-cache-and-sandbox-soundness), after `swolesim-jit-soundness-and-oracle` lands and following the 2026-12-25 and 2026-12-29 policy against releasing known memory-safety bugs, while keeping the remaining four `m2` hardening quests and `m3` unblocked (rejected: leaving `v0.5.0` and announcement unblocked; gating on all nine `m2` quests).

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit): ✅ refresh this quest after `v0.5.0` shipped ([#518](https://github.com/kixel-ai/swole/pull/518)) by pruning stale `v0.3.1`/protocol-3 downstream notes and gating public announcement on the four post-`v0.5.0` soundness, zygote-revert, and `inspect --json` schema-bump quests from [#623](https://github.com/kixel-ai/swole/pull/623) plus `swole.kixel.me` ([#621](https://github.com/kixel-ai/swole/pull/621)) and the resulting crates.io release (rejected: announcing `v0.5.0` before reverting the regressive zygote fork-server and landing the `inspect --json` `schema_version` `2 → 3` bump; leaving stale notes untouched).

The maintainer writes the announcement; agents leave copy as a stub. Notes on what to cover:

- What swole is: plain `#[bench]` functions measured two ways (`sim` for deterministic instruction/cycle/allocation counts on x86_64 and aarch64 Linux under SwoleSim, and `bench` for paired wall-clock timing on Linux, macOS, and Windows, with basic hardware counters on x86_64 and aarch64 glibc Linux when available), plus `inspect` (SwoleSim and `--native` PEBS/IBS line/assembly diffs).
- Landing page & docs: `swole.kixel.me` ([#621](https://github.com/kixel-ai/swole/pull/621)), `swole skill` for coding agents, and `docs/reference.md`.
- Install: `cargo binstall cargo-swole` (prebuilt, attested archives for glibc Linux and macOS on x86_64/aarch64 and x86_64 Windows) or `cargo install --locked cargo-swole`, and `cargo add --dev swole`; compatibility is governed by `SWOLE_PROTOCOL`.

## Required

- [revert-swolesim-zygote](/quest/m2/revert-swolesim-zygote.md) - remove regressive zygote fork-server before public announcement
- [x86-jit-and-fuzz-soundness](/quest/m2/x86-jit-and-fuzz-soundness.md) - close confirmed x86-64 JIT UB and fuzz blind spots before release
- [aarch64-translator-and-runtime-soundness](/quest/m2/aarch64-translator-and-runtime-soundness.md) - close confirmed AArch64 register-corruption and runtime soundness bugs before release
- [costs-api-schema-and-ci-fixes](/quest/m2/costs-api-schema-and-ci-fixes.md) - ship the breaking `inspect --json` `schema_version` `2 → 3` bump before public announcement

## Waiting

- Maintainer (action): once the `## Required` post-`v0.5.0` fixes and `swole.kixel.me` ([#621](https://github.com/kixel-ai/swole/pull/621)) land and ship in the next crates.io release, spot-check the README Quickstart and CLI/harness surface (`swole skill`, `--json`, direct `-p`, `--filter`, `swole inspect --native`) from crates.io, then write and post the combined announcement.
