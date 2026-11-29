# [M] Fingerprint the libc and Valgrind install a sim count runs on

## Goal

Two hosts whose `sim` counts can differ never share a fingerprint because of the libc a benchmark loads or the directory Valgrind is installed in. A host whose glibc build differs from another's, or whose Valgrind of the same version lives at another path, gets its own `sim` series. Today both share one and the difference reads as a regression.

## Plan

- Found by the re-review of [#5](https://github.com/kixel-ai/swole/pull/5) (libc identity built for the native fingerprint only) and [#15](https://github.com/kixel-ai/swole/pull/15) (both gaps), filed from the re-review in https://github.com/kixel-ai/swole/pull/66.
- libc: glibc's `malloc`, `memcpy`, and `getenv` run inside each count, so another glibc build moves the count. Yet `Fingerprint` (`crates/cargo-swole/src/fingerprint.rs`) hashes no libc, and the Valgrind path sets each `Found`'s `libc: None` (`crates/cargo-swole/src/lib.rs`). Recommended: have each counted process report its libc as the native path does (`perf::LIBC`'s `swole libc` record), require one with `fingerprint::require_single_libc`, and hash it into `Fingerprint::label()`.
- Valgrind's install: `pad` sizes a job's environment before Valgrind prepends its own `vgpreload_*.so` paths to the guest's `LD_PRELOAD`. A Valgrind of the same `--version` installed elsewhere, such as `/usr/libexec/valgrind` against the Nix store, therefore starts the guest's stack at another address, which moves alignment-picked copy loops and the simulated caches. Recommended: hash the directory Valgrind loads its tool and preloads from into the fingerprint. Pinning it isn't an option, since swole doesn't own the install.
- Both relabel every `sim` series, so land them together and say so in the PR.
- Check with the tests under the dev shell's Valgrind that the label is stable across runs and checkouts. Unit-test that a different libc record or Valgrind directory changes the label.

## Hosts

- linux - `sim` runs under Valgrind on Linux x86_64

## Related

- [Fingerprint the host paths a sim count's setup reads](/quest/m1/host-file-fingerprint.md) - another input the `sim` fingerprint misses
