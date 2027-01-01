# Why `estimated cycles` keeps KCachegrind's formula

REP string instructions have a separate byte and element cost in `estimated cycles` since #582.
This adjustment does not change the no-go verdict below on replacing the model with an out-of-order
core simulation.

The original model estimated cycles as `Ir + 10 L1 misses + 100 LL misses + 20 mispredicts`, which gave a `div` and
an `add` a cycle each. A spike (2026-12-30) scheduled SwoleSim's real trace on a deterministic
out-of-order core instead, and compared both with `cycles:u` on two hosts. **Verdict: no-go for
replacing `estimated cycles`.**

- **It is far closer in absolute terms, but only once warm.** From `sim`'s cold start the core's median
  error is still 90 to 921% on rind and moq. Replaying one uncounted call first cuts it to 26 to 55%, against 249 to
  363% for the formula with the same warming.
- **It does not judge changes better**, which is what `sim` gates merges on. Over ten real optimization
  commits, today's formula called 4 of 69 (Zen 5) and 5 of 49 (Arrow Lake) reproducible native changes
  backwards. The core called 6 and 6 backwards cold, and 4 and 5 warm. Either way it moved more benchmarks
  whose native cycles stood still.
- **It is deterministic and affordable on suites**, and doubles a long benchmark's time.

So `EVENTS`, `BACKEND`, the formula, and every series stay as they are, and no production quest follows.
[What would reopen this](#what-would-reopen-this) says which evidence would.

## Prototype

The code, kernels, scripts, and every report behind these tables are at the
[`spike/swolesim-cycle-model-trace`](https://github.com/kixel-ai/swole/tree/spike/swolesim-cycle-model-trace/spikes/swolesim-cycle-model)
tag, whose README recomputes them without a build. The older `spike/swolesim-cycle-model`,
`-corrected`, and `-corrected-v2` tags hold a standalone toy that never read the trace.

- **Descriptors.** `jit.rs` describes each instruction once, as it translates its block, from `iced-x86`'s
  `InstructionInfo`: the registers and flags it reads and writes, its address registers, port, latency, occupancy, and
  uops, with moves, zeroing idioms, and compare-and-branch pairs eliminated or fused.
- **Core.** `Sim::process` schedules each block with the cache and branch outcomes it already
  simulated: a Zen 5-class 8-wide core with a 448-entry reorder buffer, 16 fill buffers, 64 stores,
  store forwarding, and per-cycle port reservations, all in integers. A miss adds the formula's 10 or 100
  cycles to a load, and misses overlap. A mispredict redirects the front end 13 cycles after its branch resolves.
- **Left out.** Data prefetching, wrong-path execution, memory disambiguation, and SMT.
- **Warm variant.** `sim` empties its caches and predictor before each count, while `cycles:u`
  averages many warm calls. A second build replays the harness's uncounted call through the model
  first, for both estimates, to separate that difference from the core's.

Parameters come from published tables, not from fitting. LLVM's Zen 4 table gives the same latency within a cycle for
48 of 62 representative instructions. After a first comparison showed them, two omissions were
corrected: vector loads used every load unit, and straight-line code paid a full miss for each
instruction line. The results below are therefore not a blind test on rind, where both showed.

## Setup

- `fedora`: Ryzen 9 9950X (Zen 5), AVX-512. `desktop`: Core Ultra 7 270K Plus (Arrow Lake), its
  performance cores, no AVX-512. Both bare metal, `perf_event_paranoid=1`, `powersave` governor,
  shared with other jobs. `swole bench` fails on a multiplexed counter, and none did.
- SwoleSim from `eedf55b4`, moq `0566ebeb35`, and rind `d37c9fcb33` in its own dev shell.
- **Same-code-path gate.** A row counts only if `sim`'s `Ir` is within 2%, or 50 instructions, of
  `instructions:u`. Every synthetic row passes (within 49 instructions). moq passes 92 of 131 on
  `fedora` and 89 on `desktop`, rind 252 and 226 of 257.

Two causes were found. `sim` counts one call and `bench` averages many, so a benchmark whose calls differ
fails: eight warming calls admit 14 more moq rows on each host. The rest of moq's failures were not traced. On `desktop`, `sim` counts glibc's
`rep movsb` copies once a byte, which hardware counts as one instruction
([#582](https://github.com/kixel-ai/swole/issues/582)): one `rustls_bulk` row reads 3.3 times its native instructions there.

## Synthetic kernels

Each kernel is assembly with one bottleneck. Estimate over `cycles:u`, warm, where 1.00 is exact:

| kernel | Zen 5 formula | Zen 5 core | Arrow Lake formula | Arrow Lake core |
|---|---:|---:|---:|---:|
| dependent `add`s | 1.51 | 1.00 | 1.51 | 1.00 |
| independent `add`s | 5.42 | 0.92 | 4.65 | 0.78 |
| dependent `add`s of an immediate | 1.51 | 1.00 | 6.00 | 3.99 |
| dependent `div`s | 0.36 | 1.08 | 0.30 | 0.90 |
| dependent `vdivsd`s | 0.24 | 1.01 | 0.29 | 1.21 |
| dependent `vaesenc`s | 0.38 | 1.00 | 0.50 | 1.34 |
| independent `vaesenc`s | 1.51 | 1.00 | 1.95 | 1.30 |
| `sha256rnds2` chain | 0.50 | 1.00 | 1.01 | 2.01 |
| pointer chase, 256 KiB | 0.93 | 1.00 | 0.89 | 0.96 |
| independent loads, 256 KiB | 7.48 | 1.00 | 6.70 | 0.90 |
| pointer chase, 32 MiB | 0.85 | 0.87 | 0.60 | 0.61 |
| independent loads, 32 MiB | 3.47 | 0.45 | 1.46 | 0.19 |
| unpredictable branch | 1.15 | 0.75 | 1.12 | 0.74 |
| the same, as `cmov` | 6.57 | 0.99 | 4.72 | 0.71 |
| sum, one scalar a loop | 3.98 | 1.00 | 4.01 | 1.01 |
| sum, unrolled by four | 3.50 | 1.00 | 3.48 | 0.99 |
| sum, AVX2 | 2.60 | 0.55 | 4.40 | 0.94 |
| sum, AVX-512 | 2.64 | 0.59 | | |
| `vpmaddwd`, AVX-512 | 1.80 | 1.04 | | |
| `vpermd` chain, AVX-512 | 0.54 | 0.61 | | |

Over all 31 and 28 kernels, warm:

| host | estimate | median error | rank correlation |
|---|---|---:|---:|
| Zen 5 | formula | 103% | 0.712 |
| Zen 5 | **core** | **0.8%** | **0.994** |
| Arrow Lake | formula | 113% | 0.604 |
| Arrow Lake | **core** | **23%** | **0.953** |

One reference core cannot be both hosts: Arrow Lake runs `sha256rnds2` twice as fast and folds immediate
`add`s at rename.

## moq and rind

Rows that pass the gate, as median estimate over `cycles:u` / median absolute error, the error
being the larger of the two over the smaller, less one:

| suite | host | rows | formula, cold (today) | core, cold | formula, warm | core, warm |
|---|---|---:|---:|---:|---:|---:|
| moq-net `varint` and `codec` | Zen 5 | 25/32 | 42.3x / 4133% | 31.1x / 3005% | 6.4x / 544% | 1.45x / 60% |
| moq-net `varint` and `codec` | Arrow Lake | 25/32 | 38.6x / 3760% | 27.7x / 2671% | 6.8x / 584% | 1.59x / 73% |
| moq-json `codec` | Zen 5 | 19/28 | 10.3x / 929% | 4.1x / 310% | 5.1x / 406% | 1.41x / 41% |
| moq-json `codec` | Arrow Lake | 17/28 | 11.0x / 1004% | 4.7x / 370% | 5.6x / 462% | 1.36x / 36% |
| `kio` | Zen 5 | 48/71 | 14.5x / 1351% | 9.9x / 885% | 2.5x / 150% | 1.53x / 53% |
| `kio` | Arrow Lake | 47/71 | 15.4x / 1435% | 10.4x / 941% | 2.1x / 109% | 1.50x / 50% |
| `sha2` | Zen 5 | 57/57 | 8.6x / 763% | 2.7x / 169% | 5.6x / 461% | 0.93x / 9% |
| `sha2` | Arrow Lake | 55/57 | 8.2x / 718% | 3.6x / 257% | 4.7x / 374% | 1.53x / 53% |
| `aes_gcm` | Zen 5 | 50/50 | 21.0x / 1995% | 7.8x / 679% | 2.6x / 160% | 0.61x / 64% |
| `aes_gcm` | Arrow Lake | 50/50 | 15.9x / 1487% | 6.0x / 502% | 3.7x / 274% | 0.82x / 28% |
| `rustls` | Zen 5 | 93/98 | 5.6x / 455% | 1.6x / 57% | 4.2x / 321% | 0.84x / 19% |
| `rustls` | Arrow Lake | 78/98 | 5.3x / 433% | 1.6x / 63% | 3.9x / 290% | 0.85x / 20% |
| RSA | Zen 5 | 52/52 | 3.8x / 281% | 1.1x / 48% | 2.9x / 192% | 0.74x / 35% |
| RSA | Arrow Lake | 43/52 | 3.6x / 258% | 0.8x / 57% | 3.4x / 237% | 0.61x / 64% |

Over each repository:

| repository | host | estimate | median error, cold | median error, warm | rank, cold | rank, warm |
|---|---|---|---:|---:|---:|---:|
| moq | Zen 5 | formula | 1388% | 363% | 0.939 | 0.958 |
| moq | Zen 5 | core | 765% | 53% | 0.905 | 0.972 |
| moq | Arrow Lake | formula | 1610% | 350% | 0.923 | 0.945 |
| moq | Arrow Lake | core | 921% | 55% | 0.890 | 0.964 |
| rind | Zen 5 | formula | 509% | 249% | 0.970 | 0.991 |
| rind | Zen 5 | core | 90% | 26% | 0.943 | 0.995 |
| rind | Arrow Lake | formula | 496% | 276% | 0.971 | 0.994 |
| rind | Arrow Lake | core | 94% | 33% | 0.941 | 0.995 |

Cold, the core *lowers* the rank correlation: it makes the work itself cheaper, so the cold misses
weigh more. Warm, both rank well, since these suites span five orders of magnitude and instructions
alone order them.

## Does it judge a change better?

### Optimization commits

Both sides of ten commits, each native side measured three times: moq
`475f0820df7`, `311400a4904`, `a0101abf586`, and `6d22f96920a`, and rind `a886979771`, `8f732d5c36`,
`7bf71d0156`, `1fa2cb8ecd`, `5ca28a8de5`, and `3e82c168e7`. A benchmark *moved* if its median `cycles:u` changed
over 2% and no run of one side overlapped the other's, and *stood still* within 2%. The rest is noise. An estimate
is *wrong* if it moved over 2% the other way, and *missed* a change within 2%. An eleventh commit, rind
`e963500cc6`, does not build against the current harness and was left out.

| host | estimate | wrong | missed | right | moved while native stood still |
|---|---|---:|---:|---:|---:|
| Zen 5, 69 moved | instructions | 0 | 29 | 40 | 15/267 |
| | formula, cold (today) | 4 | 26 | 39 | 51/267 |
| | core, cold | 6 | 24 | 39 | 70/267 |
| | formula, warm | 6 | 20 | 43 | 54/267 |
| | core, warm | 4 | 19 | 46 | 70/267 |
| Arrow Lake, 49 moved | instructions | 1 | 28 | 20 | 25/282 |
| | formula, cold (today) | 5 | 22 | 22 | 56/282 |
| | core, cold | 6 | 24 | 19 | 73/282 |
| | formula, warm | 8 | 19 | 22 | 69/282 |
| | core, warm | 5 | 23 | 21 | 82/282 |

No column improves on both hosts without another getting worse. Differences of one to three
benchmarks are not significant, and moq supplies 60 of the 69 and 40 of the 49, mostly from one
commit, so this shows no benefit rather than proving there is none. Instructions alone were wrong
least.

### Alternative implementations

rind benchmarks up to eight libraries on the same operation and size. Of the pairs whose native cycles differ by
over 2% (one native run each):

| estimate | wrong, Zen 5 (488 pairs) | wrong, Arrow Lake (417 pairs) |
|---|---:|---:|
| instructions | 6.1% | 8.2% |
| formula, cold (today) | 14.8% | 15.3% |
| core, cold | 20.7% | 20.9% |
| formula, warm | 7.6% | 9.4% |
| core, warm | 6.4% | 12.0% |
| narrow core, warm | 7.4% | 8.2% |

The *narrow core* is a Skylake-class 4-wide one. It beats the Zen 5-class core on Arrow Lake and loses on
Zen 5, so which reference core is canonical decides which host's comparisons come out wrong.

## Repeatability

- Three cold runs on each host gave the same 14 counts for every row: 28, 131, and 257 on `desktop`,
  31, 131, and 257 on `fedora`. The 13 events that exist today equal `main`'s on every row.
- The two hosts have different fingerprints, since their CPUID differs, and most moq and rind rows run
  different code on them, as when glibc picks an AVX-512 copy. Wherever all 13 events agreed across
  the hosts, so did the core's cycles: 28 of 28 synthetic, 47 of 47 moq, and 6 of 6 rind rows.

## Overhead

`swole sim` end to end with nothing to build, alternating `main` and the prototype: median wall
time of 7 runs (5 for the rind suite), and the largest worker's peak RSS, polled every 4 ms.

| run | host | `main` | core | core, warm | peak RSS |
|---|---|---:|---:|---:|---:|
| synthetic | Arrow Lake | 0.30 s | 0.34 s | 0.34 s | 57 → 58 MiB |
| synthetic | Zen 5 | 0.27 s | 0.28 s | 0.30 s | 56 → 57 MiB |
| moq, 131 benchmarks | Arrow Lake | 2.54 s | 2.60 s | 2.85 s | 53 → 55 MiB |
| moq, 131 benchmarks | Zen 5 | ~3.38 s | ~2.85 s | ~3.34 s | 53 → 55 MiB |
| rind, 257 benchmarks | Arrow Lake | 21.5 s | 22.3 s | 29.2 s | 208 → 237 MiB |
| rind, 257 benchmarks | Zen 5 | 10.0 s | 12.3 s | ~21.2 s | 214 → 244 MiB |
| one RSA signature, 115M instructions | Arrow Lake | 0.98 s | 2.03 s | 3.26 s | 38 → 42 MiB |
| one RSA signature, 115M instructions | Zen 5 | 1.10 s | 2.21 s | 3.77 s | 37 → 40 MiB |

The hosts were shared, and runs marked `~` varied by half their median or more. The long signature shows the
model's own cost: about 1.1 s over 115M instructions, which doubles the run.
Speed alone would not rule the model out.

## What would reopen this

The absolute accuracy is real, but nobody gates on it, and `bench` measures it. Adopting the core
would restart every `estimated cycles` series, add a table of latencies to maintain for every instruction the translator
learns, and make warming the model part of the measurement. Reopen it if one of these changes:

- **A use for absolute cycles**, such as an estimated time where `bench` cannot run. The warm core is
  the starting point.
- **Better evidence on changes**: a set of commits with at least 100 reproducible native moves outside moq's group
  cache, on which the warm core is wrong or misses significantly less often than the formula on both
  Zen and Intel, without moving more benchmarks that stood still.

It would then split into a descriptor table checked against a published one ([M]), warm counting with its own
fingerprint ([S]), and the canonical core with property tests for chains, throughput, and miss overlap ([M]).
Warming alone is not worth a fingerprint change today: it halves the formula's error and the wrongly ordered
implementations, but not the changes judged backwards.
