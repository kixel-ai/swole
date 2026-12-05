# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.4](https://github.com/kixel-ai/swole/compare/cargo-swole-v0.1.3...cargo-swole-v0.1.4) - 2026-12-05

### Other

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
