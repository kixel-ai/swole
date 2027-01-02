# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.4](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.6.3...cargo-swole-v0.6.4) - 2027-01-02

### Other

- *(swolesim)* compare x86 mask and floating-point state and harden PMU checks ([#667](https://github.com/kixel-ai/swole/pull/667))

## [0.6.3](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.6.2...cargo-swole-v0.6.3) - 2027-01-02

### Fixed

- *(sim)* let simulators move between CPUs instead of sharing one ([#666](https://github.com/kixel-ai/swole/pull/666))
- *(swolesim)* use SIGUSR2 wakes, normalize MAP_HUGETLB/MAP_LOCKED, and reject 16-bit relative branches ([#657](https://github.com/kixel-ai/swole/pull/657))

### Other

- hoist sim per-job setup, remove perf fd duping, align Recorded, and shard heap-threads ([#656](https://github.com/kixel-ai/swole/pull/656))
- *(inspect)* fast buffered ELF loading, linear-space LCS diff, and perf ring drain ([#659](https://github.com/kixel-ai/swole/pull/659))
- *(cargo-swole)* align bench_lock with cores.rs and make fixture writes atomic ([#655](https://github.com/kixel-ai/swole/pull/655))

## [0.6.2](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.6.1...cargo-swole-v0.6.2) - 2027-01-02

### Fixed

- *(test)* preserve static glibc relocations with mold on AArch64 ([#650](https://github.com/kixel-ai/swole/pull/650))
- *(swolesim)* fuzz the loader, symbols, and syscall boundary, and fix what it found ([#635](https://github.com/kixel-ai/swole/pull/635))

### Other

- *(ci)* fix bench-lock contention, justfile ETXTBSY, and /scratch path ([#658](https://github.com/kixel-ai/swole/pull/658))

## [0.6.1](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.6.0...cargo-swole-v0.6.1) - 2027-01-02

### Added

- *(swolesim)* expose host-supported LSE, CRC32, dot product, RDM and Armv8.2 crypto on AArch64 ([#648](https://github.com/kixel-ai/swole/pull/648))
- *(swolesim)* expose host-supported Armv8.0 crypto to aarch64 guests ([#630](https://github.com/kixel-ai/swole/pull/630))

### Other

- skip checks a change cannot affect and coalesce post-merge runs ([#633](https://github.com/kixel-ai/swole/pull/633))
- *(swolesim)* simplify x86 oracle isolation and PMU ([#646](https://github.com/kixel-ai/swole/pull/646))
- *(swolesim)* verify AArch64 instruction counts against the Linux PMU ([#647](https://github.com/kixel-ai/swole/pull/647))

## [0.6.0](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.5.0...cargo-swole-v0.6.0) - 2027-01-01

### Added

- *(inspect)* [**breaking**] version inspect's REP cycles and name the simulator's costs ([#631](https://github.com/kixel-ai/swole/pull/631))

### Fixed

- *(sim)* remove the regressive zygote fork-server ([#627](https://github.com/kixel-ai/swole/pull/627))
- *(swolesim)* close AArch64 translator and runtime soundness bugs ([#628](https://github.com/kixel-ai/swole/pull/628))
- *(swolesim)* close x86-64 translator soundness bugs and prove full state ([#629](https://github.com/kixel-ai/swole/pull/629))

### Other

- add swole.kixel.me ([#621](https://github.com/kixel-ai/swole/pull/621))
- *(cargo-swole)* share fixture targets and stop stale fixture binaries ([#634](https://github.com/kixel-ai/swole/pull/634))
- *(cargo-swole)* time bench integration tests in parallel and trim redundant runs ([#632](https://github.com/kixel-ai/swole/pull/632))
- *(swolesim)* fix out-of-bounds AArch64 retry fixture ([#618](https://github.com/kixel-ai/swole/pull/618))

## [0.5.0](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.4.0...cargo-swole-v0.5.0) - 2027-01-01

### Added

- enable swole sim and inspect on aarch64 Linux ([#611](https://github.com/kixel-ai/swole/pull/611))
- *(swolesim)* cost REP string instructions by bytes/elements in simulated cycles ([#585](https://github.com/kixel-ai/swole/pull/585))
- *(swolesim)* run AArch64 Linux guests through shared runtime ([#603](https://github.com/kixel-ai/swole/pull/603))
- *(sim)* add SwoleSim zygote fork-server ([#574](https://github.com/kixel-ai/swole/pull/574))
- *(bench)* count heap allocations and track short-lived threads on aarch64 Linux ([#566](https://github.com/kixel-ai/swole/pull/566))
- *(bench)* [**breaking**] make verdicts honest and guard per-call clock overhead ([#535](https://github.com/kixel-ai/swole/pull/535))
- *(swole)* [**breaking**] reject unpolled futures and invalid throughput declarations ([#532](https://github.com/kixel-ai/swole/pull/532))
- *(sim)* [**breaking**] make comparison verdicts honest ([#534](https://github.com/kixel-ai/swole/pull/534))
- *(sim)* [**breaking**] reject constant-folded benchmark bodies ([#533](https://github.com/kixel-ai/swole/pull/533))
- *(swolesim)* add AArch64 Linux ABI loader, memory, sysreg, signal, and heap foundations ([#586](https://github.com/kixel-ai/swole/pull/586))

### Fixed

- *(swolesim)* [**breaking**] unify fd table, canonicalize virtual paths, isolate SIG_IGN, and virtualize child vpids ([#601](https://github.com/kixel-ai/swole/pull/601))
- *(test)* expose static libc in ci devShell and canonicalize cache tmp ([#607](https://github.com/kixel-ai/swole/pull/607))
- *(swolesim)* harden zygote fork-server, hook lifecycle, and hybrid CPU slots ([#600](https://github.com/kixel-ai/swole/pull/600))
- *(bench)* fix clock-overhead probe and verdict edge cases ([#558](https://github.com/kixel-ai/swole/pull/558))
- *(sampling)* preserve Rust symbol paths under line-tables-only debuginfo and gate macOS mbx helper ([#568](https://github.com/kixel-ai/swole/pull/568))
- *(release)* skip untagged companions and trim the swolesim boundary ([#557](https://github.com/kixel-ai/swole/pull/557))
- *(cache)* unlock file locks on drop before closing ([#548](https://github.com/kixel-ai/swole/pull/548))
- *(test)* isolate affinity-pinned integration tests from host mbx scheduler ([#547](https://github.com/kixel-ai/swole/pull/547))
- *(bench)* give setup-heavy comparisons a second checkpoint ([#520](https://github.com/kixel-ai/swole/pull/520))
- *(swolesim)* update AArch64 oracle costs and base-cycles for 14-slot Costs ([#616](https://github.com/kixel-ai/swole/pull/616))

### Other

- enforce queue subjects and cross-arch lint guards ([#595](https://github.com/kixel-ai/swole/pull/595))
- Unify SwoleSim guest memory validation and harden signal/syscall/reactor boundaries ([#587](https://github.com/kixel-ai/swole/pull/587))
- [**breaking**] harden CI contracts and platform coverage ([#596](https://github.com/kixel-ai/swole/pull/596))
- Fix swole test cache poisoning, sandbox bypasses, and signal/parser bugs ([#590](https://github.com/kixel-ai/swole/pull/590))
- Fix x86-64 SwoleSim JIT translation bugs and expand oracle/fuzz proofs ([#589](https://github.com/kixel-ai/swole/pull/589))
- Fix allocation-site panic, nested ELF lookup, sampling bounds, and sim/inspect reporting bugs ([#591](https://github.com/kixel-ai/swole/pull/591))
- Fix preload UB, data races, atfork safety, and live-table corruption ([#588](https://github.com/kixel-ai/swole/pull/588))
- *(quest)* refresh AGENTS.md, add CLAUDE.md, and plan mechanical context guards ([#594](https://github.com/kixel-ai/swole/pull/594))
- Fix bench metric honesty, lifecycle/core/Windows/harness bugs, and expand Monte Carlo proofs ([#592](https://github.com/kixel-ai/swole/pull/592))
- Fix Cargo rustflags/runner config bugs and compare worktree integrity ([#593](https://github.com/kixel-ai/swole/pull/593))
- Fix AVX-512 JIT instrumentation, aarch64 preload lints, and prune refusals.rs ([#579](https://github.com/kixel-ai/swole/pull/579))
- Add AVX-512 support to swolesim ([#571](https://github.com/kixel-ai/swole/pull/571))
- *(bench)* verify verdicts with seeded Monte Carlo ([#573](https://github.com/kixel-ai/swole/pull/573))
- Enable Linux hardware PMU counters in bench on aarch64 Linux ([#572](https://github.com/kixel-ai/swole/pull/572))
- Split crates/cargo-swole/src/bench.rs into focused submodules ([#570](https://github.com/kixel-ai/swole/pull/570))
- *(ci)* enforce unsafe safety docs, schema versions, harness deps, and refusal tests ([#563](https://github.com/kixel-ai/swole/pull/563))
- Guard mbx scheduling under narrowed CPU affinity and clean up SwoleSim worker pinning ([#560](https://github.com/kixel-ai/swole/pull/560))
- *(sim)* check path and launch repeatability and add native ARM Linux CI ([#562](https://github.com/kixel-ai/swole/pull/562))
- prune legacy shims and Valgrind names ([#564](https://github.com/kixel-ai/swole/pull/564))
- Eliminate warm preload lock contention, fix Windows sweep race, and wire new fixture tests ([#559](https://github.com/kixel-ai/swole/pull/559))
- *(sim)* extract SwoleSim into standalone crate ([#522](https://github.com/kixel-ai/swole/pull/522))
- *(swole)* [**breaking**] split Peak from Counter and validate counter consistency ([#531](https://github.com/kixel-ai/swole/pull/531))
- *(cargo-swole)* reuse integration fixture targets ([#537](https://github.com/kixel-ai/swole/pull/537))
- *(sim)* pace SwoleSim workers through mbx reserve ([#536](https://github.com/kixel-ai/swole/pull/536))
- *(cargo-swole)* run independent bench fixtures concurrently on Linux ([#544](https://github.com/kixel-ai/swole/pull/544))
- parallelize lint and trim test builds and binary workflow runs ([#540](https://github.com/kixel-ai/swole/pull/540))
- *(cache)* release manifests lock before cache sweeps and prune stale cache ([#539](https://github.com/kixel-ai/swole/pull/539))
- audit and reorganize repository documentation ([#526](https://github.com/kixel-ai/swole/pull/526))
- *(sim)* [**breaking**] freeze kernel emulation at the Rust benchmark boundary ([#521](https://github.com/kixel-ai/swole/pull/521))
- *(nix)* bump quest flake input past v0.39.35 ([#516](https://github.com/kixel-ai/swole/pull/516))
- *(swolesim)* tighten x86-64 oracle PMU harness and fail-closed diagnostics ([#613](https://github.com/kixel-ai/swole/pull/613))
- *(swolesim)* isolate oracle and fuzz tests behind an exec boundary ([#609](https://github.com/kixel-ai/swole/pull/609))
- *(swolesim)* add AArch64 differential oracle, decoder fuzzing, and repeatability CI ([#606](https://github.com/kixel-ai/swole/pull/606))
- Build AArch64 SwoleSim translator core with register-preservation proof ([#580](https://github.com/kixel-ai/swole/pull/580))
- Add seeded arbitrary-encoding x86-64 translator and decoder fuzzing ([#581](https://github.com/kixel-ai/swole/pull/581))
- *(swolesim)* add differential x86-64 translator oracle and fuzzing ([#556](https://github.com/kixel-ai/swole/pull/556))
- *(swolesim)* split dispatch into focused modules ([#561](https://github.com/kixel-ai/swole/pull/561))

## [0.4.0](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.3.1...cargo-swole-v0.4.0) - 2026-12-27

### Added

- *(cli)* ship an agent skill, printed by `swole skill` ([#513](https://github.com/kixel-ai/swole/pull/513))
- [**breaking**] prepare per-call inputs and verify explicit self-timed benchmarks ([#464](https://github.com/kixel-ai/swole/pull/464))
- *(cli)* give each command its own --help, take --flag=value, and hint at first mistakes ([#512](https://github.com/kixel-ai/swole/pull/512))
- *(cli)* [**breaking**] filter benchmarks, prune Cargo builds and diagnose missing harness settings ([#463](https://github.com/kixel-ai/swole/pull/463))
- *(sim)* [**breaking**] explain SwoleSim refusals with guest call sites and recovery hints ([#500](https://github.com/kixel-ai/swole/pull/500))
- [**breaking**] time bare and Copy benchmarks without buffering inputs ([#487](https://github.com/kixel-ai/swole/pull/487))
- let a benchmark borrow its output and take inline closures ([#498](https://github.com/kixel-ai/swole/pull/498))
- *(inspect)* compare benchmarks with a prepared base directory ([#501](https://github.com/kixel-ai/swole/pull/501))
- [**breaking**] count only the benchmark function under SwoleSim ([#467](https://github.com/kixel-ai/swole/pull/467))
- *(cli)* [**breaking**] label sim table units and stop flagging hidden RNG features in doctor ([#497](https://github.com/kixel-ai/swole/pull/497))
- *(cli)* [**breaking**] drop --cross from test and check and --time-warp from test ([#492](https://github.com/kixel-ai/swole/pull/492))
- *(cli)* print JSON on stdout for sim, bench, inspect and list ([#461](https://github.com/kixel-ai/swole/pull/461))
- *(harness)* evaluate throughput per selected case and accept fixture counts ([#469](https://github.com/kixel-ai/swole/pull/469))
- [**breaking**] record sample peaks and typed units with swole::Counter ([#465](https://github.com/kixel-ai/swole/pull/465))
- *(sim)* report changes, causes and attribution in comparisons ([#472](https://github.com/kixel-ai/swole/pull/472))
- remap Cargo registry paths by default in benchmark builds ([#470](https://github.com/kixel-ai/swole/pull/470))
- take Cargo's selector flags before -- and hint at its others ([#460](https://github.com/kixel-ai/swole/pull/460))
- [**breaking**] disassemble inspect profiles in process and drop the objdump doctor check ([#471](https://github.com/kixel-ai/swole/pull/471))
- re-export `swole::black_box` and publish the harness and CLI guides in rustdoc ([#474](https://github.com/kixel-ai/swole/pull/474))

### Fixed

- clean up interrupted benchmarks and compare scratch files ([#502](https://github.com/kixel-ai/swole/pull/502))
- *(cli)* refuse -m after -- so swole and Cargo read one manifest ([#511](https://github.com/kixel-ai/swole/pull/511))
- *(bench)* track workers without perf and flag short per-call windows ([#494](https://github.com/kixel-ai/swole/pull/494))
- *(cli)* read the environment runner for dotted target triples ([#507](https://github.com/kixel-ai/swole/pull/507))
- *(test)* preserve concurrent cache writes and clean up interrupted spawns ([#504](https://github.com/kixel-ai/swole/pull/504))
- *(sim)* emulate nonblocking flags on inherited standard streams ([#496](https://github.com/kixel-ai/swole/pull/496))
- *(sim)* start each --program benchmark cold and report nonblocking pipe capacity ([#503](https://github.com/kixel-ai/swole/pull/503))
- *(compare)* share one cached worktree per Git repository ([#468](https://github.com/kixel-ai/swole/pull/468))
- *(bench)* confirm calibration, reject inactive perf counters and handle zero ratios ([#485](https://github.com/kixel-ai/swole/pull/485))
- refuse only target runners for active build targets ([#484](https://github.com/kixel-ai/swole/pull/484))
- *(bench)* use fresh processes for every paired timing ratio ([#473](https://github.com/kixel-ai/swole/pull/473))
- fix!(swolesim): validate guest memory and recover exhausted code caches ([#462](https://github.com/kixel-ai/swole/pull/462))
- *(release)* correct registry metadata and slim tarballs ([#466](https://github.com/kixel-ai/swole/pull/466))
- *(test)* read a test binary's output to its end however late ([#443](https://github.com/kixel-ai/swole/pull/443))

### Other

- show how to reproduce and trace a Rust allocation regression ([#514](https://github.com/kixel-ai/swole/pull/514))
- *(bench)* [**breaking**] use timing windows as the sole timer declaration ([#486](https://github.com/kixel-ai/swole/pull/486))
- split preload sources and simplify build ([#499](https://github.com/kixel-ai/swole/pull/499))
- Fold single-caller task_cache.rs into test/ ([#493](https://github.com/kixel-ai/swole/pull/493))
- *(quest)* plan Wave 8 outsider DX, macro, CLI, and SwoleSim error quests ([#477](https://github.com/kixel-ai/swole/pull/477))

## [0.3.1](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.3.0...cargo-swole-v0.3.1) - 2026-12-23

### Added

- *(cli)* add --version and cargo-binstall metadata ([#436](https://github.com/kixel-ai/swole/pull/436))

### Other

- *(ci)* audit build and CI cost, cut test wait and Nix closure ([#429](https://github.com/kixel-ai/swole/pull/429))
- audit the code ([#427](https://github.com/kixel-ai/swole/pull/427))
- audit docs against current code and CLI ([#428](https://github.com/kixel-ai/swole/pull/428))

## [0.3.0](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.2.0...cargo-swole-v0.3.0) - 2026-12-23

### Added

- *(swolesim)* count CPython and Node programs ([#415](https://github.com/kixel-ai/swole/pull/415))
- *(swolesim)* answer poll, ppoll, dup, and fsync for GStreamer's plugin scanner ([#410](https://github.com/kixel-ai/swole/pull/410))
- [**breaking**] surface bench timing windows and withhold unreliable per-call verdicts ([#408](https://github.com/kixel-ai/swole/pull/408))
- *(swolesim)* fork a guest holding reactor descriptors ([#373](https://github.com/kixel-ai/swole/pull/373))
- *(swolesim)* show every launch one fixed path for its own executable ([#374](https://github.com/kixel-ai/swole/pull/374))
- *(swolesim)* emulate io_uring for moq-uring's rings ([#363](https://github.com/kixel-ai/swole/pull/363))
- *(swolesim)* serve the guest's own command line ([#369](https://github.com/kixel-ai/swole/pull/369))
- *(swolesim)* handle setup's descriptor flags, statfs, and inotify ([#357](https://github.com/kixel-ai/swole/pull/357))
- *(swolesim)* synthesize a pinned /proc/meminfo ([#365](https://github.com/kixel-ai/swole/pull/365))
- *(swolesim)* synthesize the kernel files the one CPU shows ([#354](https://github.com/kixel-ai/swole/pull/354))
- *(sim)* emulate loopback TCP and UDP in the guest reactor ([#355](https://github.com/kixel-ai/swole/pull/355))
- *(swolesim)* emulate epoll, eventfd and Unix stream pairs for Tokio ([#350](https://github.com/kixel-ai/swole/pull/350))
- *(swolesim)* keep setup stat series across checkouts and run shell pipes ([#348](https://github.com/kixel-ai/swole/pull/348))
- *(sim)* SwoleSim lets setup write files and make sockets ([#349](https://github.com/kixel-ai/swole/pull/349))
- *(sim)* print only the 50 costliest benchmarks on a large standalone suite ([#346](https://github.com/kixel-ai/swole/pull/346))
- [**breaking**] replace exact crate-version lockstep with wire protocol versioning ([#342](https://github.com/kixel-ai/swole/pull/342))
- *(swolesim)* trap guest writes to writable and executable code ([#340](https://github.com/kixel-ai/swole/pull/340))
- *(swolesim)* guest threads, signals, and execve for --program ([#327](https://github.com/kixel-ai/swole/pull/327))

### Fixed

- use SYS_gettid syscall for glibc 2.28 compatibility and scope nix-cache ([#422](https://github.com/kixel-ai/swole/pull/422))
- check the base out again after the repository is cloned again ([#418](https://github.com/kixel-ai/swole/pull/418))
- support setup chdir in SwoleSim ([#398](https://github.com/kixel-ai/swole/pull/398))
- *(sim)* stabilize program series across systemd scopes ([#399](https://github.com/kixel-ai/swole/pull/399))
- *(metrics)* raise metrics.json size cap to 8 MiB inflated limit ([#394](https://github.com/kixel-ai/swole/pull/394))
- *(test)* strip MBX_CARGO_SHIM_NOTE from sandboxed test launch env ([#395](https://github.com/kixel-ai/swole/pull/395))
- *(sim)* keep AMX tile data off signal stacks and repair host-dependent checks ([#366](https://github.com/kixel-ai/swole/pull/366))
- *(test)* pack macOS line tables so panic backtraces keep their lines ([#367](https://github.com/kixel-ai/swole/pull/367))
- *(sim)* answer a futex wait whose word moved before it sleeps ([#362](https://github.com/kixel-ai/swole/pull/362))
- *(sim)* keep the dynamic loader's library search out of SwoleSim's reported files ([#352](https://github.com/kixel-ai/swole/pull/352))
- *(sim)* fail on an unpinnable library before any job runs, and close out agent-profiling ([#339](https://github.com/kixel-ai/swole/pull/339))

### Other

- *(deps)* audit dependencies and switch TOML formatting to tombi ([#423](https://github.com/kixel-ai/swole/pull/423))
- Synthesize deterministic sysinfo, capget, and startup queries for CPython and Node in SwoleSim ([#407](https://github.com/kixel-ai/swole/pull/407))
- Drop cargo-config2 from cargo-swole's dependency graph ([#406](https://github.com/kixel-ai/swole/pull/406))
- Eliminate paired bench build and launch bias on identical sources ([#397](https://github.com/kixel-ai/swole/pull/397))
- SwoleSim takes a guest socket on the wildcard address ([#404](https://github.com/kixel-ai/swole/pull/404))
- Fuse clippy into test builds in justfile and CI ([#302](https://github.com/kixel-ai/swole/pull/302))
- check main queue candidates on public Linux runners ([#379](https://github.com/kixel-ai/swole/pull/379))
- fold the preload's waits, locks and pinned clock to one definition each ([#353](https://github.com/kixel-ai/swole/pull/353))
- *(sim)* report typed SwoleSim observations ([#356](https://github.com/kixel-ai/swole/pull/356))
- [**breaking**] count sim and inspect under SwoleSim alone, deleting Valgrind ([#343](https://github.com/kixel-ai/swole/pull/343))
- close the prune epic with the surviving two-mode surface ([#345](https://github.com/kixel-ai/swole/pull/345))
- [**breaking**] slim diagnostics and doctor to surviving measures ([#341](https://github.com/kixel-ai/swole/pull/341))
- [**breaking**] delete sim result caching, keeping the measured-read guard and series identity ([#336](https://github.com/kixel-ai/swole/pull/336))
- [**breaking**] count bench with read() over five basic hardware events ([#337](https://github.com/kixel-ai/swole/pull/337))

## [0.2.0](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.1.3...cargo-swole-v0.2.0) - 2026-12-12

### Added

- *(swolesim)* per-iteration REP, AVX2 gathers, W^X JIT code, and synthesized cache CPUID ([#329](https://github.com/kixel-ai/swole/pull/329))
- SwoleSim callers, source lines, and allocation-site stacks ([#326](https://github.com/kixel-ai/swole/pull/326))
- *(sim)* fail fast on round-1 measured I/O, label self-timed counts, --help on every subcommand ([#328](https://github.com/kixel-ai/swole/pull/328))
- *(cargo-swole)* add swole check, sharing swole test's exact build ([#316](https://github.com/kixel-ai/swole/pull/316))
- [**breaking**] drop CodSpeed compatibility ([#318](https://github.com/kixel-ai/swole/pull/318))
- *(test)* lint benches and examples in the test build
- *(test)* run rebuilt binaries first and stop dispatch on failure
- *(test)* default to line tables and debugless build dependencies
- *(test)* hash loaded ELF segments instead of debuginfo
- *(test)* preload a deterministic clock, RNG, and wait checks into native macOS tests
- swole inspect --native weighs AMD IBS samples by tag-to-complete latency
- *(compare)* resolve --features and required-features per side
- *(bench)* shard a paired suite across runners and merge its reports
- swole inspect --native samples cycles:pp on Intel PEBS ([#230](https://github.com/kixel-ai/swole/pull/230))
- add swole doctor and degraded-host hints ([#233](https://github.com/kixel-ai/swole/pull/233))
- flag ranked single-run findings in standalone triage and --report ([#239](https://github.com/kixel-ai/swole/pull/239))
- *(bench)* run an elevated swole's work unelevated through an ETW broker, and time on P-cores
- *(cache)* bound local task caches with a throttled 1 GiB LRU sweep ([#237](https://github.com/kixel-ai/swole/pull/237))
- *(bench)* count hardware events on Windows through an elevated ETW session

### Fixed

- [**breaking**] drop Linux-only diagnostics off Linux and lead stdout with the fingerprint ([#334](https://github.com/kixel-ai/swole/pull/334))
- *(runner)* scrub SWOLE_HEAP and every harness variable from a launch ([#333](https://github.com/kixel-ai/swole/pull/333))
- *(test)* resolve gated bench dependencies and bind cache records to plans
- *(test)* key unbuilt target manifests and honor workspace alias
- *(test)* order cross artifacts by host mtime and keep exhaustive test coverage
- *(test)* reserve self-executable observations for content opens
- *(test)* give the diagnostics fixture its own workspace
- *(sim)* name SwoleSim's hidden CPU features in warnings, reports and errors
- *(sim)* hide AVX-512, AVX10, AMX and APX from SwoleSim's guest cpuid; scope macOS-unused import
- *(perf)* read the untold windows record where perf is compiled
- *(compare)* need one row with every required feature, defer dependency features, lock exports
- *(etw)* version the swole windows record so an older base harness still pairs
- *(compare)* close the test helper's parens
- *(compare)* leave a benchmark cargo tree cannot settle to Cargo
- *(perf)* leave the swole windows record's shape to etw::windows
- *(etw)* mark a counted call threaded only for threads the harness was told started
- *(compare)* give cargo tree the build's target so host and target nodes stay apart
- *(compare)* read benchmark owners' features from cargo tree roots and its inverse
- *(test)* allow spaces in macOS preload paths and tighten interposer edges
- *(windows)* check only thread lifetimes in uncounted calls, and look for live threads at heap call edges
- *(windows)* label threaded only when another thread ran inside a sample
- restore macOS clippy and the in-checkout sim fixture on main
- *(inspect)* stop a throttled profile at once, flag one short of 20,000 samples, and count IBS ops with inverted counters
- *(compare)* read required-features from each owner's target root in cargo tree
- *(compare)* keep host-only features out and honor --benches beside a mixed --bench
- *(bench)* hash shard cargo args, name an exported head's tree, refuse extra shards
- *(test)* key watched directories' permissions in build-script trees
- *(compare)* unify required-features via cargo tree and resolve dependency edges
- *(bench)* refuse empty shards, check cargo args and profile failures on merge
- *(sim)* ignore umask-only permission bits in the shared pre-build cache
- *(etw)* label the edges' cost sampled, and name a paired base the gate skips
- *(etw)* gate Windows diagnoses on the edges' share, and keep doctor's schema
- *(etw)* deny the broker scratch's owner WRITE_DAC, and test every elevated token shape
- *(etw)* count from a terminal elevated through UAC consent
- *(sim)* patch rdtsc, rdtscp, rdrand, and rdseed to ud2 and emulate them in setup ([#232](https://github.com/kixel-ai/swole/pull/232))
- *(etw)* ask who owns the counters only once the host lists one to count
- *(etw)* report a token Windows refuses the session as denied, not elevated
- *(bench)* stabilize PMU group probing under contention ([#253](https://github.com/kixel-ai/swole/pull/253))
- *(doctor)* deny an unelevated Windows terminal's counters, and find Windows' both-ring counts
- *(etw)* count only a process the run started, and time across processor groups
- *(etw)* keep the broker's trace in an administrators-only directory, and count only the run's own processes
- *(bench)* [**breaking**] report AMD IBS dispatch samples per call ([#241](https://github.com/kixel-ai/swole/pull/241))
- *(test)* forward RUST_BACKTRACE and RUST_LOG through the Linux sandbox ([#236](https://github.com/kixel-ai/swole/pull/236))
- *(quick)* run each target from a per-run copy ([#219](https://github.com/kixel-ai/swole/pull/219))
- *(test)* honor the effective Cargo target directory in cache roots
- *(test)* cache rind's aws-lc sysgenid and proptest ancestor probes ([#238](https://github.com/kixel-ai/swole/pull/238))
- *(sim)* key the native listing on CPUID leaves every core shares ([#222](https://github.com/kixel-ai/swole/pull/222))
- *(bench)* back off throttled perf sampling; 8x pairing spins ([#220](https://github.com/kixel-ai/swole/pull/220))
- *(bench)* bound ETW worker counts at the caller's switch in
- *(bench)* answer the first review of Windows' ETW counts
- support Cargo 1.100 build directory layout ([#221](https://github.com/kixel-ai/swole/pull/221))
- unbreak macOS and Windows CI tests on main ([#218](https://github.com/kixel-ai/swole/pull/218))

### Other

- Collapse heap::Pass's staging knobs now that only bench runs a native heap pass ([#338](https://github.com/kixel-ai/swole/pull/338))
- [**breaking**] delete swole quick and its learned noise floors ([#331](https://github.com/kixel-ai/swole/pull/331))
- link cargo-swole's integration tests as one binary and skip the wrapper bins' test harnesses ([#332](https://github.com/kixel-ai/swole/pull/332))
- [**breaking**] remove Windows ETW broker and DLL injection, keep wall-clock bench ([#319](https://github.com/kixel-ai/swole/pull/319))
- *(bench)* [**breaking**] replace core leasing with a flock and A/A floors with a 2% interval verdict ([#324](https://github.com/kixel-ai/swole/pull/324))
- close out the swole test epic, documenting swole test and swole check ([#325](https://github.com/kixel-ai/swole/pull/325))
- [**breaking**] delete scaling curve fitting, swole bisect, and alloc_profile histograms ([#317](https://github.com/kixel-ai/swole/pull/317))
- document swole inspect --native ([#321](https://github.com/kixel-ai/swole/pull/321))
- Delete off-CPU tracefs tracing and bench cycles:pp function sampling ([#320](https://github.com/kixel-ai/swole/pull/320))
- Forward offline mode to cargo::probe_with_env's scratch check ([#322](https://github.com/kixel-ai/swole/pull/322))
- Normalize and resolve remapped ${cargo_registry} DWARF paths in inspect ([#323](https://github.com/kixel-ai/swole/pull/323))
- *(bench)* [**breaking**] delete bench build export/import and sharding flags ([#315](https://github.com/kixel-ai/swole/pull/315))
- Merge remote-tracking branch 'origin/main' into quest/m0/test/all-targets
- Merge remote-tracking branch 'origin/main' into quest/m0/test/fail-fast
- Merge remote-tracking branch 'origin/main' into quest/m0/test/all-targets
- Merge remote-tracking branch 'origin/main' into quest/m0/test/build-profile
- Merge remote-tracking branch 'origin/main' into quest/m0/ci-parallel-preloads
- *(cargo-swole)* run each preload rustc inside its scoped thread
- Merge remote-tracking branch 'origin/main' into quest/m0/test/build-profile
- Merge remote-tracking branch 'origin/main' into quest/m0/test/fail-fast
- *(build)* compile cargo-swole's preload libraries in parallel
- *(test)* document content-open trace records
- Merge remote-tracking branch 'origin/main' into quest/m1/native-inspect/amd-ibs
- Merge remote-tracking branch 'origin/main' into quest/m1/compare-side-features
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- *(compare)* say one root row must hold every required feature
- Merge remote-tracking branch 'origin/main' into quest/m1/native-inspect/amd-ibs
- Merge remote-tracking branch 'origin/main' into quest/m1/test/cache-target-dir
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- Merge remote-tracking branch 'origin/main' into quest/m1/compare-side-features
- Merge remote-tracking branch 'origin/main' into quest/m1/swole-sim/core
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- *(readme)* place the Nix runner beside the commands, and keep paired bench --out
- answer review round 1 of the README split
- Bump the sim build index past the umask fix's version, which this PR's tracked sources also change
- Treat a build script's OUT_DIR as generated in both spellings; size the finished test epic
- *(readme)* match the comparison table to CodSpeed's and gungraun's current docs
- Merge remote-tracking branch 'origin/main' into quest/m1/readme-ai-first
- Merge remote-tracking branch 'origin/main' into quest/m1/native-inspect/amd-ibs
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/thread-activity
- Merge remote-tracking branch 'origin/main' into quest/m1/swole-sim/core
- Version SwoleSim's shared result key so earlier branch entries cannot replay
- Merge origin/main into quest/m1/test/cache-target-dir
- Merge remote-tracking branch 'origin/main' into quest/m1/bench-sharding
- Merge remote-tracking branch 'origin/main' into quest/m1/test/macos-preload
- Merge remote-tracking branch 'origin/main' into quest/m1/compare-side-features
- Merge remote-tracking branch 'origin/main' into quest/m1/sim-cache-umask
- Merge remote-tracking branch 'origin/main' into quest/m1/sim-cache-umask
- Merge commit '69d720b07c627d1b771167f993559f2d0b28227a' into quest/m1/test/macos-preload
- *(inspect)* call 20,000 samples a target in the progress line and spike summary
- Verify guest file requests and identify libc by its exported symbol
- Keep reported function shares within total cycles
- Fix SwoleSim accounting, guest execution, and cache replay findings
- Add the opt-in SwoleSim translator and single-pass heap counts
- *(compare)* note the --benches exception to mixed --bench eligibility
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- Key only a dep-info rule's prerequisites, not the outputs it names
- split README into a landing page, reference, and agent workflow
- Make sim estimated cycles independent of CARGO_TARGET_DIR ([#227](https://github.com/kixel-ai/swole/pull/227))
- *(windows/counters)* one UAC-consent check waits on the maintainer, and a refused elevated token counts as unelevated
- *(etw)* allow the known loop one edge's count for each switch the CPU's contention adds
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- SwoleSim spike verdict, go for a built-in sim backend ([#252](https://github.com/kixel-ai/swole/pull/252))
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- *(etw)* name the broker's job check in its module doc
- Key source files in custom Cargo target directories
- match cached batches to the expanded fixture
- Merge remote-tracking branch 'origin/main' into quest/m1/test/cache-target-dir
- Make cached swole test batch membership independent of --jobs ([#243](https://github.com/kixel-ai/swole/pull/243))
- Merge remote-tracking branch 'origin/main' into quest/m1/test/cache-target-dir
- Record a fresh checkout's first swole test build ([#240](https://github.com/kixel-ai/swole/pull/240))
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- Include zero-tick samples in Unix bench user and system time spreads ([#231](https://github.com/kixel-ai/swole/pull/231))
- keep custom target fixtures in their own workspaces
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/counters
- Give swole test binary listing its own timeout floor ([#225](https://github.com/kixel-ai/swole/pull/225))
- Probe user namespaces under the test binary's own AppArmor confinement ([#228](https://github.com/kixel-ai/swole/pull/228))
- Make --time-warp clock steps independent of scheduling perturbations ([#234](https://github.com/kixel-ai/swole/pull/234))
- Cross-host exact sim result caching via mbx-cache ([#206](https://github.com/kixel-ai/swole/pull/206))

## [0.1.3](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.1.2...cargo-swole-v0.1.3) - 2026-12-05

### Added

- *(bench)* profile hot functions on standalone runs ([#188](https://github.com/kixel-ai/swole/pull/188))
- *(release)* attach prebuilt cargo-swole binaries ([#127](https://github.com/kixel-ai/swole/pull/127))

### Fixed

- *(sim)* reconcile allocation sites and report heap profiles ([#183](https://github.com/kixel-ai/swole/pull/183))

### Other

- record the native inspect (IBS/PEBS) spike ([#193](https://github.com/kixel-ai/swole/pull/193))

## [0.1.2](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.1.1...cargo-swole-v0.1.2) - 2026-12-05

### Added

- *(sim)* list harness benchmarks under Valgrind and report hidden CPU features ([#185](https://github.com/kixel-ai/swole/pull/185))
- *(bench)* count heap allocations on Windows through an injected DLL ([#194](https://github.com/kixel-ai/swole/pull/194))
- *(sim)* report and print each benchmark's hot functions and callers ([#184](https://github.com/kixel-ai/swole/pull/184))
- report swole bisect culprit attribution ([#186](https://github.com/kixel-ai/swole/pull/186))

### Fixed

- *(windows)* enumerate the process's own threads, not the host's ([#195](https://github.com/kixel-ai/swole/pull/195))
- *(sim)* stage every launch before parallel jobs fork ([#182](https://github.com/kixel-ai/swole/pull/182))
- *(test)* keep the lexical workspace prefix check beside the resolved one
- *(test)* drop a Nix shell's self-rpath reached through a link

## [0.1.1](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.1.0...cargo-swole-v0.1.1) - 2026-12-04

### Added

- *(test)* skip Cargo when a recorded build's packages still hold
- *(test)* trace a batch's workspace inputs in the test preload
- *(test)* cache passing batches locally and in mbx-cache
- *(bench)* time each comparison across four processes a side
- *(bench)* time each process from a fresh copy of its executable
- *(bench)* judge paired timing against A/A floors, padding each launch
- *(bench)* reuse validated base executables
- *(sim)* reuse an exact count across a compare's sides
- *(windows)* keep captures in a validated TEMP without a user profile
- *(report)* record each sweep's complexity class under scaling
- *(bench)* time benchmarks and report process usage on x86_64 Windows
- *(test)* isolate native Linux batches and enforce deterministic waits
- report the heap a case's setup holds (setup_bytes)

### Fixed

- *(deps)* keep PE support on object 0.41
- *(test)* stop resolving a fixture path at a component that is no directory, and probe before blocking user namespaces in the runner test
- *(test)* check every link a fixture path passes through, and miss on a failed probe before Cargo
- *(bench)* check held profile failures before removing their output, blaming saved builds only for the base's
- *(test)* close review round 3's cache gaps
- *(bench)* key floors by suite size, defer profile failures to the verdict, launch originals on Windows
- *(sim)* take CARGO_TARGET_TMPDIR from Cargo's reported profile paths
- *(test)* close review round 2's cache gaps
- *(test)* close review round 1's cache gaps
- *(sim)* keep the preload's cache sidecar at 1 MiB
- *(bench)* drop Times::moved, which profiling no longer reads
- *(bench)* key floors by fewest pairs, profile on the raw interval, inject nothing at 0
- *(sim)* treat Cargo's target tmpdir as scratch and settle round-4 findings
- *(bench)* validate saved search directories and merge main
- *(sim)* gate open-time identity checks to Unix so the Windows build compiles
- *(bench)* sample A/A like the comparison, and stop only on a judged change
- *(bench)* judge every paired change, from its lower interval, before profiling
- *(test)* drop a Nix shell's empty self-rpath from cached builds
- *(sim)* fail exact counts on unresolved opens again, even under the checkout
- *(bench)* preserve library lookup paths and co-located reports
- verify the metadata returned by setup path stats
- *(sim)* judge an unresolved open by its requested path, name relative-open aliases as a hash limit
- *(bench)* validate saved launches and compiler inputs
- *(bench)* keep Windows zero-tick samples in CPU-time ranges
- *(bench)* finish every process without a fold clippy reads as try_fold
- *(cli)* gate sim's Unix-only launch path off Windows
- *(harness)* leave out minor faults a macOS sample lost count of
- *(bench)* verify relocatable loaders and native discovery
- *(sim)* drop setup's own /proc/self/fd reopens again
- *(reuse)* revalidate each lookup and verify compare misses after checkout
- *(windows)* keep the TEMP fallback cache this account's alone
- *(windows)* leave out the kernel time share and fall back to the capture directory for the cache
- *(sim)* keep descriptor-opened fixtures by digest alone, stream each once a run
- *(bench)* validate native library discovery inputs
- *(sim)* verify descriptor-link opens by their file, skip capture in measured calls
- *(reuse)* verify descriptor identity and replay quota stats
- *(windows)* select --benchmarks by /-separated name and refuse names that differ only by separator
- *(bench)* tighten saved build validation and fallback
- *(sim)* link a symlinked program's target, and fail early on a noexec /tmp
- *(windows)* pair backslash-named base benchmarks and create scratch past MAX_PATH
- *(bench)* verify the path dependencies Cargo actually builds
- *(windows)* guard the profile, refuse a redirectable TEMP, and leave out CPUs busy
- *(sim)* launch through a hardlink or copy so /proc/self/maps is path-independent
- *(sim)* fail exact counts on fixtures unlinked before identification, keep non-UTF-8 paths distinct
- *(windows)* gate the Unix test runner's helpers
- *(test)* resolve the reuse fixture child before tracing
- *(test)* require Landlock ABI 2 and unregister io_uring by descriptor
- *(sim)* keep unnamed and unhashed opens path-only
- *(windows)* resolve the capture parent, match variables by any case, and leave out unresolved measures
- *(sim)* keep a cold compare's reason when neither side counted
- *(sim)* say when a miss reason is the other side's
- *(test)* log each runner of the chained-runner test to its own file
- *(report)* mark a sweep sampled only by the sides that fit
- *(windows)* gate main's Unix metadata observation
- *(sim)* launch counted executables through a constant-length symlink
- *(ci)* run supported tests on macOS ([#141](https://github.com/kixel-ai/swole/pull/141))
- *(reuse)* replay Rust quota probes across cgroup scopes ([#129](https://github.com/kixel-ai/swole/pull/129))
- report unfitted scaling sweeps ([#136](https://github.com/kixel-ai/swole/pull/136))
- *(reuse)* treat nonempty stat paths as pathname lookups
- *(bisect)* measure quick confirmation fresh ([#140](https://github.com/kixel-ai/swole/pull/140))
- *(bench)* compare timings only when timer kinds match ([#134](https://github.com/kixel-ai/swole/pull/134))
- *(reuse)* isolate and verify descriptor provenance
- *(windows)* keep captured launches under the user profile
- *(harness)* expand args only for the selected benchmark function ([#137](https://github.com/kixel-ai/swole/pull/137))
- *(windows)* secure captured launches and rebase paired benchmark paths
- fail measurements when a benchmark counter overflows ([#135](https://github.com/kixel-ai/swole/pull/135))
- *(sim)* preserve checkout-relative fixture aliases across invocations
- *(tests)* clean up bisect and scaling repositories on pass ([#138](https://github.com/kixel-ai/swole/pull/138))
- *(reuse)* check the target observed when the benchmark opened it
- *(sim)* identify fixture aliases using each job’s checkout, build and temporary roots
- *(sim)* bind fixture observations to their paths and measurement pass
- *(bench)* label paired exports with per-side fingerprints ([#132](https://github.com/kixel-ai/swole/pull/132))
- *(inspect)* report unpinned measured inputs ([#131](https://github.com/kixel-ai/swole/pull/131))
- preserve path provenance for descriptor metadata
- *(sim)* fingerprint external setup file contents
- validate allocation-pass inputs before reusing results ([#130](https://github.com/kixel-ai/swole/pull/130))
- account for descriptor-based stats in result reuse
- revalidate metadata and permission checks before reusing counts
- sample setups beside a live thread and reuse no sampled heap counts
- count an args case's builder box and sample setups that start threads
- spin the ring test until the kernel writes a ring's worth of samples
- spin the ring test long enough at the kernel's sample cap

### Other

- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into dependabot/cargo/cargo-133096a522
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- *(sim)* check CARGO_TARGET_TMPDIR's profile link wherever the build lives
- *(bench)* restore profile's doc comment to profile
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- *(deps)* bump the cargo group across 1 directory with 2 updates
- Merge remote-tracking branch 'origin/main' into HEAD
- give each reuse fixture its own target directory
- sort cargo-swole's target dependency tables
- give each reuse fixture its own target directory
- Merge remote-tracking branch 'origin/main' into quest/m1/test/mbx-cache
- format left_out
- Merge remote-tracking branch 'origin/main' into HEAD
- give each reuse test its own target directory
- Merge remote-tracking branch 'origin/main' into HEAD
- *(sim)* isolate fixture benchmark executables
- *(bench)* keep the base commit first in paired commands
- *(bench)* preserve fixture environment under macOS sandbox
- restore Cargo dependency order
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Fail a sim process that widens its affinity past one CPU
- Merge remote-tracking branch 'origin/main' into HEAD
- exercise directory statx invalidation across filesystems
- Merge remote-tracking branch 'origin/main' into fix/verify-metadata-statx
- check the rejected stat results from both setup passes
- *(cargo)* cover which rustflags source the path remap joins
- *(test)* map test binaries rather than reading them whole
- Pin each sim job to its worker's current CPU; split the affinity refusal
- fmt
- Pin sim counts to one CPU and normalize cgroup reads
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- pin sim counts to one CPU
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- *(bench)* format by_name
- Merge remote-tracking branch 'origin/main' into chore/refresh-pr-154
- Merge remote-tracking branch 'origin/main' into fix/windows-bench-name-collisions
- *(bench)* report native link inputs from a dependency
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge Linux test isolation from main
- rustfmt
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/build
- Merge main into metadata cache revalidation
- log each runner to its own file so parallel launches never interleave
- log each runner launch to its own file
- Merge remote-tracking branch 'origin/main' into quest/m1/test/sandbox-and-time
- Pin timed io_uring submissions with a task-local registered ring
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/build
- *(sim)* count argv[0]'s copy and the addresses after it the same from any checkout
- rustfmt
- Merge main into quest/m1/sim-external-file-contents
- Merge commit '0f904eb' into iterate/pr-128
- Observe the timeout result of combined io_uring submissions
- *(runner)* exercise fail-closed measurement paths ([#142](https://github.com/kixel-ai/swole/pull/142))
- Handle native test deadlines, shared scratch RNG and runtime files
- Merge remote-tracking branch 'origin/main' into quest/m1/test/sandbox-and-time
- Protect test workspace metadata with private read-only mounts
- Merge remote-tracking branch 'origin/main' into quest/m1/windows/build
- Merge remote-tracking branch 'origin/main' into quest/m1/sim-external-file-contents
- Merge remote-tracking branch 'origin/main' into quest/m1/test/sandbox-and-time
- Merge remote-tracking branch 'origin/main' into quest/m1/reuse-metadata
- *(bench)* pace the perf ring producer by reader progress ([#133](https://github.com/kixel-ai/swole/pull/133))
- *(test)* identify build-script preload sources for cargo-shear
- exercise seeded ordering and preserve Cargo’s compiler oracle under mbx
- Merge remote-tracking branch 'origin/main' into quest/m1/sim-external-file-contents
- *(trace)* use the preload readlink record format
- *(sim)* modify the write-only output after opening it
- Merge remote-tracking branch 'origin/main' into quest/m1/reuse-metadata
- Merge branch 'fix/ring-test-throttle' into feat/setup-bytes
- Merge branch 'fix/ring-test-throttle' into feat/setup-bytes
- First publish of swole, swole-macros, and cargo-swole to crates.io ([#92](https://github.com/kixel-ai/swole/pull/92))
