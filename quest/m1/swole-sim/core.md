# [L] Core SwoleSim translator, single-pass heap, and opt-in sim integration

## Goal

`cargo-swole` embeds a production-structured SwoleSim x86_64 Linux translator behind the temporary bring-up toggle `SWOLE_SIM_BACKEND=swolesim` that runs single-threaded harness benchmarks in one pass with exact 13-event cache/branch simulation, full-process heap tracking (including `retained_bytes` and `setup_bytes`), per-thread scratch state free of fixed <2 GiB collisions, and its own versioned fingerprint and `sim_cache` keys, failing loudly on any unsupported syscall, instruction, or lifecycle feature.

Non-goals: threads (`clone`), signals, `execve`/`--program`, caller/line/alloc-site attribution, or replacing Valgrind as the default backend (all handled in follow-up quests of this epic).

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): build opt-in side-by-side behind `SWOLE_SIM_BACKEND=swolesim` with isolated versioned series fingerprints and fail-loud boundaries.

Implementation guidance:

- Port the validated `spike/swole-sim` prototype (`docs/sim-backends/swole-sim` at tag `spike/swole-sim`) into `crates/cargo-swole/src/swolesim/` using `iced-x86` and `object` (already in the dependency tree).
- Replace the prototype's fixed low-address (<2 GiB) scratch state with a per-thread scratch region (via segment register or per-thread block) so PIE and non-PIE binaries and `MAP_FIXED`/`MAP_32BIT` mappings cannot collide, and so the later `clone` quest can allocate one context per guest thread.
- Map the translated code cache without `PROT_WRITE | PROT_EXEC` (using dual-mapped `memfd` RW write view + RX execute view, closing the RWX risk in [docs/sim-backends.md](/docs/sim-backends.md#production-risks)).
- Hook libc allocators (`malloc`, `calloc`, `realloc`, `free`, `posix_memalign`, `aligned_alloc`, `memalign`) **from process start**, not only inside the instrumentation bracket, so `retained_bytes` and `setup_bytes` match `heap.so` even when a measured call frees an allocation made during setup (such as `crates/swole/benches/fixture.rs`'s `dropped`).
- Preserve `sim`'s host-input observation and measured-window rejection contract (`inputs.rs` / `reuse.rs`):
  - Pin guest inputs in the translator (`cpuid` with `RDRAND`/`RDSEED` hidden and per-core topology/hybrid leaves normalized, seeded `rdtsc`/`rdtscp`/`rdrand`/`rdseed`, pinned `getrandom`, clocks, `getpid`, `sched_getaffinity`; refuse `rseq`).
  - Intercept user-space environment reads (`getenv`, `secure_getenv`, and `environ`-based lookups that issue no syscall, as in `std::env::var`) alongside pass-through file/metadata syscalls (`openat`, `statx`, `newfstatat`, `readlinkat`, `getdents64`, `uname`) and loaded shared libraries (`PT_INTERP`, `libc`, `dlopen`ed libs): record every setup-phase observation for series fingerprinting and `sim_cache` reuse keys, and **fail loud** whenever a measured call reads an unpinned environment variable or unpinned host input (matching `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count`).
- Fail loudly on every feature not yet implemented: `clone`, `fork`/`vfork`, `execve`, signal delivery, unsimulated gather/scatter, unsupported `REP` early-exit/`DF=1` forms, and untracked self-modifying code.
- Version the SwoleSim backend, event model, and guest CPUID policy in `Fingerprint` and `sim_cache` keys so Valgrind and SwoleSim series and caches never mix. Never splice Valgrind series.
- Verify:
  - byte-identical 13-event dumps, per-function self costs, and heap totals (`allocs`, `bytes`, `peak`, `retained_bytes`, `setup_bytes`) across repeated runs and ASLR on/off,
  - independent cross-check of heap totals (including `dropped`) against native `heap.so`,
  - fail-loud tests triggering unsupported `clone`, `execve`, and a measured-window `std::env::var` read cleanly, plus setup-phase env/file observation replay in `sim_cache`,
  - parity check on `swole` fixtures, `moq`, and `rind` single-threaded benchmarks.

## Hosts

- linux - x86_64 Linux dynamic binary translator

## Related

- [#256](https://github.com/kixel-ai/swole/issues/256)
