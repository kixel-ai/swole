# [S] Fold the preload's duplicated waits and locks

## Goal

The libraries swole preloads (`crates/cargo-swole/{preload,trace,allocs,interpose}.rs`) define each wait and lock once. The change is deliberate: it moves every sim fingerprint and `heap_hash` series name, since each library's bytes are hashed into them.

## Plan

Found by the 2026-11-29 code audit ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)):

- `pthread_cond_clockwait` fits the `until!` macro as it is.
- `pthread_cond_timedwait` is `until()` apart from its versioned lookup and inferred clock.
- `syscall`'s `FUTEX_WAIT_BITSET` branch is `until(clock, at, .., set_timeout)`.
- `Shared<T>` is defined in each of `preload.rs`, `trace.rs`, and `allocs.rs`; define it once in `preload.rs`, keeping `interpose.rs`'s own copy, since it builds alone.
- The spin lock `locked()` is the same in `trace.rs` and `allocs.rs`; give it a parameter for the static it locks.
- `trace.rs`'s `null` and `null_char` are one generic function.

Prove with the tests, which count under the dev shell's Valgrind, that the waits still time out as they did, that sim counts still repeat, and that `just clippy` stays clean.

## Waiting

- Maintainer: when should the preload dedup land, given that it moves every sim fingerprint?
  - Beside Valgrind 3.28 (Recommended) - [valgrind-3-28](/quest/m0/valgrind-3-28.md) starts new series anyway, so consumers lose their history once
  - On its own once ready - a second break in every consumer's series for about 50 lines
  - Drop it - the copies stay, each short and commented
