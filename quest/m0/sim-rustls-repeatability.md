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

- ✅ Keep `sim` on stock Valgrind and pin `rdtsc`, `rdtscp`, `rdrand`, and `rdseed` in Cargo benchmark executables by patching those instructions to `ud2` (+ `nop` padding to the decoded instruction length) in a fresh per-job copy under `/tmp/swole-<16 hex>/` and emulating them deterministically in `preload.rs`'s `SIGILL` handler (rejected: patching/shipping a custom Valgrind VEX fork, which creates ongoing C/GPLv2 maintenance and breaks non-Nix `cargo install` users; double-counting every benchmark and failing on mismatch; working around `aws-lc` only in `rind`).
- ✅ Emulate patched `rdtsc`/`rdtscp`/`rdrand`/`rdseed` deterministically during setup, and fail loud if any patched site executes inside an exact measured window (rejected: emulating inside the measured window too, which would bill deterministic `SIGILL`-handler instructions into the benchmark's `Ir` count).

Implementation guidance:

- Before launching Valgrind on a Cargo benchmark target, decode its executable functions with `iced-x86` strictly guided by ELF symbols, `.eh_frame`, and DWARF `.debug_line` (never raw byte scanning, so inline constant pools or jump tables in `.text` are untouched).
- **Never write through a hardlink or hold a writable fd in `swole`**: `Launch::new` (`crates/cargo-swole/src/lib.rs:597`) hardlinks when `/tmp` shares a filesystem with the checkout, and the settled `#182` decision forbids swole's parent process from holding a writable descriptor on a staged binary (`ETXTBSY` under `--jobs > 1`). Whenever a binary has patch sites, write a fresh patched copy from a child process (e.g. a small internal helper mode spawned like `copy()`'s `cp` child) into `/tmp/swole-<16 hex>/<name>`, never modifying `target/` in place. Binaries with zero patch sites may keep the existing hardlink-or-copy launch.
- Overwrite each `rdtsc`, `rdtscp`, `rdrand`, and `rdseed` site with `ud2` (`0F 0B`) plus `nop` (`90`) bytes filling the exact decoded instruction length (do not assume fixed 3-4 byte lengths: e.g. `rdrand r8w` with `66 41` prefix is 5 bytes), with zero instruction relocation, and pass the patch table `(vaddr, kind, dest_reg, len)` to `preload.rs`.
- **Pre-handler startup sites, shared libraries, and `--program` scope**:
  - `ld-linux` executes `rdtsc` (`rtld_timer_start` / `HP_TIMING_NOW` in `_dl_start`) before `LD_PRELOAD` constructors run, glibc `libc.so.6` (e.g. Nix glibc 2.42) also contains `rdtsc` in the adaptive-mutex spin paths of `__pthread_mutex_lock` and `__pthread_mutex_cond_lock`, and `DT_NEEDED` shared-library constructors run before `preload.rs`'s `.init_array` installs the `SIGILL` handler. Do not patch `ld-linux` or `libc.so.6`: exempt `ld-linux`'s `_dl_start` startup timing (verified not to move counts when `LD_DEBUG` is unset) and narrow-exempt glibc's adaptive-mutex spin sites (`__pthread_mutex_lock` / `__pthread_mutex_cond_lock`) once verified unreachable or inert on single-threaded exact runs (for example, uncontended under single-threaded execution, or verified with `glibc.pthread.mutex_spin_count=0`). Statically scan all other non-exempt mapped shared-library sites for `rdtsc`/`rdtscp`/`rdrand`/`rdseed` and treat any hit or any other count-affecting pre-handler startup site as a go/no-go check (fail loud or report statically and escalate rather than silently ignoring or staging system libraries that alter `/proc/self/maps` and the libc fingerprint).
  - Scope patching to Cargo benchmark targets; `--program` jobs stage only the outer command (`sh`/`just`) and are already marked sampled (`~`) rather than exact. Document that `--program` child binaries are not patched and ensure they never claim exactness.
- In `preload.rs`, install a `SIGILL` handler chained ahead of any application `SIGILL` handler (by interposing `sigaction`) so unpatched `SIGILL`s (such as CPU feature probes) forward untouched. For patched sites outside the measured window: emulate `rdtsc`/`rdtscp` with a per-process seeded PRNG-stepped monotonic counter (varying deltas so `jitterentropy`'s stuck and repetition health tests pass; `rdtscp` also writes a fixed processor ID to `ECX`), emulate `rdrand`/`rdseed` with a seeded PRNG value and `CF=1`, and advance `RIP` by the decoded length. For patched sites hit inside an exact measured window, fail the run loudly naming the instruction and address.
- Bump the relevant fingerprint component (`fingerprint::LAUNCH` and preload hash) so counts before and after patching never share a series or cache key, and keep `reuse` / `sim-cache` hashing the original unpatched binary.
- Verify on `kixel-ai/rind` (`b316a96d` or current `main`) with `rind`'s entropy workarounds **disabled**: rebuild with `AWS_LC_SYS_NO_JITTER_ENTROPY` unset and run with any `OPENSSL_ia32cap` mask removed on an `RDRAND`-capable host (`swole sim --no-cache --jobs 1` on the three Rustls rows plus the `ring` control). Prove that counts drift before the fix and repeat bit-exact in both instructions and estimated cycles across three fresh runs after it, and measure setup `SIGILL` overhead. Stop and surface measured evidence to the maintainer before shipping a workaround if: (a) `jitterentropy`'s `SIGILL` volume makes setup unacceptably slow under Valgrind, (b) `aws-lc` rows hit a patched site inside the exact measured window and fail, or (c) an unpatchable binary, shared-library, or pre-handler site blocks `rind`.
- Add regression tests in `cargo-swole` covering: (1) setup `rdtsc` and `rdrand` repeating bit-exact across fresh `sim` runs (without modifying the original `target/` executable), (2) measured-window `rdtsc`/`rdrand` failing loud on an exact `sim` run, (3) a non-patched `SIGILL` forwarding to a process's own handler, and (4) parallel `--jobs > 1` runs with patched binaries hitting no `ETXTBSY`.
- Note: draft PR [kixel-ai/swole#232](https://github.com/kixel-ai/swole/pull/232) currently claims this quest and can iterate directly against this plan.

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#189](https://github.com/kixel-ai/swole/issues/189)

## Related

- [Make sim estimated cycles independent of CARGO_TARGET_DIR](/quest/m0/sim-target-path-cycles.md) - cross-checkout cycle drift with identical instruction counts
- [SwoleSim spike verdict](/docs/sim-backends.md#swolesim-2026-12-06) - a built-in translator pins `rdtsc` and `rdrand` without Valgrind
