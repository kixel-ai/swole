# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.4](https://github.com/kixel-ai/swole/compare/swolesim-v0.6.3...swolesim-v0.6.4) - 2027-01-02

### Other

- *(swolesim)* compare x86 mask and floating-point state and harden PMU checks ([#667](https://github.com/kixel-ai/swole/pull/667))

## [0.6.3](https://github.com/kixel-ai/swole/compare/swolesim-v0.6.2...swolesim-v0.6.3) - 2027-01-02

### Fixed

- *(swolesim)* use SIGUSR2 wakes, normalize MAP_HUGETLB/MAP_LOCKED, and reject 16-bit relative branches ([#657](https://github.com/kixel-ai/swole/pull/657))
- *(sim)* let simulators move between CPUs instead of sharing one ([#666](https://github.com/kixel-ai/swole/pull/666))

## [0.6.2](https://github.com/kixel-ai/swole/compare/swolesim-v0.6.1...swolesim-v0.6.2) - 2027-01-02

### Fixed

- *(swolesim)* fuzz the loader, symbols, and syscall boundary, and fix what it found ([#635](https://github.com/kixel-ai/swole/pull/635))

## [0.6.1](https://github.com/kixel-ai/swole/compare/swolesim-v0.6.0...swolesim-v0.6.1) - 2027-01-02

### Added

- *(swolesim)* expose host-supported LSE, CRC32, dot product, RDM and Armv8.2 crypto on AArch64 ([#648](https://github.com/kixel-ai/swole/pull/648))
- *(swolesim)* expose host-supported Armv8.0 crypto to aarch64 guests ([#630](https://github.com/kixel-ai/swole/pull/630))

### Other

- *(swolesim)* simplify x86 oracle isolation and PMU ([#646](https://github.com/kixel-ai/swole/pull/646))
- *(swolesim)* verify AArch64 instruction counts against the Linux PMU ([#647](https://github.com/kixel-ai/swole/pull/647))

## [0.6.0](https://github.com/kixel-ai/swole/compare/swolesim-v0.5.0...swolesim-v0.6.0) - 2027-01-01

### Added

- *(inspect)* [**breaking**] version inspect's REP cycles and name the simulator's costs ([#631](https://github.com/kixel-ai/swole/pull/631))

### Fixed

- *(swolesim)* close AArch64 translator and runtime soundness bugs ([#628](https://github.com/kixel-ai/swole/pull/628))
- *(swolesim)* close x86-64 translator soundness bugs and prove full state ([#629](https://github.com/kixel-ai/swole/pull/629))
- *(sim)* remove the regressive zygote fork-server ([#627](https://github.com/kixel-ai/swole/pull/627))

### Other

- *(swolesim)* fix out-of-bounds AArch64 retry fixture ([#618](https://github.com/kixel-ai/swole/pull/618))

## [0.5.0](https://github.com/kixel-ai/swole/releases/tag/swolesim-v0.5.0) - 2027-01-01

### Added

- enable swole sim and inspect on aarch64 Linux ([#611](https://github.com/kixel-ai/swole/pull/611))
- *(swolesim)* cost REP string instructions by bytes/elements in simulated cycles ([#585](https://github.com/kixel-ai/swole/pull/585))
- *(swolesim)* run AArch64 Linux guests through shared runtime ([#603](https://github.com/kixel-ai/swole/pull/603))
- *(swolesim)* add AArch64 Linux ABI loader, memory, sysreg, signal, and heap foundations ([#586](https://github.com/kixel-ai/swole/pull/586))
- *(sim)* add SwoleSim zygote fork-server ([#574](https://github.com/kixel-ai/swole/pull/574))

### Fixed

- *(swolesim)* update AArch64 oracle costs and base-cycles for 14-slot Costs ([#616](https://github.com/kixel-ai/swole/pull/616))
- *(swolesim)* [**breaking**] unify fd table, canonicalize virtual paths, isolate SIG_IGN, and virtualize child vpids ([#601](https://github.com/kixel-ai/swole/pull/601))
- *(swolesim)* harden zygote fork-server, hook lifecycle, and hybrid CPU slots ([#600](https://github.com/kixel-ai/swole/pull/600))
- *(release)* skip untagged companions and trim the swolesim boundary ([#557](https://github.com/kixel-ai/swole/pull/557))

### Other

- *(swolesim)* tighten x86-64 oracle PMU harness and fail-closed diagnostics ([#613](https://github.com/kixel-ai/swole/pull/613))
- *(swolesim)* isolate oracle and fuzz tests behind an exec boundary ([#609](https://github.com/kixel-ai/swole/pull/609))
- *(swolesim)* add AArch64 differential oracle, decoder fuzzing, and repeatability CI ([#606](https://github.com/kixel-ai/swole/pull/606))
- Unify SwoleSim guest memory validation and harden signal/syscall/reactor boundaries ([#587](https://github.com/kixel-ai/swole/pull/587))
- Fix x86-64 SwoleSim JIT translation bugs and expand oracle/fuzz proofs ([#589](https://github.com/kixel-ai/swole/pull/589))
- Build AArch64 SwoleSim translator core with register-preservation proof ([#580](https://github.com/kixel-ai/swole/pull/580))
- Add seeded arbitrary-encoding x86-64 translator and decoder fuzzing ([#581](https://github.com/kixel-ai/swole/pull/581))
- Fix AVX-512 JIT instrumentation, aarch64 preload lints, and prune refusals.rs ([#579](https://github.com/kixel-ai/swole/pull/579))
- Add AVX-512 support to swolesim ([#571](https://github.com/kixel-ai/swole/pull/571))
- *(swolesim)* add differential x86-64 translator oracle and fuzzing ([#556](https://github.com/kixel-ai/swole/pull/556))
- *(swolesim)* split dispatch into focused modules ([#561](https://github.com/kixel-ai/swole/pull/561))
- *(ci)* enforce unsafe safety docs, schema versions, harness deps, and refusal tests ([#563](https://github.com/kixel-ai/swole/pull/563))
- *(sim)* extract SwoleSim into standalone crate ([#522](https://github.com/kixel-ai/swole/pull/522))
