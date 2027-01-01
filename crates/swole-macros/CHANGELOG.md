# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/kixel-ai/swole/compare/swole-macros-v0.4.0...swole-macros-v0.5.0) - 2027-01-01

### Added

- enable swole sim and inspect on aarch64 Linux ([#611](https://github.com/kixel-ai/swole/pull/611))
- *(bench)* [**breaking**] make verdicts honest and guard per-call clock overhead ([#535](https://github.com/kixel-ai/swole/pull/535))
- *(swole)* [**breaking**] reject unpolled futures and invalid throughput declarations ([#532](https://github.com/kixel-ai/swole/pull/532))
- *(sim)* [**breaking**] reject constant-folded benchmark bodies ([#533](https://github.com/kixel-ai/swole/pull/533))

### Fixed

- *(bench)* fix clock-overhead probe and verdict edge cases ([#558](https://github.com/kixel-ai/swole/pull/558))

### Other

- Fix bench metric honesty, lifecycle/core/Windows/harness bugs, and expand Monte Carlo proofs ([#592](https://github.com/kixel-ai/swole/pull/592))
- prune legacy shims and Valgrind names ([#564](https://github.com/kixel-ai/swole/pull/564))
- *(swole)* [**breaking**] split Peak from Counter and validate counter consistency ([#531](https://github.com/kixel-ai/swole/pull/531))
- audit and reorganize repository documentation ([#526](https://github.com/kixel-ai/swole/pull/526))

## [0.4.0](https://github.com/kixel-ai/swole/compare/swole-macros-v0.3.1...swole-macros-v0.4.0) - 2026-12-27

### Added

- [**breaking**] prepare per-call inputs and verify explicit self-timed benchmarks ([#464](https://github.com/kixel-ai/swole/pull/464))
- *(cli)* [**breaking**] filter benchmarks, prune Cargo builds and diagnose missing harness settings ([#463](https://github.com/kixel-ai/swole/pull/463))
- [**breaking**] time bare and Copy benchmarks without buffering inputs ([#487](https://github.com/kixel-ai/swole/pull/487))
- let a benchmark borrow its output and take inline closures ([#498](https://github.com/kixel-ai/swole/pull/498))
- [**breaking**] count only the benchmark function under SwoleSim ([#467](https://github.com/kixel-ai/swole/pull/467))
- *(harness)* evaluate throughput per selected case and accept fixture counts ([#469](https://github.com/kixel-ai/swole/pull/469))
- [**breaking**] record sample peaks and typed units with swole::Counter ([#465](https://github.com/kixel-ai/swole/pull/465))
- re-export `swole::black_box` and publish the harness and CLI guides in rustdoc ([#474](https://github.com/kixel-ai/swole/pull/474))

### Fixed

- *(release)* correct registry metadata and slim tarballs ([#466](https://github.com/kixel-ai/swole/pull/466))

## [0.3.1](https://github.com/kixel-ai/swole/compare/swole-macros-v0.3.0...swole-macros-v0.3.1) - 2026-12-23

### Other

- audit docs against current code and CLI ([#428](https://github.com/kixel-ai/swole/pull/428))

## [0.3.0](https://github.com/kixel-ai/swole/compare/swole-macros-v0.2.0...swole-macros-v0.3.0) - 2026-12-23

### Added

- [**breaking**] surface bench timing windows and withhold unreliable per-call verdicts ([#408](https://github.com/kixel-ai/swole/pull/408))
- [**breaking**] replace exact crate-version lockstep with wire protocol versioning ([#342](https://github.com/kixel-ai/swole/pull/342))

### Other

- *(deps)* audit dependencies and switch TOML formatting to tombi ([#423](https://github.com/kixel-ai/swole/pull/423))
- [**breaking**] count sim and inspect under SwoleSim alone, deleting Valgrind ([#343](https://github.com/kixel-ai/swole/pull/343))
- close the prune epic with the surviving two-mode surface ([#345](https://github.com/kixel-ai/swole/pull/345))
- [**breaking**] count bench with read() over five basic hardware events ([#337](https://github.com/kixel-ai/swole/pull/337))

## [0.2.0](https://github.com/kixel-ai/swole/compare/swole-macros-v0.1.3...swole-macros-v0.2.0) - 2026-12-12

### Added

- *(sim)* fail fast on round-1 measured I/O, label self-timed counts, --help on every subcommand ([#328](https://github.com/kixel-ai/swole/pull/328))
- [**breaking**] drop CodSpeed compatibility ([#318](https://github.com/kixel-ai/swole/pull/318))
- *(bench)* count hardware events on Windows through an elevated ETW session

### Fixed

- *(etw)* version the swole windows record so an older base harness still pairs
- *(windows)* check only thread lifetimes in uncounted calls, and look for live threads at heap call edges
- *(windows)* label threaded only when another thread ran inside a sample

### Other

- [**breaking**] delete swole quick and its learned noise floors ([#331](https://github.com/kixel-ai/swole/pull/331))
- [**breaking**] remove Windows ETW broker and DLL injection, keep wall-clock bench ([#319](https://github.com/kixel-ai/swole/pull/319))
- Delete off-CPU tracefs tracing and bench cycles:pp function sampling ([#320](https://github.com/kixel-ai/swole/pull/320))
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- answer review round 1 of the README split
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- split README into a landing page, reference, and agent workflow

## [0.1.2](https://github.com/kixel-ai/swole/compare/swole-macros-v0.1.1...swole-macros-v0.1.2) - 2026-12-05

### Added

- *(bench)* count heap allocations on Windows through an injected DLL ([#194](https://github.com/kixel-ai/swole/pull/194))

## [0.1.1](https://github.com/kixel-ai/swole/compare/swole-macros-v0.1.0...swole-macros-v0.1.1) - 2026-12-04

### Added

- report the heap a case's setup holds (setup_bytes)

### Fixed

- *(harness)* leave out minor faults a macOS sample lost count of
- *(bench)* compare timings only when timer kinds match ([#134](https://github.com/kixel-ai/swole/pull/134))
- *(windows)* secure captured launches and rebase paired benchmark paths
- fail measurements when a benchmark counter overflows ([#135](https://github.com/kixel-ai/swole/pull/135))

### Other

- Merge remote-tracking branch 'origin/main' into quest/m1/windows/build
- First publish of swole, swole-macros, and cargo-swole to crates.io ([#92](https://github.com/kixel-ai/swole/pull/92))
