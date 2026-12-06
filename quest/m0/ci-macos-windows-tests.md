# [XS] Unbreak macOS and Windows CI tests on main

## Goal

`Check / macos`, `Check / windows`, and `aarch64-linux` unit tests pass on `main`: `Fingerprint::hidden_cpu_features()` never panics off `x86_64` or leaks live host CPUID into unit tests, and `crates/cargo-swole/tests/windows.rs` slices the four base allocation counts and asserts `realloc_moved_count`.

## Plan

Decided 2026-12-05 (maintainer, `/quest-import`): ✅ bundle both red post-merge CI failures on `main` into one `m0` release blocker quest (rejected: separate quests; closing either).

Culprits:

- [kixel-ai/swole#183](https://github.com/kixel-ai/swole/pull/183) added a 5th `realloc_moves` column to `crates/swole/benches/allocs.rs:119-122` and updated `crates/cargo-swole/tests/run.rs:482-489` to slice `&counted[..4]` and check `realloc_moved_count`, but missed `crates/cargo-swole/tests/windows.rs:96`. The Windows injected DLL (`inject.rs`) already counts all 4 base metrics identically (`[9, 16352, 8192, 0]`) and exports `swole_heap_profile`.
- [kixel-ai/swole#185](https://github.com/kixel-ai/swole/pull/185) called `Fingerprint::hidden_cpu_features()` -> `fingerprint::cpu()` (`unreachable!` off `x86_64` at `crates/cargo-swole/src/fingerprint.rs:832`) from `metrics::report()`, which 4 unit tests in `crates/cargo-swole/src/metrics.rs` invoke with `Fingerprint::fixture()` (bypassing `Fingerprint::probe()`).

Implementation guidance:

- Capture `host_cpu` (or precomputed hidden features) inside `Fingerprint::probe()` (where `x86_64` is already enforced) and set a deterministic value in `Fingerprint::fixture()`, so `Fingerprint::hidden_cpu_features()` never calls live `fingerprint::cpu()` off `x86_64` or leaks the host's live CPUID into `x86_64` unit tests.
- Update `crates/cargo-swole/tests/windows.rs:96-101` to compare `&values[..4]` against `&counted[..4]` and mirror `tests/run.rs:487-489` by checking `alloc_profile["head"]["realloc_moved_count"] == counted[4]` for `vec`, `string`, and `grown`.
- Verify unit tests on Linux plus macOS (`aarch64`) and Windows (via the Windows host or `Check / windows`).

## Closes

- [#212](https://github.com/kixel-ai/swole/issues/212)
- [#213](https://github.com/kixel-ai/swole/issues/213)
