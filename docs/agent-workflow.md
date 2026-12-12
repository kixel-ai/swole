# Optimizing with swole: an agent playbook

Copy the block below into a repository's `AGENTS.md` (or `CLAUDE.md`) so a coding agent optimizes
with measurements rather than guesses. Every command is non-interactive, and every report is
plain Markdown on stdout or JSON on disk. [reference.md](reference.md) specifies each in full.

````markdown
## Performance work

Benchmarks are `#[bench]` functions run by `swole`. Measure before and after every change:

1. `swole doctor --json` once per host. `degraded` names each check that limits a mode; that
   check's entry in `checks` lists the commands that grant it under `fix`. Ask before running
   any that need root.
   Before editing, record the commit to compare against as `<base>` (`git rev-parse HEAD`), and
   reuse that SHA for every comparison below, even after committing the change.
2. `swole sim --report target/swole-before.json` to see where time goes. Read each benchmark's
   `functions` (hottest by self cost, with callers) and `findings` (ranked hints such as
   `alloc-churn`, `ll-misses`, `hot-code-bloat`).
3. `swole inspect <benchmark>` on the benchmark to improve: its hottest source lines and
   annotated disassembly. For code Valgrind cannot run (AVX-512 and the other features `sim`
   skips) or real cache and branch behavior, `swole inspect --native <benchmark>` samples it on
   the hardware with Intel PEBS or AMD IBS; it needs `perf_event_paranoid` at most 0 or
   `CAP_PERFMON`, and takes no `<base>`.
4. Edit the code.
5. `swole quick <base>` for a fast native check of the working tree against `<base>`. Trust a change only beyond its noise (`1.3× noise`), never
   `within noise`.
6. `swole sim <base>` before proposing the change: exact counts (or, marked `~`, sampled ones), the `likely cause` of each
   regression, and the functions and allocation sites that moved. `swole inspect <benchmark>
   <base>` diffs the hot code.
7. `swole bench <base> --report target/swole-bench.json` when the change targets wall-clock
   time or hardware effects `sim` cannot model (SIMD paths, threads, I/O). Read each
   benchmark's `change.verdict` (`unchanged`, `slower`, or `faster`) and its interval in the
   report, not the point estimate.

Report the `sim <base>` table in the PR. When a regression's commit is unknown, start from a clean
working tree and `git bisect run` a script that deletes `report.json`, runs `swole sim --benchmarks
<file> --allow-missing --report report.json`, and reads the measure that regressed:
`benchmarks.<name>.head.instructions`, or `benchmarks.<name>.head["estimated cycles"]` when only the
cycles moved, as a cache-locality change can. It exits 125 when the run fails, that key is missing, or the counts seen fall on both sides of the
cutoff; else 0 when they are all on the good side and 1 when all on the bad side. An exact count is
one `value`; a sampled one also has `lower` and `upper`, so judge it by those, never by `value`
alone.
````

## Why this order

- **`doctor` first.** `quick` needs perf counters and `sim` needs Valgrind; a host missing either
  fails loudly, and `doctor` says what to grant before a run spends its build.
- **`sim` to find, `quick` to iterate.** `sim` is exact and attributes cost to functions, but
  Valgrind runs 20 to 50 times slower than native. `quick` is native and judges each change by
  noise floors it learns on this host, so the inner loop stays seconds long.
- **`sim <base>` to confirm.** Its exact counts repeat bit for bit on any host sharing its
  fingerprint, so the number in the PR is the number CI gets. A `~` count is sampled, because
  other threads ran beside it: compare it by its spread.
- **`inspect --native` for what Valgrind misses.** Its shares are one run's and move with the
  host's load. On AMD they are shares of sampled latency, not cycles: they show where ops wait,
  and a dependent op shares the stall of the load before it.
- **`bench <base>` only when time is the point.** Wall clock moves with the host; `bench` pairs
  base and head samples to cancel that, and labels what it cannot.

## What to read in each output

| output | read | means |
|---|---|---|
| headline table | `change` | for `quick` and `sim`, instructions (and for `sim`, `cycles` when estimated cycles moved); for `bench`, time |
| headline table | `likely cause` | `memory-bound`, `branch mispredicts`, `more instructions`, `off-CPU`, … with the measures that show it |
| functions table | `(not in base)` | code the change added to the hot path |
| sites table | `demo::fields` → `…` | the workspace function whose allocations changed, and what it called |
| any value | `~` | sampled across runs because other threads ran: compare by spread, not as an exact count |
| `--report` | `findings` | standalone runs only: where to look first, with `severity` and `evidence` |
