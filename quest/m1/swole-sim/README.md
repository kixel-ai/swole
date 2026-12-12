# SwoleSim: built-in x86_64 dynamic binary translator for `sim`

## Goal

`swole sim` runs Linux x86_64 benchmarks on SwoleSim, a built-in same-ISA dynamic binary translator in `cargo-swole`, replacing Valgrind Callgrind with 5 to 29x faster counting and single-pass heap tracking while keeping cross-host bit-exact repeatability, full attribution (callers, source lines, allocation sites), and parity on threaded, signal-using, and `--program` workloads.

Non-goals: splicing SwoleSim counts onto historical Valgrind `sim` series (SwoleSim starts new versioned series); exposing a permanent user-facing `--backend` config knob after cutover; supporting non-x86_64 architectures or Windows in `sim` (x86_64 Linux stays `sim`'s target).

## Plan

Decided 2026-12-06 (maintainer approved recommendations, `/quest-import`, [#256](https://github.com/kixel-ai/swole/issues/256), following the merged `go` spike in [PR #252](https://github.com/kixel-ai/swole/pull/252) and [docs/sim-backends.md](/docs/sim-backends.md)):

- ✅ Build SwoleSim incrementally behind a temporary bring-up env var (`SWOLE_SIM_BACKEND=swolesim`), keeping Valgrind Callgrind as the default until every production risk in [docs/sim-backends.md](/docs/sim-backends.md#production-risks) is closed and parity tests pass, then switch the default and remove Valgrind plumbing and the temporary toggle (rejected: big-bang replacement of Valgrind in one PR; maintaining Valgrind and SwoleSim indefinitely as permanent user-configurable backends, which violates configless `AGENTS.md`).
- ✅ Keep `sim` series strictly isolated between Valgrind and SwoleSim by versioning the backend, event model, and guest CPUID policy in `sim`'s fingerprint, and fail loudly on any unsupported operation while bringing up the backend (rejected: splicing onto Valgrind series or silently ignoring unsimulated instructions).
- ✅ Keep the existing conservative threading rule: resample and label threaded benchmarks under SwoleSim unless a deterministic scheduler is proven later, rather than blocking cutover on deterministic thread scheduling (rejected: building a deterministic multithreaded scheduler in v1).

Staging:

- Core single-thread translator, simulator, per-thread scratch layout, non-RWX dual-mapped code cache, startup-to-exit heap hooks, host-input observation/measured-read rejection, and versioned `sim` integration landed in [PR #265](https://github.com/kixel-ai/swole/pull/265).
- Close attribution (shadow call stacks, DWARF lines, allocation-site stacks), instruction fidelity (`REP`, gather/scatter, SMC/JIT, synthesized cache CPUID leaves), and runtime features (`clone`, signals/`rt_sigreturn`, `execve`/`--program`) in parallel quests on top of core.
- Writable and executable guest memory fails loudly and is tracked by [smc.md](/quest/m1/swole-sim/smc.md), which does not block cutover: cutover's full parity on `swole`, `moq` and `rind` already blocks on any real benchmark that needs it (maintainer, 2026-12-12).
- Finish with full parity verification across `swole`, `moq`, and `rind`, switching `sim` to SwoleSim and deleting Valgrind's pin, preload, launch padding, and `ud2` patching.

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
