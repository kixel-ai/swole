# Native hardware inspection: spike results

`swole inspect` profiles a benchmark under the `sim` Valgrind. Valgrind 3.27 has no AVX-512 and
models a fixed cache and branch predictor, so it cannot show code that only runs on real
hardware. On the Zen 5 host, 93% of rind's RSA-2048 signing time is in its AVX-512 IFMA kernel
(`vg_rsa_private_crt_precomputed_ifma`), and Valgrind can never run that path. A measured spike
(2026-12-04) asked whether `swole inspect --native` could map precise hardware samples (AMD IBS
op, Intel PEBS) to source lines and `objdump` instructions well enough to ship.

**Verdict: ship a narrowed mode that profiles cycles only, and leave miss events out. Intel is
ready now. AMD ships only after repeated latency-weighted runs set its sample count and settle
whether the weights read as cycle shares or only as a latency diagnostic.** Both have since
shipped; [the AMD runs](#amd-ibs-latency-weighting-in-inspect---native) found the weights fit
only for a latency diagnostic, and set the sample count for both vendors at 20,000.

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
samples, reported as shares with the sample count. For AMD, the same default was provisional,
since these counts are unweighted; the [repeated weighted runs](#amd-ibs-latency-weighting-in-inspect---native)
later settled both vendors on a target of 20,000 samples, within a 10 s limit.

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
  (standalone `bench`'s [hot functions](/docs/reference.md#functions) reuse the same path).
- **Add:**
  - roll samples up by line as well as by function;
  - an annotated `objdump` of the hottest functions with sample shares, like `inspect`'s
    Callgrind view;
  - on AMD, `PERF_SAMPLE_RAW` decoding, weighting by tag-to-complete;
  - a label that native instruction shares move with SMT siblings and load.
- **Fail** when there is no precise PMU, and never fall back to non-precise `cycles`.
- **Before AMD ships:** repeated latency-weighted runs to set the sample count, and a check
  of whether the weights are fit to show as cycle shares or only as a latency diagnostic. Both
  are [done](#amd-ibs-latency-weighting-in-inspect---native).
- **AMD bench profiles:** `bench` reports dispatch samples per call. The
  [cross-function audit](#cross-function-attribution-in-bench) found that unweighted IBS
  samples can credit a cheap function with most of the sample share during a stall in a
  neighboring function.
- **Tracked in:** [#210](https://github.com/kixel-ai/swole/issues/210) (Intel PEBS, refusing AMD)
  and [#211](https://github.com/kixel-ai/swole/issues/211) (AMD IBS, latency-weighted).
- **Leave out:** miss-event views until a consumer needs them. On Intel they would be cheap
  through the generic events, while on AMD they need IBS decoding plus a per-family table for
  the data source.

## Cross-function attribution in bench

On a Ryzen 9 9950X (Zen 5), the old hot-function table labeled samples as cycles and credited
about 87% to the cheap caller and its inlined work while its callee chased a pointer in DRAM.
The table showed 74.29% for `cheap_caller`, 12.82% for its inlined `cheap` adds, and 12.34%
for the callee's inlined `chase` load, from 5,048 samples. This was a standalone
`swole bench --report` run of the same loop body, wrapped in a harness benchmark with the
allocation and warmup in setup.

The [standalone fixture](amd-ibs-boundary.rs) keeps a serial pointer chase and eight cheap
register adds in separate `#[inline(never)]` functions. In one orientation, the caller loads
and then calls the add function. In the other orientation, the caller calls the load function
and then adds. Disassembly confirmed both calls, the single chase load, and the same eight
adds per iteration. Each orientation runs the same loop over a 256 MiB DRAM chain and a
16 KiB L1 control. The cheap adds form their own dependency chain.

Ranges are from three recordings per configuration. Shares are for the function containing
the load, with out-of-function samples included in the denominator.

| Chase location and working set | Zen 5 IBS sample share | Zen 5 tag-to-complete share | Zen 5 wall ns per step | Zen 5 cycles per step | Arrow Lake PEBS sample share |
|---|---:|---:|---:|---:|---:|
| Caller, DRAM | 43.5–62.1% | 98.5–99.8% | 102.6–122.8 | 458–655 | 99.0–99.2% |
| Callee, DRAM | 12.5–12.7% | 99.5–99.7% | 102.4–108.6 | 449–610 | 98.8–99.3% |
| Caller, L1 | 48.0–49.7% | 6.5–7.0% | 1.40–1.44 | 8.00 | 47.0–48.6% |
| Callee, L1 | 12.1–14.0% | 4.2–9.7% | 1.40–1.47 | 8.00–8.26 | 25.3–26.3% |

The cycle cost rose by more than 50 times when the same chase left L1. Retired instructions
stayed at 15 per step with the load in the caller and 14 with the load in the callee. Every
sampled chase load in the Zen 5 DRAM runs had its IBS L1D miss bit set, and 95.9–99.4%
reported DRAM as the data source. Intel PEBS put
98.4–99.3% of the DRAM runs' samples on the chase load itself. The cheap function still
received 37.5–56.2% of the unweighted Zen 5 samples with the load in the caller and 86.6–87.1%
with the load in the callee.

Tag-to-complete weighting localized both chase stalls. Each weight includes time waiting for
operands, and ops in flight can accumulate that time together. The weights should therefore
be read as sampled latency. The chase result gives evidence for that diagnostic on this
workload. The L1 control has different weighted shares from PEBS, and the dependent divide
in the [earlier spike](#skid-on-tight-loops-and-inlined-rust) spread its weight over dependent
instructions.

### Audit setup

- On Zen 5, perf 7.3.7 recorded `cycles:pp -R` at the shipped period of 250,007 on CPU 2,
  with paranoid −1. The fixed period made sample-count shares equivalent to the old table's
  period-weighted shares. Each recording held 9,528–13,277 samples. For the latency
  comparison, subtract `IbsOpData[15:0]` (completion to retirement) from
  `IbsOpData[31:16]` (tag to retirement) and sum by function. Samples without a matching raw
  IP or nonnegative latency remained in the count comparison. These accounted for at most
  0.33% of any synthetic recording.
- On a Core Ultra 7 270K Plus, perf 7.0.14 recorded `cpu_core/cycles/pp` on P-core 2. The
  initial runs throttled at the shipped period under this host's 1,000 Hz limit. The table
  uses the runs at 8,000,009 cycles, with double the iterations and 406–834 samples per run.
  These and the Zen 5 recordings in the table had zero loss or throttle records.
- Perf control FIFOs on both hosts enabled sampling after setup and a full warmup traversal
  and disabled it after the loop. A separate `perf stat` pass over the same window
  measured wall time and grouped user cycles and instructions, with 100% counter running
  time. On Intel, both events were bound to `cpu_core`. On Zen 5, the event group was
  `{cycles:u,instructions:u}`.

To reproduce the Zen 5 caller run, use Rust 1.98.1 and a core allowed to sample IBS.
Use `callee` for the reverse orientation and `256 400000000` for either L1 control.

```sh
rustc -C opt-level=3 -C debuginfo=1 -C relocation-model=static -o boundary docs/amd-ibs-boundary.rs
mkfifo ctl ack
perf record -e cycles:pp -R -c 250007 -D -1 --control=fifo:ctl,ack -- \
  taskset -c 2 ./boundary caller 4194304 5000000 ctl ack
```

Find the function boundaries with `nm -S boundary` and inspect the call and load with
`objdump -d boundary`. Use `perf script -F ip,sym,period` for the sample counts and
`perf report -D` for the raw IBS records. For the counter control, run
`perf stat -e '{cycles:u,instructions:u}'` with the same delay, control FIFOs and workload.

### Consumer rows

Three Zen 5 recordings per row used the same IBS event and period. For these recordings,
perf followed the process from launch and grouped samples by ELF symbol. The rind rows used
150,000 calls through swole's timed protocol (about 0.9 s). The moq row used Criterion's
one-second profile mode and a benchmark binary built with symbols.

| Consumer row | Top ELF symbol | IBS sample share | Tag-to-complete share | Function TVD |
|---|---|---:|---:|---:|
| rind SHA-256 16 KiB, rind | `sha256_compress_blocks_shaext` | 98.4–98.5% | 98.6–99.5% | 0.004–0.011 |
| rind SHA-256 16 KiB, RustCrypto | `sha2::sha256::x86_sha::compress` | 99.3–99.5% | 99.7% | 0.003–0.004 |
| moq Lite-07 video varint decode | `moq_net::fuzz::LiteSample::decode` | 98.2–98.3% | 97.5–98.1% | 0.002–0.008 |

The two ways of counting agreed on the top symbol and moved its share by at most 1.1
percentage points. Each of these rows spends almost all of its samples in one symbol.
The call-boundary audit shows how much the distributions can differ when work and stalls
fall in different functions.

The rind `sha2` release artifact had SHA-256
`b094c607e3e5ccf57528a47a78ae438bc95cf57711585a9df70f4a1ce9f8bd07`. The moq binary was
the `moq-net` `varint` benchmark at
[`5370d20287`](https://github.com/moq-dev/moq/commit/5370d202872e90291a442218f10b72ea8bcf9b28),
built with the `fuzz` feature and `-Cstrip=none -Cdebuginfo=1`, and run with
`--bench --exact --profile-time 1 lite_varint/decode/Video/moq-lite-07`.

## AMD IBS latency weighting in inspect --native

`swole inspect --native` on an IBS host asks each `cycles:pp` sample for its raw data
(`PERF_SAMPLE_RAW`), reads `IbsOpRip` and `IbsOpData` from it, and weighs the sample by its op's
tag-to-retire cycles less its completion-to-retire cycles. A sample whose `IbsOpRip` is not its
own instruction pointer, or whose raw data is too short, fails the run, as misread. One with
`IbsRipInvalid` set is kept by the kernel at the address its interrupt landed on, and one whose
16-bit counters say its op completed after it retired, as an op that outlasts them may, has no
latency to read; both weigh nothing, and the report counts them. Repeated runs of the shipped
code measured what those weights are fit to show and how many samples they need.

### Setup

- **Host:** a Ryzen 9 5900XT (Zen 3), kernel 6.18.63, `perf_event_paranoid` 1, with `CAP_PERFMON`
  granted to the swole binary alone. No Zen 5 host was free then, so these runs are Zen 3's; a
  later [Zen 5 check](#zen-5-check) confirmed the decode there. The tag and completion counters
  have kept their bits since family 10h.
- **Throttling:** the kernel had lowered `perf_event_max_sample_rate` to 15,000, so it throttled
  250,007 and swole backed off to 1,000,003 in most runs, 500,009 in the rest. That took 4,200 to
  9,400 samples a second of calls, where PEBS takes about 20,000.
- **Load:** the host was shared with other agents' proof builds, at a load of 10 to 58 on 32
  hardware threads. swole leased CPU 15, but nothing controlled what ran on its SMT sibling, CPU 31.
  No run loaded the sibling on purpose, so there is no controlled busy-SMT comparison.
- **Benchmarks:** three synthetic loops through swole's timed protocol: a pointer chase through a
  randomly ordered 128 MiB cycle (`at = chain.next[at]`, with its bounds check), the same chase
  through 2,048 entries that stay in L1, and the dependent `div` loop from
  `tests/inspect.rs`. The consumer rows were rind
  `79e14423`'s `rsa_priv.rs`
  `rsa2048_pkcs1_sha256_sign::{ring, rind, rustcrypto}` and `sha2.rs` `sha256::rind[16KB]`,
  built against this harness. Each ran three times at a span of 1 s of calls, and the rind rows
  three more times at 4 s.
- **TVD:** taken between each pair of runs over what the report prints: its 5 functions, 10
  lines, and up to 120 instructions of each of 3 symbols. So it bounds the shift in what a reader
  sees, not the whole distribution.

### Weights find waits, not cycles

| loop (three runs at 1 s) | where the weight lands |
|---|---|
| DRAM chase | loads 50.1–50.4%, the `cmp` bounds check on each loaded index 49.5–49.8% |
| L1 chase | loads 24.2–26.1%, `cmp` 25.4–26.0%, the `black_box` store 45.6–47.5% |
| dependent `div` | both `div`s 17.9–19.4%; the `add`, `or`, `shr`, and `jne` that wait on them the rest |

Tag-to-complete counts the cycles an op waits for its operands, so every op that consumes a
stalled result inherits the stall. In the spike's C chase, the load's only consumer was the next
load, and it took 99.3%. Rust's bounds check reads each loaded index, so it takes half. PEBS on
the same Rust chase (Core Ultra 7 270K, 20,002 samples) put 99.7% on the loads and none on the
`cmp`. On the
divide, PEBS put 82% on the `div` itself, and the weights leave it under a fifth.
Function shares hold (99.85% on the chase function), and line shares hold where each load
and its consumer share a line. Where they do not, as in this chase, where rustc gave the loads
line 0, the line view splits the stall between the line and "no source line". The weights are
therefore shares of sampled latency, a diagnostic of where ops wait, and never shares of cycles.
The report labels them that way.

### Sample count

| benchmark | samples at 1 s | function / line / instruction TVD at 1 s | worst top-10 line at 1 s | samples at 4 s | function / line / instruction TVD at 4 s | worst top-10 line at 4 s |
|---|---|---|---:|---|---|---:|
| ring RSA-2048 sign | 4,517–5,125 | 0.009–0.021 / 0.028–0.055 / 0.169–0.180 | 1.42 points | 17,971–18,389 | 0.005–0.010 / 0.016–0.029 / 0.093–0.096 | 1.17 points |
| rind RSA-2048 sign | 4,478–9,180 | 0.004–0.009 / 0.009–0.013 / 0.219–0.253 | 0.95 points | 17,629–23,450 | 0.035–0.151 / 0.042–0.136 / 0.172–0.208 | 10.50 points |
| RustCrypto RSA-2048 sign | 4,385–4,604 | 0.003–0.021 / 0.017–0.052 / 0.092–0.116 | 2.34 points | 17,644–19,368 | 0.005–0.011 / 0.015–0.018 / 0.051–0.056 | 1.12 points |
| rind SHA-256 16 KB | 9,292–9,353 | 0.002–0.004 / 0.003–0.004 / 0.094–0.100 | 0.33 points | 18,379–18,576 | 0.001–0.006 / 0.001–0.005 / 0.106–0.215 | 0.38 points |
| DRAM chase | 4,209–4,569 | 0.000–0.001 / 0.001–0.002 / 0.016–0.027 | 0.35 points | | | |
| L1 chase | 4,650–4,680 | 0.000 / 0.009–0.017 / 0.012–0.021 | 1.60 points | | | |
| dependent `div` | 4,715–9,357 | 0.000–0.001 / 0.002–0.022 / 0.031–0.037 | 2.20 points | | | |

- At about 18,000 samples, the multi-function rows land every top-10 line within about a point
  of another run's, as the spike's unweighted IBS and PEBS profiles did at 20,000. ring's and
  RustCrypto's line and instruction TVD about halve from 1 s. At 4,500 samples, RustCrypto's
  lines move by up to 2.3 points.
- One 4 s rind RSA run put 12.8% of its latency on `gather_columns`, the constant-time table
  gather that no other run listed, and moved `bignum_emontredc_8n` from 54% to 45%. A miss
  weighs hundreds of cycles where a hit weighs a few, so when the host's other work evicts
  the table, the weights move further than cycles would. More samples cannot fix that; the
  report's label that shares move with the host's load covers it.
- The samples with no recorded address (`IbsRipInvalid`) were 0.01% to 2.5% of a run. No sample
  had more completion-to-retire cycles than tag-to-retire cycles.

So `inspect --native` samples until it holds **20,000 samples** on either vendor, rather than
for a fixed second. That is about a second of PEBS, and 2 to 5 s of IBS on a host that throttles
it as this one does, capped at 10 s of wall time.

### Zen 5 check

On a Ryzen 9 9950X (Zen 5, `ibs_op` with `zen4_ibs_extensions`), Fedora kernel 7.3.3,
`perf_event_paranoid` 1, with `CAP_PERFMON` granted to the swole binary alone, the shipped code
read every sample's raw data with the Zen 3 layout: each valid `IbsOpRip` matched its sample's IP,
and no record overran swole's budget. The end-to-end DRAM-chase test in `tests/inspect.rs` sampled
and passed. rind `9c945bbb`'s `rsa2048_pkcs1_sha256_sign::ring` took 20,030 samples in 0.89 s of
calls at the shipped period of 250,007, unthrottled, with 30 (0.15%) weighing nothing. Its latency
landed 58.2% in `bn_sqrx8x_internal`, 30.0% in `mulx4x_internal`, and 7.5% in the kernel, spread
over `adcx`/`adox` lines of 1.4% or less. The host ran other agents' builds at a load of about 45
on 32 hardware threads.

## Reproduce

The throwaway scripts that drove these runs are kept out of the tree, at the
[`spike/native-inspect` tag](https://github.com/kixel-ai/swole/tree/spike/native-inspect/docs/native-inspect).
`rec.sh` records one rind benchmark through swole's timed protocol. `ana.py` resolves samples
to lines and instructions and computes the tables above (`top`, `stab`, `halves`, `skid`,
`shift`). `ibs.py` decodes raw IBS op samples, and `skid.c` is the synthetic loop program.
