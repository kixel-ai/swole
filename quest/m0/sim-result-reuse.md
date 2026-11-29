# [M] Reuse verified exact simulation results

## Goal

Plain `swole sim` reuses a previous exact count for a selected benchmark when the executable, inputs, and simulation fingerprint match. An identical rerun avoids the Callgrind invocation.

## Plan

- ✅ Reuse exact simulation results automatically. A selected benchmark whose count can vary takes fresh samples on each run, preserving its spread. Native quick samples are always fresh. This preserves the meaning of each mode's output.
- Validate executable and loaded code identity, launch options, the simulation fingerprint, and all inputs including untimed setup and runtime fixtures. Run the benchmark whenever equivalence or exactness cannot be established. Cache complete successful results only. Treat the two sides of a comparison independently and require all data requested by the caller, including attribution when applicable.
- Report reuse and fresh measurements alongside the selected scope. Preserve output and error semantics on a hit. Verify a warm exact hit against a fresh run, a miss on changed inputs or fingerprint, and fresh sampling for threaded cases. Measure Callgrind launches and end-to-end time on repeated runs.

## Related

- [Automatic benchmark selection](/quest/m0/diff-selection.md) - selects the benchmarks whose results are needed
- [Environment fingerprint](/quest/m0/env-fingerprint.md) - covers environment inputs to exact simulation
