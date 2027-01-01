# `sim` backends

`sim` counted under stock Valgrind Callgrind until SwoleSim, the production successor of the
first spike below, replaced it. Three measured spikes asked whether something else could count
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
- **SwoleSim zygote and trace walk (2026-12-28): no-go, after a production trial.** A fork-server
  reusing translated startup code shipped in `v0.5.0` and was
  [removed](#removed-from-production-2027-01-01): at the default `--jobs` it missed its 20% gate on
  four of five workloads and slowed two. The trace-walk shortcuts were never built.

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
- **Gather and masked vector accesses** (closed for elementwise forms): AVX2 and AVX-512 gathers, scatters, masked loads, and masked stores count each active lane and its cache lines. EVEX shuffles, permutes, insert/extract forms, and other non-elementwise masked memory forms fail loudly because their source-to-memory lane mapping is not contiguous. AMX and APX remain hidden and tile instructions fail the translator.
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
  `0x8000_001d` describe the simulated caches (`POLICY` v4), the last level as an unshared L2 with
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

**Verdict: no-go, every case runs in a fresh worker.** The prototype cleared its default-job gate, so
a pre-case fork that reused translated startup code went to production, where it did not. The
trace-walk shortcuts gave no supported end-to-end win either.

### Removed from production (2027-01-01)

[#574](https://github.com/kixel-ai/swole/pull/574) shipped the fork-server,
[#600](https://github.com/kixel-ai/swole/pull/600) hardened it, and both were reverted, keeping #600's
hook eviction and performance-core selection:

- **Too little gain where it counts.** The [production recheck](#production-recheck-2026-12-30)
  measured the default `--jobs`, which users run, against the gate's 20% reduction. Only SHA-256
  cleared it (`40.2%`). Codec gained `7.4%` and TLS `1.0%`, while the fixture slowed by `15.5%` and
  `kio` by `10.7%`. The larger wins were at `--jobs 1` and `--jobs 4`.
- **Off under `mbx`.** A CPU reservation re-enters the worker with a clean environment, so those runs
  used fresh workers anyway.
- **Costly invariants.** Each fork needed the guest's descriptors, signals, memory, threads, and
  environment proven equivalent to a fresh process, and the runner needed a second scheduler, which
  is over 1,000 lines. None of it had unit tests on AArch64.

What follows records the measurements as they were taken.

### Measurement setup

The runs used the dev shell's release runner on an AMD Ryzen 9 9950X, x86_64 Linux. Serial fixture,
codec, SHA-256, and TLS commands used CPU 4. Serial v4, barrier, trace-variant, and long-table runs
used CPU 8. Only the four-job v4 runs used CPUs 8–11, while the regular four-job comparisons used
CPUs 4–7. `moq` at
`014fee96eb678bdff2597b5924327f89083c2123` and
`rind` at `27bc3d0ce5063344cece2753670a0ae78a2d794e` were archived and built against this checkout's
`swole` harness. The runner's regular fixed launch layout and guest CPUID policy stayed enabled.

#### Default-job gate (2026-12-30)

The archived prototype was measured before production fork-server work, with five
alternating fork-off/fork-on pairs per cell under `quest gate`. The runner and downstream snapshots
were the prototype's archived inputs at `spike/swolesim-zygote`, on the shared AMD Ryzen 9 9950X
host. The default cells omitted `--jobs` under the host's full 0–31 affinity, so
`available_parallelism()` selected 32 workers. The `--jobs 1` cells were pinned to CPU 4 and the
`--jobs 4` cells to CPUs 4–7. Values are wall seconds as `median (minimum–maximum)`.

| workload | rows | default fork off | default fork on | `--jobs 1` off | `--jobs 1` on | `--jobs 4` off | `--jobs 4` on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `swole` fixture | 20 | 0.393 (0.361–0.502) | 0.420 (0.255–0.474) | 1.353 (1.336–1.382) | 0.425 (0.415–0.429) | 0.724 (0.591–1.080) | 0.385 (0.307–0.399) |
| `moq-json/codec` | 28 | 2.465 (1.735–4.314) | 1.847 (1.650–2.863) | 3.573 (3.386–6.309) | 2.180 (2.100–2.547) | 10.749 (3.405–16.653) | 2.731 (1.752–6.355) |
| `rind` SHA-256 | 42 | 0.457 (0.421–28.754) | 0.325 (0.296–0.365) | 2.573 (2.543–3.558) | 0.557 (0.504–1.164) | 1.013 (0.888–1.065) | 0.439 (0.372–0.495) |
| `rind` TLS records and handshakes | 21 | 3.691 (3.517–6.738) | 3.575 (3.512–3.704) | 10.792 (9.993–13.001) | 9.546 (9.118–14.634) | 3.891 (3.831–9.619) | 4.365 (4.037–10.307) |
| `moq` `kio` channel | 6 | 1.016 (0.957–3.325) | 0.952 (0.871–1.174) | 4.887 (1.469–9.391) | 2.391 (1.135–5.195) | 2.791 (0.913–6.379) | 2.816 (0.959–16.961) |

The corrected default-job fork-on median reductions are `-6.9%` for the fixture, `25.0%` for codec,
`28.8%` for SHA-256, `3.2%` for TLS, and `6.3%` for the six-row channel sample. Codec and SHA-256 clear
the required 20% reduction, so the Step-1 go/no-go gate passes and production zygote machinery
proceeds. The default, `--jobs 1`, and `--jobs 4` values above are medians from five alternating
pairs. The six-row channel sample is single-threaded. Its archived selector also exposed one
threaded `channel_create_parallel` row, which was probed separately before routing that target to
fresh workers:

| `kio` threaded row | fork off | fork-on probe | behavior after probe |
| --- | ---: | ---: | --- |
| default `--jobs` | 1.800 s | 1.566 s | discard probe, rerun fresh |
| `--jobs 1` | 1.595 s | 4.547 s | discard probe, rerun fresh |
| `--jobs 4` | 3.272 s | 2.085 s | discard probe, rerun fresh |

The threaded probe is deliberately never included in the exactness or speed claims. It bounds the
first speculative probe before the target's fresh-worker fallback. After repeated threaded results,
the scheduler switches the remaining cases directly to fresh workers. A two-target `moq-json`
workspace probe (`codec` and `table`, one selected row each) also ran five alternating pairs at
`--jobs 4`. Its fork-off median was 4.497 s (4.066–6.404) and fork-on median was 4.130 s
(3.907–4.597), with `BATCH` markers in every fork-on run and no marker in fork-off runs.

#### Production recheck (2026-12-30)

The production fork-server's release runner was compared with the stock v5 runner, which has none. Five alternating pairs ran for every cell under `quest gate`, with CPU 4 for
`--jobs 1`, CPUs 4–7 for `--jobs 4`, and the full 0–31 affinity when `--jobs` was omitted.
`MBX_SCHED_DISABLE=1` made the fork-off and fork-on markers unambiguous. Every run returned all
selected rows. Values are wall seconds as `median (minimum–maximum)`.

| workload | rows | default fork off | default fork on | `--jobs 1` off | `--jobs 1` on | `--jobs 4` off | `--jobs 4` on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `swole` fixture | 23 | 0.729 (0.704–0.779) | 0.841 (0.745–0.951) | 2.282 (2.254–2.361) | 1.675 (1.634–1.745) | 0.857 (0.842–0.908) | 0.740 (0.693–0.822) |
| `moq-json/codec` | 28 | 1.022 (0.964–3.079) | 0.946 (0.935–1.030) | 3.015 (3.003–3.039) | 1.767 (1.752–3.757) | 1.347 (1.308–1.398) | 1.024 (1.020–1.051) |
| `rind` SHA-256 | 148 | 0.741 (0.722–0.774) | 0.443 (0.388–0.455) | 8.044 (7.989–8.096) | 1.258 (1.232–1.264) | 2.308 (2.247–2.321) | 0.566 (0.564–0.584) |
| `rind` TLS representative records and handshakes | 7 | 3.953 (3.896–5.692) | 3.913 (3.891–3.982) | 8.251 (8.228–8.296) | 7.969 (7.921–8.017) | 3.938 (3.914–4.994) | 3.888 (3.870–3.920) |
| `moq` `kio` channel | 7 | 1.494 (1.491–3.602) | 1.653 (1.510–1.696) | 1.708 (1.597–1.882) | 1.807 (1.426–3.486) | 1.323 (1.207–1.358) | 1.421 (1.345–1.485) |

The production reductions for fork-on at default, one, and four jobs are respectively
`-15.5%`, `26.6%`, and `13.6%` for the fixture, `7.4%`, `41.4%`, and `24.0%` for codec, `40.2%`,
`84.4%`, and `75.5%` for SHA-256, `1.0%`, `3.4%`, and `1.3%` for the representative TLS
selection, and `-10.7%`, `-5.8%`, and `-7.4%` for `kio`. The negative values mean the fork-on median
was slower in that cell. The TLS selection contains seven rows covering records, bulk, and full
handshake groups and keys, with the `rind` provider. These values include scheduler
noise. At the default `--jobs` only SHA-256 cleared the 20% gate.

#### Phase probes from 2026-12-28

The worker emitted phase stamps at the first `getenv("SWOLE_BENCH")` lookup (`barrier`), the harness's
`SWOLE_SETUP` request (`setup`), the first counted block (`start`), the end of the measured call
(`stop`), and report completion (`done`). Translated-block counts are cumulative for that worker.

| suite and rows | barrier wall, blocks | setup wall, blocks | start wall, blocks | stop wall, blocks | done wall, blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| `moq-json/codec`, 28 | 37.4 ms, 3,396 | 46.9 ms, 4,792 | 57.4 ms, 4,947 | 61.8 ms, 5,240 | 65.4 ms, 5,668 |
| `rind` SHA-256, 42 | 22.6 ms, 3,379 | 24.4 ms, 3,939 | 25.0 ms, 4,070 | 26.6 ms, 4,112 | 28.0 ms, 4,558 |
| `rind` TLS records, 18 | 22.6 ms, 3,337 | 25.4 ms, 4,110 | 83.6 ms, 12,731 | 87.9 ms, 13,212 | 90.3 ms, 13,780 |
| `rind` TLS handshakes, 3 | 23.2 ms, 3,337 | 1,112.1 ms, 24,495 | 1,138.5 ms, 26,735 | 1,191.4 ms, 33,010 | 1,194.8 ms, 33,458 |

These are medians across five phase runs. The three TLS handshake rows spend about 3.3 s per worker
run before the `setup` stamp, and translate about 21,200 blocks in that interval. The 18 record rows
spend about 1.0 s from `setup` to `start` and translate about 9,400 blocks after the barrier. Handshake
setup therefore includes substantial retranslation and execution, but this probe did not separate
those costs. Record-row translation is also a plausible sharing direction, not the only one. The
measured call adds about 4 ms for records and 41 ms for handshakes at the median. The `barrier` to
`start` translation ranges were 1,294–1,717 blocks for codec, 661–756 for SHA-256, 7,419–10,685 for
TLS records, and 23,050–23,849 for TLS handshakes in the phase files. This spike did not prototype
translation sharing.

The `rind` checkout's current self-timed threaded rows do not compile against this harness revision.
For the measurement, the benchmark's `Iterations::get` call was updated to `remaining`, the threaded
self-timed rows were excluded, and the driver's TLS selector omitted every `aws-lc-rs` row. It kept
the 18 `rustls_records` rows for `graviola`, `rind`, and `ring`, plus three x25519 handshake groups.
SHA-256 remained a real benchmark body. This is recorded so the result is not mistaken for a clean
downstream CI run or complete TLS provider coverage.

### Zygote prototype

The prototype stopped a worker at the `SWOLE_BENCH` lookup, forked children, reset the trace buffer,
host thread id, code-cache mapping, and report path, then copied the used translated cache into each
child's private mapping. Guest PID, clock, RNG, and heap state were inherited from the barrier. The
parent stayed at the barrier while children ran cases in serial or in parallel. The driver compared
the prototype with forking off and on six times in alternating order after the builds were warm.

The `fork off` rows below are the prototype binary with interception disabled. The shipped v5 control
was timed once in the verify pass at 0.78 s for fixture, 2.27 s for codec, 1.52 s for SHA-256,
7.77 s for TLS, and 8.20 s for the long table row.

| workload | rows | fork off, `--jobs 1` | fork on, `--jobs 1` | fork off, `--jobs 4` | fork on, `--jobs 4` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `swole` fixture | 20 | 0.781 s (0.768–0.822) | 0.345 s (0.338–0.360) | 0.289 s (0.265–0.328) | 0.178 s (0.175–0.370) |
| `moq-json/codec` | 28 | 2.272 s (2.158–2.310) | 1.610 s (1.570–1.657) | 1.000 s (0.965–1.261) | 0.845 s (0.765–0.887) |
| `rind` SHA-256 | 42 | 1.488 s (1.411–1.574) | 0.487 s (0.457–0.605) | 1.018 s (0.820–1.639) | 0.519 s (0.474–0.600) |
| `rind` TLS records and handshakes | 21 | 8.526 s (7.259–11.869) | 7.398 s (6.803–11.039) | 3.460 s (3.434–3.565) | 3.307 s (3.278–3.417) |

Peak RSS from the phase runs and zygote samples was 26,700 / 21,476 / 20,256 KiB for fixture, 44,216 / 22,120 /
37,280 KiB for codec, 28,624 / 21,752 / 22,612 KiB for SHA-256, and 185,812 / 22,180 /
180,184 KiB for TLS, listed as fork-off / fork-on parent / fork-on child. The child copy does not
add a large peak over the fork-off worker on these cases. TLS remains memory-heavy because its setup
allocates the cryptographic state in every child.

The raw SwoleSim dump digests matched every one of 118 single-threaded cases in fixture, codec, `kio`
channel, SHA-256, and TLS, plus the long table. The controlled metric rows matched all 13 events, heap totals,
allocation sites, functions, and callers. Reverse-order and every-other-case subsets matched, and
the SHA-256 digest of the reported fingerprint stayed `f64bb819a3696b0fd3033ff228c6869ee6181b6c08d28f41362d603316b7ac5a`.

Threaded rows are deliberately excluded from that exactness claim. A baseline fixture `handed` metric
row changed across baseline runs, and `kio`'s `channel_create_parallel` differed between the first
baseline and fork comparison, 5,202,886 versus 5,202,847 instructions. Baseline repeats moved from
5,202,882 to 5,202,841, while the two fork repeats were 5,202,811 and 5,202,829. The few samples
do not tell whether that lower fork range is a fork effect. All counts are labeled as scheduler-dependent
by the harness and do not prove a zygote mismatch or a zygote match.
One early standalone fixture comparison also changed the report `env` hash after the prototype
rewrote the selector slot. A production implementation must preserve selector bookkeeping instead of
assuming that every environment rewrite is ignored.

### Zygote design review

The private cache copy is a workable prototype design. It copies both used translator arenas into a
fresh memfd mapping before a child runs, so later links and flushes remain private. The production
trial kept the barrier fail-closed for threaded, reactor, enumerated-environment, and
host-descriptor setup, and routed those targets through fresh workers. The prototype exercised a self-modifying JIT,
a guest `fork`, and a guest `execve` setup body with matching metric rows. The `spawned[10000]` and
`spawned[100000]` fixture rows also matched after creating a thread in the measured call. The edge
controls matched v5, while `--program` was exercised only on the non-zygote path. Scheduler-dependent
threaded rows such as `kio`'s `channel_create_parallel` remain unproven.

The current protocol has no request for a pre-case barrier or child selection. The v4 experiment
added that request and matched v3 fixture dumps. Its public metric-row digest differed from v3 for
all 20 fixture cases, while the raw dumps matched. Six alternating fixture samples measured the v4
build fork off at 1.051 s (0.904–1.421) and the same build forking at its explicit v4 request at
0.622 s (0.364–1.059), with large cold-start spread. Those samples compare fork off and fork on
within v4. They do not time the v4 barrier against SwoleSim-side interception. Interception remains
the preferred follow-up shape because it avoids a wire change, not because this spike established a
direct speed comparison. This spike makes no wire change.

### Trace-walk fast path

Three local variants were compared with the unmodified runner on the long
`moq-json` table case, six alternating rounds each. All variants preserved the report and all 13
events.

| variant | wall median and range | counted-call `sim_ns` median | peak RSS |
| --- | ---: | ---: | ---: |
| baseline | 8.286 s (8.088–10.087) | 1.329 s | 150,676 KiB |
| skip `Sim::enter` | 8.105 s (8.036–11.722) | 1.196 s | 150,724 KiB |
| deferred totals (`pack`) | 8.277 s (8.155–8.498) | 1.323 s | 150,480 KiB |
| MRU-2 lookup (`mru`) | 8.168 s (8.030–8.296) | 1.271 s | 150,708 KiB |

The long-row wall ranges overlap and the `Sim::enter` result is not stable enough to ship. The
fixture output matched across the recorded variants, but paired fixture timing samples were not
archived. MRU-2 gave a small 1.4% wall-median and 4% `sim_ns` reduction, while deferred totals were
neutral. The gain is too small for a
trace-walk production change from this spike.

### Reproduction notes

The complete throwaway source patch, compatibility patch, driver, edge-case controls, and JSONL
samples from the 2026-12-28 prototype are kept at the [`spike/swolesim-zygote` tag](https://github.com/kixel-ai/swole/tree/spike/swolesim-zygote/docs/sim-backends/zygote).
The tag's `README.md`, `setup.sh`, and `measure.sh` describe the pinned downstream commits and
commands. Neither the spike nor the production trial changed the protocol or the `#[bench]` API.
