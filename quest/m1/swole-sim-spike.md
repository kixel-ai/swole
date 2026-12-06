# [L] Spike a built-in x86_64 same-ISA DBT simulator (SwoleSim)

## Goal

Determine with measured speed, repeatability, and complexity evidence whether a built-in x86_64-to-x86_64 Rust dynamic binary translator (`SwoleSim`) can replace Valgrind Callgrind in `swole sim` and `swole inspect` with faster runs, bit-exact counts across hosts with matching guest-visible CPUID, full modern host ISA support, and zero external Valgrind dependency. Non-goal: shipping the production backend inside `cargo-swole` yet, supporting non-x86_64 Linux hosts, or matching Callgrind's exact event definitions.

## Plan

Decided 2026-12-06 (maintainer, `/quest-plan`):

- ✅ Run a measured end-to-end prototype spike on a throwaway tag (`spike/swole-sim`) and record the verdict in `docs/sim-backends.md` before committing to a full Valgrind-replacement epic (rejected: skipping the spike and committing directly to a full rewrite; running a speed-only micro-spike that defers the deterministic loader and `rind`; wiring an experimental backend flag in-tree).
- ✅ Schedule in `m1` so a go verdict avoids sinking further effort into Valgrind-only plumbing (rejected: `m2`).
- ✅ Expose host CPUID features (minus non-deterministic `RDRAND`/`RDSEED`) and fingerprint the full normalized guest-visible CPUID leaves (vendor/family/model/stepping and feature state, matching `sim`'s existing CPUID-leaf fingerprint, with ISA tiers as display labels only) so benchmarks exercise modern host ISA paths (`AVX-512`, `ADX`, `SHA`, `VAES`, `VPCLMULQDQ`, `GFNI`) without conflating microarchitectures that pick different kernels by CPU family/model (e.g. `rind` ruling out IFMA for short ChaCha20-Poly1305 seals on Zen 4 vs Zen 5) (rejected: pinning one fixed modern baseline CPUID; matching Valgrind's fixed Haswell CPUID; fingerprinting by ISA feature flags alone).

Why revisit after the earlier no-go spike ([docs/sim-backends.md](/docs/sim-backends.md), `14916d2`): QEMU TCG and DynamoRIO both failed on host-chosen `mmap`/ASLR addresses and client/callback overhead, not because Valgrind is near a speed limit. In `docs/sim-backends.md`, Valgrind's uninstrumented core took 218 ms of 255 ms (85%) on `moq bounded[10000]` (and `sim` pays Valgrind twice per uncached benchmark for counting + heap passes), whereas DynamoRIO's uninstrumented copy-through x86_64-to-x86_64 translation ran `bzip2` at 1.33x native.

Implementation guidance:

- Build an out-of-tree prototype saved at a `spike/swole-sim` Git tag (matching `spike/fast-sim`) covering the full risk surface:
  1. **Deterministic user-space ELF loader**: load the guest executable and `PT_INTERP` (`ld-linux`) at fixed virtual addresses, pin `AT_RANDOM`, strip `vDSO` (`AT_SYSINFO_EHDR = 0`), and serve guest `mmap`/`brk`/`mremap` from a deterministic address arena so simulated cache misses stay invariant across ASLR and kernel layout.
  2. **Same-ISA x86_64-to-x86_64 copy-through JIT (`iced-x86`)**: copy normal instructions natively (automatically supporting `AVX-512`/`ADX`/`SHA`/`VAES`/`VPCLMULQDQ`/`GFNI`), relocate RIP-relative operands, push the original guest RIP on `call` with an indirect branch lookup (IBL) table on `ret` so DWARF unwinding and stack cache lines stay identical to native, and protect the 128-byte red zone via `gs:`-relative scratch state.
  3. **Determinism and syscall interception**: intercept `cpuid` (host features minus `RDRAND`/`RDSEED`), `rdtsc`/`rdtscp` (seeded PRNG-stepped monotonic counter), `rdrand`/`rdseed` (seeded PRNG stream), `syscall` (pinning `getrandom`, `clock_gettime`, `mmap`/`brk`, and closing raw-syscall `LD_PRELOAD` gaps), and swole/Callgrind bracket requests (`xchg rbx, rbx`).
  4. **Bracketed simulation and attribution**: run setup in the uninstrumented code cache, then switch to an instrumented code cache inside the bracket with basic-block `Ir`, statically coalesced `I1` cache lines, batched or inline fast-path D1/LL cache + branch simulation (32 KiB L1I/L1D, 8 MiB LL), in-memory call-stack and allocator tracking (removing the second Valgrind heap pass), and lazy DWARF symbolication (`gimli`/`addr2line`) for executed PCs.
- Measure end-to-end timings against stock Valgrind Callgrind (both counting pass alone and counting + Valgrind heap pass) on the `docs/sim-backends.md` workloads (`moq-json` `codec`, swole fixture, `bzip2 -9`) plus `rind`'s `rustls` benchmarks (including `aws-lc` setup and modern crypto paths).
- Verify bit-exact repeatability across fresh runs, ASLR on vs off, and two different-length checkout/target paths.
- Update `docs/sim-backends.md` with the measured numbers, repeatability evidence, remaining production risks (signals/`rt_sigreturn`, multithreading/`clone`, `REP` string ops, AVX-512 gather/scatter, `execve`/`--program`), and a clear go/no-go recommendation. Keep the prototype off `main` (tag only).

## Hosts

- linux - x86_64 Linux `sim` backend spike

## Related

- [Eliminate sim instruction and cycle drift on fresh rind Rustls runs](/quest/m0/sim-rustls-repeatability.md) - immediate stock-Valgrind fix for `rdtsc`/`rdrand` drift
- [Count under Valgrind 3.28](/quest/m0/valgrind-3-28.md) - Valgrind pin maintenance a built-in DBT would remove
- [Deduplicate preload.rs's timed-wait wrappers](/quest/m1/preload-dedup.md) - Valgrind-era preload cleanup
