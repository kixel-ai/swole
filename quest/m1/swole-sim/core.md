# [L] Core SwoleSim translator, single-pass heap, and opt-in sim integration

## Goal

`cargo-swole` embeds a production-structured SwoleSim x86_64 Linux translator behind the temporary bring-up toggle `SWOLE_SIM_BACKEND=swolesim` that runs single-threaded harness benchmarks in one pass with exact 13-event cache/branch simulation, full-process heap tracking (including `retained_bytes` and `setup_bytes`), per-thread scratch state free of fixed <2 GiB collisions, and its own versioned fingerprint and `sim_cache` keys, failing loudly on any unsupported syscall, instruction, or lifecycle feature.

Non-goals: threads (`clone`), signals, `execve`/`--program`, caller/line/alloc-site attribution, or replacing Valgrind as the default backend (all handled in follow-up quests of this epic).

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): build opt-in side-by-side behind `SWOLE_SIM_BACKEND=swolesim` with isolated versioned series fingerprints and fail-loud boundaries.

Implementation guidance:

- Port the validated `spike/swole-sim` prototype (`docs/sim-backends/swole-sim` at tag `spike/swole-sim`) into `crates/cargo-swole/src/swolesim/` using `iced-x86` and `object` (already in the dependency tree).
- Replace the prototype's fixed low-address (<2 GiB) scratch state with a per-thread scratch region (via segment register or per-thread block) so PIE and non-PIE binaries and `MAP_FIXED`/`MAP_32BIT` mappings cannot collide, and so the later `clone` quest can allocate one context per guest thread.
- Hook libc allocators (`malloc`, `calloc`, `realloc`, `free`, `posix_memalign`, `aligned_alloc`, `memalign`) **from process start**, not only inside the instrumentation bracket, so `retained_bytes` and `setup_bytes` match `heap.so` even when a measured call frees an allocation made during setup (such as `crates/swole/benches/fixture.rs`'s `dropped`).
- Pin guest inputs in the translator (`cpuid` with `RDRAND`/`RDSEED` hidden and per-core topology/hybrid leaves normalized, seeded `rdtsc`/`rdtscp`/`rdrand`/`rdseed`, pinned `getrandom`, clocks, `getpid`, `sched_getaffinity`; refuse `rseq`).
- Fail loudly on every feature not yet implemented: `clone`, `fork`/`vfork`, `execve`, signal delivery, unsimulated gather/scatter, unsupported `REP` early-exit/`DF=1` forms, and untracked self-modifying code.
- Version the SwoleSim backend, event model, and guest CPUID policy in `Fingerprint` and `sim_cache` keys so Valgrind and SwoleSim series and caches never mix. Never splice Valgrind series.
- Verify:
  - byte-identical 13-event dumps, per-function self costs, and heap totals (`allocs`, `bytes`, `peak`, `retained_bytes`, `setup_bytes`) across repeated runs and ASLR on/off,
  - independent cross-check of heap totals (including `dropped`) against native `heap.so`,
  - fail-loud tests triggering unsupported `clone` and `execve` cleanly,
  - parity check on `swole` fixtures, `moq`, and `rind` single-threaded benchmarks.

## Hosts

- linux - x86_64 Linux dynamic binary translator

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
