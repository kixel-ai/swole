# [M] Spike SwoleSim zygote fork-server and trace simulator fast path

## Goal

Determine with measured wall-time, memory, and bit-exact repeatability evidence on real `moq` and `rind` benchmark suites whether (1) a per-binary SwoleSim zygote/fork-server that preserves the uninstrumented code cache across copy-on-write forks and (2) hot-loop specialization of `sim.rs`'s trace walk deliver a compelling `swole sim` speedup without persistent result caches, fingerprint shifts, or `#[bench]` API changes.

Non-goals: shipping production rewrites in `crates/swolesim/` or `crates/cargo-swole/` yet, splitting `dispatch.rs`'s `try_syscall` before the verdict lands, adding a persistent `sim` result cache, changing the `#[bench]` Rust source API, or gating [announce-swole](/quest/m2/announce-swole.md).

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ Run a measured spike first on `moq` and `rind` (matching [docs/sim-backends.md](/docs/sim-backends.md) and [docs/native-inspect.md](/docs/native-inspect.md)) before committing to a production rewrite, keeping [announce-swole](/quest/m2/announce-swole.md) unblocked (rejected: jumping straight to a production rewrite; gating announcement on the spike).
- ✅ Allow evaluating a minimal `SWOLE_PROTOCOL` v4 zygote barrier alongside a strictly SwoleSim-side interception while keeping the public `#[bench]` source API untouched (rejected: strictly forbidding any wire-protocol change during the spike).
- ✅ Defer structural splits such as breaking up `dispatch.rs`'s 1,146-line `try_syscall` until the spike verdict lands (rejected: splitting `dispatch.rs` in parallel before knowing what the rewrite touches).

Why spike this:

- Today `swole sim` spawns one cold SwoleSim worker per benchmark case, staging a fresh `/tmp/swole-<hex>` hardlink/copy and `.lib/` symlink tree (`crates/cargo-swole/src/lib.rs`), running `ld.so`, and re-translating every executed block from scratch. [docs/sim-backends.md](/docs/sim-backends.md) showed that translation dominates short benchmark processes: `rind`'s processes take 127–160 ms each and translate ~47,000 blocks (mostly `aws-lc`'s and `rustls`'s setup), while small fixture/`moq` processes take 8.9–20.6 ms total.
- On long instrumented runs, `sim.rs`'s `Walk::block` runs `Sim::enter`, updates 5 `shadow.total` counters, and loops `info.lines` on every block execution even inside tight intra-function loops (~1.8 ns/trace entry; ~0.9 s of `bzip2`'s 1.45 s).

Spike plan (prototype kept off `main` at a `spike/swolesim-zygote` Git tag, targeting `crates/swolesim/` once [extract-swolesim-crate](/quest/m2/extract-swolesim-crate.md) lands, or `crates/cargo-swole/src/swolesim/` before it):

1. **Measure pre- vs. post-barrier translation cost first, then prototype reuse:**
   - Before building a fork-server, instrument SwoleSim to split translated block counts and wall time on multi-case `moq` and `rind` binaries into: (i) process launch + `ld.so`/libc/`std`/`inventory` startup before case dispatch, (ii) per-case `setup` and uncounted warmup, and (iii) the measured call.
   - If pre-barrier startup is a major share on multi-case binaries, prototype a **per-binary zygote/fork-server** that boots one worker up to the pre-case barrier, forks one COW child per selected case while keeping the already-translated uninstrumented code cache across fork (unlike guest `fork()`), resets guest `vpid`/`clock`/`rng`/trace state, and reuses one staged `/tmp` launch directory per binary—comparing (a) strictly SwoleSim-side interception vs. (b) a minimal `SWOLE_PROTOCOL` v4 zygote barrier.
   - If most re-translated blocks sit *after* the pre-case barrier (inside shared crate setup like `aws-lc`/`rustls`), either pivot the prototype to **sharing uninstrumented translations made during case setup across cases** of the same binary (within one `sim` run, never persisted on disk) or record a no-go for pure pre-case forking.
   - Verify whether parallel COW children / shared translations scale cleanly across `--jobs` and stay safe under multithreaded, self-modifying/JIT, or `fork`/`execve` benchmarks.
2. **Trace simulator fast path (`sim.rs`):**
   - Measure skipping `Sim::enter` when `!place.entry && prev_flow == Flow::Other`, deferring `shadow.total` static updates to call/return boundaries (or deriving from `runs`), and faster L1/LL set lookup (e.g., MRU-2 or SIMD/unrolled way scan) while preserving exact Cachegrind-model miss and branch counts.
3. **Measure and verify on real workloads:**
   - Workloads: `crates/swole/benches/fixture.rs`, multi-case `moq` binaries (e.g., `moq-json` `codec`, `kio`), multi-case `rind` binaries (e.g., `rustls`, `sha2`/`rsa_priv`), and a long instrumented workload (`bzip2 -9` or heavy `moq` case).
   - **Go/no-go criteria:** (i) **bit-exact** match on all 13 events, heap totals (`alloc_count`, `alloc_bytes`, `peak_bytes`, `retained_bytes`, `setup_bytes`), allocation sites, and function/caller costs against current `SwoleSim v5` across fresh runs and different case subsets/orders; (ii) clear end-to-end wall-time speedup (target ≥2× on 20+ case binaries for zygote, measurable reduction on long instrumented runs for `sim.rs`) with bounded RSS; (iii) clean handling of `SWOLE_PROTOCOL` trade-offs and `--program` compatibility.
4. **Record verdict:** Append measured tables, memory overhead, edge cases, and a clear go/no-go recommendation to [docs/sim-backends.md](/docs/sim-backends.md) (keep throwaway code off `main`, tagged `spike/swolesim-zygote`).

## Hosts

- linux - SwoleSim runs on x86_64 Linux
- x86_64 - SwoleSim translates x86_64 binaries

## Related

- [Extract swolesim into its own workspace crate](/quest/m2/extract-swolesim-crate.md) - production follow-up lands inside `crates/swolesim/`
- [Try and announce swole](/quest/m2/announce-swole.md) - stays unblocked by this spike
