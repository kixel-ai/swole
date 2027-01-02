# [M] Replace SwoleSim mode-0 software tracing with hardware page-guarded env observation

## Goal

Eliminate software memory-access tracing and per-2,047-block trace flushes from SwoleSim's uninstrumented `mode == 0` setup path—subject to an upfront Step-1 go/no-go measurement separating translation cost from mode-0 tracing/drain cost on `moq` and `rind`—by guarding `state::ENV` and `environ` with MMU `PROT_NONE` page faults, and fuse `mode == 1`'s `ENV`/`environ` check into `Sim::process` to eliminate the duplicate full `trace::walk` (`observe.accesses()`).

Measured context (`/docs/sim-backends.md`): pre-`start` setup accounts for 88–95% of `swole sim` worker wall time on `moq-json/codec` (57.4 / 65.4 ms), `rind` SHA-256 (25.0 / 28.0 ms), `rind` TLS records (83.6 / 90.3 ms), and `rind` TLS handshakes (1,138.5 / 1,194.8 ms), combining both translation and `mode == 0` execution (`docs/sim-backends.md:542-555`). The 2026-12-06 trace-free prototype ran uninstrumented `bzip2` at 1.22× native and short `rind` processes at ~3× native (`docs/sim-backends.md:118-120`). Step 1 separates translation from mode-0 tracing cost before writing the page-guard path, preserving 100% bit-exact `sim` counts, traces, fingerprints, and refusal diagnostics.

Non-goals: reviving a zygote fork-server or stateful `sim` result cache; changing `EVENTS`, `BACKEND`, `POLICY`, `SWOLE_PROTOCOL`, or `estimated cycles`; changing `mode == 1` instruction/cache/branch semantics.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after physics and root-cause audit):

- ✅ Gate hardware `PROT_NONE` guarding of `state::ENV` and `environ` plus fused `mode == 1` observation on a Step-1 empirical split of translation vs mode-0 tracing cost on `moq` and `rind`, rather than caching around slow setup (rejected: reviving the reverted `#574`/`#627` zygote fork-server; adding page-guard fault complexity without first measuring mode-0 tracing's share).

Implementation steps:

1. **Step 1 — Go/no-go measurement separating translation vs mode-0 tracing cost:**
   - Measure ≥ 5 alternating trials on `moq-dev/moq` (`moq-json/codec`, `moq-json/table`), `kixel-ai/rind` (`sha2`, `rustls` records and handshakes), and uninstrumented `bzip2`, separating: (a) JIT translation time, (b) `mode == 0` execution + trace-drain time (by comparing against a throwaway trace-disabled `mode == 0` build), and (c) `mode == 1` execution + `observe.accesses()` vs `Sim::process` time.
   - **Go/no-go gate:** proceed to Steps 2–3 if disabling `mode == 0` tracing yields a reproducible ≥ 15% wall-time reduction on setup-heavy `moq`/`rind` workloads (or ≥ 2× on long setup runs) and record the concrete measured target in PR `## Validation`. If translation dominates and `mode == 0` tracing is negligible, stop before adding `PROT_NONE` fault mediation (landing only Step 4's fused `mode == 1` walk / `exits` / `Instant::now()` cleanups if measured worthwhile, and recording the verdict in `docs/sim-backends.md`).

2. **Hardware page-guard `state::ENV` and `environ` during `mode == 0` (`crates/swolesim/src/observe.rs`, `loader.rs`, `mem.rs`, `signal.rs`, `dispatch/mod.rs`, `dispatch/mem.rs`):**
   - Map `state::ENV` (`ENV_STRIDE = 128 KiB` per variable) and guard the unaccessed `ENV[i]` slots plus the initial `environ` stack page(s) (`down(environ.start)..up(environ.end)`) with host `PROT_NONE` during `mode == 0` while recording their architectural `PROT_READ | PROT_WRITE` permissions in `Mem` (mirroring `mem.code_pages`).
   - Handle `SEGV_ACCERR` faults on guarded `ENV`/`environ` pages in the fault path (`signal.rs` / `Exit::Fault`):
     - Ignore faults whose guest PC is inside `observe.interpreter` (`ld.so` startup or `dlopen`): single-step that guest instruction with the page temporarily unprotected, then restore protection (or keep unprotected while inside `interpreter` startup before `elf.entry()`).
     - On a non-interpreter access to the `environ` stack page: decode the faulting instruction's accessed span (`addr..addr.saturating_add(size)`) so accesses straddling `environ.start`/`environ.end` are caught accurately. If the span does not overlap `environ` (e.g., an `argv`/`auxv` read sharing the initial stack page), single-step that instruction and re-arm `PROT_NONE`. If it overlaps `environ`, set `observe.enumerated = true` and permanently unprotect the `environ` page(s) for the remainder of `mode == 0` (at most one trap per run).
     - On a non-interpreter access to `ENV[i]`: record `(name, hash)` via `observe.env` for every slot overlapped by the instruction's access span and permanently unprotect those `ENV[i]` slot(s) for the remainder of `mode == 0` (at most one trap per accessed variable).
   - Coordinate with `getenv` hooks (`observe.lookup`), thread switching (`park()`), syscalls, and memory syscalls:
     - While `observe.lookup.is_some()` (inside `getenv`), unprotect `ENV`/`environ` and re-protect only unobserved slots on return or thread park/resume.
     - Mediate guest syscall reads/writes touching guarded `ENV`/`environ` pages (`read_guest`, `copy_from_guest`, `mem.string`, `prepare_output`, `mprotect`, `munmap`, `mremap`) just as `output()` mediates `code_pages`, recording setup accesses and preserving `Mem`'s architectural permissions.
     - On entering `mode == 1` (`START_INSTRUMENTATION`), unprotect `ENV`/`environ` so `mode == 1` never takes spurious page faults on `argv`/`auxv` or already-traced memory accesses; re-arm unrecorded `mode == 0` guards on `STOP_INSTRUMENTATION`.

3. **Make `mode == 0` truly trace-free (`crates/swolesim/src/jit.rs`, `dispatch/mod.rs`):**
   - In `mode == 0`, skip `emit_entry` trace writes, `emit_accesses`, `emit_rep_after`, and `BlockInfo`/`Event`/`lines`/`pcs` construction completely (keep `Point` fault-recovery metadata for signals/guards).
   - Replace the `blocks_left = TRACE_ENTRIES / MAX_ENTRIES - 1` (2,047-block) flush cadence in `mode == 0` with a larger decrement-by-1 turn/signal preemption quantum (e.g., 65,536 blocks, tightened when multiple threads are live or signals are pending, preserving `signal.rs:869`'s `blocks_left = 1` SMC exit) so `mode == 0` never exits into `swolesim_enter` just to drain an empty trace buffer.
   - Fix `Jit::flush` (`jit.rs:902-911`) to truncate dead `exits` back to the fixed `Exit::IblMiss` (0) and `Exit::Fault` (1) entries rather than leaking them unboundedly, copying the active `Exit` out of `d.jit.exits[id]` **before** `drop_translations()` flushes stale code (`dispatch/mod.rs:1252-1261`). Gate `drain()`'s unconditional `Instant::now()` calls (`dispatch/mod.rs:699, 715`) behind `SWOLESIM_STATS` being enabled.

4. **Eliminate the double `trace::walk` in `mode == 1` (`crates/swolesim/src/dispatch/mod.rs`, `sim.rs`, `observe.rs`):**
   - Remove the separate `observe.accesses()` pass before `sim.process()` in `Dbt::drain`.
   - Fuse the cold `ENV`/`environ` overlap check directly into `Sim::process` (`Sim::data` and `Sim::record`, skipped when `observe.lookup.is_some()` or the block is in `observe.interpreter`): test the full access span `let end = addr.saturating_add(size);` for overlap with `environ` (`end > environ.start && addr < environ.end`) or `ENV` (`end > state::ENV && addr < env_end`)—catching accesses that straddle `environ.start` or `state::ENV` identically to `observe.rs:384`—and abort the walk at the exact offending block/event PC with identical partial `sim` state and refusal diagnostic.

5. **Prove soundness and measure gains:**
   - Add automated tests covering: direct `environ` read during setup and during measured call, saved `getenv` pointer read in setup vs measured call, unaligned/SIMD load straddling `environ.start` in both `mode == 0` and `mode == 1`, `argv`/`auxv` read on the shared stack page without false `enumerated`, syscall reading an `ENV[i]` pointer in setup vs measured call, `mprotect`/`munmap` on `ENV`, multi-threaded `getenv` + `park()`, RWX store triggering `drop_translations()` before exit lookup, and `fork()` inheriting guards cleanly.
   - Run full x86-64 differential architectural-state oracle tests for `mode == 0`, confirm bit-exact `sim` counts/digests on `moq` and `rind` before vs after, record ≥ 5 alternating A/B wall-time measurements in PR `## Validation`, and pass `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64

## Waiting

- Maintainer: paused per the 2027-01-01 audit decision while [#637](https://github.com/kixel-ai/swole/pull/637) (`quest/m4/` Rattle/snek rewrite) is settled—run this Rust `mode == 0` page-guard rewrite before porting, or fold the design directly into `m4` and drop this Rust quest?
  - Fold into `m4` and drop after `#637` lands (Recommended) - avoids rewriting Rust `dispatch`/`signal` twice if the Rattle/C11 port proceeds immediately
  - Unpause and run in Rust before `m4` - captures the `mode == 0` speedup on the Rust codebase before porting

## Required

- [split-swolesim-arch-and-monoliths](/quest/m3/split-swolesim-arch-and-monoliths.md) - splits `dispatch/mod.rs` and `signal.rs` cleanly before modifying fault mediation

## Related

- [aarch64-swolesim-fast-path](/quest/m3/aarch64-swolesim-fast-path.md) - requires this quest's page-guarded `ENV`/`environ` design for AArch64 `mode == 0`
- [swolesim-x86-jit-and-sim-physics](/quest/m3/swolesim-x86-jit-and-sim-physics.md) - optimizes `mode == 1` codegen, translation, and `Sim::process` on top of this
