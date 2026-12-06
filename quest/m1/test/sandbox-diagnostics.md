# [S] Forward RUST_BACKTRACE and RUST_LOG cleanly in swole test Linux sandbox

## Goal

Developers debugging failing tests under `swole test`'s Linux sandbox receive `RUST_BACKTRACE` (forwarded unkeyed in both batch and pre-build caches so ambient `RUST_BACKTRACE=1` never fragments `mbx-cache`) and `RUST_LOG` (forwarded and keyed in the batch cache so logging cannot poison cached passes), without weakening `SYS_FUTEX` real-time wait enforcement; optionally short-circuit `--shuffle` double-listing on stable after the first binary rejects `-Z`. Non-goal: forwarding arbitrary `RUST_*` variables or relaxing `SYS_FUTEX` idle-timeout aborts (`--real-time` remains the opt-out).

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`):

- ✅ Forward `RUST_BACKTRACE` into the Linux sandbox unkeyed in both batch and pre-build caches (backtraces only fire on panic and only passing batches are cached) and forward `RUST_LOG` keyed in the batch cache so `RUST_LOG` debugging works inside the sandbox without poisoning cached passes or splitting caches when `RUST_LOG` is unset (rejected: keying `RUST_BACKTRACE` too, which gives shells with `RUST_BACKTRACE=1` 0% remote hits; scrubbing `RUST_LOG` unless `--no-sandbox`; closing and requiring `--no-sandbox`).
- ✅ Reject changing `SYS_FUTEX` idle-timeout enforcement from the issue's side notes (`std::thread::park_timeout` and `Condvar::wait_timeout` rely on `SYS_FUTEX`, so allowing them defeats real-time wait detection).

Implementation guidance:

- In `crates/cargo-swole/src/test.rs:1154-1172`, pass ambient `RUST_BACKTRACE` and `RUST_LOG` through the Linux sandbox env filter while keeping unrelated ambient vars scrubbed.
- Exclude `RUST_BACKTRACE` from `crates/cargo-swole/src/test/cache.rs:367-385` (batch cache key) and exclude both `RUST_BACKTRACE` and `RUST_LOG` from `crates/cargo-swole/src/test/packages.rs:64-95` (pre-build `RUST*` env key, unless a build script explicitly declared `rerun-if-env-changed`) so setting `RUST_BACKTRACE=1` hits existing cached passes and builds, and setting `RUST_LOG=debug` does not force a full Cargo rebuild while still staying keyed in `cache.rs` (documenting that `RUST_LOG` affects test output/scheduling and batch cache keys, and accepting the maintainer's trade-off that a passing test calling `Backtrace::capture()` directly is out of scope for caching).
- In `replay()` (`crates/cargo-swole/src/test.rs:661`), overlay the current ambient `RUST_LOG` onto each saved `binary.env` (honoring Cargo `[env]` precedence) before computing the replay batch key, so warming the cache with `RUST_LOG` unset and rerunning with `RUST_LOG=debug` does not falsely replay the unset-`RUST_LOG` pass.
- Optionally short-circuit `--shuffle` listing (`test.rs:467,1400-1436`) across binaries once the first binary rejects `-Z unstable-options --shuffle` on stable toolchains.
- Add native sandbox tests verifying: (a) a failing test sees `RUST_BACKTRACE` and `RUST_LOG` while an unrelated ambient sentinel stays scrubbed, (b) setting `RUST_BACKTRACE=1` still hits a cached pass recorded without it, and (c) changing `RUST_LOG` does not reuse a cached pass recorded under a different `RUST_LOG`.

## Hosts

- linux - `swole test` sandbox env filtering is Linux-only

## Closes

- [#155](https://github.com/kixel-ai/swole/issues/155)
