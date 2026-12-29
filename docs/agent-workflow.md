# swole for coding agents

[`skills/swole/SKILL.md`](../skills/swole/SKILL.md) is the one playbook: installing swole, writing
`#[bench]` functions, the optimization loop, and reading the results. Give it to an agent either way:

- **As a skill**, loaded when a task calls for it:
  `npx skills add kixel-ai/swole --skill swole` (without `--skill`, it also offers the skills this
  repository's own contributors use).
- **From the CLI**, matching the installed version: `swole skill` prints the same file. Point your
  `AGENTS.md` or `CLAUDE.md` at it:

  ```markdown
  Before writing benchmarks or optimizing, run `swole skill` and follow it.
  ```

[reference.md](reference.md) is the full specification.

## Why this order

- **`doctor` first.** `sim` needs x86_64 Linux and skips a benchmark gated on a CPU feature
  SwoleSim hides, which `doctor` names; `bench` without perf access times by wall clock alone,
  saying so. `doctor` says what to grant before a run spends its build.
- **`sim` to find and iterate.** `sim` is exact and attributes cost to functions, so even a
  tiny change after an edit is real, and its table says where it came from.
- **`sim <base>` to confirm.** Its exact counts repeat bit for bit on any host sharing its
  fingerprint, so the number in the PR is the number CI gets. A `~` count is sampled, because
  other threads ran beside it: compare it by its spread.
- **`inspect --native` for what `sim` misses.** Its shares are one run's and move with the
  host's load. On AMD they are shares of sampled latency, not cycles: they show where ops wait,
  and a dependent op shares the stall of the load before it.
- **`bench <base>` only when time is the point.** Wall clock moves with the host; `bench` pairs
  base and head samples to cancel that, and labels what it cannot.

## Reading bench comparisons

In `bench` reports with `schema_version` 6, only `unchanged` puts the entire 95% interval
within ±2%. Treat `inconclusive` as an open question. For `unresolved`, read `change.reason`
before using any ratio. A `timer_changed` row has no ratio. Match the windows for
`mixed_window` and the work per call for `throughput_changed`, or compare like-unit rates.
For `short_per_call_window`, a tick (`clock_resolution_ns`) reaches 2% or the empty
clock bracket (`clock_overhead_ns`) reaches 10% of either per-call median. Increase the
work per call or use `sim`. Standalone runs warn at the same limit.

For `sim <base>`, an exact count beside a sampled count is compared as the interval `[value, value]`.
Reports use schema version 4. Sampled allocation churn has no interval, so its change is
`{"verdict":"unresolved","reason":"no_spread"}`. A benchmark whose `self_timed` scope differs
between sides is unresolved with `reason: "scope_changed"`, and one whose declared throughput
differs is unresolved with `reason: "throughput_changed"` for raw per-call measures. Same-unit
per-byte and per-item measures remain comparable across throughput amounts.
