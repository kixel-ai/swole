# [S] Spike ARM SPE hardware profiling for swole inspect --native on AArch64 Linux

## Goal

Run a measured feasibility spike on `azure-arm` (`aarch64-unknown-linux-gnu`, Neoverse-V3) evaluating ARM Statistical Profiling Extension (`arm_spe_0` via Linux `perf_event_open` AUX ring buffers) for `swole inspect --native` on AArch64 Linux, using the same ground-truth methodology as [docs/native-inspect.md](/docs/native-inspect.md), and record a clear go/no-go verdict in `docs/native-inspect-arm.md` (with the throwaway prototype archived on tag `spike/native-inspect-arm-spe` and absent from `main`).

Non-goals: shipping production `swole inspect --native` on AArch64 Linux in this quest; falling back to imprecise `cycles` PMU sampling (must stay fail-closed); adding miss-event views before cycle/latency attribution is proven; supporting Apple Silicon macOS `kpc`.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` after long-term vision backlog audit):

- ✅ Plan a measured ARM SPE `inspect --native` spike in `m3` to evaluate precise hardware sampling on AArch64 Linux (mirroring how Intel PEBS and AMD IBS were validated in [docs/native-inspect.md](/docs/native-inspect.md) before shipping) (rejected: skipping ARM64 native inspect; committing to production ARM SPE without first measuring skid, latency semantics, and permissions on `azure-arm`).

Implementation steps:

1. **Probe host ARM SPE capabilities and privileges on `azure-arm`:**
   - Check `/sys/bus/event_source/devices/arm_spe_0/`, `perf_event_open` AUX-buffer opening at `perf_event_paranoid` 2, 1, 0, and `CAP_PERFMON`, and what happens on ARM64 VMs/runners without SPE (e.g. `ubuntu-24.04-arm`) to confirm clean fail-closed detection.
   - Verify SPE packet decoding (PC, operation type, total latency vs. issue latency, L1D/LLC/TLB miss flags, retired vs. speculative/discarded records, kernel-mode exclusion `exclude_kernel`) in a small throwaway Rust decoder.

2. **Measure skid, latency weighting, and sample-count convergence (matching [docs/native-inspect.md](/docs/native-inspect.md)):**
   - Run the two ground-truth synthetic loops compiled for AArch64 (a DRAM-missing pointer chase and a dependent `udiv`/`sdiv` loop, plus cross-function caller/callee boundary orientation like `docs/amd-ibs-boundary.rs`): compare unweighted SPE sample counts vs. SPE total-latency and issue-latency weighting to determine whether SPE attributes stalls accurately or behaves like AMD IBS latency diagnostics (and must be labeled accordingly).
   - Measure total variation distance (TVD) across repeated runs at 2k, 5k, 10k, and 20k samples on real `moq-dev/moq` (`moq-net`) and `kixel-ai/rind` (`sha2`, `rsa`, `aes_gcm`) benchmarks to settle the target sample count, sampling period, wall-time cap, and overhead.
   - Check inlined Rust frames and `global_asm!` / `asm!` disassembly attribution through `crates/cargo-swole/src/inspect/disasm/arm.rs`.

3. **Record verdict and archive throwaway code:**
   - Write `docs/native-inspect-arm.md` with setup, synthetic skid tables, consumer TVD tables, privilege/refusal requirements, exact labeling rules (cycle share vs. sampled latency diagnostic), go/no-go verdict, and—if go—the concrete production quest scope for `crates/cargo-swole/src/inspect/native.rs` and `perf.rs`.
   - Archive throwaway scripts/decoder on tag `spike/native-inspect-arm-spe` and keep `main` clean; run `nix develop --command quest gate just ci`.

## Hosts

- linux
- aarch64

## Related

- [arm64-modern-isa-sim](/quest/m3/arm64-modern-isa-sim.md) - complements AArch64 `sim` ISA coverage with real-hardware attribution for SVE/unsimulated kernels and hardware stalls
