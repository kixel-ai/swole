# [S] Close CI preload-lint, schema-contract, Windows coverage, and silent-skip test gaps

## Goal

Enforce `// SAFETY:` and preload lints across macOS and AArch64 in CI, fix the broken `bench` JSON schema contract and missing `--out metrics.json`/variant snapshots, eliminate 17 silent test skips in `swole test`/`check` integration tests, and expand Windows CI and test hygiene.

Non-goals: adding new CI platforms or changing JSON schema semantics beyond fixing the impossible paired `findings` fixture.

## Plan

1. **Run and tighten `_lint-preloads` on macOS and AArch64 in CI (`justfile:31-42, 103`, `.github/workflows/check.yml:36-74`):**
   - Run `_lint-preloads` (and platform-appropriate clippy checks) on `macos-15` and `ubuntu-24.04-arm` in `check.yml` so `interpose.rs`, `test_interpose.rs`, and `aarch64`-gated preload paths are mechanically verified for `// SAFETY:` comments.
   - Tighten `_lint-preloads` in `justfile`: drop the blanket `-A clippy::all` suppression and enforce `-D warnings`, `clippy::undocumented_unsafe_blocks`, `clippy::allow_attributes_without_reason`, and core correctness/suspicious lints.
2. **Fix `bench` schema contract and add missing JSON snapshots (`crates/cargo-swole/src/bench/report/test.rs:220-285`, `schema/`, `inspect.rs:1525`, `inspect/native.rs:647`):**
   - Remove the impossible non-empty `findings` field from the paired `schema/bench.json` fixture (`bench/report/test.rs:225`) and add a separate standalone `schema/bench-single.json` snapshot.
   - Ungate the `bench` schema contract test from `#[cfg(unix)]` so Windows `bench --json` is verified.
   - Add golden schema coverage for `--out metrics.json`, `Times::Unlike` (`timer_changed`), `UnresolvedReason::ThroughputChanged`, `capabilities` error fallback (`{"schema_version": 4, "error": "..."}`), `sim` `base_fingerprint`/`base_host`, and standalone/`too_large`/`unpaired`/`new`/`Retargeted` `inspect-sim` variants.
3. **Eliminate silent skips in sandbox and `io_uring` integration tests (`crates/cargo-swole/tests/integration/test.rs`, `check.rs:180-183`):**
   - Replace the 16 silent early returns on `"cannot set up the test namespaces" || "cannot restrict the test filesystem"` (`check.rs:180-183` and 15 sites in `test.rs`) with an explicit kernel-capability check (reusing `user_namespaces_available()` / Landlock ABI from `test.rs:1441-1456`) so sandbox regressions fail loudly instead of passing silently.
   - Check `kernel.io_uring_disabled` in `test.rs:1387-1391` instead of silently accepting `ring-unavailable` when `io_uring` should be available.
4. **Expand Windows CI and integration coverage (`.github/workflows/check.yml:95`, `crates/cargo-swole/tests/integration/windows.rs`):**
   - Add `--doc` to the Windows test command in `check.yml:95` so doctests and `compile_fail` proofs run on MSVC.
   - Add end-to-end Windows tests in `windows.rs` for paired `swole bench <base>`, backslash-to-forward-slash duplicate-name refusal, `swole test` fail-closed refusal, and `swole doctor`.
5. **Fix test accuracy and temp/dotfile hygiene (`crates/cargo-swole/tests/integration/run.rs:878-913, 3448, 5779, 6753` and unit tests):**
   - Update `bench_refuses_a_static_executable_in_the_heap_pass` (`run.rs:878-913`) to invoke `swole bench` end-to-end (testing `Allocs::Bypassed` vs refusal), and delete the dead `"avx512"` match arm at `run.rs:5779`.
   - Wrap `$HOME` dotfile tests (`run.rs:3448, 6753`) and raw `/tmp` / `/dev/shm` unit tests (`src/lib.rs`, `bench/report/test.rs`, `bench/process/test.rs`, `inspect/native.rs`, `cargo.rs`) in RAII drop guards so panics never leak files.

## Related

- [preload-heap-and-atfork-soundness](/quest/m2/preload-heap-and-atfork-soundness.md) - fixes preload UB/safety bugs checked by `_lint-preloads`
- [inspect-sampling-and-sim-reporting-fixes](/quest/m2/inspect-sampling-and-sim-reporting-fixes.md) - adds `base_fingerprint`/`base_host` to `sim` comparison reports
- [test-cache-and-sandbox-soundness](/quest/m2/test-cache-and-sandbox-soundness.md) - fixes sandbox/cache bugs exercised by the un-skipped tests

## Required

- [inspect-sampling-and-sim-reporting-fixes](/quest/m2/inspect-sampling-and-sim-reporting-fixes.md) - provides the `sim` report fields covered by the golden snapshots

## Hosts

- linux
- macos
- windows
- x86_64
- aarch64
