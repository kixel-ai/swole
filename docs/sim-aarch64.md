# SwoleSim AArch64 spike

Measured 2026-12-30 on `azure-arm`, a 128-core Neoverse-V3 running Linux
6.18.68 with glibc 2.44. This record evaluates a same-ISA AArch64 backend for
SwoleSim. It does not change `sim`, `inspect`, `SWOLE_PROTOCOL`, or the x86-64
fingerprint.

## Verdict

**Production enablement is inconclusive and therefore a no-go from this
spike.** The prototype establishes that copied same-ISA ARM64 code can execute
from a fixed cache on this host. It does not exercise a guest ELF loader, the
existing SwoleSim trace and cache model, client requests, syscalls, threads,
heap hooks, or a real `swole` benchmark. Funding production work requires the
follow-up quests below and their differential gates.

**Apple Silicon is feasible with the same translator core and a separate OS
layer.** Mach-O and dyld loading, JIT write protection, TLS, and allocator
interposition are materially different. They do not justify a second ARM64
instruction translator. A real Apple Silicon host is required before making a
shipping decision about the loader. The [subsequent Apple Silicon spike](sim-apple-silicon.md)
confirmed core reuse but returned a **no-go** for production enablement.

This is the record of a spike, and its follow-ups have since landed: `swole sim`
and `swole inspect` run on aarch64 Linux, as the [reference](reference.md)
describes.

## Archived prototype

The throwaway source is archived at the `spike/swolesim-aarch64` tag and is
absent from this branch after the tag commit. It lives under
`spikes/swolesim-aarch64/` in that tag. The prototype is deliberately narrower
than a runner. It does the following

- validates its own little-endian ELF64 image as `EM_AARCH64`;
- copies fixed-width ARM64 functions to a fixed RX code cache at
  `0x4000000000`;
- rewrites the `B.cond` targets used by the two copied functions;
- rejects a guest `svc` instead of executing a syscall in the host;
- inserts `add x16, x16, #1` before every copied instruction, preserving NZCV.
  The prototype uses `x16` for these hand-written kernels and does not establish
  a general register-use guard;
- executes the copied code through an ARM64 wrapper and checks its result
  against the native function;
- reports a dynamic instruction count from the translated execution.

The two functions are a six-instruction loop and a synthetic scalar ALU loop
using SHA-like rotate, Ch, and Maj-shaped operations. The second function is
not a SHA-256 implementation and is not a `rind` workload. The prototype has no
ELF loader for a second image, dynamic linker, TLS setup, syscall emulator,
allocator hook, signal delivery, thread support, cache model, branch predictor,
or source attribution. Those omissions are intentional and prevent the
experiment from being mistaken for production code.

Build command used by the tag

```sh
cc -O3 -fno-pie -no-pie -Wall -Wextra -Werror \
  prototype.c kernel.S wrapper.S -o prototype
```

## Measurements

The prototype ran seven timed repetitions for each side and reported the
median. The process was admitted through `quest gate` and pinned to one CPU for
the recorded run. Each timing is a batch total, with 20,000 fixture calls or
2,000 synthetic-kernel calls. Times include the wrapper call for the translated
side.

| workload and batch | native median | translated median | ratio | static instructions | dynamic count per call | translated cache |
|---|---:|---:|---:|---:|---:|---:|
| fixture loop, `n = 4000`, 20,000 calls | 25.33 ms | 74.91 ms | 2.96x | 6 | 12,003 | 48 bytes |
| synthetic SHA-like loop, 64 words, 2,000 calls | 354.9 µs | 1.375 ms | 3.87x | 45 | 2,250 | 360 bytes |

The speed result measures a tiny copied-code prototype. It is useful for the
relocation and execution shape, and it is not a production performance target.
The counter adds one instruction per guest instruction, so the prototype's
instrumentation cost is intentionally visible.

The host PMU was available. A gated `perf stat -e instructions:u` run measured
5,138,960,513 instructions for the whole prototype process. That value includes
the C runtime, loader, timing loops, and output, so it is not used as an exact
per-kernel oracle. The expected counts were derived from the hand-written loop
bodies and checked against the translated counter. This is a local decoder
sanity check, not an independent PMU agreement or a SwoleSim trace oracle. The
fixture count is 12,003 and the synthetic loop count is 2,250 per call. Both
translated executions returned the native result before timing began.

## Repeatability

The executable was run with normal ASLR and with `setarch aarch64 -R`. It was
also copied to a short path and to a path with a much longer directory name.
The deterministic fields were normalized by removing the timing and ratio
columns before hashing. All six combinations produced the same SHA-256 digest

```
16e149b99eb3c3fcdca4019db4ba6cb06f4b668a4f5ab5a9d2708c7cfed8c949
```

This proves repeatability for the prototype's fixed cache and local function
inputs. It does not prove cross-host repeatability. The prototype does not yet
pin the initial stack, environment, loader mappings, clocks, randomness, or
filesystem observations. Those are required before an ARM64 `sim` count can be
exact.

## Linux architecture

### Translator core

AArch64's fixed four-byte instruction width removes x86 instruction-length and
prefix handling. The production decoder still needs explicit instruction
families and a fail-closed unsupported path. The first supported set should be

- direct and link branches, conditional branches, `CBZ` and `TBZ`;
- `ADR`, `ADRP`, and literal loads with absolute-address materialization when a
  copied block is outside the instruction's immediate range;
- integer and SIMD instructions used by Rust, Tokio, `io_uring`, and the
  supported GStreamer scanner;
- exclusive atomics such as `LDAXR` and `STLXR`, retaining their local monitor
  semantics;
- `SVC`, system-register reads, and the ARM64 client-request sequence.

The translated code must preserve NZCV, every guest register, and the guest
stack pointer. AArch64 has no x86-style red zone, so instrumentation cannot
spill below `sp`. The prototype reserves `x16` for its hand-written kernels.
Production cannot make that reservation. `TPIDR_EL0` belongs to guest TLS and
cannot also point at translator state. The core quest must prototype one
concrete sequence, either rewriting a chosen guest register into a translator
state register or exiting to a dispatcher that saves and restores the complete
guest state. It must preserve `x0` through `x30`, NZCV, `sp`, and signal-visible
state. The chosen sequence needs flag-sensitive and register-sensitive fixture
coverage before production work proceeds.

The cache and trace formats can remain shared. The shadow call stack cannot be
copied unchanged. `bl` writes `x30` and `ret` leaves `sp` unchanged, so ARM64
call and return matching must use the saved link register together with `sp`
or an equivalent translated return token. ARM64 `BlockInfo` needs the same
static instruction, memory-access, branch, and flow records that the x86-64 path
produces. A block that cannot be decoded or relocated must fail the entire run
and name the guest function.

Every code-cache write also needs the AArch64 instruction-cache sequence
`dc cvau`, `dsb`, `ic ivau`, `dsb`, and `isb`, or the platform equivalent. The
Linux and Apple cache implementations must prove this on their target page
sizes before executing newly emitted code.

### ELF and Linux ABI

The loader needs `EM_AARCH64` ELF64 `ET_EXEC` and `ET_DYN` support, fixed
`PT_LOAD` placement, and the existing interpreter launch path. The guest's
dynamic linker applies its own AArch64 relocations. The loader does not add a
second relocation engine. TLS setup must write the guest's thread pointer and make
`TPIDR_EL0` deterministic. The initial stack, `AT_PLATFORM`, `AT_HWCAP`,
`AT_RANDOM`, and the interpreter path must be synthesized just as they are for
x86-64, with ARM64 values and the same fixed-address rules.

Linux uses `x8` for the syscall number, `x0` through `x5` for arguments, and
`x0` for the result. The dispatcher must intercept `getrandom`,
`clock_gettime`, `mmap`, `brk`, and the existing reactor calls with ARM64 syscall
numbers. `clone` and unsupported process operations must refuse loudly until
their thread model is proved. `CNTVCT_EL0`, `RNDR`, `RNDRRS`, `CTR_EL0`,
`DCZID_EL0`, and every CPU identity `MRS` need pinned answers or an explicit
refusal. The corresponding `AT_HWCAP` and `AT_HWCAP2` values belong in the
ARM64 fingerprint. A `svc` that reaches an unimplemented ABI must never fall
through to the host kernel.

Allocator hooks need an AArch64 path in `Heap::enter` and `Heap::returned`.
The return address is in `x30`, `sp` is unchanged by `bl` and `ret`, and
allocator arguments and results are in `x0` through `x2`. The hook must
preserve the AAPCS64 registers and keep the measured live map across setup and
call windows. Recognizing the glibc image alone is insufficient.

### Client requests

The ARM64 harness sequence in `crates/swole/src/lib.rs` is the intended wire
shape

```asm
ror x12, x12, #3
ror x12, x12, #13
ror x12, x12, #51
ror x12, x12, #61
orr x10, x10, x10
```

The simulator reads the argument pointer from `x4` and returns the request
result in `x3`. The decoder should match these instructions as a client
request and read the existing request constants. The current setup, sampler,
simulation, and heap-probe constants and call sites are gated to x86-64 Linux,
so the ARM64 enablement quest must widen those gates, make `swolesim()` true on
the supported ARM64 host, and update thread detection. This does not require a
new protocol number or a public harness API.

## Apple Silicon architecture

The decoder, relocation planner, block metadata, trace format, cache model, and
shadow stack can be shared with Linux. Apple needs a separate loader and host
policy layer

- Mach-O `LC_SEGMENT_64`, chained fixups, and symbol information replace ELF
  program headers and relocations.
- dyld's shared cache means system libraries cannot be treated like ordinary
  private ELF mappings. The loader must choose between an in-process dyld view
  and a private Mach-O loader, then keep addresses deterministic.
- A code cache needs `MAP_JIT` and paired
  `pthread_jit_write_protect_np` write windows under W^X. Cache writes must be
  serialized and never leave an executable writable mapping.
- `x18` is the platform register on Apple Silicon and must remain untouched.
  Any Linux scratch-register plan that assumes `x18` is free is invalid on
  macOS.
- pthread TLS and `libSystem` allocator zones need an Apple-specific hook and
  thread setup. A glibc symbol scan cannot be reused for this boundary.
- Apple Silicon normally uses 16 KiB pages. The current simulator hard-codes
  4 KiB pages, so the Apple adapter needs a page-size abstraction and must
  refuse unsupported Linux 16 KiB or 64 KiB hosts until that abstraction is
  proved.

The evidence supports one translator core with two OS adapters. It does not
support pretending that the Linux loader works on macOS. The Apple loader,
JIT-write policy, TLS, and allocator work should be a separate medium-sized
quest on a real Apple Silicon host.

## Production backlog split

These are the independently landable quests to create after this spike. No
quest files are added by this implementation PR.

| size | production quest | boundary and proof |
|---|---|---|
| M | `swolesim-aarch64-core` | ARM64 decoder, absolute relocation, register-preserving instrumentation, instruction-cache maintenance, block metadata, client-request decode, trace/cache/dispatcher integration, exclusive atomics, ARM64 shadow-call matching, and fixed code cache. Differential execution against native register state and property tests for every relocation family. |
| M | `swolesim-aarch64-linux-loader` | ELF64 loader and interpreter launch, `TPIDR_EL0` guest TLS, Linux syscall dispatcher, pinned CPU/system registers, and AArch64 allocator hooks. The guest dynamic linker owns its relocations. |
| M | `swolesim-aarch64-enable` | Wire the backend into `cargo-swole` and `swole`, widen the ARM64 harness request gates, make guest threads, `clone`, and signal handling explicit, and turn on `sim` and `inspect` only after the differential and CI gates pass. Exercise the real fixture, `moq-net` varint, and `rind` SHA-256 benchmarks. |
| S | `swolesim-aarch64-differential` | Native-versus-translated oracle, seeded decoder fuzzing, syscall refusal tests, and repeatability across ASLR, paths, and clean processes. This must land before enabling ARM64 `sim`. |
| S | `swolesim-aarch64-ci` | ARM64 Linux repeatability gate on `azure-arm`, PMU instruction sanity checks where available, and a cross-host fingerprint test. |
| M | `swolesim-apple-loader` | Mach-O and dyld shared-cache loading, `MAP_JIT` W^X toggles, pthread TLS, and allocator interposition on Apple Silicon. Fail closed when the host policy cannot guarantee deterministic placement. |
| S | `swolesim-apple-integration` | Apple-specific differential and repeatability coverage, including `x18` preservation and JIT write windows. Decide whether `inspect` can share the Linux report surface. |

The first two Linux quests can land without changing the public harness API.
The differential and CI quests are merge gates for enabling the backend. The
[Apple measurements](sim-apple-silicon.md) put both proposed Apple quests on hold.

## Risks kept explicit

- SVE and SME register state must be preserved or hidden from the guest. The
  first production backend should expose a pinned baseline and refuse unsupported
  vector state rather than count it as scalar code.
- Exclusive atomics, signals, and `rt_sigreturn` need architectural tests. A
  host thread lock alone does not prove guest monitor or signal semantics.
- W^X and self-modifying code must invalidate translated blocks with the same
  fail-closed rules as x86-64.
- `x18` and TLS differ between Linux and macOS. A shared translator must never
  share an OS scratch convention.
- The prototype's timing ratio is not a claim about production SwoleSim. Its
  instrumentation is intentionally simple and its workloads are short.

The spike therefore recommends a Linux implementation with a shared ARM64
translator core, followed by a separately measured Apple loader. It does not
recommend enabling either platform from this document alone.
