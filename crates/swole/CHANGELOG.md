# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.3](https://github.com/kixel-ai/swole/compare/swole-v0.6.2...swole-v0.6.3) - 2027-01-02

### Fixed

- *(sim)* let simulators move between CPUs instead of sharing one ([#666](https://github.com/kixel-ai/swole/pull/666))

### Other

- hoist sim per-job setup, remove perf fd duping, align Recorded, and shard heap-threads ([#656](https://github.com/kixel-ai/swole/pull/656))

## [0.6.1](https://github.com/kixel-ai/swole/compare/swole-v0.6.0...swole-v0.6.1) - 2027-01-02

### Added

- *(swolesim)* expose host-supported LSE, CRC32, dot product, RDM and Armv8.2 crypto on AArch64 ([#648](https://github.com/kixel-ai/swole/pull/648))

## [0.6.0](https://github.com/kixel-ai/swole/compare/swole-v0.5.0...swole-v0.6.0) - 2027-01-01

### Fixed

- *(sim)* remove the regressive zygote fork-server ([#627](https://github.com/kixel-ai/swole/pull/627))

## [0.5.0](https://github.com/kixel-ai/swole/compare/swole-v0.4.0...swole-v0.5.0) - 2027-01-01

### Added

- enable swole sim and inspect on aarch64 Linux ([#611](https://github.com/kixel-ai/swole/pull/611))
- *(sim)* add SwoleSim zygote fork-server ([#574](https://github.com/kixel-ai/swole/pull/574))
- *(bench)* [**breaking**] make verdicts honest and guard per-call clock overhead ([#535](https://github.com/kixel-ai/swole/pull/535))
- *(swole)* [**breaking**] reject unpolled futures and invalid throughput declarations ([#532](https://github.com/kixel-ai/swole/pull/532))
- *(sim)* [**breaking**] reject constant-folded benchmark bodies ([#533](https://github.com/kixel-ai/swole/pull/533))

### Fixed

- *(swolesim)* [**breaking**] unify fd table, canonicalize virtual paths, isolate SIG_IGN, and virtualize child vpids ([#601](https://github.com/kixel-ai/swole/pull/601))
- *(swolesim)* harden zygote fork-server, hook lifecycle, and hybrid CPU slots ([#600](https://github.com/kixel-ai/swole/pull/600))

### Other

- Fix bench metric honesty, lifecycle/core/Windows/harness bugs, and expand Monte Carlo proofs ([#592](https://github.com/kixel-ai/swole/pull/592))
- *(ci)* enforce unsafe safety docs, schema versions, harness deps, and refusal tests ([#563](https://github.com/kixel-ai/swole/pull/563))
- prune legacy shims and Valgrind names ([#564](https://github.com/kixel-ai/swole/pull/564))
- *(swole)* [**breaking**] split Peak from Counter and validate counter consistency ([#531](https://github.com/kixel-ai/swole/pull/531))
- audit and reorganize repository documentation ([#526](https://github.com/kixel-ai/swole/pull/526))

## [0.4.0](https://github.com/kixel-ai/swole/compare/swole-v0.3.1...swole-v0.4.0) - 2026-12-27

### Added

- *(cli)* ship an agent skill, printed by `swole skill` ([#513](https://github.com/kixel-ai/swole/pull/513))
- [**breaking**] prepare per-call inputs and verify explicit self-timed benchmarks ([#464](https://github.com/kixel-ai/swole/pull/464))
- *(cli)* [**breaking**] filter benchmarks, prune Cargo builds and diagnose missing harness settings ([#463](https://github.com/kixel-ai/swole/pull/463))
- [**breaking**] time bare and Copy benchmarks without buffering inputs ([#487](https://github.com/kixel-ai/swole/pull/487))
- let a benchmark borrow its output and take inline closures ([#498](https://github.com/kixel-ai/swole/pull/498))
- [**breaking**] count only the benchmark function under SwoleSim ([#467](https://github.com/kixel-ai/swole/pull/467))
- *(harness)* evaluate throughput per selected case and accept fixture counts ([#469](https://github.com/kixel-ai/swole/pull/469))
- [**breaking**] record sample peaks and typed units with swole::Counter ([#465](https://github.com/kixel-ai/swole/pull/465))
- re-export `swole::black_box` and publish the harness and CLI guides in rustdoc ([#474](https://github.com/kixel-ai/swole/pull/474))

### Fixed

- *(bench)* confirm calibration, reject inactive perf counters and handle zero ratios ([#485](https://github.com/kixel-ai/swole/pull/485))
- *(release)* correct registry metadata and slim tarballs ([#466](https://github.com/kixel-ai/swole/pull/466))
- *(windows)* leave exited threads out of the thread count ([#442](https://github.com/kixel-ai/swole/pull/442))

### Other

- *(bench)* [**breaking**] use timing windows as the sole timer declaration ([#486](https://github.com/kixel-ai/swole/pull/486))

## [0.3.1](https://github.com/kixel-ai/swole/compare/swole-v0.3.0...swole-v0.3.1) - 2026-12-23

### Other

- audit the code ([#427](https://github.com/kixel-ai/swole/pull/427))
- audit docs against current code and CLI ([#428](https://github.com/kixel-ai/swole/pull/428))

## [0.3.0](https://github.com/kixel-ai/swole/compare/swole-v0.2.0...swole-v0.3.0) - 2026-12-23

### Added

- [**breaking**] surface bench timing windows and withhold unreliable per-call verdicts ([#408](https://github.com/kixel-ai/swole/pull/408))
- [**breaking**] replace exact crate-version lockstep with wire protocol versioning ([#342](https://github.com/kixel-ai/swole/pull/342))
- *(swolesim)* guest threads, signals, and execve for --program ([#327](https://github.com/kixel-ai/swole/pull/327))

### Fixed

- *(swole)* compare the hardware fixture's raw time-stamp counters ([#372](https://github.com/kixel-ai/swole/pull/372))

### Other

- *(deps)* audit dependencies and switch TOML formatting to tombi ([#423](https://github.com/kixel-ai/swole/pull/423))
- [**breaking**] count sim and inspect under SwoleSim alone, deleting Valgrind ([#343](https://github.com/kixel-ai/swole/pull/343))
- close the prune epic with the surviving two-mode surface ([#345](https://github.com/kixel-ai/swole/pull/345))
- [**breaking**] count bench with read() over five basic hardware events ([#337](https://github.com/kixel-ai/swole/pull/337))

## [0.2.0](https://github.com/kixel-ai/swole/compare/swole-v0.1.3...swole-v0.2.0) - 2026-12-12

### Added

- *(sim)* fail fast on round-1 measured I/O, label self-timed counts, --help on every subcommand ([#328](https://github.com/kixel-ai/swole/pull/328))
- [**breaking**] drop CodSpeed compatibility ([#318](https://github.com/kixel-ai/swole/pull/318))
- *(bench)* count hardware events on Windows through an elevated ETW session

### Fixed

- *(etw)* version the swole windows record so an older base harness still pairs
- *(etw)* mark a counted call threaded only for threads the harness was told started
- *(windows)* check only thread lifetimes in uncounted calls, and look for live threads at heap call edges
- *(windows)* sum told-of threads' cycles without allocating, and finish the Windows epic
- *(windows)* leave out threads the TLS callback is never told of, as the loader's workers
- *(windows)* label threaded only when another thread ran inside a sample
- *(bench)* build the hardware fixture's glibc parts on Linux alone
- *(sim)* patch rdtsc, rdtscp, rdrand, and rdseed to ud2 and emulate them in setup ([#232](https://github.com/kixel-ai/swole/pull/232))

### Other

- [**breaking**] delete swole quick and its learned noise floors ([#331](https://github.com/kixel-ai/swole/pull/331))
- [**breaking**] remove Windows ETW broker and DLL injection, keep wall-clock bench ([#319](https://github.com/kixel-ai/swole/pull/319))
- [**breaking**] delete scaling curve fitting, swole bisect, and alloc_profile histograms ([#317](https://github.com/kixel-ai/swole/pull/317))
- Delete off-CPU tracefs tracing and bench cycles:pp function sampling ([#320](https://github.com/kixel-ai/swole/pull/320))
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- answer review round 1 of the README split
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- Merge remote-tracking branch 'origin/main' into quest/m1/swole-sim/core
- Fix SwoleSim accounting, guest execution, and cache replay findings
- Add the opt-in SwoleSim translator and single-pass heap counts
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- split README into a landing page, reference, and agent workflow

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
