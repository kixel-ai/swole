# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
