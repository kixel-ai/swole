# Why `sim` stays on Valgrind

`sim` counts under Valgrind Callgrind, which swole's flake builds with
[one small patch](/nix/valgrind-guest-rdtsc-rdrand.patch) pinning the guest's `rdtsc` and hiding
`rdrand` (see the [README](/README.md#the-cpus-own-randomness-and-clock)). This spike measured
stock Valgrind, as it was then. A measured spike (2026-11-29) asked whether a QEMU
TCG plugin or a DynamoRIO client could replace it at 3 to 8 times the speed while keeping exact
repeatability, the cache and branch simulation, and per-function attribution. **Verdict: no-go
for both.** Neither reaches 3 times on the processes `sim` actually runs, and both would give up
the cross-host exactness that only `sim` promises.

- **QEMU TCG** starts faster than Valgrind but translates code no faster than Valgrind's core,
  so on moq's benchmark processes it is no faster. A minimal plugin that does what `sim` needs
  ran 1.4 times faster than Callgrind when every instruction was instrumented, 1.3 times faster
  on swole's tiny fixture, and 1.2 to 1.7 times *slower* on moq's benchmark processes.
- **DynamoRIO** runs uninstrumented code about 3 times faster than Valgrind's core. But its stock
  cache simulator is 14 times slower than Callgrind. No custom client was built: adding the QEMU
  prototype's simulation cost to DynamoRIO's client-free times estimates a port of it at about 2
  times on instrumented work and 3 times on moq's short processes, before the client spends
  anything on dispatch, symbols, or output. DynamoRIO is not in nixpkgs, and its
  last stable release is 11.3.0 from January 2025.
- **Both** run the program at the addresses the host kernel picks, so their simulated misses move
  with ASLR and the kernel's mmap layout. Valgrind places the program itself.

What makes `sim` slow is fixed cost per process: Valgrind's start-up (76 ms for `/bin/true`)
plus the target's own start-up at Valgrind's core speed, paid once for each benchmark. A faster
simulator does not remove that, but not running Valgrind does:
[local and cross-host reuse](/README.md#reuse)
of exact results skip it for every unchanged benchmark, and
[dropping CodSpeed](/quest/m0/drop-codspeed.md) ends the median of 5 runs that a CodSpeed
target's benchmarks take today.

## Setup

- Host: x86_64, 24 cores, Linux 7.0, shared with other jobs (load 11 to 17), so each table gives
  the minimum of 5 to 10 `hyperfine -N` runs, with one warm-up.
- Valgrind 3.27.1 (the dev shell's), run with swole's options: `--tool=callgrind
  --instr-atstart=no --cache-sim=yes --branch-sim=yes` and the pinned `--I1`, `--D1`, and `--LL`.
  Every tool was invoked directly, without the preload that pins randomness and time or the
  launch padding `sim` adds, so these are timings, not `sim`'s exact counts.
- QEMU 11.1.2 from nixpkgs (`qemu-x86_64`, which loads plugins). Its contrib `cache` plugin,
  built from the same source, used the same geometry.
- DynamoRIO 11.3.0-1, from the release tarball. `drcachesim` used the same geometry.
- A prototype QEMU plugin of 280 lines of C (`spike.c`, linked below) that does what `sim` needs.
  It decodes Callgrind's client requests (zero, start, stop, dump) from the magic `xchg rbx, rbx`
  sequence and answers `RUNNING_ON_VALGRIND`. It simulates I1, D1, and LL as set-associative LRU
  caches the way Cachegrind's `cg_sim.c` does, plus a 2-bit conditional predictor indexed by
  address and global history and an indirect BTB. It also adds up each function's self cost by
  ELF symbol. It does not write Callgrind's format.
- A floor plugin (`floor.c`) puts an empty callback on every instruction and memory access, which
  is the least any QEMU simulator pays before it simulates anything.
- Workloads: moq's `moq-json` `codec` benchmarks (moq `95165ab`, CodSpeed's crates, as
  `swole sim -- -p moq-json --bench codec --features bench` runs them); swole's own fixture
  benchmarks; and `bzip2 -9` on 2 MB (870M instructions), with instrumentation on throughout.

## Benchmark processes

One benchmark, one process, as `sim` launches it. Each moq process runs about 160M instructions
outside the bracket (the harness and every group's setup) and between 2.5K and 7.1M inside it.

| process | native | Callgrind, as `sim` runs it | Valgrind `--tool=none` | QEMU, no plugin | QEMU prototype | DynamoRIO, no client |
|---|---|---|---|---|---|---|
| moq `bounded[10000]` (7.1M bracketed) | 25 ms | 255 ms | 218 ms | 199 ms | 431 ms | 73 ms |
| moq `snapshot[big_static]` (1.1M) | 19 ms | 205 ms | | | 248 ms | 64 ms |
| moq `unbounded[100]` (2.5K) | 17 ms | 191 ms | | | 245 ms | 66 ms |
| moq target, no benchmark selected | 21 ms | 159 ms | 181 ms | 108 ms | 243 ms | 65 ms |
| swole fixture `sized[4000]` (16K) | 7 ms | 100 ms | 106 ms | 34 ms | 77 ms | 31 ms |

Valgrind's core accounts for 85% of a moq process under Callgrind (218 of 255 ms), and plain QEMU
is no faster (199 ms). The prototype is slower than Callgrind because QEMU plugins instrument at
translation time: the 160M unbracketed instructions still pay for their callbacks, while
Valgrind's `--instr-atstart=no` leaves them uninstrumented. A plugin that flushed and retranslated
on every start and stop (`qemu_plugin_reset`) could at best reach plain QEMU's speed, which is
Valgrind's. On swole's fixture, whose process is nearly all start-up, QEMU's shorter start-up
wins (34 ms against 106 ms), but a real benchmark target's own start-up runs at translation
speed, as moq's do.

## Instrumented throughout

`bzip2 -9` on 2 MB: 870M instructions, 330M data accesses, 109M conditional branches.

| run | time | vs Callgrind with simulation |
|---|---|---|
| native | 92 ms | |
| Valgrind `--tool=none` | 351 ms | |
| Callgrind, no simulation | 1.27 s | |
| **Callgrind, cache and branch simulation** | **4.25 s** | 1 |
| QEMU, no plugin | 289 ms | |
| QEMU floor, inline counters | 608 ms | |
| QEMU floor, empty callbacks | 1.13 s | |
| **QEMU prototype** (caches, branches, functions) | **3.07 s** | 1.38× faster |
| QEMU contrib `cache` plugin (L1 and L2, no branches) | 13.4 s | 3.2× slower |
| DynamoRIO, no client | 123 ms | |
| DynamoRIO `inscount` sample | 265 ms | |
| DynamoRIO `drcachesim` (online) | 59.5 s | 14× slower |

The prototype spends about 1.94 s more than the floor (3.07 against 1.13 s), simulating about
1.3 billion events at roughly 1.5 ns each. A backend that simulates Callgrind's events one by one
the way the prototype does pays about that. With no instrumentation cost at all, a DynamoRIO port
of it would take 123 ms plus 1.94 s,
which is 2.1 times faster than Callgrind. On moq's short processes, DynamoRIO's 64 to 73 ms plus
the bracketed instructions at 2.2 ns each (up to 16 ms) is 2.8 to 3.1 times faster. That is the
ceiling before dispatch, symbols, and output, and it sits at the bottom of the target.

## Fidelity and repeatability

- **Bracketing works under QEMU.** Under the prototype, swole's harness and CodSpeed's hooks
  bracket and name each benchmark. Ir matched Callgrind's to within the request sequence at the
  bracket's edge: 7,093,717 against 7,093,702 for moq's `bounded[10000]`, and 16,042 against
  16,029 for the fixture's `sized[4000]`.
- **The other events differ by definition, so every existing series would restart.** Callgrind
  counts a read-modify-write instruction (the fixture's `add %rdx,(%rsp)`) as one write, while
  QEMU reports a read and a write: Dr 9 against 4,009. Callgrind's `Bi` leaves out returns: 7,045
  against QEMU's 2.5M on bzip2. Over bzip2, the prototype's D1 misses came within 11% (reads) and
  22% (writes) of Callgrind's, and its mispredicts within 9%.
- **QEMU's counts move with the host's address layout.** With ASLR on, repeated runs of moq's
  `bounded[10000]` differed by one conditional mispredict (19,917 against 19,918). Under
  `setarch -R` they repeated exactly, but their D1 read misses differed from the ASLR-on runs'
  (42,705 against 42,351), and Ir by 8, because the layout itself had changed. QEMU's `-R`, which reserves the guest's address space so
  QEMU places mappings itself, fails for x86_64 guests ("Cannot allocate vsyscall page"). An exact
  QEMU count would need ASLR off, plus the host kernel's mmap layout (kernel version, stack
  rlimit) in the fingerprint, or a patched QEMU. DynamoRIO also runs the program at addresses the
  kernel chooses.

## Against the criteria

| criterion | Callgrind (today) | QEMU TCG plugin | DynamoRIO client |
|---|---|---|---|
| Speed on moq's benchmark processes | 1 | 0.6 to 0.8× measured; at most about 1× | at most about 2.8 to 3.1× (estimated) |
| Speed, instrumented throughout | 1 | 1.38× measured | at most about 2.1× (estimated) |
| Exact across runs and hosts | yes for `sim`'s single-threaded counts (pinned inputs, padded launch, matching fingerprint); the layout is Valgrind's own | ASLR off, and the kernel's layout fingerprinted | the same as QEMU |
| Cache and branch simulation | built in | to write and maintain | `drcachesim` is 14× slower and has no branch predictor; otherwise to write |
| Per-function self cost (what swole reads) | DWARF names, every object | ELF symbols of the executable and the loader only; libc unnamed | `drsyms` can do it; to write |
| Another architecture on this host | no | yes: `qemu-aarch64` runs aarch64 code on x86_64 (not measured; the request decoding is x86_64-only) | no |
| Nix | the dev shell's `valgrind`, version pinned | nixpkgs `qemu` plus a plugin built against its header | not in nixpkgs: package the release tarball |
| Maintenance | none when measured; now one small patch to rebase on each bump | a C plugin against an API whose version 7 changed every callback's signature | a C or C++ client; no stable release since January 2025, only weekly builds |

The one thing QEMU offers that Valgrind cannot is counting another architecture's build on the
same host. It is not worth a backend while QEMU is no faster and its counts are not exact.

## Reproduce

The prototype plugins and the scripts that drove these runs are kept out of the tree, at the
[`spike/fast-sim` tag](https://github.com/kixel-ai/swole/tree/spike/fast-sim/docs/sim-backends).
`setup.sh` there pins the nixpkgs revision measured, builds the plugins, and lays out what the
others expect.
