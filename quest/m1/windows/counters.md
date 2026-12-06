# [L] Hardware counters in Windows bench through ETW

## Goal

With an elevated ETW session on Windows, `swole bench` counts each benchmark's measured calls with the hardware counters Windows exposes (at least instructions retired, cycles, branch mispredictions, and cache misses, where the CPU has them), beside its wall-clock time, by the same rules as Linux: a count it cannot trust fails the run, and a count that other threads ran beside is labeled so. Cargo, build scripts, and benchmarks never run elevated. Without elevation, or where Windows exposes no counters, `bench` times by wall clock and process usage, printing why.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): ETW PMC collection, needing an elevated session and no driver, and only that session elevated.

Status: the spike passed on the maintainer's host, and [#244](https://github.com/kixel-ai/swole/pull/244) counts with `swole` elevated; running Cargo, build scripts, and benchmarks de-elevated, and its test, wait on the decisions under Waiting.

PMC values reach a trace only attached to the kernel events the session lists, and they are per-CPU running counts. Context switches alone don't bound a call: a 2 µs call usually starts and ends inside one quantum, so the delta between switches would also hold setup, the harness's loop, other calls, and interrupt work. A count needs an event at each edge of its window.

Start with a spike on this repository's maintainer host (Intel Core Ultra 7 260K, a hybrid CPU, with virtualization-based security on), and stop and ask the maintainer if any of these fails:

- `TraceQueryInformation(TraceProfileSourceListInfo)` lists the sources (`TotalCycles`, `InstructionRetired`, `BranchMispredictions`, `CacheMisses`, ...) with VBS on, and `TraceMaxPmcCounterQuery` says how many fit at once.
- A system-logger session (`EVENT_TRACE_SYSTEM_LOGGER_MODE`, not the single global NT Kernel Logger) with `TracePmcCounterListInfo` delivers `EVENT_HEADER_EXT_TYPE_PMC_COUNTERS` values on the events `TracePmcEventListInfo` lists.
- Window edges: the harness raises an event at each edge of a timed window that carries PMC values, such as the system-call entry and exit events around one cheap system call it makes there, filtered to the benchmark's thread. A window's count is the value at its closing edge minus the value at its opening edge, plus, for each context switch inside the window, the counts spent off the thread removed (the switch-out and switch-in values give them). Measure an empty window and report the edge events' own cost, rather than silently subtracting it.
- Second, independent check: a loop of known instruction count reads within a small tolerance of its expected count on both P-cores and E-cores. If the cores' PMUs disagree on an event, lease the benchmark to one core type with CPU sets (`SetProcessDefaultCpuSets`), as Linux's `bench` leases a core. Also verify worker-thread accounting ([kixel-ai/swole#100](https://github.com/kixel-ai/swole/issues/100)): exercise `crates/swole/benches/fixture.rs`'s `spawned` (worker started and joined inside one call) and `handed` (pre-existing worker) fixtures, confirm that increasing worker work increases reported instructions, and exercise a migration between logical CPUs while summing only each thread's on-CPU intervals inside the window.

Privilege (decided 2026-12-01, maintainer, `/quest-import`, [kixel-ai/swole#103](https://github.com/kixel-ai/swole/issues/103)): ✅ never auto-prompt UAC (rejected: auto-prompting UAC once on interactive terminals; adding an opt-in `--elevate` flag). This aligns `counters.md` with [the epic](/quest/m1/windows/README.md) and with Linux (where `swole` never invokes `sudo`):

- An ordinary unelevated `swole bench` (interactive or non-interactive) prints wall-clock time and process usage without prompting and explains why hardware counters were absent (e.g. run from an elevated terminal for ETW counters).
- When `swole` itself starts elevated, only the ETW session runs elevated: `swole` runs `cargo`, build scripts, and benchmarks under the session's linked unelevated token (`TokenLinkedToken`), or, where there is none (UAC off, as on hosted runners), under a restricted token with the Administrators group deny-only and its privileges dropped (`CreateRestrictedToken`). This covers every elevated `swole bench` and `swole list` launch, with or without counters: until it lands, they run Cargo and benchmarks with swole's own token (accepted for [kixel-ai/swole#125](https://github.com/kixel-ai/swole/pull/125)). A test checks a benchmark's token is not elevated.

Then build it the way Linux's tiers work: probe once at setup, list in the run's capabilities which counters Windows granted, and pack counters into passes that fit the PMU so none shares it by turns. Fail the run on lost events (the session reports lost buffers or events), on a window whose opening or closing edge went unseen, on a benchmark thread whose switch-in or switch-out inside a window went unseen, and on a counter another session took over (`TracePmcCounterOwners`). Each of these failures gets a test that triggers it wherever triggering needs no PMU (the AGENTS.md exception covers the rest). Cover a standard-user launch, a non-interactive unelevated launch, and an elevated launch with de-elevated children. The hosted `windows` job in `.github/workflows/check.yml` runs elevated: let it run the counter tests where its VM exposes counters, and skip them, saying why, where it doesn't.

The spike and counter tests need an elevated terminal: if an agent picks up this quest from an unelevated terminal, ask the maintainer to relaunch elevated during the session rather than parking the quest.

## Waiting

- Maintainer: How should an elevated `swole` run Cargo, build scripts, and benchmarks de-elevated, the part of this quest's privilege plan still open ([#103](https://github.com/kixel-ai/swole/issues/103))? Counters already work with `swole` elevated; until this lands, an elevated `swole` runs everything with its own token, as accepted for [#125](https://github.com/kixel-ai/swole/pull/125).
  - Broker split (Recommended) - the elevated `swole` only holds ETW sessions and relaunches itself de-elevated for the whole run, which asks it over a pipe to start and stop each pass's session; every other launch stays on `std::process::Command` unchanged
  - Per-launch tokens - `swole` stays elevated and starts each Cargo, build-script, and benchmark process with `CreateProcessAsUserW`, replacing `std::process::Command` at every launch site and its pipes
- Maintainer: Which token should the de-elevated run use? The plan names `TokenLinkedToken` first, but Windows hands an elevated process its linked token only at identification level, which no process can start under without `SeTcbPrivilege`, and the maintainer's elevated SSH session has none at all (error 1312).
  - Restricted token always (Recommended) - Administrators deny-only, privileges dropped, medium integrity; it needs no privilege to launch, works with UAC on or off, and ETW refuses it a session (verified: Access is denied)
  - Linked token where UAC split one, restricted otherwise - as the plan says, but launching under the linked token needs borrowing the interactive shell's token, and the restricted token still covers UAC off
- Maintainer: Should Windows `bench` time on the CPUs its ETW counts run on? Counting passes run on the probed performance cores (a hybrid host's P-cores), but timed and A/A children run wherever Windows schedules them, as swole leases a core on Linux alone; on Linux both run on the leased core. A review (codex, round 2 of [#244](https://github.com/kixel-ai/swole/pull/244)) kept this against a refutation: a thread pool can then time on E-cores while its counts and their diagnosis describe P-cores.
  - Follow-up quest (Recommended) - pin Windows timing to the performance cores whether or not swole runs elevated, in its own PR, so a time never depends on elevation and the change lands with its own timing evidence; this PR lands as is
  - Suppress here, then follow up - on a hybrid Windows host, keep counter-derived causes (such as `throttled`) out of a timed slowdown's diagnosis until timing shares the counts' CPUs, as the reviewer's round 3 proposes; the counts themselves still report
  - Pin here when counting - apply the probed CPU mask to timed and A/A children whenever ETW counts, starting them suspended to set affinity; timing then differs between elevated and unelevated runs
  - Accept - keep scheduler-placed timing beside P-core counts, the diagnosis citing counts from another core mix
- Maintainer (PC): Check a standard-user launch from a UAC-limited terminal, which an elevated SSH session cannot make: open an unelevated PowerShell, `cd` to a swole checkout, and run `cargo run --release --bin swole -- bench --benchmarks <file naming crates/swole/benches/fixture.rs::alone> -- -p swole --bench fixture`. Verify stderr says `elevated: no` and `no perf counters, since Windows lets only an elevated process start the ETW session that reads hardware counters (this terminal is not elevated)`, and the run still prints a time.

## Hosts

- windows - needs ETW and an elevated session on a host with a PMU

## Closes

- [#100](https://github.com/kixel-ai/swole/issues/100)
- [#103](https://github.com/kixel-ai/swole/issues/103)
