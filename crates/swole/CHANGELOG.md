# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.3](https://github.com/kixel-ai/swole/compare/swole-v0.1.2...swole-v0.1.3) - 2026-12-05

### Fixed

- *(sim)* reconcile allocation sites and report heap profiles ([#183](https://github.com/kixel-ai/swole/pull/183))

## [0.1.2](https://github.com/kixel-ai/swole/compare/swole-v0.1.1...swole-v0.1.2) - 2026-12-05

### Added

- *(bench)* count heap allocations on Windows through an injected DLL ([#194](https://github.com/kixel-ai/swole/pull/194))

### Fixed

- *(windows)* enumerate the process's own threads, not the host's ([#195](https://github.com/kixel-ai/swole/pull/195))

## [0.1.1](https://github.com/kixel-ai/swole/compare/swole-v0.1.0...swole-v0.1.1) - 2026-12-04

### Added

- *(bench)* time each comparison across four processes a side
- *(bench)* time benchmarks and report process usage on x86_64 Windows
- report the heap a case's setup holds (setup_bytes)

### Fixed

- *(bench)* sample A/A like the comparison, and stop only on a judged change
- *(bench)* judge every paired change, from its lower interval, before profiling
- *(bench)* keep Windows zero-tick samples in CPU-time ranges
- *(cli)* gate sim's Unix-only launch path off Windows
- *(harness)* leave out minor faults a macOS sample lost count of
- *(harness)* add no minor faults when macOS's count falls
- *(harness)* a usage count macOS let fall no longer underflows a sample's usage
- *(windows)* name benchmarks with forward slashes on every host
- *(bench)* compare timings only when timer kinds match ([#134](https://github.com/kixel-ai/swole/pull/134))
- *(harness)* expand args only for the selected benchmark function ([#137](https://github.com/kixel-ai/swole/pull/137))
- *(windows)* secure captured launches and rebase paired benchmark paths
- fail measurements when a benchmark counter overflows ([#135](https://github.com/kixel-ai/swole/pull/135))
- sample setups beside a live thread and reuse no sampled heap counts
- count an args case's builder box and sample setups that start threads

### Other

- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- *(rusage)* drop an unverified claim about how macOS splits CPU time
- Pin each sim job to its worker's current CPU; split the affinity refusal
- pin sim counts to one CPU
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/build
- First publish of swole, swole-macros, and cargo-swole to crates.io ([#92](https://github.com/kixel-ai/swole/pull/92))
