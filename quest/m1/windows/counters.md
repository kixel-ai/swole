# [L] Hardware counters in Windows bench through ETW

## Goal

With an elevated ETW session on Windows, `swole bench` counts each benchmark's measured calls with the hardware counters Windows exposes (at least instructions retired, cycles, branch mispredictions, and cache misses, where the CPU has them), beside its wall-clock time, by the same rules as Linux: a count it cannot trust fails the run, and a count that other threads ran beside is labeled so. Cargo, build scripts, and benchmarks never run elevated. Without elevation, or where Windows exposes no counters, `bench` times by wall clock and process usage, printing why.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): ETW PMC collection, needing an elevated session and no driver, and only that session elevated.

Status: [#244](https://github.com/kixel-ai/swole/pull/244) counts with `swole` elevated through a broker, runs Cargo, build scripts, and benchmarks unelevated, and times on a hybrid host's performance cores; what remains is the maintainer's console checks under Waiting.

PMC values reach a trace only attached to the kernel events the session lists, and they are per-CPU running counts. Context switches alone don't bound a call: a 2 µs call usually starts and ends inside one quantum, so the delta between switches would also hold setup, the harness's loop, other calls, and interrupt work. A count needs an event at each edge of its window.

Start with a spike on this repository's maintainer host (Intel Core Ultra 7 260K, a hybrid CPU, with virtualization-based security on), and stop and ask the maintainer if any of these fails:

- `TraceQueryInformation(TraceProfileSourceListInfo)` lists the sources (`TotalCycles`, `InstructionRetired`, `BranchMispredictions`, `CacheMisses`, ...) with VBS on, and `TraceMaxPmcCounterQuery` says how many fit at once.
- A system-logger session (`EVENT_TRACE_SYSTEM_LOGGER_MODE`, not the single global NT Kernel Logger) with `TracePmcCounterListInfo` delivers `EVENT_HEADER_EXT_TYPE_PMC_COUNTERS` values on the events `TracePmcEventListInfo` lists.
- Window edges: the harness raises an event at each edge of a timed window that carries PMC values, such as the system-call entry and exit events around one cheap system call it makes there, filtered to the benchmark's thread. A window's count is the value at its closing edge minus the value at its opening edge, plus, for each context switch inside the window, the counts spent off the thread removed (the switch-out and switch-in values give them). Measure an empty window and report the edge events' own cost, rather than silently subtracting it.
- Second, independent check: a loop of known instruction count reads within a small tolerance of its expected count on both P-cores and E-cores. If the cores' PMUs disagree on an event, lease the benchmark to one core type with CPU sets (`SetProcessDefaultCpuSets`), as Linux's `bench` leases a core. Also verify worker-thread accounting ([kixel-ai/swole#100](https://github.com/kixel-ai/swole/issues/100)): exercise `crates/swole/benches/fixture.rs`'s `spawned` (worker started and joined inside one call) and `handed` (pre-existing worker) fixtures, confirm that increasing worker work increases reported instructions, and exercise a migration between logical CPUs while summing only each thread's on-CPU intervals inside the window.

Privilege (decided 2026-12-01, maintainer, `/quest-import`, [kixel-ai/swole#103](https://github.com/kixel-ai/swole/issues/103)): ✅ never auto-prompt UAC (rejected: auto-prompting UAC once on interactive terminals; adding an opt-in `--elevate` flag). This aligns `counters.md` with [the epic](/quest/m1/windows/README.md) and with Linux (where `swole` never invokes `sudo`):

- An ordinary unelevated `swole bench` (interactive or non-interactive) prints wall-clock time and process usage without prompting and explains why hardware counters were absent (e.g. run from an elevated terminal for ETW counters).
- When `swole` itself starts elevated, only the ETW session runs elevated. Decided 2026-12-06 (maintainer, after `/quest-advice`, [#244](https://github.com/kixel-ai/swole/pull/244#issuecomment-7462079185)): ✅ a broker split: the elevated process holds only ETW sessions behind a Probe/Start/Stop/Abort protocol over anonymous pipes, its traces in its own scratch directory and no path taken from the child, and relaunches swole unelevated for every command, `bench` and `list` among them; the child marks its pipe handles uninheritable at startup, and the broker stops its session on pipe EOF or Ctrl-C (rejected: a per-launch token at each launch site). ✅ Always a restricted token: `CreateRestrictedToken` with `LUA_TOKEN | DISABLE_MAX_PRIVILEGE`, Administrators deny-only, and medium integrity (rejected: `TokenLinkedToken`, which an elevated process gets only at identification level). ✅ On a hybrid host, timed, A/A, allocation, and counting passes all run on the performance cores, elevated or not (rejected: landing first with counter diagnoses suppressed on hybrid hosts; a prerequisite PR for de-elevation and pinning). A test checks an elevated launch's build scripts and benchmarks are not elevated and are refused a session.

Then build it the way Linux's tiers work: probe once at setup, list in the run's capabilities which counters Windows granted, and pack counters into passes that fit the PMU so none shares it by turns. Fail the run on lost events (the session reports lost buffers or events), on a window whose opening or closing edge went unseen, on a benchmark thread whose switch-in or switch-out inside a window went unseen, and on a counter another session took over (`TracePmcCounterOwners`). Each of these failures gets a test that triggers it wherever triggering needs no PMU (the AGENTS.md exception covers the rest). Cover a standard-user launch, a non-interactive unelevated launch, and an elevated launch with de-elevated children. The hosted `windows` job in `.github/workflows/check.yml` runs elevated: let it run the counter tests where its VM exposes counters, and skip them, saying why, where it doesn't.

The spike and counter tests need an elevated terminal: if an agent picks up this quest from an unelevated terminal, ask the maintainer to relaunch elevated during the session rather than parking the quest.

## Waiting

- Maintainer (PC): Check a standard-user launch from a UAC-limited terminal, which an elevated SSH session cannot make: open an unelevated PowerShell, `cd` to a swole checkout, and run `cargo run --release --bin swole -- bench --benchmarks <file naming crates/swole/benches/fixture.rs::alone> -- -p swole --bench fixture`. Verify stderr says `elevated: no` and `no perf counters, since Windows lets only an elevated process start the ETW session that reads hardware counters (this terminal is not elevated)`, and the run still prints a time.
- Maintainer (PC): Check that Ctrl-C stops an elevated run's ETW session, which needs an interactive console an SSH session lacks: in an elevated PowerShell in a swole checkout, start `cargo run --release --bin swole -- bench -- -p swole --bench fixture`, press Ctrl-C after its first `swole: [1/` progress line, and verify the prompt returns only once the run exits, and `logman query -ets` then lists no `swole` session.
- Maintainer: `tests/etw.rs::counts_hardware_events_and_the_workers_of_each_call` asserts `fixture.rs::alone` leaves `threaded` out. On the Windows host under other agents' build load, the harness's live-thread snapshot (main's `crates/swole/src/windows.rs`, unchanged here) sees a thread `ntdll.dll` starts after its baseline, labels `alone` threaded, and the test fails. It passed on a quiet host at this PR's last three heads, and failed in four of five loaded runs at both the pre- and post-merge heads ([#257](https://github.com/kixel-ai/swole/issues/257)). The label errs safe, and the hosted `windows` job's VM likely lacks counters, so the test skips there.
  - Land as is and fix the harness under #257 (Recommended) - keeps the assertion that catches the false label, and the harness fix needs its own design choice.
  - Fix the harness's Windows thread snapshot in this PR - widens a large security-sensitive PR into the harness, which every consumer depends on.
  - Drop the `alone` assertion - stops the failure by testing less.
- Maintainer: Review round 5 on the merge with origin/main stopped at `next decide` with two medium findings from codex, where main's new code meets Windows' ETW counters. (1) `swole doctor` and `bench --report`'s `capabilities` mark an unelevated Windows terminal's `bench_counters` and `perf_kernel` `unsupported` with no fix, since `doctor::uncounted` knows only Linux's `perf_event_paranoid`, so no `hint:` line prints; an elevated swole also reports `cap_perfmon: true`, as Windows keeps elevation in `Host::perfmon`. (2) Standalone findings (`diagnose.rs`, from [#239](https://github.com/kixel-ai/swole/pull/239)) look up only `LLC MPKI:u`, `:u` branch misses, and `:u` IPC, so Windows' `:uk` counters never raise `ll-misses` and the like. Claude, the second reviewer, found the first as a note and the second not at all.
  - Fix both as the reviewers recommend (Recommended) - mark an unelevated Windows probe `denied` with "run swole from an elevated terminal" and keep elevation out of `cap_perfmon`, and pick the ring with the existing `user(measures)` in the standalone lookups; both are small.
  - Accept them - land now and file follow-ups, leaving Windows' capability report and standalone findings incomplete.
  - Run `/quest-advice` - a fresh look before more review rounds.

## Hosts

- windows - needs ETW and an elevated session on a host with a PMU

## Closes

- [#100](https://github.com/kixel-ai/swole/issues/100)
- [#103](https://github.com/kixel-ai/swole/issues/103)
