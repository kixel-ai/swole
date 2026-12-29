# `bench` launch and counter spike

Measured 2026-12-28 on the Linux host used for this quest. This document records the
throwaway experiments behind the launch and counter decisions. No prototype protocol or
runner code from the experiments is part of this change.

## Host and workloads

- Fedora 45, Linux 7.3.10-300.fc45.x86_64, XFS.
- AMD Ryzen 9 9950X, 32 logical CPUs, `powersave` governor.
- `kernel.perf_event_paranoid=1`, no `CAP_PERFMON`, and the five native CPU events
  reported by `swole doctor` were available.
- The benchmark processes used the existing native `bench` path. They kept host ASLR,
  clock, and randomness, and used the existing 960 KiB argument/environment padding.
- `moq` snapshots covered the varint benchmark and the setup-heavy session benchmark.
  The staged executables were about 3.57 MB and 146 MB respectively.
- `rind` snapshots covered AES-GCM and rustls. The staged executables were about 17.26 MB
  and 37.3 MB respectively.

The paired tests used the existing `swole bench` stopping rule and its 95% confidence
interval. An A/A false directional verdict is a run whose identical sides were reported as
faster or slower instead of `unchanged`.

## What the current launch spends

`Launch::native` invokes external `cp --` for each fresh timing process. On this XFS host,
GNU `cp` selected `FICLONE` by default. A traced copy of the 17,261,720-byte AES-GCM
executable took 147 microseconds of traced syscall time, made no source-sized reads or
writes, and created a reflink. The same copy with `cp --reflink=never` took 1.207 ms of
traced syscall time and read and wrote 17,261,720 bytes. Twenty-copy wall measurements were
0.02 s with the default and 0.05 s with `--reflink=never`. The default therefore avoids
I/O on this filesystem while retaining the staging and fresh mapping behavior. Other
filesystems can make the current `cp --` path a full copy.

The setup-heavy `moq` session row was

```
rs/moq-net/benches/session.rs::session_delivery_broadcasts[
  moq-lite-07/relays=1/publishers=1/broadcasts=4096/viewers=16/watch=1/frame=64]
```

A current-path run reported 588.010 microseconds per call, 1,408,836,069 setup bytes, and
1,480,769,536 bytes of maximum RSS. The complete one-row runner run was about 9.4–9.6 s.
The measured call is therefore much smaller than the setup, process, staging, and separate
counter and heap passes around it.

One instrumented paired run of the same 146 MB snapshot gives the phase breakdown below.
The process-ready measurement includes the harness setup and its first unmeasured call, so it
is shown beside the harness's setup timer and those two rows must not be added together. The
remaining orchestration includes pipe and process coordination that the temporary logger did
not attribute to a named phase. `outblocks` is the Linux child I/O-block counter for the run.

| phase | separate passes | folded terminal count | notes |
|---|---:|---:|---|
| staging | 42.0 ms | 42.0 ms | fresh executable staging across launches |
| 960 KiB padding | 3.6 ms | 3.8 ms | environment construction |
| process ready, including setup | 26.94 s | 26.48 s | includes the setup timer and first unmeasured call |
| setup timer inside those processes | 26.83 s | 26.38 s | 1,408,862,637 and 1,408,998,997 setup bytes |
| doubling warmup | 78.5 ms | 78.0 ms | not counted in kept samples |
| kept timed samples | 44.0 ms | 44.0 ms | the measured call itself is about 0.59 ms |
| counter pass | 4.12 s | 1.84 s | folded cell includes both processes’ terminal output and exit |
| heap pass | 5.76 s | 5.77 s | still a separate pass |
| whole paired run | 60.23 s | 54.99 s | 8.7% lower in this one run |
| untimed process exit and teardown | 23.25 s | 20.73 s | about 0.95 s per process, including exit waits and teardown |
| child I/O blocks | 288 | 264 | Linux `ru_oublock` units |

## A/A launch comparisons

The first table is five real `moq` varint pairs through the production copy path. The
second is five pairs using a throwaway Unix hardlink staging prototype. The executable path,
environment padding, pair order, and confidence calculation stayed the same. Every run was
`unchanged`.

| run | copy change | 95% interval | hardlink change | 95% interval |
|---:|---:|---:|---:|---:|
| 1 | +0.20% | -0.97% to +0.97% | -0.44% | -1.47% to +0.78% |
| 2 | -0.59% | -1.90% to +0.89% | -0.27% | -1.08% to +0.57% |
| 3 | -0.31% | -1.29% to +0.92% | +0.26% | -1.29% to +1.49% |
| 4 | -0.59% | -1.96% to +1.58% | -0.37% | -1.43% to +1.11% |
| 5 | +0.08% | -0.84% to +1.10% | -0.33% | -1.24% to +0.40% |

Both variants had 0/5 false directional verdicts. The median absolute interval half-widths
were 1.10% for the copy path and 1.12% for the hardlink prototype. The hardlink run's
observed small-benchmark runner wall was roughly 1.2–2.5 s, compared with roughly 1.6–3.0 s
for the copy path. This is a small sample and includes process and scheduling noise.

A second, instrumented snapshot matrix exercised six A/A runs for each of two `moq` varint
builds (`varint3`, `varint4`) and two `rind` AES-GCM builds (`aes3`, `aes_gcm4`) with each
of copy, direct execution, and stripped-image staging. That is 72 A/A runs in total. Every
run's `swole` verdict was `unchanged`, although one direct-exec interval excluded exactly
1.0 while remaining inside the harness's ±2% practical band. The table reports each build
separately so a fixed build offset is visible. `pairs` is the median adaptive pair count,
`wall` is the instrumented runner wall, `wall / pair` is the median per-run wall less the
counter and heap passes divided by that run's pairs, and `interval` is the confidence
interval half-width.

| build | launch | runs | false verdicts | pairs | median wall | wall / pair | median interval |
|---|---|---:|---:|---:|---:|---:|---:|
| `varint3` | copy | 6 | 0 | 80 | 1.398 s | 15.71 ms | 1.37% |
| `varint3` | direct exec | 6 | 0 | 80 | 1.090 s | 11.48 ms | 1.01% |
| `varint3` | stripped image | 6 | 0 | 80 | 1.301 s | 14.24 ms | 1.12% |
| `varint4` | copy | 6 | 0 | 80 | 1.420 s | 15.51 ms | 1.05% |
| `varint4` | direct exec | 6 | 0 | 80 | 1.068 s | 11.72 ms | 1.21% |
| `varint4` | stripped image | 6 | 0 | 80 | 1.291 s | 14.14 ms | 1.03% |
| `aes3` | copy | 6 | 0 | 20 | 0.375 s | 17.38 ms | 0.78% |
| `aes3` | direct exec | 6 | 0 | 15 | 0.209 s | 12.84 ms | 1.06% |
| `aes3` | stripped image | 6 | 0 | 10 | 0.200 s | 17.84 ms | 1.10% |
| `aes_gcm4` | copy | 6 | 0 | 15 | 0.285 s | 18.06 ms | 0.86% |
| `aes_gcm4` | direct exec | 6 | 0 | 10 | 0.150 s | 13.29 ms | 1.01% |
| `aes_gcm4` | stripped image | 6 | 0 | 15 | 0.278 s | 17.30 ms | 0.70% |

The corresponding median Linux child I/O-block counters were 1,416 for each `varint3` and
`varint4` launch variant, 428/344/264 for `aes3` copy/direct/stripped, and 348/264/348 for
`aes_gcm4` copy/direct/stripped. These counters include process output and loader activity,
so they are a disk-I/O proxy rather than a byte count. Direct execution reduced wall per pair
by about 21–27% on every build. Stripped staging reduced varint wall per pair by about 9%,
but its AES-GCM rows were mixed. This speed result does not override the page-placement
concern that makes direct exec and hardlinks unsafe as defaults from this spike.

The 37.3 MB rustls snapshot had three plain copy A/A runs with a median wall of 0.992 s,
a median wall per pair of 85.42 ms, a median interval half-width of 0.70%, and all
`unchanged`. Three plain direct runs had a median wall of 0.793 s, 67.19 ms per pair, and a
0.81% half-width. Three stripped runs had a median wall of 1.667 s, 77.64 ms per pair, and a
0.46% half-width. Three folded-counter copy runs had a median wall of 0.917 s
and a 0.78% half-width, also all `unchanged`. It was a non-threaded resumed-handshake row,
so it does not cover the threaded rustls rows.

The large setup-heavy session snapshot had one exploratory direct run and one stripped run.
Both were `unchanged`, with shifts of -0.66% and -0.30%, broad interval half-widths of 7.06%
and 8.75%, and whole-run walls of 58.37 s and 58.44 s versus 60.23 s for copy. Their wall
per pair was 4.85 s and 4.87 s versus 5.04 s for copy. One run per variant cannot establish
a launch effect, but it confirms that both alternatives can execute this binary through the
prototype.

The matrix is evidence that these identical-side cases did not expose a practical-band
page-coloring bias, with the important boundary that it is one Linux host and a small number
of benchmark shapes. Direct exec's `varint3` median was +0.65% while its `varint4` median was
-0.06%, so the builds do not support treating a single inode as neutral. It does not
validate a direct-exec or `memfd_create` implementation. Direct exec would stop giving each
side a staged path, and a memfd path has different loader, symbol, permissions, and
portability behavior. Hardlinks need a same-filesystem fallback and retain one inode. Windows
currently has separate launch behavior and macOS does not provide the Linux mechanisms used
by these prototypes.

## Folded counter experiment

A temporary protocol-v4 harness accepted `count <n>` after the timing samples. It inherited
the already-open, disabled perf descriptors, checked that they were still zero before the
count, enabled profiling only around the terminal sample, and emitted the normal count
record. The production protocol remained v3 after the experiment was discarded.

The real `rind` AES-GCM process was run five times with `threads.so` loaded. Folded means one
process performed timing and the terminal count. Separate means one timed process plus one
counter process.

| run | folded | separate |
|---:|---:|---:|
| 1 | 11.2 ms | 1.7 ms |
| 2 | 0.7 ms | 1.3 ms |
| 3 | 0.6 ms | 1.7 ms |
| 4 | 0.8 ms | 1.1 ms |
| 5 | 0.6 ms | 1.1 ms |

The first folded run was a cold-start outlier. Steady-state medians were 0.7 ms folded and
1.3 ms separate. All five folded runs emitted count records and had no multiplexing error.

The setup-heavy `moq` session process was also run five times with the same terminal command.
The folded totals were 2,061.7, 2,131.5, 2,034.8, 2,028.9, and 2,055.1 ms. The corresponding
separate timed-plus-counter totals were 4,135.0, 4,041.4, 4,093.4, 4,055.1, and 4,184.0 ms.
The medians were 2,055.1 ms and 4,093.4 ms, a 49.8% reduction in this harness experiment.
The difference includes avoided setup, launch, and teardown, so it is not a claim that the
counter read itself costs half the run.

The instrumented A/A matrix's folded trials stayed `unchanged`, with no multiplexing errors.
The count values still need investigation. For identical `varint4` sides, six separate runs
reported 5,220.7 instructions on both sides. Six folded runs reported 5,010.8 on the base and
5,010.8 or 4,968.8 on the head. The folded count is about 4% below the separate count and two
folded runs disagreed between identical sides by about 0.8%. For identical AES-GCM sides,
both paths reported 491.0 instructions. The table makes the unresolved varint discrepancy
explicit.

| benchmark | separate base/head | folded base/head | interpretation |
|---|---:|---:|---|
| `moq` varint | 5,220.7 / 5,220.7 | 5,010.8 / 5,010.8 or 4,968.8 | count path is not yet exact |
| `rind` AES-GCM | 491.0 / 491.0 | 491.0 / 491.0 | no discrepancy observed |

A throwaway late-worker fixture spawned a worker on the terminal count. The prototype
reported the late thread, rejected its calling-thread-only count, widened the timed pair
from 10 to 40 pairs, and reran on the wider CPU set. That run did not fold the widened,
threaded benchmark. Folding was exercised only for single-threaded cases, so savings and
every-thread count behavior for the threaded path remain unmeasured. This validates one
branch in the experiment only. It does not replace production tests for every-thread
inheritance, terminal command ordering, descriptor ownership, or a worker that outlives the
command.

Opening disabled perf descriptors on only one side was a separate perturbation check. The
six `varint4` shifts were +0.40%, +0.57%, -0.14%, +0.19%, +0.54%, and +0.42%, with intervals
-0.89%..+1.70%, -0.54%..+1.68%, -1.21%..+1.49%, -0.70%..+1.70%, -0.58%..+1.72%, and
-1.39%..+1.77%. The six AES-GCM shifts were +0.36%, +0.12%, -0.00%, +0.60%, -0.14%, and
+0.08%, with every interval including zero. Five of six varint runs were slower with the
descriptors, so six runs do not rule out a small perturbation.

## Decisions

### Launch replacement

**No-go for a production launch replacement from this spike.** The hardlink prototype kept
one inode and therefore does not preserve the fresh page-placement guarantee. Direct exec
also showed build-dependent offsets, and six A/A trials per build are too small to rule out
a fixed offset whose interval stays inside the practical ±2% band. Keep the current `cp --`
path. A future quest may revisit staging only after many independently built or copied inode
pairs, a measured zero-exclusion rate, and explicit same-filesystem, loader, and portability
fallback tests. The `spike/bench-launch` tag at commit `6ef562c7` contains the instrumented
copy, direct, stripped, descriptor, folded, and late-worker prototype. The earlier hardlink
binary prototype was not retained in the tag.

### Folded counters

**Promising, but no production go yet.** Folding reduced the one setup-heavy paired run by
8.7% overall and the isolated timed-plus-counter subprocess total by 49.8%, but the folded
varint count changed by about 4% and disagreed between identical sides in two runs. Before a
dedicated implementation can land, require a versioned wire design, disabled-counter checks
around timing, exact count parsing, an explanation for the folded/separate count gap, late-
thread and every-thread handling, clean interaction with heap and recorded counters, and
platform-specific behavior where perf counters are unavailable. The `#[bench]` source API
needs no change.

## Limitations

This spike ran on one Linux/XFS host, with native wall clock and randomness. Direct and
stripped launch variants had six trials each on the 3.6 MB and 17.3 MB builds, three trials
each on the 37.3 MB rustls build, and one exploratory trial each on the 146 MB session build.
The large-session alternatives therefore remain too lightly sampled for a conclusion. No
memfd measurement was made, and the hardlink table has five trials only. The A/A samples were
identical-side experiments and
cannot establish that a future launch implementation is correct on macOS, Windows,
non-XFS filesystems, static binaries, unusual loaders, or binaries with self-referential
`/proc/self/exe` behavior. The folded measurements are prototype process experiments, not a
production protocol or an exactness proof. The throwaway sources, binaries, and logs remain
ignored under `.tmp` and are intentionally excluded from the PR.
