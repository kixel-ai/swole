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

## Hosts

- linux - `swole sim` runs under Linux Valgrind Callgrind

## Closes

- [#189](https://github.com/kixel-ai/swole/issues/189)

## Related

- [Make sim estimated cycles independent of CARGO_TARGET_DIR](/quest/m0/sim-target-path-cycles.md) - cross-checkout cycle drift with identical instruction counts
