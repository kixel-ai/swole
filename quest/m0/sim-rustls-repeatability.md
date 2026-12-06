# [M] Eliminate sim instruction and cycle drift on fresh rind Rustls runs

## Goal

Fresh serial `swole sim` runs of the same `rind` Rustls benchmark executable on the same checkout either repeat with bit-exact instruction and estimated cycle counts or fail loud when an unpinnable hardware source makes a workload non-repeatable, so `sim` never reports or caches nondeterministic counts as exact. Non-goal: averaging, reseeding away drift without finding its mechanism, or loosening `sim`'s exactness contract.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ investigate and fix fresh-run `sim` instruction/cycle drift in `m0` so `sim`'s headline repeatability guarantee and `sim-cache` hold on first consumer `rind` (rejected: closing as workload noise).

Implementation guidance:

- Reproduce on `kixel-ai/rind` (`116e330` or current `main`) with `swole sim --no-cache --jobs 1` on `rustls_full_handshake_group[x25519mlkem768/rind]`, `rustls_full_handshake_key[ecdsa-p384/rind]`, and `rustls_full_handshake_key[ml-dsa-44/rind]` beside a stable control, keeping the exact same binary and resolved libraries.
- Diff raw Callgrind function self and call-edge totals across fresh runs to pinpoint the moving instruction/function before designing the fix.
- Likely unpinned sources currently open in `crates/cargo-swole/preload.rs`:
  - `RDRAND` / `RDSEED` instructions passed through by Valgrind VEX (called directly in `aws-lc-rs` assembly),
  - `/dev/urandom` `read()` calls inside the measured window after a one-time `open` during the uncounted warmup call (`crates/swole/src/lib.rs:331-333`),
  - `RDTSC` / `RDTSCP`, glibc 2.36+ `arc4random`/`arc4random_buf` (internal `__getrandom_nocancel`), `getpid()`, and `AT_RANDOM` in auxv.
- If the culprit can be pinned cleanly in `preload.rs` (e.g. `/dev/urandom` reads, `arc4random`, `getpid`), pin it, bump the relevant fingerprint component, and add a regression test exercising that exact source under `sim`.
- If the culprit is an uninterceptable CPU instruction (such as `RDRAND` or `RDTSC` inside `aws-lc-sys` assembly under stock Valgrind), confirm empirically and bring the design choice (detecting/failing unrepeatable runs vs environment/library handling) to the maintainer before shipping a workaround.

Findings 2026-12-06 (rind `b316a96d` with a path dependency on this branch's harness, Valgrind 3.27.1, `swole sim --no-cache --jobs 1`, four rows: the three above plus `rustls_full_handshake_group[x25519/ring]` as a control):

- Every row drifts, including the `ring` control. For example, `ml-dsa-44/rind` counted 4,711,137 and then 4,700,174 instructions. Disabling ASLR (`setarch -R`) doesn't change that.
- Inside the measured window, only glibc malloc moves: `_int_malloc`, `unlink_chunk`, `_int_free_*`, `_int_memalign`, and `__memcpy_avx_unaligned_erms` when a `realloc` moves instead of growing in place (−8,999 instructions on `ml-dsa-44/rind`). The `realloc_moved_count` from the allocation profile differs too. The window code runs the same; the heap it starts from doesn't. The inputs trace, launch, and Valgrind log match across runs.
- Profiling setup as well (a scratch dump just before `ZERO_STATS`) shows where it diverges: aws-lc's CPU jitter entropy source runs a different amount of work each run (`jent_keccakp_*`, `jent_memaccess`, `jent_get_nstime`, `jent_stuck`, `xoshiro128starstar`; about 225k instructions of difference in a 506M-instruction setup). The rows build every provider's configs, aws-lc's included, while listing args. `jent_get_nstime` reads the time stamp counter with an inline `rdtsc` (`aws-lc/third_party/jitterentropy/jitterentropy-library/jitterentropy-base-user.h:114` in `aws-lc-sys` 0.47.0), which Valgrind VEX runs on the host. Its loop counts, and so the allocations it leaves behind, vary from run to run. aws-lc also reads `RDRAND` for a personalization string when CPUID reports it (`crypto/fipsmodule/rand/entropy/entropy_sources.c`), and Valgrind doesn't hide `RDRAND` either.
- Second check: with `Provider::AwsLcRs` dropped from rind's `Provider::all` (a scratch edit), three fresh runs of all four rows repeated bit-exact in both instructions and estimated cycles. The heap that setup leaves behind matters a lot: the same edit moved `ml-dsa-44/rind` from about 4.70M to 3,608,477 instructions.
- No `preload.rs` interposer can reach this. It is a CPU instruction inside a static library, executed in setup, and it reaches the count only through glibc's heap state.

## Waiting

- Maintainer: `sim` drift on rind's Rustls rows comes from aws-lc's jitter entropy reading the CPU's time stamp counter (`rdtsc`, which Valgrind passes to the host) during setup. It changes the glibc heap layout that the measured window starts from (evidence under Plan's Findings). No preload interposer can pin it. How should `sim` handle `rdtsc`, `rdtscp`, `rdrand`, and `rdseed`?
  - Pin them in a swole-shipped Valgrind (Recommended) - swole's flake already wraps the runner with its own Valgrind. Patch VEX so `rdtsc`/`rdtscp` return a per-process counter advancing by seeded pseudo-random steps (jitterentropy's stuck and repetition health tests need varying deltas, or aws-lc aborts), and so CPUID hides `rdrand`/`rdseed` (libraries fall back to `getrandom`, which the preload already pins). Add the patch to the fingerprint, and fail `sim` when Valgrind lacks it. This keeps `sim`'s bit-exact contract, and rind's rows become usable. Costs: maintaining a Valgrind patch, and consumers outside Nix need swole's Valgrind.
  - Count each benchmark twice and fail on mismatch - general, and it catches any future unpinned source. It roughly doubles `sim` time and can miss rare drift. rind's aws-lc-linked rows would fail until rind keeps aws-lc out of their setup.
  - Leave swole alone and fix it in rind - rind keeps aws-lc out of its non-aws-lc rows' setup, or builds aws-lc without CPU jitter under `sim`. That's library-specific, the next consumer hits it again, and `sim` still reports such drift as exact.

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#189](https://github.com/kixel-ai/swole/issues/189)

## Related

- [Make sim estimated cycles independent of CARGO_TARGET_DIR](/quest/m0/sim-target-path-cycles.md) - cross-checkout cycle drift with identical instruction counts
