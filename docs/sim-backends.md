# `sim` backends

`sim` counted under stock Valgrind Callgrind until SwoleSim, the production successor of the
first spike below, replaced it. Two measured spikes asked whether something else could count
faster while keeping exact repeatability, the cache and branch simulation, and
per-function attribution:

- **SwoleSim, a built-in x86_64 translator (2026-12-06): go.** A 2.5K-line prototype counted every
  measured benchmark process 5 to 14 times faster than Callgrind, and 10 to 29 times faster than
  the Callgrind and Valgrind heap passes `sim` ran then (for the heap totals it tracked). The 8
  benchmarks compared for repeatability gave byte-identical results across fresh runs, ASLR, and an
  Intel and an AMD host presented the same CPUID and libc. What it does not do yet is listed under
  [production risks](#production-risks).
- **QEMU TCG and DynamoRIO (2026-11-29): no-go.** Neither reaches 3 times Callgrind's speed on the
  processes `sim` runs, and both count at addresses the host kernel picks.

## SwoleSim (2026-12-06)

**Verdict: go.** Plan a production backend that replaces Valgrind in `sim`, closing the risks
below before it does.

- **Speed.** Counting alone, the prototype ran moq's, rind's, and swole's benchmark processes 5.1
  to 13.6 times faster than Callgrind. Counting plus allocation count, bytes, and peak, which takes
  `sim` a Callgrind pass plus a Valgrind `--tool=none` pass, ran 9.9 to 29.2 times faster than
  those two passes. Instrumented throughout, `bzip2 -9` ran 2.9 times faster, its time mostly in the cache
  simulator.
- **Repeatability.** Each of the 8 benchmarks compared repeated byte-identical (all 13 events, the
  heap counts, and each function's costs) across three fresh runs, with ASLR on and off, and across
  an Intel Arrow Lake and an AMD Zen 3 host presented the same CPUID and running the same Nix-store
  libc. That includes rind's rustls benchmarks with aws-lc's jitter entropy on, which makes stock
  Callgrind's counts [drift](https://github.com/kixel-ai/swole/issues/189); `RDRAND` was hidden from the
  guest's CPUID, so aws-lc skipped it.
- **Why it wins where QEMU and DynamoRIO did not.** It copies guest code through nearly unchanged,
  instruments only between `START_INSTRUMENTATION` and `STOP_INSTRUMENTATION`, places every guest
  mapping itself, and answers every input that varies (`cpuid`, `rdtsc`, `rdrand`, clocks,
  `getrandom`) in the translator instead of in a preload.
- **What it costs.** About 2,500 lines of Rust on `iced-x86` and `object`, against the Valgrind
  pin of the time, its preload, launch padding, and the `ud2` patching planned in
  [#232](https://github.com/kixel-ai/swole/pull/232). A production backend still needs threads,
  signals, per-call and per-line attribution, allocation sites, and heap tracking across setup,
  which the prototype does not have.

### The prototype

A same-ISA x86_64 dynamic binary translator that runs one benchmark process the way `sim`
launches it and writes, for each Callgrind `DUMP_STATS_AT` request, the 13 events `sim` reports,
the call's allocations, and each function's self costs.

- **Loader.** It maps the executable and its `PT_INTERP` at fixed addresses, builds the initial
  stack at a fixed pointer whatever the arguments' and environment's length, pins `AT_RANDOM`,
  and omits the vDSO. Every `mmap`, `mremap`, and `brk` lands first-fit in a fixed arena, so the
  guest's addresses depend only on what it maps.
- **Translator.** Each basic block is copied into a code cache with `iced-x86`, re-encoding only
  RIP-relative instructions. A `call` pushes the guest's own return address, and `ret` and indirect
  branches look the target up in a table with `lea` and `jrcxz`. No translated sequence touches the
  guest's flags or stack: its scratch state sits at absolute addresses below 2 GiB, so the red zone
  stays the guest's. There are two caches, uninstrumented and instrumented, and Callgrind's client
  requests (`xchg rbx, rbx`) switch between them, so setup runs at near-native speed.
- **Pinned inputs.** `cpuid` returns the host's leaves with `RDRAND` and `RDSEED` hidden and the
  per-core leaves (caches, topology, hybrid core type, the same list swole's native-listing key
  leaves out) zeroed, so a hybrid host's P- and E-cores present the same CPUID; `--cpuid` presents another
  host's. (Production SwoleSim describes the simulated caches in the cache leaves instead.) `rdtsc` and `rdtscp` read a seeded counter that advances by 1 to 4096 per read, `rdrand`
  and `rdseed` a seeded stream, and `getrandom`, the clocks, `getpid`, and `sched_getaffinity`
  return pinned values. `rseq` is refused, signal handlers are recorded but never installed, and
  `clone`, `fork`, and `execve` stop the run.
- **Simulation.** Inside the bracket, each block appends 8-byte trace entries: itself, each data
  address, each conditional branch's outcome, and each indirect target. The simulator walks them
  with Cachegrind's LRU caches (I1 and D1 32 KiB 8-way, LL 8 MiB 16-way) and a gshare predictor
  with a 512-entry BTB. What a block counts the same on every execution (Ir, Dr, Dw, Bc, Bi) is its
  static count times its executions.
- **Heap.** Inside the bracket, libc's `malloc`, `calloc`, `realloc`, `free`, `posix_memalign`,
  `aligned_alloc`, and `memalign` exit to the translator on entry and return through it, so
  allocations are counted in the same pass, with nothing loaded into the guest.
- **Symbols.** Each object's ELF symbol table, read lazily for the functions a dump costs, as
  Callgrind's `fn=` names them.

### Setup

- Host: Intel Core Ultra 7 270K (Arrow Lake, hybrid), Linux 7.0, shared with other jobs. Every
  timing ran under `quest gate`, pinned to one core with `taskset`, and gives the minimum of 7
  `hyperfine -N` runs after one warm-up.
- Second host: AMD Ryzen 9 5900XT (Zen 3), Linux 6.18, for cross-host repeatability.
- Valgrind 3.27.1 (the dev shell's), with `sim`'s Callgrind options
  (`--instr-atstart=no --cache-sim=yes --branch-sim=yes` and the pinned `--I1`, `--D1`, and
  `--LL`) and Nulgrind (`--tool=none`) for the heap pass. Neither ran with `sim`'s preload or launch
  padding, so these are timings, not `sim`'s exact counts.
- Workloads, each one benchmark per process, as `sim` launches it:
  - moq's `moq-json` `codec` benchmarks (moq `13e3ad8a2b`, CodSpeed's crates, built with
    `--cfg=codspeed`);
  - swole's fixture `sized[4000]`;
  - rind's `rustls` full handshakes (rind `43d7717`), built as outside `sim`, with aws-lc's jitter
    entropy on and `RDRAND` advertised by the host (the prototype hides it from the guest);
  - `bzip2 -9` on 2 MB, instrumented throughout (`--instr-atstart=yes`) and never instrumented.

### Speed

Milliseconds. "Callgrind + Nulgrind" adds the two passes' minimums, which is what `sim` paid per
uncached benchmark then. SwoleSim counts and tracks the heap in one pass. The ratios come from
the unrounded minimums, so a few differ from the rounded columns in the last digit.

| process | native | Nulgrind | Callgrind | Callgrind + Nulgrind | SwoleSim | vs Callgrind | vs both passes |
|---|---|---|---|---|---|---|---|
| swole fixture `sized[4000]` | 1.3 | 94.0 | 88.1 | 182.1 | 8.9 | 9.9× | 20.6× |
| moq `bounded[10000]` | 9.4 | 197.1 | 206.7 | 403.9 | 40.9 | 5.1× | 9.9× |
| moq `snapshot[big_static]` | 4.8 | 156.4 | 164.3 | 320.7 | 20.6 | 8.0× | 15.5× |
| moq `unbounded[100]` | 5.0 | 161.8 | 149.7 | 311.5 | 18.4 | 8.2× | 17.0× |
| rind `group[x25519/ring]` | 44.5 | 1,946 | 1,649 | 3,595 | 141.4 | 11.7× | 25.4× |
| rind `group[x25519mlkem768/rind]` | 46.0 | 2,035 | 1,864 | 3,899 | 160.1 | 11.6× | 24.3× |
| rind `key[ecdsa-p384/rind]` | 48.6 | 2,080 | 1,958 | 4,037 | 152.8 | 12.8× | 26.4× |
| rind `key[ml-dsa-44/rind]` | 46.7 | 1,980 | 1,728 | 3,708 | 127.0 | 13.6× | 29.2× |
| `bzip2 -9`, instrumented throughout | 68.3 | 306.0 | 4,211 | 4,517 | 1,454 | 2.9× | 3.1× |
| `bzip2 -9`, never instrumented | 69.5 | 321.1 | 271.0 | 592.1 | 85.0 | 3.2× | 7.0× |

- Uninstrumented, translated code runs close to native: `bzip2` took 1.22 times its native time.
- On short processes, translation dominates. rind's processes translate about 47,000 blocks, most
  of them aws-lc's and rustls's setup, and run at about 3 times native.
- Instrumented throughout, the simulator dominates: about 0.9 s of `bzip2`'s 1.45 s, about 1.8 ns
  per trace entry. Callgrind takes 3.9 s longer instrumented than uninstrumented on the same run.

### Fidelity against Callgrind

The events follow Callgrind's definitions where the prototype could match them, but a production
backend would still restart every existing `sim` series.

- **Ir, Dr, Dw, Bc, Bi** match to within the client request sequence at the bracket's edge:
  moq's `bounded[10000]` counted 7,093,679 Ir against Callgrind's 7,093,664 and the same Bi (20,009),
  and the fixture 16,042 Ir, 8 Dr, and 4,009 Dw against 16,029, 8, and 4,005. A read-modify-write
  counts once, as a write, as in Callgrind.
- **Misses** come within a few percent where the simulators agree on what is fetched: on `bzip2`,
  D1mr 5,075,279 against about 5,074,000, D1mw 2,563,326 against about 2,575,000, Bcm 7.03M against
  6.83M, and Bim 302 against 317. On moq's `bounded[10000]`, D1mr is 11% higher (42,357 against
  38,265), Bcm within 0.2%, and Bim identical (20,005). The prototype fetches a whole block before
  its data accesses and runs a different predictor; Callgrind interleaves per instruction.
- **`REP` string instructions** counted once with one ranged access in the prototype, while
  Callgrind counts each iteration, which is consistent with `bzip2`'s 0.13% fewer Ir (775.49M
  against 776.50M). SwoleSim now counts each iteration (see [Production risks](#production-risks)).
- **rind** is not comparable: Valgrind's CPUID hides ADX and other features the host has, so
  aws-lc runs other code under Callgrind. Stock Callgrind's own `key[ml-dsa-44/rind]` Ir moved between 3.04M and
  3.78M across 8 runs, the drift [#232](https://github.com/kixel-ai/swole/pull/232) sets out to
  fix.

### Heap in the same pass

On rind's `key[ml-dsa-44/rind]`, the hooks counted 233 allocations of 214,836 bytes with a peak
of 66,206 live, exactly what swole's own `heap.so` interposer reports for the same benchmark run
natively. Only those totals were compared: the hooks start at the bracket, so a measured call
that frees an allocation from setup (the fixture's `dropped`) would lose `sim`'s `retained_bytes`
and `setup_bytes`. Tracking every allocation from the process's start is a production
requirement. Loading that interposer under the translator instead raised the benchmark's Ir to
2.32M, which is why `sim` ran its heap pass separately under Valgrind and SwoleSim need not.

### Repeatability

Each comparison below hashed the full dump of every row: the fixture, moq's `bounded[10000]` and
`snapshot[big_static]`, rind's four rows, and `bzip2`, each run with a fixed environment.

| comparison | result |
|---|---|
| 3 fresh runs | all 8 byte-identical, rind included, with jitter entropy on and guest `RDRAND` hidden |
| ASLR on against `setarch -R` | all 8 byte-identical |
| P-core against E-core of the hybrid host | the same guest CPUID, so the same counts |
| Intel host against Zen 3 host, both presented the Zen 3 CPUID, with the same Nix-store libc and binaries | all 8 byte-identical |
| Intel host against Zen 3 host, each its own CPUID | fixture and moq `bounded[10000]` identical; the rest differ, as their code picks kernels by CPUID, and the CPUID fingerprint differs |
| byte-identical fixture binaries in two checkouts of different path lengths | identical |
| moq built in two checkouts of different path lengths | Ir identical; D1mr 42,357 against 49,589 |
| rind built in two checkouts of different path lengths | `key[ml-dsa-44/rind]` Ir 1,631,463 against 1,631,245 |

- The checkout rows are the workloads', not the translator's. moq's CodSpeed harness allocates its
  benchmark's name from the workspace path, which moves the heap and with it the data misses, the
  class of drift [kixel-ai/swole#227](https://github.com/kixel-ai/swole/pull/227) fixed for the target directory's path under
  Valgrind. rind's binaries themselves differ, since the benchmark formats `CARGO_MANIFEST_DIR`
  into its allocations. A translator that answers every path the guest sees could hide both.
- `argv[0]` is guest input: running the same binary by a relative and by an absolute path changed
  the counts. `sim` already launches each benchmark the same way.
- Presenting a CPUID is limited to a subset of the host's features: the Zen 3 host lacks GFNI, so
  it cannot run code dispatched on the Intel host's CPUID.

### Production risks

What the prototype leaves out, each failing loud today unless noted.

- **Threads (`clone`).** SwoleSim runs each guest thread on a host thread of its own, its scratch
  behind its GS base, and, as Valgrind does, lets one run at a time under a ticket lock, handed over
  at code-cache exits, `sched_yield` and `nanosleep`, and blocking `futex` waits and `wait4`, which
  run unlocked. Which thread runs next depends on host timing, so `sim` resamples a benchmark
  and labels it `threaded` if another guest thread was live at the start or created during
  measurement, even if it never took a turn.
- **Tokio and mio.** SwoleSim emulates epoll, eventfd, inotify, Unix stream socket pairs and
  loopback TCP and UDP. Inotify reports only `IN_IGNORED` when the guest removes a watch.
  The eventfd counter, queued events and socket buffers determine readiness. Registering a host descriptor
  fails the run. A lone thread advances the pinned clock immediately on timeout. With peers,
  a timed wait releases the lock and advances the clock only on expiry. An unbounded reactor
  wait with every guest thread blocked indefinitely fails as a deadlock. These descriptors
  cannot be shared across a fork or inherited across exec.
- **Heap across setup** (closed). Allocation hooks track live allocations across the measurement
  bracket so `retained_bytes` includes frees of setup allocations and `setup_bytes` excludes the sampler.
- **Signals and `rt_sigreturn`.** Dispositions, masks, and alternate stacks are the guest's own. A
  fault or trap a guest instruction raises is delivered at that instruction, its translation's
  spills undone, and a signal another thread or process sends at the next block boundary, each
  through a frame laid out as Linux's `setup_rt_frame`, which `rt_sigreturn` restores. A
  default-action signal kills the guest with it, as the guest's stack-overflow guard does.
  `sigsuspend`, `sigtimedwait`, `sigqueue`, and `pause` fail loud.
- **`REP` string instructions** (closed): each counts one Ir per iteration it ran (one for a `REP`
  that runs none) and one access per element of each operand, in iteration order, from the
  addresses each operand stopped at, so `cmps` and `scas` that stop early and backward (`DF=1`)
  copies cost what ran.
- **Gather and masked vector accesses** (closed for AVX2): an AVX2 gather reads each lane its mask
  selects, as one access each, and an SSE2, AVX or AVX2 masked load or store (`maskmovdqu`,
  `vmaskmov*`, `vpmaskmov*`) is one access, missing only on the lines of the lanes its mask selects. Guest CPUID hides
  AVX-512, AVX10, AMX and APX, whose masked, scatter and tile accesses, and MMX's `maskmovq`, still
  fail the translator.
- **`execve`, `fork`, and `--program`.** A forked guest forks the translator, which starts with
  an empty private code cache, and `vfork` runs as `fork`. `execve` loads the new image in a fresh translator, which
  writes a report of its own beside the others, so `sim --program` follows every process its shell
  starts. A measured call that execs fails, as do `execveat` and `prctl` options other than
  `PR_SET_NAME`, `PR_SET_MM` (pinned without privilege, `EPERM`), and `PR_SET_VMA`
  `PR_SET_VMA_ANON_NAME` (answered with `EINVAL`, as on a kernel without `CONFIG_ANON_VMA_NAME`).
- **Per-call and per-line attribution.** Closed: SwoleSim follows each translated call, return,
  and indirect jump on a shadow call stack, as Callgrind does: a return or indirect jump pops each
  frame the guest's stack pointer has risen past (so a `longjmp` or unwind closes what it skipped),
  any other transfer to another function's first instruction is a tail call, PLT stubs are
  skipped, and a recursion counts in its outer call. It takes each counted allocation's stack from
  that stack at the allocator hook, and costs each instruction with its `addr2line` source line for
  `swole inspect`. Tests check against Callgrind, on swole's fixtures: allocation sites, the call
  counts of the benchmark's own hot functions' callers, and each line's and instruction's count.
  Inclusive costs into glibc still differ wherever the two count glibc's own instructions apart.
- **Self-modifying and JIT code.** Guest pages never execute natively, and `mprotect`, `munmap`
  and `madvise(MADV_DONTNEED)` of executable memory drop the translations made from it, so
  write-then-protect (W^X) JIT code runs. Memory both writable and executable (self-modifying code
  and RWX JIT pages) is read-only on the host while a translation made from it lives: a guest
  store there traps, the page turns writable, the store's block runs to its end, and the next
  block entry drops every translation and retranslates. Code on such pages translates as
  one-instruction blocks, so a store rewriting the code after it ends its own block first. A
  syscall writing a guest buffer there, or a signal frame, drops the translations first, as the
  kernel would otherwise fail it with `EFAULT`. Such a drop fails the run when a dropped page
  holds a hooked allocator or environment entry point, whose hook retranslation would lose.
- **Pass-through syscalls** (`uname`, file reads) and the libraries the guest loads stay
  host-dependent, as under Valgrind, so they must stay in the fingerprint or be pinned.
- **Guest CPUID cache leaves** (closed): `0x2`, `0x4`, `0x8000_0005`, `0x8000_0006` and
  `0x8000_001d` describe the simulated caches (`POLICY` v3), the last level as an unshared L2 with
  no L3, so glibc's sizes and thresholds follow what is simulated rather than the host. glibc
  still takes its vendor's path through them, and the vendor stays in the fingerprint.

### Against the criteria

| criterion | Callgrind (then) | SwoleSim prototype |
|---|---|---|
| Speed on benchmark processes, counting | 1 | 5.1 to 13.6× measured |
| Speed, counting and heap totals | 1 (two Valgrind passes) | 9.9 to 29.2× measured |
| Speed, instrumented throughout | 1 | 2.9× measured |
| Exact across fresh runs | not for rind; [#232](https://github.com/kixel-ai/swole/pull/232) is the planned fix | yes for the 8 rows, rind included |
| Exact across ASLR and kernels | yes; Valgrind places the program | yes; the translator places the program |
| Exact across hosts | with a matching fingerprint | measured for the 8 rows across vendors with the same presented CPUID and libc; the rest of the fingerprint still applies |
| Host ISA | Valgrind's CPUID, without ADX and other host features | the host's, so rind's real kernels |
| Cache and branch simulation | built in | Cachegrind's caches; its own predictor |
| Per-function self cost | yes | yes, from ELF symbols |
| Callers, lines, allocation sites | yes | yes, matching Callgrind on swole's fixtures |
| Threads, signals, exec | yes; threads resampled and labeled | SwoleSim: the same |
| Maintenance | stock Valgrind, pinned; preload and padding around it, and `ud2` patching planned | about 2,500 lines of Rust in `cargo-swole`; no C, no GPL |

### Reproduce

The prototype and the scripts that drove these runs are kept out of the tree, at the
[`spike/swole-sim` tag](https://github.com/kixel-ai/swole/tree/spike/swole-sim/docs/sim-backends/swole-sim).
Its README lists how each workload was built.

## QEMU TCG and DynamoRIO (2026-11-29)

A measured spike (2026-11-29) asked whether a QEMU TCG plugin or a DynamoRIO client could
replace Callgrind at 3 to 8 times the speed while keeping exact repeatability, the cache and
branch simulation, and per-function attribution. **Verdict: no-go for both.** Neither reaches 3
times on the processes `sim` actually runs, and both would give up the cross-host exactness that
only `sim` promises.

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

What made `sim` slow under Valgrind was fixed cost per process: Valgrind's start-up (76 ms for `/bin/true`)
plus the target's own start-up at Valgrind's core speed, paid once for each benchmark. A faster
simulator does not remove that, but not running Valgrind does:
[local](https://github.com/kixel-ai/swole/pull/65) and
[cross-host](https://github.com/kixel-ai/swole/pull/206) reuse of exact results skipped it for every unchanged benchmark. The CodSpeed targets measured here also
took the median of 5 runs each, which a harness benchmark that runs alone does not.

### Setup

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

### Benchmark processes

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

### Instrumented throughout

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

### Fidelity and repeatability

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

### Against the criteria

| criterion | Callgrind (then) | QEMU TCG plugin | DynamoRIO client |
|---|---|---|---|
| Speed on moq's benchmark processes | 1 | 0.6 to 0.8× measured; at most about 1× | at most about 2.8 to 3.1× (estimated) |
| Speed, instrumented throughout | 1 | 1.38× measured | at most about 2.1× (estimated) |
| Exact across runs and hosts | yes for `sim`'s single-threaded counts (pinned inputs, padded launch, matching fingerprint); the layout is Valgrind's own | ASLR off, and the kernel's layout fingerprinted | the same as QEMU |
| Cache and branch simulation | built in | to write and maintain | `drcachesim` is 14× slower and has no branch predictor; otherwise to write |
| Per-function self cost (what swole reads) | DWARF names, every object | ELF symbols of the executable and the loader only; libc unnamed | `drsyms` can do it; to write |
| Another architecture on this host | no | yes: `qemu-aarch64` runs aarch64 code on x86_64 (not measured; the request decoding is x86_64-only) | no |
| Nix | the dev shell's `valgrind`, version pinned | nixpkgs `qemu` plus a plugin built against its header | not in nixpkgs: package the release tarball |
| Maintenance | none, it is stock | a C plugin against an API whose version 7 changed every callback's signature | a C or C++ client; no stable release since January 2025, only weekly builds |

The one thing QEMU offers that Valgrind cannot is counting another architecture's build on the
same host. It is not worth a backend while QEMU is no faster and its counts are not exact.

### Reproduce

The prototype plugins and the scripts that drove these runs are kept out of the tree, at the
[`spike/fast-sim` tag](https://github.com/kixel-ai/swole/tree/spike/fast-sim/docs/sim-backends).
`setup.sh` there pins the nixpkgs revision measured, builds the plugins, and lays out what the
others expect.

## SwoleSim zygote and trace-walk spike (2026-12-28)

**Verdict: the zygote prototype is promising, but this spike does not justify shipping it yet.**
A pre-case fork can reuse translated code and produced matching metric rows in the controlled driver. It cut
wall time by 2.3x on the 20-case fixture and 3.1x on 42 SHA-256 cases, while the 28-case `moq-json`
codec and 21-case TLS suites saw smaller wins. The implementation still needs a defined worker
lifecycle and protocol barrier, and an immutable translated-cache design that preserves exact behavior
for self-modifying, multithreaded, `fork`, and `execve` workloads. The `Sim::enter` shortcut remains a
no-go because its measured fixture result was neutral.

### Measurement setup

The runs used the dev shell's release runner on an AMD Ryzen 9 9950X, x86_64 Linux, with each command
pinned to one CPU by `quest gate`. `moq` and `rind` were archived from their `origin/main` revisions
and built against this checkout's `swole` harness. The runner's regular fixed launch layout and guest
CPUID policy stayed enabled. The worker emitted phase stamps at the first `getenv("SWOLE_BENCH")`
lookup (`barrier`), the harness's `SWOLE_SETUP` request (`setup`), the first counted block (`start`),
the end of the measured call (`stop`), and report completion (`done`). A phase's translated-block
column is cumulative for that worker. The phase probe was throwaway and is not part of this tree.

| suite and rows | barrier wall, translated blocks | setup wall, blocks | done wall, blocks | measured rows |
| --- | ---: | ---: | ---: | ---: |
| `moq-json/codec`, all cases | 28.0 ms, 3,396 | 37.9 ms, 4,792 | 59.7 ms, 5,668 | 28 |
| `rind` SHA-256 and TLS records | 27.4 ms, 3,337 | 30.0 ms, 4,083 | 74.0 ms, 11,774 | 30 |

The values are medians, with the full ranges below. `moq-json` phase walls ranged from 21.1 to
44.2 ms at the barrier and 34.1 to 358.6 ms at completion. `rind` ranged from 20.5 to 45.6 ms at
the barrier and 33.7 to 1,191.6 ms at completion. The large `rind` tail came from cryptographic
setup and measured work, so a pre-case fork cannot remove it. The `moq-json` rows translated about
1,400 to 1,900 blocks after the barrier before counting. The `rind` TLS rows translated about 6,700
to 12,000 blocks after the barrier. A pure pre-case fork therefore cannot provide a 2x result on
every suite.

The `rind` checkout's current self-timed threaded rows do not compile against this harness revision.
For the measurement, the benchmark's `Iterations::get` call was updated to `remaining`, and the
threaded self-timed rows were excluded. SHA-256 and TLS-record rows remained real benchmark bodies.
This is recorded so the result is not mistaken for a clean downstream CI run.

### Zygote prototype

The prototype stopped a worker at the `SWOLE_BENCH` lookup, forked children, reset the guest PID,
trace, heap, and report state, and copied the translated code cache into each child's private mapping.
The parent stayed at the barrier while children ran cases in serial or in parallel. The driver
compared the current v5 worker with the prototype six times in alternating order after the builds
were warm.

| workload | rows | v5 median wall | prototype median wall | prototype parent / peak child RSS |
| --- | ---: | ---: | ---: | ---: |
| `swole` fixture | 20 | 0.78 s | 0.35 s | 21,476 / 20,256 KiB |
| `moq-json/codec` | 28 | 2.27 s | 1.61 s | 22,120 / 37,280 KiB |
| `rind` SHA-256 | 42 | 1.49 s | 0.49 s | 21,752 / 22,612 KiB |
| `rind` TLS records | 21 | 8.53 s | 7.40 s | 22,180 / 180,184 KiB |

The raw SwoleSim dump digests matched for every case in fixture, codec, `kio` channel, SHA-256,
TLS-record, and long-table runs. The controlled driver also matched the v5 metric rows, including
all 13 events, heap totals, allocation sites, functions, and callers. Reverse-order and every-other-case
subsets matched, as did the threaded fixture and channel probes. The shared fingerprint stayed
`f64bb819a3696b0fd3033ff228c6869ee6181b6c08d28f41362d603316b7ac5a` in the prototype runs.

One early standalone fixture comparison changed the report `env` hash because the prototype rewrote
the selector slot without preserving its observed value. The controlled evidence therefore treats the
selector slot as harness metadata that must be preserved by a production implementation. The raw dump
and metric-row matches do not establish that an arbitrary environment rewrite is safe.

### Zygote design review

The current translator's writable and executable code views share a memfd, direct exits are patched
as blocks link, and guest writable-code mappings can force a flush. After a guest `fork`, the existing
implementation deliberately remaps a fresh cache and clears its indirect branch tables. Sharing
translated bytes needs a frozen immutable cache plus a private link table, or a complete copy before
any child can run. Both paths add state that the current worker does not model, and both need a proof
that self-modifying, multithreaded, `fork`, and `execve` workloads keep the exact count.

The current protocol has no request for a pre-case barrier or child selection. A protocol v4 design
would need to make that state explicit, define which setup allocations and observations are copied,
and preserve `--program` behavior. The prototype demonstrates that this is worth a follow-up, but it
does not make that wire change part of this spike.

### Trace-walk fast path

A local prototype skipped `Sim::enter` when the current block was not a function entry and the
previous block's flow was `Other`. The existing `enter` implementation has no stack effect in that
case, so this is an exact candidate. The prototype was compared with the unmodified runner on the
23-case `swole` fixture as five alternating A/B pairs. The JSON reports were byte-identical for every
pair, including all 13 events, heap totals, allocation sites, function costs, and callers.

| workload | baseline wall median and range | shortcut wall median and range | baseline peak RSS | shortcut peak RSS |
| --- | ---: | ---: | ---: | ---: |
| fixture, 23 cases | 0.95 s (0.86–1.01) | 0.96 s (0.88–1.03) | 36,152 KiB | 36,020 KiB |
| `moq-json` table `deltas/100%/20000` | 13.05 s (9.81–15.94) | 11.69 s (8.82–12.64) | 149,992 KiB | 150,136 KiB |

The long table row was also bit-exact in three alternating pairs, but its wall range was wider than
its median difference. The fixture's five-pair result has no speedup, and the table's three-pair
result does not support a performance claim. The shortcut is therefore not shipped. The measured
limiter in the long row is the cache simulator's `sim_ns` work, which is orders of magnitude larger
than shadow-stack entry bookkeeping, so a future trace optimization must target cache lookup or trace
decoding with a measured win.

### Reproduction notes

The exact downstream source revisions, phase driver, and local fast-path patch are kept at the
[`spike/swolesim-zygote` tag](https://github.com/kixel-ai/swole/tree/spike/swolesim-zygote/docs/sim-backends/zygote).
The tag contains throwaway scripts and patches only. No production code, protocol change, or
`#[bench]` API change is retained in this branch.
