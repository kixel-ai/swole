# [M] Rewrite Linux CLI runner (sim, bench, inspect, list, doctor, skill) in native Rattle

## Goal

Move the Linux OS-facing orchestration of `crates/cargo-swole` for `sim`, `bench`, `inspect` (sim + `--native` PEBS/IBS), `list`, `fingerprint`, `doctor`, and `skill` (`src/bin/{swole,cargo-swole}.rs`, `src/lib.rs`, `src/lifecycle.rs`, `src/bench/{mod,process}.rs`, `src/perf.rs`, `src/cores.rs`, `src/heap.rs`, `src/sampling.rs`, `src/inspect.rs`, `src/inspect/native.rs`, `src/mapped_libc.rs`, `src/preload.rs`, `src/doctor.rs`, `src/swolesim/mod.rs`, `src/cargo.rs`, `src/compare.rs`) into a native Rattle executable crate `rattle/swole_cli`, compiling standalone Linux `x86_64` and `aarch64` `swole` / `cargo-swole` binaries with full integration-test parity.

Non-goals: porting `swole test` / `swole check` (handled in [rattle-native-cli-test-and-check](/quest/m4/rattle-native-cli-test-and-check.md)); porting macOS/Windows runner edges or retiring Rust `crates/cargo-swole` yet (handled in [rattle-native-cli-macos-windows-and-release](/quest/m4/rattle-native-cli-macos-windows-and-release.md)); changing any CLI flag, JSON schema, fingerprint, or frozen `cargo.rs`/`compare.rs` heuristic.

## Plan

1. **Create native Rattle runner `rattle/swole_cli`:**
   - Compose `swole_protocol` (including shared JSON parser/emitter), `swole_stats`, `swole_report`, `swole_planner`, `swole_inspect`, `swolesim`, and embedded preload libraries + `SKILL.md` (`include_bytes!`).
   - Implement signal/lifecycle management (`signalfd4` + `Command` process-group isolation + `waitid(WNOWAIT)`), `/tmp/swole-*` fixed-length launch staging and 960 KiB env stack padding, preload cache extraction with `flock` + 7-day eviction, and `swole` ↔ `swolesim` in-process/re-exec worker invocation.
   - Implement Linux `perf_event_open` counters, `sched_setaffinity`/P-core selection + `/dev/shm/swole-bench.lock`, PEBS/IBS `mmap` ring-buffer sampling (`sampling.rs`, `inspect/native.rs`), `dl_iterate_phdr`/`mapped_libc`, `doctor` probes, and `cargo`/`git`/`rustc` subprocess drivers using Rattle `std::os::linux` + `std::process::Command` (confining only any unmodeled libc probes like `dl_iterate_phdr`/`gnu_get_libc_version` to a tiny audited `[foreign]` shim).
2. **Verify on Linux x86-64 and ARM64:**
   - Build native x86-64 and hosted `mir2llvm` ARM64 Linux `swole` executables and run the entire `tests/integration/{help,run,bench,inspect}.rs` suites against the Rattle binary, plus real-world validation on `moq-dev/moq` and `kixel-ai/rind` (`swole sim`, `swole bench`, `swole inspect`, `swole doctor`).

## Hosts

- linux
- x86_64 - native Rattle + `mir2llvm` Linux CLI build, PEBS/IBS `inspect --native`, and integration suite
- aarch64 - hosted `mir2llvm` ARM64 Linux CLI build and integration suite

## Waiting

- kixel-ai/rattle: `std::process::Command` (`quest/m4/std-process-command.md` / `#36`) and Linux perf/affinity/`Command` extensions ([kixel-ai/rattle#242](https://github.com/kixel-ai/rattle/issues/242)) landed and pinned
- kixel-ai/snek: hosted Linux `Command` ([kixel-ai/snek#597](https://github.com/kixel-ai/snek/issues/597) / `#603`), hosted `[foreign]` linking ([kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869) / `#918`), and Linux hosted syscall table parity ([kixel-ai/snek#940](https://github.com/kixel-ai/snek/issues/940)) landed and pinned

## Required

- [rattle-protocol-fingerprint-and-cli](/quest/m4/rattle-protocol-fingerprint-and-cli.md) - pure CLI, protocol, recorded, fingerprint, and JSON codec core
- [rattle-bench-stats-and-verdicts](/quest/m4/rattle-bench-stats-and-verdicts.md) - pure paired stats and verdicts core
- [rattle-profile-diagnose-and-reports](/quest/m4/rattle-profile-diagnose-and-reports.md) - pure profile, diagnostics, metrics, and report emitters
- [rattle-test-planner-and-cargo-logic](/quest/m4/rattle-test-planner-and-cargo-logic.md) - pure Cargo/compare/TOML/semver planner core
- [rattle-swolesim-foreign-runtime-cutover](/quest/m4/rattle-swolesim-foreign-runtime-cutover.md) - native Rattle `swolesim` crate
- [rattle-preload-cdylibs](/quest/m4/rattle-preload-cdylibs.md) - Rattle-backed preload `cdylib`s
