# [M] Eliminate sim instruction and cycle drift on fresh rind Rustls runs

## Goal

Fresh serial `swole sim` runs of the same `rind` Rustls benchmark executable on the same checkout either repeat with bit-exact instruction and estimated cycle counts or fail loud when an unpinnable hardware source makes a workload non-repeatable, so `sim` never reports or caches nondeterministic counts as exact. Non-goal: averaging, reseeding away drift without finding its mechanism, or loosening `sim`'s exactness contract.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ investigate and fix fresh-run `sim` instruction/cycle drift in `m0` so `sim`'s headline repeatability guarantee and `sim-cache` hold on first consumer `rind` (rejected: closing as workload noise).

Findings 2026-12-06 ([kixel-ai/swole#232](https://github.com/kixel-ai/swole/pull/232), `rind` `b316a96d`, Valgrind 3.27.1, `swole sim --no-cache --jobs 1`, the three rows from [#189](https://github.com/kixel-ai/swole/issues/189) plus `rustls_full_handshake_group[x25519/ring]` as a control):

- Every row drifts, including the `ring` control (`ml-dsa-44/rind`: 4,711,137 vs 4,700,174 instructions). Disabling ASLR (`setarch -R`) does not stop it.
- Inside the measured window, only glibc `malloc`/`realloc`/`free` work moves (`_int_malloc`, `unlink_chunk`, `_int_free_*`, `__memcpy_avx_unaligned_erms`, and `realloc_moved_count`). The inputs trace, launch, and Valgrind log match across runs.
- Profiling setup before `ZERO_STATS` pinpoints the source: `aws-lc`'s CPU jitter entropy source executes an inline `rdtsc` during setup (`aws-lc-sys` 0.47.0, `third_party/jitterentropy/jitterentropy-library/jitterentropy-base-user.h:114`), which Valgrind VEX runs on the host. Its loop counts and leftover heap allocations vary run to run, shifting glibc heap layout before the measured window. `aws-lc` also reads `RDRAND` for a personalization string when CPUID advertises it (`crypto/fipsmodule/rand/entropy/entropy_sources.c`), and Valgrind does not hide `RDRAND`.
- Removing `Provider::AwsLcRs` from `rind`'s setup made three fresh runs of all four rows repeat bit-exact in both instructions and estimated cycles.

Decided 2026-12-06 (maintainer, `/quest-plan`):

- ✅ Keep `sim` on stock Valgrind and pin `rdtsc`, `rdtscp`, `rdrand`, and `rdseed` by patching those instructions in-place to `ud2` (+ `nop` padding) in each job's staged `/tmp/swole-<16 hex>/` executable and emulating them deterministically in `preload.rs`'s `SIGILL` handler (rejected: patching/shipping a custom Valgrind VEX fork, which creates ongoing C/GPLv2 maintenance and breaks non-Nix `cargo install` users; double-counting every benchmark and failing on mismatch; working around `aws-lc` only in `rind`).
- ✅ Emulate patched `rdtsc`/`rdtscp`/`rdrand`/`rdseed` deterministically during setup, and fail loud if any patched site executes inside an exact measured window (rejected: emulating inside the measured window too, which would bill deterministic `SIGILL`-handler instructions into the benchmark's `Ir` count).

Implementation guidance:

- Before launching Valgrind on the staged per-job binary copy in `/tmp/swole-<16 hex>/<name>`, decode executable functions with `iced-x86` strictly guided by ELF symbols, `.eh_frame`, and DWARF `.debug_line` (never raw byte scanning, so inline constant pools or jump tables in `.text` are untouched). Also check whether any loaded shared library contains unpatched `rdtsc`/`rdtscp`/`rdrand`/`rdseed` and patch or fail loud if reached.
- Overwrite each `rdtsc` (2 bytes -> `ud2`), `rdtscp` (3 bytes -> `ud2; nop`), `rdrand` (3-4 bytes -> `ud2; nop...`), and `rdseed` (3-4 bytes -> `ud2; nop...`) in-place with zero instruction relocation, and pass the patch table `(vaddr, kind, dest_reg, len)` to `preload.rs`.
- In `preload.rs`, install a `SIGILL` handler chained ahead of any application `SIGILL` handler (by interposing `sigaction`) so unpatched `SIGILL`s (such as CPU feature probes) forward untouched. For patched sites outside the measured window: emulate `rdtsc`/`rdtscp` with a per-process seeded PRNG-stepped monotonic counter (varying deltas so `jitterentropy`'s stuck and repetition health tests pass; `rdtscp` also writes a fixed processor ID to `ECX`), emulate `rdrand`/`rdseed` with a seeded PRNG value and `CF=1`, and advance `RIP`. For patched sites hit inside an exact measured window, fail the run loudly naming the instruction and address.
- Bump the relevant fingerprint component (`fingerprint::LAUNCH` and preload hash) so counts before and after patching never share a series or cache key.
- Verify on `kixel-ai/rind` (`swole sim --no-cache --jobs 1` on the three Rustls rows plus the `ring` control) that three fresh runs repeat bit-exact in both instructions and estimated cycles, and measure setup `SIGILL` overhead. If `jitterentropy`'s trap volume makes setup unacceptably slow under Valgrind or an unpatchable binary/library site blocks `rind`, stop and surface the measured evidence to the maintainer before shipping a workaround.
- Add regression tests in `cargo-swole` covering: (1) setup `rdtsc` and `rdrand` repeating bit-exact across fresh `sim` runs, (2) measured-window `rdtsc`/`rdrand` failing loud on an exact `sim` run, and (3) a non-patched `SIGILL` forwarding to a process's own handler.
- Note: draft PR [kixel-ai/swole#232](https://github.com/kixel-ai/swole/pull/232) currently claims this quest and can iterate directly against this plan.

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#189](https://github.com/kixel-ai/swole/issues/189)

## Related

- [Make sim estimated cycles independent of CARGO_TARGET_DIR](/quest/m0/sim-target-path-cycles.md) - cross-checkout cycle drift with identical instruction counts
- [Spike a built-in x86_64 same-ISA DBT simulator (SwoleSim)](/quest/m1/swole-sim-spike.md) - long-term Valgrind replacement spike
