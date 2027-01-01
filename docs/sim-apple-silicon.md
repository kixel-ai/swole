# SwoleSim on Apple Silicon

## Verdict

**No-go for production macOS simulation.** The shared AArch64 translator ran
the fixture and moq-net decoder on an Apple M5 Pro. It refused rind SHA-256
before compression on an unsupported DIT read. That decoder gap is narrow.
The deciding risks are the observed sensitivity to layout and the absence
of deterministic guest startup, address placement, TLS and allocator control.
Keep macOS `sim` and simulated `inspect` disabled. Retain one instruction
translator if this is revisited.

Measured 2027-01-01 on macOS 27.2.1 (26B131), 16 KiB pages, native
`aarch64-apple-darwin`, rustc 1.98.1, Cargo release profile in the swole
Nix shell. This is a feasibility record. No harness, protocol, schema or
Linux fingerprint changes.

## Setup and archive

The [prototype, scripts and raw results](https://github.com/kixel-ai/swole/tree/spike/swolesim-apple-silicon/spikes/apple)
are on tag `spike/swolesim-apple-silicon` (commit `4e41dda96162`), off the
merge branch. Its README gives the commands. The measured binary links
swole and swolesim from `28d66a2c7f`, [moq-net](https://github.com/moq-dev/moq/blob/9dd3241656edb30e1981e8c5eaa56519959e6092/rs/moq-net/benches/varint.rs)
with `_fuzz`, and [rind](https://github.com/kixel-ai/rind/blob/f37a0932aac930139b384e17aa0d0acb18f86d1b/rind-bench/benches/sha2.rs).
The probe wraps the benchmark bodies in callable Rust functions with a C
ABI. It reproduces the fixture's `spin(1000)`, calls the real
`LiteSample::Group.decode` on a pre-encoded moq-lite-07 group, and calls
rind's SHA-256 digest on 64 aligned zero bytes with a held DIT guard.
A separate boxed integer exercises a nonzero allocation. Setup runs natively.

dyld launches the probe. It reads its own loaded instructions, stops at
control transfers, uses the [shared decoder and emitter](../crates/swolesim/src/aarch64/mod.rs)
and rebases block and event IDs. A Darwin adaptation of the trampoline runs
the emitted words with a private stack. The dispatcher follows typed exits,
including conditional decisions in the trace. A fresh [Sim](../crates/swolesim/src/sim.rs)
processes each successful validation trace with cold caches. Only the main
image and its stubs count. The adapter handles a small allowlist of external
calls natively and rejects other targets. It has no isolation and only runs
these trusted functions. This tests execution inside a benchmark binary,
leaving translation of the harness, dyld and system libraries unproved.

## Measurements

Nanoseconds per call, median [minimum–maximum] of seven gated trials,
alternating order, with one warmup batch per fresh process. Swole timed
10,000 calls per fixture batch and 100,000 elsewhere. Ratios divide medians.
The translated time includes dispatch, trampoline and trace writes. Translation
is warm and trace analysis is outside the timed loop. These numbers cannot
predict end-to-end `swole sim` time. No CPU affinity or profiling was used.

| Body | Native ns | Translated ns | Ratio | Result |
|---|---:|---:|---:|---|
| Fixture | 1,762 [1,636–1,981] | 7,128 [6,957–7,349] | 4.0× | 499,500 on both |
| moq-net varint decode | 8.22 [8.00–9.65] | 1,391 [1,280–1,696] | 169× | 1 on both |
| rind SHA-256 | 36.4 [34.9–37.8] | refused | — | native first byte 0xf5 |
| Box control | 10.9 [10.7–12.3] | 450 [393–515] | 41× | 17 on both |

All three builds stopped on rind's `mrs x9, DIT` (original image offset
`0x9e94`, encoding name `S3_3_C4_C2_5`). The host reports
`hw.optional.arm.FEAT_DIT=1`. Holding the guard still leaves the read.
The shared decoder rejects this system register. There is no translated
digest, count, timing or evidence about later SHA instructions.

### Fidelity

| Body | Translated Ir | Conditional / indirect branches | Native retired per call, estimate [range] | malloc / free, native and translated |
|---|---:|---:|---:|---:|
| Fixture | 6,007 | 1,000 / 0 | 6,015.3 [6,010.8–6,017.9] | 0 / 0 |
| moq-net | 194 | 35 / 0 | 194.0 [194.0–194.1] | 0 / 0 |
| rind | — | — | 427.1 [427.0–427.2] | native only 0 / 0 |
| Box | 43 | 3 / 2 | 281.7 [281.5–281.9] | 1 / 1 |

- Native disassembly gives four setup instructions, six per iteration and
  three to finish the fixture, including one conditional per iteration.
  For all successful rows, looking up the traced PCs in `otool` disassembly
  reproduced Ir and the branch classes (returns excluded). This checks
  decoding and accounting on the translated path. There was no independent
  native dynamic branch trace or full architectural-state comparison.
- Seven process-wide `proc_pid_rusage` instruction deltas per body used
  100,000 calls, subtracting an equal control loop and adding back its
  seven-instruction function per call. The median and range include system
  library work and process noise. The fixture overshoots its known count,
  and Box's native side includes the allocator that translation exits to.
  Treat even moq's close agreement as a sanity check.
- A separate dyld interposer counted native calls during one warmed invocation.
  The translated dispatcher counted entries to the resolved malloc and free
  addresses. No byte, peak, retained, setup or general heap parity is claimed.

## Repeatability

Ten fresh launches per release build with normal ASLR yielded 30 different
main-image slides. Two fresh source trees differed by 104 characters in
their root names, with shared dependency sources. The binary hashes differed.
Each row shows the constant cold-cache miss counts for fixture / moq / Box.
The last column hashes the three newline-terminated `case` lines, including
returns, allocation calls, trace lengths and all 14 cost slots. It excludes
timing, raw addresses and the refusal, which occurred in all 30 runs.

| Build | Identical within build | I1mr | D1mr | D1mw | SHA-256 prefix |
|---|---:|---|---|---|---|
| Original | 10/10 | 2 / 28 / 9 | 0 / 4 / 2 | 1 / 9 / 2 | `848148d25dd9` |
| Short | 10/10 | 2 / 28 / 8 | 0 / 4 / 2 | 1 / 9 / 2 | `81855e18dbbc` |
| Long | 10/10 | 2 / 29 / 9 | 0 / 4 / 2 | 1 / 9 / 2 | `44300e8b8176` |

**Repeatability across unremapped builds failed.** Counting distinct 64-byte guest
instruction lines directly from the PCs reproduced every I1mr above. Layout
changed even though Ir and branch counts stayed fixed. These builds did not
use production path remapping. The result demonstrates sensitivity to build
layout, without isolating a particular linker or compiler input. In the
original build, lowering the initial SP by 32 or 48 bytes raised moq D1mw
from 9 to 10 and Box from 2 to 3. A 16-byte shift left both unchanged.

A 16 KiB slide preserves bits 6–11 indexing the model's 64 L1 sets.
The 8,192 last-level sets (8 MiB, 16 ways) use bits 6–18. Only bits 14–18
of that index can change under a 16 KiB-aligned slide.
These small traces barely exercise conflicts at either level. The shared cache stayed at
one address on this boot and its code was outside the counted region.
We measured neither an ASLR-disabled launch nor a different boot, OS update,
cache UUID or second host. No conclusion about their miss counts follows.

## Architecture and refusal boundaries

### Mach-O and dyld

The adapter read `LC_SEGMENT_64` from its own arm64 header, skipped
`__PAGEZERO` and copied four segments into read-only private storage at
`0x10000000000` plus image offsets. It compared file-backed words to the
live image. Original `__TEXT` matched across 655,360 bytes. `__DATA_CONST`
differed at 1,199 eight-byte words and `__DATA` at 57. These include any
runtime writes. `LC_DYLD_CHAINED_FIXUPS` described 2,232 bytes, version 0,
109 imports. The probe parsed its header only. It neither applied fixups
nor ran the private copy. dyld owned all live binds and rebases.

The shared cache began at `0x1993d8000`, size `0x1cbb28000`, UUID
`C208F2EB-29B0-3D9E-BA56-45FD90E37B16`. A non-overwriting Mach reservation
on malloc's page failed with `KERN_NO_SPACE`. The earlier Linux spike's
`0x4000000000` also failed in a separate placement probe, inside a large
no-access reservation. The private image and stack at `0x10200000000`
used disjoint, available ranges here. Never overwrite another mapping or
pick another address silently. A private loader would need checked segment
ranges, zero fill, protections, authenticated fixups and deterministic imports.
A live dyld view would need proof that every guest-visible pointer and cache
reference is pinned or represented in the fingerprint.

### Code cache and page size

One writer toggled `pthread_jit_write_protect_np(0/1)` on one 1 MiB
`MAP_JIT` region, then called `sys_icache_invalidate`. Replacing a two-word
function across a 16 KiB boundary returned all 1,024 successive immediates.
An empty write/execute pair cost 25.1 ns [24.0–25.4] with the same seven
100,000-call batches. This excludes stores and invalidation.

**Zero RWX mappings was not established.** Mach reported current and maximum
protection 7 (RWX) for that region in both modes. In separate children a
store in execute mode and a call in write mode each raised SIGBUS at the
tested address. That establishes effective exclusion for those accesses.
It cannot certify mapping-level W^X, concurrent publication, or hardened
runtime entitlement behavior. Require a proven permission policy and
serialization before publishing any code. Refuse unsupported policies.

Protecting 4,096 bytes read-only also made byte 12,288 read-only. The next
16 KiB page stayed writable. In [mem.rs](../crates/swolesim/src/mem.rs),
rounding, code-page tracking and protection must use the actual VM granule.
The Linux loader, dispatcher (memory, syscall and virtual files), signal
delivery including AArch64, and io_uring reactor also consume `PAGE`. Keep
Linux ABI constraints separate from host granularity. ADRP's architectural
4 KiB scaling, 12-bit immediates and simulated 64-byte lines stay unchanged.

The [AArch64 CodeCache](../crates/swolesim/src/aarch64/cache.rs) already
queries `_SC_PAGESIZE`. The probe used its own `MAP_JIT` allocation and
publication path. It did not test whether the shared cache's anonymous
mapping and `mprotect` transitions can avoid RWX on macOS.

### Registers, TLS and heap

- The Linux [trampoline](../crates/swolesim/src/aarch64/trampoline.rs)
  saves, **loads guest x18**, stores it and restores host x18. It is unsafe
  to reuse unchanged on Apple. The tag omits all four accesses, adjusts
  assembly syntax and rejects decoded guest GPR uses of x18. Scratch
  selection already excludes it. Disassembly of the adapted entry/exit and
  all 4,962 emitted words in the original validation run showed zero x18 or
  w18 operands. This is coverage of the exercised paths only.
- On the main and a second pthread, `TPIDRRO_EL0` read as `pthread_self()
  + 0xe0`. The second thread's address varied across launches. This
  observation is no ABI guarantee. Require private guest TLS, thread-local
  variable resolution and pinned thread identity before allowing those reads.
- Two 37-byte requests via malloc and the default zone reported the same
  owning zone. The direct zone control incremented only the zone hook,
  escaping the malloc hook. Cover zone dispatch, aligned and resizing APIs,
  alternate allocators and entry/return pairing without double counting.
  Reject unknown allocation paths or unpinned heap placement.

### What would reopen the decision

First demonstrate identical results after reproducible path-remapped builds
and across independent dyld layouts, with guest startup and allocation in
scope. Pin or fingerprint the executable and dependency contents and layout,
OS build, cache UUID and slide, libSystem and dyld identity, page size,
CPU features (`hw.optional.*`, including DIT), system registers, compiler
and flags. Fix argv, environment, stack, heap, TLS and scheduling. Model or
refuse clocks including `mach_absolute_time`, commpage reads, entropy
(`arc4random`, `getentropy`), filesystem and process inputs. Trap Darwin
SVCs, BSD syscalls and Mach traps before execution. Reject unknown operations,
pointer authentication semantics, unsupported instructions and any partial
trace. Require native full-state differential tests and W^X evidence before
funding enablement. The [earlier Apple proposal](sim-aarch64.md#apple-silicon-architecture)
remains contingent on those results.
