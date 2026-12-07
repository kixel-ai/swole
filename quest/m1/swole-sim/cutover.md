# [M] Switch swole sim default to SwoleSim and remove Valgrind plumbing

## Goal

`swole sim` and `swole inspect` use SwoleSim as their sole Linux x86_64 simulation backend after passing full parity and cross-host repeatability verification on `swole`, `moq`, and `rind`, removing the temporary `SWOLE_SIM_BACKEND` toggle and deleting Valgrind's pin, preload shims, launch padding, `ud2` binary patching, and `skipped_by_valgrind` workarounds.

Non-goals: keeping Valgrind as a fallback or user-selectable backend; migrating historical Valgrind series onto SwoleSim series.

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): cut over only after all production risks are closed and full parity/repeatability passes, then delete Valgrind plumbing to keep `swole` configless and lean.

Implementation guidance:

- Run full verification across `swole`'s entire test suite (`just ci`), `moq`, and `rind` comparing SwoleSim against Valgrind Callgrind on:
  - single-threaded exactness across fresh runs, ASLR on/off, different checkout/target-dir path lengths, and Intel + AMD hosts,
  - multithreaded benchmarks (labeled and resampled), signal-handling workloads, and `sim --program`,
  - `swole inspect` (line + disassembly diffs) and allocation sites/histograms/`retained_bytes`/`setup_bytes`,
  - `sim_cache` isolation (confirming zero collisions with previous Valgrind cache keys).
- Make SwoleSim the unconditional `sim` backend and delete the temporary `SWOLE_SIM_BACKEND` env var.
- Remove Valgrind-only code and dependencies: `flake.nix` Valgrind pin, `valgrind_version()` checks, Valgrind-only preload/launch-padding/`ud2` patching/`OPENSSL_ia32cap` workarounds, and Valgrind-under-listing/hidden-CPU-feature skip machinery (checking `README.md`, `docs/reference.md`, `docs/agent-workflow.md`, `AGENTS.md`, `docs/sim-backends.md`, and `swole doctor` so docs and diagnostics reflect SwoleSim accurately).
- Retire `quest/m0/valgrind-3-28.md` if it is still open when this lands.

## Hosts

- linux - x86_64 Linux verification and cutover

## Required

- [SwoleSim callers, source lines, and allocation-site stacks](/quest/m1/swole-sim/attribution.md) - attribution parity before cutover
- [SwoleSim instruction fidelity, synthesized cache CPUID, and SMC handling](/quest/m1/swole-sim/fidelity.md) - closes silent accuracy gaps before cutover
- [SwoleSim threads, signals, and execve for --program](/quest/m1/swole-sim/runtime.md) - closes runtime lifecycle gaps before cutover

## Closes

- [#256](https://github.com/kixel-ai/swole/issues/256)
