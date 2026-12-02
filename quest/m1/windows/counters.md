# [L] Hardware counters in Windows bench through ETW

## Goal

Run elevated on Windows, `swole bench` counts each benchmark with the hardware counters Windows exposes (at least instructions retired, cycles, branch mispredictions, and cache misses, where the CPU has them), beside its wall-clock time, by the same rules as Linux: a count it cannot trust fails the run, and a count that other threads ran beside is labeled so. Unelevated, or where Windows exposes no counters, `bench` times by wall clock and process usage, printing why.

## Plan

Settled in [the epic](/quest/m1/windows/README.md): ETW PMC collection on context-switch events, needing an elevated process and no driver.

Start with a spike on this repository's maintainer host (Intel Core Ultra 7 260K, a hybrid CPU, with virtualization-based security on), and stop and ask the maintainer if any of these fails:

- `TraceQueryInformation(TraceProfileSourceListInfo)` lists the sources (`TotalCycles`, `InstructionRetired`, `BranchMispredictions`, `CacheMisses`, ...) with VBS on, and `TraceMaxPmcCounterQuery` says how many fit at once.
- A system-logger session (`EVENT_TRACE_SYSTEM_LOGGER_MODE`, not the single global NT Kernel Logger) with `TracePmcCounterListInfo` and `TracePmcEventListInfo` for the context-switch event delivers `EVENT_HEADER_EXT_TYPE_PMC_COUNTERS` values. These are per-CPU running counts, so a thread's count is the sum, over each span it ran, of the value at its switch-out minus the value at its switch-in.
- Second, independent check: a loop of known instruction count reads within a small tolerance of its expected count on both P-cores and E-cores. If the cores' PMUs disagree on an event, lease the benchmark to one core type with CPU sets (`SetProcessDefaultCpuSets`), as Linux's `bench` leases a core.

Then build it the way Linux's tiers work: probe once at setup, list in the run's capabilities which counters Windows granted, and pack counters into passes that fit the PMU so none shares it by turns. Fail the run on lost events (`EVENT_TRACE_PROPERTIES` reports buffers lost), on a benchmark thread whose switch-in or switch-out went unseen, and on a counter another session took over (`TracePmcCounterOwners`). Each of these failures gets a test that triggers it wherever triggering needs no PMU (the AGENTS.md exception covers the rest). The hosted Windows nightly runs elevated: let it run the counter tests where its VM exposes counters, and skip them, saying why, where it doesn't.

An elevated run needs the maintainer to approve a UAC prompt (for example Windows `sudo`, enabled under Settings → System → For developers); ask during the session rather than parking the quest.

## Hosts

- windows - needs ETW and an elevated process on a host with a PMU

## Required

- [Windows build](/quest/m1/windows/build.md) - a runner that builds and times on Windows
