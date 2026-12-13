# [M] Switch swole sim default to SwoleSim and remove Valgrind plumbing

## Goal

`swole sim` and `swole inspect` use SwoleSim as their sole Linux x86_64 simulation backend after passing full parity and cross-host repeatability verification on `swole`, `moq`, and `rind`, removing the temporary `SWOLE_SIM_BACKEND` toggle and deleting Valgrind's pin, preload shims, launch padding, and `ud2` binary patching. Under SwoleSim, whole-workspace `swole sim` (and `--benchmarks` with `--allow-missing`) keeps Valgrind's skip-with-warning contract for benchmarks listed natively and absent under SwoleSim, naming hidden CPU features on stderr and recording them under `skipped_by_sim` at `sim` report `schema_version: 3` (and `sim_cpu_features` at `swole doctor` `schema_version: 2`), while explicit `--benchmarks` without `--allow-missing` and `swole inspect` still fail loudly.

Non-goals: keeping Valgrind as a fallback or user-selectable backend; migrating historical Valgrind series onto SwoleSim series; preserving legacy `skipped_by_valgrind` or `valgrind_cpu_features` JSON names past cutover.

## Plan

Settled in [the epic](/quest/m1/swole-sim/README.md): cut over only after all production risks are closed (RWX guest code runs since [PR #340](https://github.com/kixel-ai/swole/pull/340), and never blocked cutover) and full parity/repeatability passes, then delete Valgrind plumbing to keep `swole` configless and lean.

Decided 2026-12-08 (maintainer, `/quest-import`, [#282](https://github.com/kixel-ai/swole/issues/282)):

- ✅ Fold [#282](https://github.com/kixel-ai/swole/issues/282) into this cutover quest so SwoleSim follows Valgrind's `AGENTS.md` skip-with-warning contract for benchmarks listed natively and absent under SwoleSim (rejected: standalone `[S]` quest ahead of cutover; closing [#282](https://github.com/kixel-ai/swole/issues/282) to keep SwoleSim failing loudly on whole-workspace runs). Since [PR #281](https://github.com/kixel-ai/swole/pull/281) hides AVX-512, AVX10, AMX, and APX alongside `rdrand` and `rdseed` (`swolesim::POLICY` v2), SwoleSim keeps relisting and `hidden_cpu_features` reporting rather than deleting them at cutover.
- ✅ Rename `skipped_by_valgrind` (`sim --report`) to `skipped_by_sim` and `valgrind_cpu_features` (`swole doctor --json` and `capabilities`) to `sim_cpu_features`, bumping `sim` report `schema_version` to 3 and `doctor` `schema_version` to 2 alongside removing the `valgrind` doctor check (rejected: keeping `skipped_by_valgrind` and `valgrind_cpu_features` on `schema_version: 1`; emitting both `skipped_by_sim` and `skipped_by_valgrind` on `schema_version: 1`).

Implementation guidance:

- Run full verification across `swole`'s entire test suite (`just ci`), `moq`, and `rind` comparing SwoleSim against Valgrind Callgrind on:
  - single-threaded exactness across fresh runs, ASLR on/off, different checkout/target-dir path lengths, and Intel + AMD hosts,
  - multithreaded benchmarks (labeled and resampled), signal-handling workloads, and `sim --program`,
  - `swole inspect` (line + disassembly diffs) and allocation sites/`retained_bytes`/`setup_bytes`.
  - a whole-workspace `swole sim` of `moq`, which Valgrind cannot count: its `moq-video` `openh264` and `moq-transcode` `ladder` targets load the Nix `libstdc++.so.6`, whose `std::random_device` holds `rdrand`/`rdseed` swole cannot patch in a library, so the run fails before counting (found by the agent-profiling verification, [#339](https://github.com/kixel-ai/swole/pull/339)); SwoleSim, which hides both from CPUID, should count it whole.
- Make SwoleSim the unconditional `sim` backend and delete the temporary `SWOLE_SIM_BACKEND` env var.
- Match Valgrind's skip-with-warning contract under SwoleSim and update schemas:
  - Drop the `if translated { return Err(why); }` branch in `crates/cargo-swole/src/lib.rs` (`measure_jobs_with`) so whole-workspace `swole sim` and `--benchmarks` with `--allow-missing` warn on stderr naming `hidden_cpu_features` and skip native-only benchmarks, while explicit `--benchmarks` without `--allow-missing` (including compares) and `swole inspect` (listing via `swolesim::relist`) fail loudly with `vanished`.
  - Keep `swolesim::relist` and `hidden_cpu_features` reporting when removing `under_valgrind` and Valgrind-only plumbing; rename `valgrind_only` internal fields to backend-neutral names, and add the AMX, AVX10, and APX CPUID bits masked in `swolesim/mod.rs` to `fingerprint::FEATURES` so diagnostics name every masked feature.
  - Rename `skipped_by_valgrind` to `skipped_by_sim` in `crates/cargo-swole/src/metrics.rs` and bump `sim`'s report `schema_version` to 3 (leaving `bench` at 3).
  - In `crates/cargo-swole/src/doctor.rs`, drop the `valgrind` check, rename `valgrind_cpu_features` to `sim_cpu_features` (probing SwoleSim's hidden CPU features from host CPUID vs SwoleSim's guest CPUID without Valgrind), and bump `doctor::SCHEMA_VERSION` to 2 (which moves nested `capabilities.schema_version` to 2 across `sim` and `bench` reports). Update in-repo readers, docs (`docs/reference.md`), and tests for `sim` and `doctor`/`capabilities` v2.
  - Add integration tests covering a SwoleSim feature-gated benchmark (e.g., gated on `is_x86_feature_detected!("rdrand")` or `"avx512f"`): whole-workspace skip with stderr warning and `skipped_by_sim` in `schema_version: 3`, `--benchmarks` failing without `--allow-missing`, `--benchmarks --allow-missing` skipping with warning, `swole inspect` failing on the native-only name, and `swole doctor --json` reporting `sim_cpu_features` at `schema_version: 2`.
- Remove Valgrind-only code and dependencies: `flake.nix` Valgrind pin, `valgrind_version()` checks, Valgrind-only preload/launch-padding/`ud2` patching/`OPENSSL_ia32cap` workarounds, and `under_valgrind` listing (checking `README.md`, `docs/reference.md`, `docs/agent-workflow.md`, `AGENTS.md`, `docs/sim-backends.md`, and `swole doctor` so docs and diagnostics reflect SwoleSim, `skipped_by_sim`, `sim_cpu_features`, `sim` report `schema_version: 3`, and doctor `schema_version: 2` accurately).
- Key SwoleSim's allocation series (`heap.rs`) on SwoleSim's own backend/hook identity rather than Valgrind's `preload::heap_hash(true)` (`heap.so`), so later `preload.rs`/`allocs.rs` edits for `bench` never split SwoleSim allocation history.
- Retire `quest/m2/valgrind-3-28.md` if it is still open when this lands.
- Two integration assertions keep Valgrind's expectations past what SwoleSim's own inputs reach ([#348](https://github.com/kixel-ai/swole/pull/348)): `compares_a_base_with_every_change_in_the_working_tree_from_one_directory` expects `cwd`'s change sampled (`~+0.00% (within spread)`), which SwoleSim counts exactly since it sees every program thread; and `hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count` rewrites its host probe from `a` to `another`, a new size, which now enters a SwoleSim series by the settled decision that a stat's type, permissions and regular-file size do (write a same-length value to keep testing that contents do not).

## Hosts

- linux - x86_64 Linux verification and cutover

## Required

- [SwoleSim runs tokio runtimes with epoll and eventfd](/quest/m1/swole-sim/epoll.md) - three of `moq`'s counted targets build one
- [SwoleSim reports no files for a benchmark that reads none](/quest/m1/swole-sim/loader-files.md) - `counts_allocations_as_a_global_allocator_does`'s clean row

## Closes

- [#256](https://github.com/kixel-ai/swole/issues/256)
- [#282](https://github.com/kixel-ai/swole/issues/282)
