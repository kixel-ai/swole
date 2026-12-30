# [M] Reuse translated startup code in SwoleSim with a pre-case zygote fork-server

## Goal

Multi-case Cargo harness targets running under `swole sim` translate their ELF loader, libc, and Rust runtime startup once per target up to the `SWOLE_BENCH` lookup barrier and fork per-case workers with private code caches—cutting `sim` wall time on multi-case single-threaded suites (such as `rind`'s `sha2` and `moq`'s `codec`) while preserving bit-exact counts, heap totals, allocation sites, hot functions, `env` hashes, and fingerprints with zero `SWOLE_PROTOCOL` or `#[bench]` changes, once default-`--jobs` scaling clears the Step-1 go/no-go gate.

Non-goals: changing `SWOLE_PROTOCOL` or the `#[bench]` source API, running `--program` or single-case targets through the zygote, mixing zygote and fresh-worker samples on threaded rows, sharing emulated reactor descriptors across `fork`, or adding `sim.rs` trace-walk micro-optimizations (rejected by [docs/sim-backends.md](/docs/sim-backends.md)).

## Plan

Decided 2026-12-29 (agent, under the maintainer's post-[#549](https://github.com/kixel-ai/swole/pull/549) directive to reconsider over-pruned compounding work and decide autonomously): ✅ pursue the pre-case SwoleSim zygote fork-server from [#538](https://github.com/kixel-ai/swole/pull/538)'s prototype (`118/118` single-threaded bit-exact parity; `--jobs 1` speedups `2.3×` fixture, `3.1×` SHA-256, `1.41×` `moq-json/codec`, `1.15×` `rind` TLS; `--jobs 4` speedups `1.62×` fixture `0.289s → 0.178s`, `1.96×` SHA-256 `1.018s → 0.519s`, `1.18×` `moq-json/codec` `1.000s → 0.845s`, `1.05×` `rind` TLS `3.460s → 3.307s`) via SwoleSim-side `getenv("SWOLE_BENCH")` interception, hard-gated in Step 1 on measuring default `--jobs` on `moq` and `rind` (including threaded-heavy `kio`) before landing production fork-server plumbing (rejected: skipping the zygote without measuring default `--jobs`; shipping production fork-server code without a default-`--jobs` gate; adding a `SWOLE_PROTOCOL` v4 barrier message).

Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ defer to `m3` behind `m2`'s `v0.5.0` release, live fixes, soundness proofs, and AVX-512 work while keeping the Step-1 default-`--jobs` go/no-go gate (rejected: dropping this quest; keeping it in `m2`).

1. **Measure default `--jobs` scaling and check the go/no-go gate first:**
   - Using the archived `spike/swolesim-zygote` prototype, measure alternating fork-off vs fork-on wall time at **default `--jobs`** (alongside `--jobs 1` and `--jobs 4`) on `swole` fixture, `rind` SHA-256, `moq-json/codec`, `rind` TLS, and a threaded-heavy target (`moq`'s `kio`, 51/135 threaded rows), plus a multi-target workspace run. For `kio`, record the raw prototype overhead and bound the expected fallback cost (at most the first 2 threaded cases running one extra zygote probe before Step 3 routes the remaining cases to fresh workers).
   - **Hard go/no-go gate:** proceed to Steps 2–4 only if default `--jobs` achieves a ≥20% wall-time reduction on real multi-case single-threaded suites (such as `sha2` or `codec`/`fixture`) and `kio`'s bounded fallback overhead stays negligible. If single-zygote fork serialization erases the win at default `--jobs`, record the default-`--jobs` table in `docs/sim-backends.md` and stop without landing production fork-server machinery.
2. **Add zygote barrier and private arena-copy forking in `crates/swolesim`:**
   - Reuse `observe.rs`'s existing `EnvCall::Getenv` hook to detect the harness's first `getenv("SWOLE_BENCH")` lookup when a worker starts in multi-case zygote mode (configured on `swolesim::Launch`, keeping single-case worker requests unchanged).
   - **Barrier safety precondition:** verify at the `SWOLE_BENCH` barrier that `d.threads.len() == 1` and zero emulated reactor descriptors (`epoll`, `eventfd`, `inotify`, Unix/TCP/UDP sockets) are open. If a target spawned threads or opened reactor descriptors before `SWOLE_BENCH`, exit zygote mode cleanly so `cargo-swole` runs that target's cases on fresh single-shot workers.
   - At the barrier, pause the parent worker and accept per-case child requests over a control pipe from `cargo-swole`. For each case, fork a child, copy the used translator arenas into a fresh private `memfd` executable/writable mapping (matching `spike/swolesim-zygote` so later block linking, self-modifying JIT flushes, and `mprotect` stay isolated per child), redirect the child's stdout and stderr to per-case files inside its job directory before resuming the guest (so concurrent children never interleave harness records or refusal messages), reset the trace buffer, host TID, and per-case report directory, and write the selected case name into the guest's `SWOLE_BENCH` value slot.
   - Preserve exact `inputs` bookkeeping: keep `SWOLE_BENCH` excluded from `inputs.env`/`inputs.first` and keep `launch_layout` identical to a fresh launch so the reported `env` hash never shifts when the selector slot is rewritten (fixing the selector-slot hash drift observed in `#538`).
   - Preserve `.failed` refusal reporting and clean child exit/signal propagation on refusals, panics, or guest `fork`/`execve`.
3. **Integrate per-target zygote scheduling in `crates/cargo-swole`:**
   - Group selected Cargo harness jobs by launch target (`swolesim::count` / `lib.rs` job runner). Targets with 2 or more selected cases use a per-target zygote worker; single-case targets, `--program`, `relist`, and `inspect` stay on the existing single-shot worker path.
   - **Concurrency and `mbx` pacing:** cap concurrent forked children under `--jobs`. On `mbx`-scheduled hosts, hold one `mbx reserve --cpus 1` reservation holder per concurrent zygote child slot and bind each forked child to that slot's granted CPU (matching the probed fingerprint) per [mbx-affinity-guard-and-worker-pinning](/quest/m2/mbx-affinity-guard-and-worker-pinning.md), or route `mbx`-scheduled runs directly to fresh single-shot workers if slot-holding adds measurable overhead or conflicts with `mbx` lease semantics. Tear down the zygote cleanly through `lifecycle::Child` process groups on error or interrupt so no orphan parent survives.
   - **Threaded-row soundness and avoiding 6× waste on threaded-heavy targets:** when a zygote child returns `threaded: true`, discard that initial zygote reading and run all 5 sampled repeats through the existing fresh-worker path so sampled spreads never mix zygote and fresh-worker execution. Once a target observes repeated `threaded: true` cases (e.g., ≥2 threaded cases in a target like `kio`), switch that target's remaining unstarted cases straight to fresh single-shot workers so mostly-threaded suites do not burn a wasted 6th zygote run on every threaded row.
4. **Verify bit-exact parity and record production numbers:**
   - Add integration tests comparing full `swole sim --json` output (all 13 events, heap totals, `alloc_sites`, `functions`, callers, `env` hashes, and `fingerprint`) bit-for-bit between zygote and fresh-worker execution across `crates/swole/benches/fixture.rs` (ordinary, self-timed, and threaded fallback cases) **plus** dedicated self-modifying JIT and guest `fork`/`execve` setup test fixtures (porting `#538`'s edge-case controls, since `fixture.rs` itself does not exercise JIT or guest `fork`/`execve`), along with reverse-order, subset, and pre-barrier-thread/reactor fallback tests.
   - Recheck the no-regression condition on threaded-heavy `kio` with Step 3's fallback active, and record the final production default-`--jobs`, `--jobs 1`, and `--jobs 4` wall times in `docs/sim-backends.md`.
   - Run `just ci` in `nix develop`.

## Hosts

- linux
- x86_64

## Required

- [Clean up swolesim crate boundary and release tag gate](/quest/m2/swolesim-boundary-and-release-gate.md) - finalizes `crates/swolesim`'s public/internal companion boundary before adding zygote APIs
- [Split crates/swolesim/src/dispatch.rs into focused submodules](/quest/m3/split-swolesim-dispatch.md) - decomposes `dispatch.rs` ahead of adding zygote lifecycle hooks

## Related

- [Guard mbx scheduling under narrowed CPU affinity and clean up SwoleSim worker pinning](/quest/m2/mbx-affinity-guard-and-worker-pinning.md) - defines the `mbx` and hybrid-CPU worker pinning contract
