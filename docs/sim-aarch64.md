# SwoleSim AArch64 spike

Measured 2026-12-30 on `azure-arm`, a 128-core Neoverse-V3 running Linux
6.18.68 with glibc 2.44. This record evaluates a same-ISA AArch64 backend for
SwoleSim. It does not change `sim`, `inspect`, `SWOLE_PROTOCOL`, or the x86-64
fingerprint.

## Verdict

**Linux AArch64 is a production go.** The fixed-width decoder, relocated code
cache, flag-free counter, and Linux ABI have a small enough core to share the
existing SwoleSim cache, branch, shadow-stack, heap, and input machinery. The
prototype ran copied ARM64 code and preserved its results for both workloads.
The Linux loader and syscall policy need their own implementation and tests.

**Apple Silicon is feasible with the same translator core and a separate OS
layer.** Mach-O and dyld loading, JIT write protection, TLS, and allocator
interposition are materially different. They do not justify a second ARM64
instruction translator. A real Apple Silicon host is required before making a
shipping decision about the loader.

This is a spike result. Production `swole sim` and `swole inspect` remain
x86-64 Linux only until the follow-up quests land.

## Archived prototype

The throwaway source is archived at the `spike/swolesim-aarch64` tag and is
absent from this branch after the tag commit. It lives under
`spikes/swolesim-aarch64/` in that tag. The prototype is deliberately narrower
than a runner. It does the following

- validates its own little-endian ELF64 image as `EM_AARCH64`;
- copies fixed-width ARM64 functions to a fixed RX code cache at
  `0x4000000000`;
- rewrites `B`, `B.cond`, `CBZ` and `TBZ` targets when they stay in the copied
  function, and rewrites `ADR` and `ADRP` forms;
- rejects a guest `svc` instead of executing a syscall in the host;
- inserts `add x16, x16, #1` before every copied instruction, preserving NZCV,
  and refuses the prototype's reserved scratch register when it appears in a
  guest instruction;
- executes the copied code through an ARM64 wrapper and checks its result
  against the native function;
- reports a dynamic instruction count from the translated execution.

The two functions are a six-instruction loop matching the fixture's simple
workload and a scalar SHA-256 round core. The latter contains the SHA-256
Σ, Ch, and Maj operations over 64 message words. It is a kernel probe, not a
complete hash API. The prototype has no ELF loader for a second image, dynamic
linker, TLS setup, syscall emulator, allocator hook, signal delivery, thread
support, cache model, branch predictor, or source attribution. Those omissions
are intentional and prevent the experiment from being mistaken for production
code.

Build command used by the tag

```sh
cc -O3 -fno-pie -no-pie -Wall -Wextra -Werror \
  prototype.c kernel.S wrapper.S -o prototype
```

## Measurements

The prototype ran seven timed repetitions for each side and reported the
median. The process was admitted through `quest gate` and pinned to one CPU for
the recorded run. Times include the wrapper call for the translated side.

| workload | native median | translated median | ratio | static instructions | dynamic count | translated cache |
|---|---:|---:|---:|---:|---:|---:|
| fixture loop, `n = 4000` | 25.33 ms | 74.91 ms | 2.96x | 6 | 12,003 | 48 bytes |
| SHA-256 round core, 64 words | 354.9 µs | 1.375 ms | 3.87x | 45 | 2,250 | 360 bytes |

The speed result measures a tiny copied-code prototype. It is useful for the
relocation and execution shape, and it is not a production performance target.
The counter adds one instruction per guest instruction, so the prototype's
instrumentation cost is intentionally visible.

The host PMU was available. A gated `perf stat -e instructions:u` run measured
5,138,960,513 instructions for the whole prototype process. That value includes
the C runtime, loader, timing loops, and output, so it is not used as an exact
per-kernel oracle. The independent decoder trace is the exact check for this
spike. For the fixture it predicts 12,003 instructions, and for the SHA-256
round core it predicts 2,250. Both translated executions returned the native
result before timing began.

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
- `ADR`, `ADRP`, and literal loads with range-checked relocation;
- integer and SIMD instructions used by Rust, Tokio, `io_uring`, and the
  supported GStreamer scanner;
- exclusive atomics such as `LDAXR` and `STLXR`, retaining their local monitor
  semantics;
- `SVC`, system-register reads, and the ARM64 client-request sequence.

The translated code must preserve NZCV, every guest register, the guest stack
pointer, and the red zone equivalent used by the ABI. The prototype reserves
`x16` and therefore rejects any block that uses it. Production cannot make that
reservation. It needs a translator-owned per-thread state reached through
`TPIDR_EL0`, with explicit spills for the temporary registers, or a dedicated
instrumentation exit that preserves the complete guest state. The chosen
sequence must be checked against flag-sensitive and register-sensitive fixture
functions before production work proceeds.

The existing cache, trace, branch, and shadow-call-stack code can stay
architecture independent. ARM64 `BlockInfo` needs the same static instruction,
memory-access, branch, and flow records that the x86-64 path produces. A block
that cannot be decoded or relocated must fail the entire run and name the
guest function.

### ELF and Linux ABI

The loader needs `EM_AARCH64` ELF64 `ET_EXEC` and `ET_DYN` support, fixed
`PT_LOAD` placement, and the AArch64 dynamic relocation forms emitted by glibc
Rust binaries. TLS setup must write the guest's thread pointer and make
`TPIDR_EL0` deterministic. The initial stack, `AT_PLATFORM`, `AT_HWCAP`,
`AT_RANDOM`, and the interpreter path must be synthesized just as they are for
x86-64, with ARM64 values and the same fixed-address rules.

Linux uses `x8` for the syscall number, `x0` through `x5` for arguments, and
`x0` for the result. The dispatcher must intercept `getrandom`,
`clock_gettime`, `mmap`, `brk`, and the existing reactor calls with ARM64 syscall
numbers. `clone` and unsupported process operations must refuse loudly until
their thread model is proved. `CNTVCT_EL0`, `RNDR`, and `RNDRRS` need pinned
answers or an explicit refusal. A `svc` that reaches an unimplemented ABI must
never fall through to the host kernel.

Allocator hooks can reuse the current single-pass heap accounting once the ELF
symbol walker recognizes the AArch64 glibc image. The hook must preserve the
AAPCS64 return and argument registers and keep the measured live map across
setup and call windows.

### Client requests

The ARM64 harness sequence in `crates/swole/src/lib.rs` is already the right
wire shape

```asm
ror x12, x12, #3
ror x12, x12, #13
ror x12, x12, #51
ror x12, x12, #61
orr x10, x10, x10
```

The simulator reads the argument pointer from `x4` and returns the request
result in `x3`. The decoder should match these instructions as a client
request, read the existing request constants, and leave `SWOLE_PROTOCOL`
unchanged. Setup, sampler, benchmark boundary, dump, and simulation requests
therefore need no harness source change.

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

The evidence supports one translator core with two OS adapters. It does not
support pretending that the Linux loader works on macOS. The Apple loader,
JIT-write policy, TLS, and allocator work should be a separate medium-sized
quest on a real Apple Silicon host.

## Production backlog split

These are the independently landable quests to create after this spike. No
quest files are added by this implementation PR.

| size | production quest | boundary and proof |
|---|---|---|
| M | `swolesim-aarch64-core` | ARM64 decoder, relocation, register-preserving instrumentation, block metadata, and fixed code cache. Differential execution against native register state and property tests for every relocation family. |
| M | `swolesim-aarch64-linux-loader` | ELF64 loader, `TPIDR_EL0` TLS, Linux syscall dispatcher, pinned system registers, and glibc allocator hooks. Run the fixture and a real SHA-256 or varint benchmark through the full harness. |
| S | `swolesim-aarch64-differential` | Native-versus-translated oracle, seeded decoder fuzzing, syscall refusal tests, and repeatability across ASLR, paths, and clean processes. This must land before enabling ARM64 `sim`. |
| S | `swolesim-aarch64-ci` | ARM64 Linux repeatability gate on `azure-arm`, PMU instruction sanity checks where available, and a cross-host fingerprint test. |
| M | `swolesim-apple-loader` | Mach-O and dyld shared-cache loading, `MAP_JIT` W^X toggles, pthread TLS, and allocator interposition on Apple Silicon. Fail closed when the host policy cannot guarantee deterministic placement. |
| S | `swolesim-apple-integration` | Apple-specific differential and repeatability coverage, including `x18` preservation and JIT write windows. Decide whether `inspect` can share the Linux report surface. |

The first two Linux quests can land without changing the public harness API.
The differential and CI quests are merge gates for enabling the backend. Apple
work remains isolated from Linux until the loader measurements settle.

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
- The prototype's speedup is not a claim about production SwoleSim. Its
  instrumentation is intentionally simple and its workloads are short.

The spike therefore recommends a Linux implementation with a shared ARM64
translator core, followed by a separately measured Apple loader. It does not
recommend enabling either platform from this document alone.
