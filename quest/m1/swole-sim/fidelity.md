# [M] SwoleSim instruction fidelity, synthesized cache CPUID, and SMC handling

## Goal

SwoleSim simulates `REP` string instructions (including early-exit `cmps`/`scas` and `DF=1`), AVX2/AVX-512 gather/scatter memory accesses, and self-modifying/JIT code invalidation without silent undercounting, and synthesizes guest CPUID cache leaves from its simulated L1/LL geometry so guest libraries choose thresholds matching the simulated caches deterministically across hosts.

Non-goals: adding a software emulator for host-absent ISA extensions (guest CPUID stays a deterministic subset of the host's ISA features, fingerprinted).

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): close every silent accuracy gap listed in [docs/sim-backends.md](/docs/sim-backends.md#production-risks) before cutover.

Implementation guidance:

- **`REP` string instructions:** replace single-Ir ranged approximation with exact per-iteration counting and per-element data-address simulation, handling `REP`/`REPE`/`REPNE` early exit (`cmps`, `scas`) from actual post-instruction `RCX` deltas and backward direction (`DF=1`).
- **Gather/scatter addresses:** simulate each active masked lane's effective address for AVX2/AVX-512 gather/scatter instructions (or fail loudly on any unsimulated vector memory form, eliminating silent `unsimulated` counts). Guest CPUID hides AVX-512, AVX10, AMX and APX (`swolesim::POLICY`), since the translator refuses masked EVEX and tile accesses; unhide AVX-512 only together with simulating its masked accesses.
- **Self-modifying and JIT code:** write-protect guest pages that have live translated blocks in the code cache (in addition to `munmap`/`mprotect` invalidation) so a guest write to translated code traps, invalidates affected blocks, and retranslates cleanly (or fails loudly if a page cannot be tracked).
- **Synthesized CPUID cache leaves:** synthesize CPUID cache leaves (`0x02`, `0x04`, `0x80000005`, `0x80000006`, `0x8000001d`) from SwoleSim's simulated cache geometry (`I1`/`D1` 32 KiB 8-way, `LL` 8 MiB 16-way, 64 B lines) rather than zeroing them, so glibc's `memcpy`/cache thresholds match what is simulated and stay identical across Intel and AMD hosts; record this policy in the SwoleSim fingerprint.
- Add targeted unit and fixture tests for `rep movsb` (`DF=0` and `DF=1`), early-exit `repne scasb`, AVX2 gather, self-modifying/JIT code page rewrite, and CPUID cache-leaf readout.

## Hosts

- linux - x86_64 Linux instruction simulation

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
