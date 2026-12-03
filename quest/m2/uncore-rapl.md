# [M] L0 uncore memory/L3 bandwidth and RAPL energy in bench

## Goal

When the setup probe detects L0 `perf` access (`perf_event_paranoid <= 0` or `CAP_PERFMON`) and the dedicated single-socket host grants a whole-machine lease, `swole bench` collects socket-wide uncore L3 and memory-controller/data-fabric bandwidth plus RAPL package/core energy (joules per call), labeled as socket-wide timing-like measurements that include device I/O and DMA.

## Plan

Decided 2026-11-26 (maintainer, `/quest-run`, [kixel-ai/swole#6](https://github.com/kixel-ai/swole/pull/6)): ✅ require exclusive-cores, take a host-enforced whole-socket lease for the uncore/RAPL pass, and report bandwidth, L3 misses, and energy as socket-wide, timing-like measurements that include device I/O and DMA (rejected: also fail the pass unless the host keeps device traffic out, which no host setting can guarantee; report socket-wide readings on shared hosts without a lease, which other agents' traffic would swamp; drop uncore/RAPL).

Decided 2026-11-26 (maintainer, `/quest-plan`, splitting the former `quest/m0/deep-perf.md`): ✅ defer uncore/RAPL to m1 while keeping native attribution and off-CPU/futex contention in m0, since a whole-socket lease cannot run on shared dev machines or busy CI runners (rejected: keeping uncore/RAPL in m0; keeping `deep-perf` combined).

Decided 2026-12-02 (maintainer, /quest-run): ✅ defer until a dedicated single-socket bench host exists (rejected: designing the lease now; one socket of a multi-socket host; deleting the quest).

On a shared Core Ultra 7 270K Plus with `perf_event_paranoid=-1`, system-wide `perf stat` read package and core energy from `power/energy-pkg/` and `power/energy-cores/`, and controller traffic from `uncore_imc_free_running_0/data_read/` and `uncore_imc_free_running_0/data_write/`. These readings establish event access. Attribution to a benchmark still needs the whole-machine lease.

Recommendations for the implementer:

- For the L0 pass, require the dedicated host’s whole-machine lease and fail loudly if it cannot be acquired. A cooperative per-core lock in `/dev/shm/swole` cannot exclude unrelated workloads. Reject hosts with more than one package because moving a task between CPUs leaves its memory on the measured socket’s controllers.
- Probe `/sys/bus/event_source/devices/` for `power` / `power_core` (RAPL `energy-pkg`, `energy-cores` with their `*.scale` and `*.unit` sysfs files) and uncore memory/L3 PMUs (`amd_l3`, `amd_df`, `amd_umc_*` on AMD; `uncore_imc_*` on Intel), failing loudly if a probed sysfs event cannot open.
- Report energy in joules (or microjoules) per iteration, and memory bandwidth / L3 misses as socket-wide counts for the pass, labeled clearly as socket-wide measurements that include device traffic (timed like wall clock rather than trusted as exact counts).
- Verify on the dedicated single-socket Linux host while holding its lease that a memory-streaming benchmark moves DRAM bandwidth and energy cleanly.

## Hosts

- linux - L0 uncore memory/L3 PMUs and RAPL energy counters

## Waiting

- Maintainer (action): Provide a dedicated single-socket Linux benchmark host with a host-managed whole-machine lease. Verify that the host excludes unrelated workloads throughout a leased benchmark run.
