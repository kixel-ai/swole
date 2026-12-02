# [M] Fold the runner's and harness's duplicated helpers

## Goal

The duplicated and overbuilt code the 2026-11-29 code audit ([kixel-ai/swole#78](https://github.com/kixel-ai/swole/pull/78)) found in files open PRs were editing is folded into one copy each. No CLI flag, `metrics.json` or `--report` field, sim fingerprint, or harness API changes, and every native number prints as it does now.

## Plan

Decided 2026-11-29 (maintainer, `/quest-run`, picking [#78](https://github.com/kixel-ai/swole/pull/78)): ✅ keep this follow-up (rejected: drop).

Decided 2026-12-01 (maintainer, `/quest-import`, [kixel-ai/swole#109](https://github.com/kixel-ai/swole/issues/109)): ✅ remove the stale `Required: quest/m0/fast-linker.md` blocker and prune obsolete sub-items (rejected: leaving this quest blocked on `-Clinker-features=+lld`). Cargo flag-merging shipped in [kixel-ai/swole#61](https://github.com/kixel-ai/swole/pull/61), none of the remaining cleanups depend on `fast-linker.md`, and two latent fixes (`SWOLE_HEAP` missing from the environment scrub, and `cores.rs`'s `recover` error naming `journal` instead of `policy/related_cpus`) were stuck behind it. Unblocking this quest completes [kixel-ai/swole#109](https://github.com/kixel-ai/swole/issues/109) (closed when [kixel-ai/swole#119](https://github.com/kixel-ai/swole/pull/119) lands).

Re-check each item against current code and drop any item that no longer holds:

- `bench.rs`:
  - The four `if side == Which::Base { [x, None] } else { [None, x] }` copies (around `:365-384`) become one helper.
  - `Process::sample`'s eight `strip_prefix(..).and_then(|r| r.strip_suffix(b"\n"))` (around `:1749-1872`) strip the newline once a line.
  - The log-ratio median and the `+x% (lo to hi)` formatting are repeated across `bench.rs` and `recorded.rs` (`percent` and "interval leaves out 1"). Fold them into `Estimate`, and have `recorded::change` call `bench::change`.
- `bench::number` and `metrics::rounded` both round to five significant digits (`{:.4e}`). Share one helper, keeping each side's handling of a non-finite value (`bench` panics, `metrics` writes `null`). `From<Number> for Point` has one user.
- `metrics.rs`:
  - The "a whole number that fits exactly" test (`fract() == 0 && abs < 9e15`) is written three times.
  - `Throughput::agree` has one caller.
  - The `0.00005` threshold appears twice.
- `lib.rs::native` and `bench.rs::passes` run the same perf-pass loop: create `pass-N`, open stdout/stderr, `perf::launch`, environment, run, failure reason, `Throughput::declared`, `perf::readings`, `validate_libc_record`. Merge them into one pass runner. Keep quick's pinned inputs exactly as they are, and prove it with the tests.
- `compare.rs`:
  - Its top-level setup and `Checkout::new` repeat the repository root, prefix, commit, canonical path, worktree, and lock steps.
  - `compare.rs:82` builds a whole dummy `Counts` just to call `crate::threaded`, which reads only `threaded` and `spread`.
- `fingerprint::require_single_libc` takes a generic iterator that all six callers build the same way; take `&[(String, Option<String>)]`.
- `cargo::Build { args }` is a one-field struct; take `&[String]`. `cargo metadata --no-deps` runs and parses identically in `members()` and `crates()`.
- `|name| File::create(dir.join(name))` is repeated in `bench.rs`, `lib.rs`, and `heap.rs`; use one helper.
- Protocol literals:
  - `cargo.rs` writes `"SWOLE_PROFILE"` beside `bench::PROFILE`, and `lib.rs` writes `"SWOLE_LIST"` beside `cargo::HARNESS_LIST`.
  - The runner's environment scrub (`cargo.rs` `Launch::command`, and `lib.rs`'s Valgrind launch) misses `SWOLE_HEAP`, so a caller's stray `SWOLE_HEAP=1` fails a count with the interposer's error. Use one shared list of the harness's variables.
- `callgrind::parse`/`parse_detailed` wrap `read(text, what, bool)`; take `Dump`. `Part.events` re-parses the `events:` line `Reader` already turned into `columns`.
- `cores.rs`'s `read` closure in `tune` repeats `perf::read`, and `recover` reuses the journal's closure for `policy/related_cpus`, so that error names the wrong file. Use `perf::read` for both.
- `inspect.rs`:
  - `pairs` and `functions` build the same `by_function` map.
  - `functions` calls `spots()` again although `render` already has them.
  - `inspect.rs` and `lib.rs` both read `/proc/self/limits` before `fits`.
- `diagnose::busy`/`kernel_share` and `offcpu::measures` compute the same pooled ratio with a per-sample spread. One `pooled` helper covers them; check that the last digit of each native number is unchanged.
- `heap::series` and `recorded::series` have one shape.
- `offcpu::locks` repeats `profile::Samples::resolve`'s per-mapping object cache; use one resolver.
- `fingerprint.rs`: `model()` on macOS runs `sysctl` beside the file's own `run()` (`output()`), and `compare.rs` and `inspect.rs` repeat the same "run, fail with stderr, read UTF-8" helper. (`fingerprint::libc` delegates to `mapped_libc.rs`, which is `#![no_std]`-shared with `preload.rs`, so do not replace it with `object`.)
- `attribution::table` and `sites`, and `profile.rs`'s table, repeat the header, `i128` change, share, and "(first run)" logic.
- `perf.rs`'s sysfs `type` parse is written twice.
- Harness `crates/swole/src/lib.rs`:
  - `Meter::new`'s `Result` only refuses a NUL, which `cases()` already rejects as a control character.
  - `Sampler::self_timed()` always equals `window() == "own"`.
  - `Kept`'s batching condition is written twice; `Fresh` has `batched()`.
  - `Fresh::count`'s two branches repeat one loop.
  - `fresh` and `cloned` differ in one bool.
  - `Watching::begin_uncounted` is a single-use wrapper. Keep `hooks()`'s `cfg(unix)` / non-Unix seam clean because [Windows allocations](/quest/m1/windows/allocs.md) plans to implement it on Windows.

  Prove the harness changes keep sim's counts with the tests.
