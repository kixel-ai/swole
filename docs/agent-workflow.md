# Optimizing with swole: an agent playbook

Copy the block below into a repository's `AGENTS.md` (or `CLAUDE.md`) so a coding agent optimizes
with measurements rather than guesses. Every command is non-interactive, and every report is
plain Markdown on stdout or JSON on disk. [reference.md](reference.md) specifies each in full.

````markdown
## Performance work

Benchmarks are `#[bench]` functions run by `swole`. Measure before and after every change:

1. `swole doctor --json` once per host. Each check under `degraded` limits a mode; its `fix`
   lists the commands that grant it. Ask before running any that need root.
2. `swole sim --report target/swole-before.json` to see where time goes. Read each benchmark's
   `functions` (hottest by self cost, with callers) and `findings` (ranked hints such as
   `alloc-churn`, `ll-misses`, `quadratic-scaling`).
3. `swole inspect <benchmark>` on the benchmark to improve: its hottest source lines and
   annotated disassembly.
4. Edit the code.
5. `swole quick <base>` for a fast native check of the working tree against `<base>` (a commit,
   such as `HEAD` or `main`). Trust a change only beyond its noise (`1.3× noise`), never
   `within noise`.
6. `swole sim <base>` before proposing the change: exact counts, the `likely cause` of each
   regression, and the functions and allocation sites that moved. `swole inspect <benchmark>
   <base>` diffs the hot code.
7. `swole bench <base>` when the change targets wall-clock time or hardware effects `sim`
   cannot model (SIMD paths, threads, I/O). Read `verdict` and the 95% interval, not the point
   estimate.

Report the `sim <base>` table in the PR. When a regression's commit is unknown, `swole bisect
<good> <bad>` finds it.
````

## Why this order

- **`doctor` first.** `quick` needs perf counters and `sim` needs Valgrind; a host missing either
  fails loudly, and `doctor` says what to grant before a run spends its build.
- **`sim` to find, `quick` to iterate.** `sim` is exact and attributes cost to functions, but
  Valgrind runs 20 to 50 times slower than native. `quick` is native and judges each change by
  noise floors it learns on this host, so the inner loop stays seconds long.
- **`sim <base>` to confirm.** Its counts repeat bit for bit on any host sharing its
  fingerprint, so the number in the PR is the number CI gets.
- **`bench <base>` only when time is the point.** Wall clock moves with the host; `bench` pairs
  base and head samples to cancel that, and labels what it cannot.

## What to read in each output

| output | read | means |
|---|---|---|
| headline table | `change` | instructions (and for `sim`, `cycles` when estimated cycles moved) |
| headline table | `likely cause` | `memory-bound`, `branch mispredicts`, `more instructions`, `off-CPU`, … with the measures that show it |
| functions table | `(not in base)` | code the change added to the hot path |
| sites table | `demo::fields` → `…` | the workspace function whose allocations changed, and what it called |
| any value | `~` | sampled across runs because other threads ran: compare by spread, not as an exact count |
| `--report` | `findings` | standalone runs only: where to look first, with `severity` and `evidence` |
| `--report` | `scaling` | a sweep's complexity class, such as `O(n) → O(n²)` |
