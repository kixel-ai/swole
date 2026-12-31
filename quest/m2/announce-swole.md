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

Decided 2026-12-31 (orchestrator, `/quest-plan` after read-only bug hunt): ✅ gate [publish-swolesim-initial](/quest/m2/publish-swolesim-initial.md) and announcement on the five UB, memory-safety, zygote, and cache-poisoning quests ([preload-heap-and-atfork-soundness](/quest/m2/preload-heap-and-atfork-soundness.md), [swolesim-jit-soundness-and-oracle](/quest/m2/swolesim-jit-soundness-and-oracle.md), [swolesim-zygote-and-lifecycle-safety](/quest/m2/swolesim-zygote-and-lifecycle-safety.md), [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md), and [test-cache-and-sandbox-soundness](/quest/m2/test-cache-and-sandbox-soundness.md)), following the 2026-12-25 and 2026-12-29 policy against releasing known memory-safety bugs, while keeping the remaining four `m2` hardening quests and `m3` unblocked (rejected: leaving `v0.5.0` and announcement unblocked; gating on all nine `m2` quests).

When upgrading downstream pins after the protocol 3 release, move `push` in
`moq/rs/moq-json/benches/window.rs` to `each`. Add `self_timed` and consume `Iterations`
in moq (`kuic`, `kuic-sock`, `kio`, `moq-uring`, `moq-relay`), rind (`rustls.rs`),
and rattle2 (`threads.rs`). In `edge/benches/wall.rs`, also return the total duration
instead of a quantile.

Verified 2026-12-23 against the published `v0.3.1` on x86_64 Linux:

- `cargo binstall --disable-strategies compile cargo-swole@0.3.1` installed `swole` and `cargo-swole` from the release archive without compiling, both print `swole 0.3.1` for `--version` and `-V`, and a dry run resolved the x86_64 Windows archive.
- `cargo install --locked cargo-swole --version 0.3.1` built and printed `swole 0.3.1`.
- The README quickstart passed in a new crate: two `swole sim` runs printed identical output, and `swole bench` and `swole doctor` succeeded.
- `swole sim -- -p kio` on `moq` (`d2118f7454`, harness pinned to Git revision `0cc50d407c`, not the crates.io `0.2.0`) ran twice: all 84 exact benchmarks repeated identically, and the 51 threaded ones were sampled (`~`), as documented.
- `gh attestation verify <archive> --repo kixel-ai/swole --signer-repo kixel-ai/crabx` passed; it fails without `--signer-repo`, since crabx's workflow signs the archives.

The maintainer writes the announcement; agents leave copy as a stub. Notes on what to cover:

- What swole is: plain `#[bench]` functions measured two ways (`sim` for deterministic instruction/cycle counts and `bench` for paired wall-clock timing with basic hardware counters), plus `inspect` (SwoleSim and `--native` PEBS/IBS line/assembly diffs).
- Install: `cargo install --locked cargo-swole`, and `cargo add --dev swole`; compatibility is governed by `SWOLE_PROTOCOL` (only breaking wire changes require upgrading both together).
- Prebuilt, attested binaries (`cargo binstall cargo-swole` or crabx) for glibc Linux and macOS (x86_64 and aarch64) and x86_64 Windows (`cargo binstall` finds them from `v0.3.1`, whose release PR is [kixel-ai/swole#433](https://github.com/kixel-ai/swole/pull/433)).

## Required

- [preload-heap-and-atfork-soundness](/quest/m2/preload-heap-and-atfork-soundness.md) - fix preload data-race UB, torn-table `fork()` UB, `Table::insert` corruption, and `bootstrap()` overflow before announcing
- [swolesim-jit-soundness-and-oracle](/quest/m2/swolesim-jit-soundness-and-oracle.md) - fix x86-64 JIT miscompilation, panics, and XSAVE/FPU-env determinism leaks before announcing
- [swolesim-zygote-and-lifecycle-safety](/quest/m2/swolesim-zygote-and-lifecycle-safety.md) - fix `#574` zygote `EINTR`/`SIGCHLD`/`dup2`/fd-0/hybrid-CPU bugs and stale ELF hook lifecycle before announcing
- [swolesim-guest-memory-and-syscall-safety](/quest/m2/swolesim-guest-memory-and-syscall-safety.md) - eliminate guest-triggerable host SIGSEGVs, translator memory corruption, and `MADV_DONTFORK` desync before announcing
- [test-cache-and-sandbox-soundness](/quest/m2/test-cache-and-sandbox-soundness.md) - close `swole test` cache-poisoning, allowlist-bypass, and secret-keying bugs before announcing

## Waiting

- Maintainer (action): once the pre-announcement changes above ship in a crates.io release, spot-check the README Quickstart and the new CLI and harness surface (`swole skill`, `--json`, direct `-p`, `--filter`). Write and post the combined announcement (including `swole inspect --native` promotion notes). Baseline crates.io `v0.3.1` `cargo install`, `cargo binstall`, and `moq` `swole sim` verification already passed.
