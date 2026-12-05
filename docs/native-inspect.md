# Native hardware inspection: spike results

`swole inspect` profiles a benchmark under the `sim` Valgrind. Valgrind 3.27 has no AVX-512 and
models a fixed cache and branch predictor, so it cannot show code that only runs on real
hardware. On the Zen 5 host, 93% of rind's RSA-2048 signing time is in its AVX-512 IFMA kernel
(`vg_rsa_private_crt_precomputed_ifma`), and Valgrind can never run that path. A measured spike
(2026-12-04) asked whether `swole inspect --native` could map precise hardware samples (AMD IBS
op, Intel PEBS) to source lines and `objdump` instructions well enough to ship.

**Verdict: ship a narrowed mode that profiles cycles only, and leave miss events out. Intel is
ready now. AMD ships only after repeated latency-weighted runs set its sample count and settle
whether the weights read as cycle shares or only as a latency diagnostic.**

- **Intel PEBS works as-is.** `cycles:pp` lands on the instruction that is stalling: 82% on a
  `div` and 81% on a load that misses to DRAM in synthetic loops. Its instruction-level
  profiles repeat between runs (total variation distance 0.04).
- **AMD IBS needs its raw sample data decoded.** IBS reports the exact instruction, so it has no
  skid, but plain `cycles:pp` tags the next op the CPU dispatches when the counter overflows.
  The resulting profile tracks the loop's mix of ops, not where the cycles go: the DRAM-missing
  load drew 8.5% of samples, the same as each `add` next to it. If each sample is weighted by
  its own tag-to-complete latency from the raw `IbsOpData` register, the load takes 99.3%.
  That weight is a sampled latency, not a share of cycles: ops in flight together overlap, so
  in the `div` loop the dependent `add`s inherit the divide's wait. The weighting identifies a
  stalled load, but it does not yet partition cycles, so AMD cycle attribution remains
  unvalidated.
- **Lines alone are not enough for this code.** Much of rind's and Graviola's hot code is
  `global_asm!` with no line table or one `asm!` line covering hundreds of instructions. Only
  the `objdump` instruction view localizes it, so the instruction view is the core feature.
- **Miss events don't port cleanly.** On Intel, the generic `LLC-load-misses:pp` and
  `branch-misses:pp` open through the kernel's own event tables and attribute exactly. On AMD,
  no generic precise miss event opens, and only decoding raw IBS bits gets them. Either way,
  constant-time crypto barely misses: in ring's RSA signing, IBS sampled 1 mispredict in 724
  branches and 2 L1D misses in 5,757 loads. That is too little gain for two vendor paths in v1.

## Setup

- **AMD:** this host, Ryzen 9 9950X (Zen 5), Fedora kernel 7.3.3, `perf_event_paranoid` −1. The
  `ibs_op` PMU reports the `ldlat`, `zen4_ibs_extensions`, and `swfilt` capabilities. The
  unprivileged checks ran on a Ryzen 9 5900XT (Zen 3), kernel 6.18.63, paranoid 2.
- **Intel:** `desktop`, a Core Ultra 7 270K Plus (Arrow Lake, hybrid; its PMU reports
  `lunarlake_hybrid`), Ubuntu kernel 7.0.0, paranoid −1. Everything ran on P-core 2 through
  `cpu_core/…/` events. The E-cores (`cpu_atom`) also accept `cycles:pp` but were not measured.
- **perf:** nixpkgs `perf` 7.3.7 on the AMD hosts and the distribution's `perf` 7.0.14 on Intel.
  Lines came from `addr2line -i`, and instructions from binutils 2.46 `objdump`.
- **Benchmarks:** rind `bbd64404`, `cargo bench` profile (thin LTO, `debug = true`). The rows
  were `rsa_priv.rs::rsa2048_pkcs1_sha256_sign::{ring, rind, graviola, rustcrypto}` and
  `sha2.rs::sha256::{rind, rustcrypto}[16KB]`. Each run drove swole's timed protocol
  (`SWOLE_BENCH`, `SWOLE_TIME=1`) under `perf record -c 250007` (about 20,000 samples a second),
  pinned to one CPU, for 2 to 10 s per run. The same binaries ran on both vendors. Each
  recording followed the benchmark's process from `exec`, so it also took in start-up, setup,
  and teardown. Between 0.1% and 2% of each recording's samples fell outside the benchmark's
  binary. It did not use profile.rs's whole-CPU
  sampling, which the harness starts and stops with its clock.
- **Synthetic loops:** a C program with one known-expensive instruction among eight dependent
  `add`s, either a 64-bit `div` or a pointer chase through a randomly ordered 256 MiB buffer.
  These are the ground truth for skid.
- Both hosts were shared with other work (load 12 to 20), which shows in the results.

## Sample count and duration for stable attribution

Each benchmark ran at least twice. For the first N samples of each run, the spike compared the
distribution with a reference run, using total variation distance (TVD; 0 means identical, 1
means disjoint). Lines are each sample's innermost inlined frame outside Rust's standard
library, as `profile.rs` already names functions. Without that rule, SHA-NI intrinsics land on
`core_arch/src/x86/sha.rs`.

| benchmark (AMD IBS, unweighted) | function TVD at 2k / 20k | line TVD at 2k / 20k | worst top-10 line error at 5k / 20k |
|---|---|---|---|
| ring RSA-2048 sign (perlasm) | 0.021 / 0.010 | 0.213 / 0.089 | 0.42 / 0.19 points |
| rind RSA-2048 sign (IFMA `global_asm!`) | 0.015 / 0.005 | 0.017 / 0.007 | 0.47 / 0.51 points |
| Graviola RSA-2048 sign (`asm!`) | 0.020 / 0.007 | 0.033 / 0.020 | 0.42 / 1.05 points |
| RustCrypto RSA-2048 sign (inlined Rust) | 0.031 / 0.011 | 0.085 / 0.030 | 1.04 / 0.59 points |
| rind SHA-256 16 KB (SHA-NI asm) | 0.010 / 0.004 | 0.012 / 0.005 | 0.75 / 0.39 points |
| RustCrypto SHA-256 16 KB (intrinsics) | 0.017 / 0.001 | 0.031 / 0.013 | 0.95 / 0.52 points |

Intel PEBS converged at the same rate. ring reached a line TVD of 0.145 at 2k and 0.061 at 20k,
and RustCrypto SHA-256 0.038 at 2k and 0.014 at 20k.

- **Functions** are stable from about **2,000 samples** (0.1 s): TVD is at most 0.03 and the top
  function is always the same.
- **Lines** need about **20,000 samples** (1 s at the default period) to bring the share of every
  top-10 line within about 0.5 to 1 percentage point of a second run: 0.19 to 0.59 points on
  most rows, 1.05 on Graviola, and about 2 on Intel RustCrypto RSA, which never fell below that
  even at 50,000 samples. ring's flat
  profile, with dozens of lines near 1.5% each, never agrees on its top 5 as a set. A report
  should show shares, not ranks.
- **Instructions** converge more slowly and, on AMD, not reliably. On Intel the instruction TVD
  falls steadily, from 0.15 at 2k to 0.06 at 20k on ring. On AMD it settles at 0.1 to 0.3 for the
  assembly kernels. Splitting each run in half shows the same spread within a run as between
  runs, so this is not a per-run artifact. In one rind SHA-256 run, the shares of
  `sha256msg2` instructions tripled halfway through, from 0.6–1.5% to 3–4.5%, while line shares
  stayed put. The most likely cause is the other SMT thread on the core (CPU 22) starting work
  that shares its SHA unit. Native instruction profiles therefore move with whatever shares the
  core, so the report must label them as able to move, never as exact.

Recommended default for Intel: **1 s of timed calls at a period of 250,007**, about 20,000
samples, reported as shares with the sample count. For AMD, the same default is provisional.
These counts are unweighted, and the latency-weighted shares an AMD report would show were
never repeated across runs. Repeated weighted runs must set the AMD sample count before it
ships.

## Skid on tight loops and inlined Rust

Each synthetic loop shows the share of samples at the expensive instruction and the one after
it:

| event | `div` loop: `div` / next | DRAM-chase loop: load / next |
|---|---|---|
| Intel `cycles:pp` (PEBS) | **82.5%** / 0.05% | **81.4%** / 0.01% |
| Intel `cycles:ppp` | the same (TVD 0.006) | the same |
| Intel `cycles` (not precise) | 0% / 99.5% | 0% / 73.0% |
| AMD `cycles:pp` (IBS op, count of samples) | 17.8% / 7.2% | 8.5% / 9.8% |
| AMD `ibs_op/cnt_ctl=1/` (counts dispatched ops) | 16.9% / 8.5% | 2.9% / 3.0% |
| AMD IBS weighted by tag-to-complete | 14.5% / 12.1% | **99.3%** / 0.1% |
| AMD `cycles` (not precise) | 0% / 36.1% (43.4% six instructions later) | 0% / 76.0% |

The remaining samples in each chase loop fall in the setup that shuffles the buffer.

- **Intel PEBS** puts the sample on the instruction that stalls, so a profile reads directly.
  `:ppp` adds nothing over `:pp`. Without precise sampling, skid moves every sample exactly one
  instruction later.
- **AMD IBS** has no skid, but counting its samples measures where ops dispatch, not where
  cycles go. A long stall fills the reorder buffer, and the sample goes to whichever op
  dispatches next, so samples spread evenly over the loop. The `div` still shows at 2 times its
  neighbors only because it is two ops. Weighting each sample by tag-to-retire minus
  completion-to-retire cycles (bits 31:16 and 15:0 of `IbsOpData`) recovers the DRAM load. In
  the `div` loop the dependent `add`s keep a share because tag-to-complete also counts time
  spent waiting for operands. Without precise sampling, AMD's skid spreads over several
  instructions.
- **On real benchmarks**, precise and non-precise disagree too much for a non-precise fallback.
  Instruction TVD between `cycles:pp` and `cycles` was 0.42 (ring) to 0.73 (RustCrypto
  SHA-256) on AMD, and 0.80 to 0.97 on Intel. In ring's `bn_sqrx8x_internal`, IBS puts
  samples on the `mulx r, r, [mem]` instructions, while non-precise sampling puts them on the
  `adcx`/`adox` that follow. Even line-level TVD was 0.24 to 0.39 on AMD. Without a precise
  PMU, native inspection should fail, not fall back.
- **Inlined Rust** attributes well once the standard library's frames are skipped. 99% of
  RustCrypto RSA samples are at inlined code, and they resolve to `crypto-bigint`'s
  `modular/mul.rs:109–117` on both vendors. RustCrypto SHA-256 resolves to `sha2`'s
  `x86_sha.rs`. Neither vendor smears samples across inlining boundaries.
- **Assembly** sets the limits of line attribution. ring's perlasm `.S` files carry a line
  table, so every instruction has a line. Graviola's `asm!` blocks all resolve to the one line
  of the macro (51% at `bignum_emontredc_8n.rs:34`). rind's `global_asm!` IFMA kernel has no
  line table at all (93% at `rind…cgu.13:?`). For all three, only the instruction view says
  anything.

## Miss events without per-microarchitecture tables

| event | AMD Zen 5 | Intel Arrow Lake P-core |
|---|---|---|
| `cycles:pp` | opens, as IBS op | opens, as PEBS |
| `cycles:ppp` | fails | opens |
| `instructions:pp` | fails | opens |
| `LLC-load-misses:pp` | fails | opens; samples land on the chase load and the shuffle's store |
| `branch-misses:pp` | fails | opens; samples land in `random_r`'s branch |
| `cache-misses:pp`, `dTLB-load-misses:pp` | fail | open |
| `L1-dcache-load-misses:pp` | fails | fails |
| named `mem_load_retired.l3_miss`, `br_misp_retired.all_branches` | n/a | open, but the names are per microarchitecture |
| `ibs_op//` raw data | `IbsOpData` mispredict bit 36, `IbsOpData3` L1D-miss bit 7 and miss latency 47:32 | n/a |

- **Intel:** the generic `LLC-load-misses:pp`, `branch-misses:pp`, `cache-misses:pp`, and
  `dTLB-load-misses:pp` events need no table in swole, since the kernel maps them. On a hybrid
  CPU, perf opens each event once per core type.
- **AMD:** no generic precise miss event opens. Miss events come only from decoding IBS op's
  raw registers (`perf record -R`, 68 bytes of MSRs per sample). The prototype verified each
  field it used on the chase loop: 8,458 of 8,459 sampled loads missed L1D, 8,352 came from
  DRAM, with a mean miss latency of 571 cycles. The mispredict, L1D-miss, and miss-latency bits
  have kept their positions since family 10h. The data-source field changed meaning in Zen 4
  (`DataSrcHi`), so reading DRAM versus cache needs per-family decoding.
- **On rind's benchmarks**, miss events say little. The constant-time crypto that rind
  benchmarks barely misses: ring's RSA signing sampled 1 mispredict and 2 L1D misses, rind's 0
  mispredicts and 24 L1D misses among 10,888 loads, and RustCrypto's 10 mispredicts.

## Privileges

- swole's `profile.rs` samples whole CPUs, which needs `perf_event_paranoid` of at most 0 or
  `CAP_PERFMON`. The measurements above did not use it: they ran under `perf record`, following
  the benchmark's process on one pinned CPU (see [Setup](#setup)).
- At paranoid 2, a process may only sample itself in user space. Intel PEBS supports that with
  `cycles:ppu` (not tested here, since `desktop` runs at −1). AMD IBS cannot drop kernel
  samples in hardware, so both `cycles:pp` and `cycles:ppu` fail on Zen 3 at paranoid 2. Only
  `ibs_op/swfilt=1/u`, the kernel's software filter for user-space samples, opens; it produced
  24,000 samples on the `div` loop. At the default `perf_event_mlock_kb` (516), perf also needed
  `-m 8` to fit its ring buffers.
- perf's `cycles:P` (the most precise level available) silently falls back to non-precise
  `cycles` when the user-only precise event fails (`precise_ip: 0`). swole must open the
  precise event explicitly and fail if it cannot.

## Overhead

At a period of 250,007, the overhead was below this shared host's noise. Interleaved runs of
ring's signing (2,000 calls each) varied by ±20% with or without sampling, and neither
`cycles:pp`, a 10 times shorter period, nor raw IBS records separated from that spread. Outside
the binary, 0.4% of samples landed in the kernel and libraries. A quiet host is needed to
measure overhead more precisely. The period was chosen for density, not cost: 20,000 samples a
second is what profile.rs already takes.

## What shipping would take

- **Reuse:** profile.rs's per-CPU `cycles:pp` sampling, the harness's start and stop around its
  clock, and the resolver that already walks inlined frames
  ([Profile hot functions on standalone bench runs](/quest/m1/agent-profiling/bench-standalone-profile.md)
  reuses the same path).
- **Add:**
  - roll samples up by line as well as by function;
  - an annotated `objdump` of the hottest functions with sample shares, like `inspect`'s
    Callgrind view;
  - on AMD, `PERF_SAMPLE_RAW` decoding, weighting by tag-to-complete;
  - a label that native instruction shares move with SMT siblings and load.
- **Fail** when there is no precise PMU, and never fall back to non-precise `cycles`.
- **Before AMD ships:** repeated latency-weighted runs to set the sample count, and a check
  of whether the weights are fit to show as cycle shares or only as a latency diagnostic.
- **Open question for what already ships:** `bench`'s hot-function table takes the same
  unweighted AMD `cycles:pp` samples. Dispatch sampling could move a stall's samples to the
  function whose ops dispatch next, as when a callee follows a stalled load. The spike measured
  function shares only for stability, never against ground truth across a call
  ([#196](https://github.com/kixel-ai/swole/issues/196)).
- **Tracked in:** [#210](https://github.com/kixel-ai/swole/issues/210) (Intel PEBS, refusing AMD)
  and [#211](https://github.com/kixel-ai/swole/issues/211) (AMD IBS, latency-weighted).
- **Leave out:** miss-event views until a consumer needs them. On Intel they would be cheap
  through the generic events, while on AMD they need IBS decoding plus a per-family table for
  the data source.

## Reproduce

The throwaway scripts that drove these runs are kept out of the tree, at the
[`spike/native-inspect` tag](https://github.com/kixel-ai/swole/tree/spike/native-inspect/docs/native-inspect).
`rec.sh` records one rind benchmark through swole's timed protocol. `ana.py` resolves samples
to lines and instructions and computes the tables above (`top`, `stab`, `halves`, `skid`,
`shift`). `ibs.py` decodes raw IBS op samples, and `skid.c` is the synthetic loop program.
