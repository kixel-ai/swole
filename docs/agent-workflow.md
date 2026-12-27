# Optimizing with swole: an agent playbook

Copy the block below into a repository's `AGENTS.md` (or `CLAUDE.md`) so a coding agent optimizes
with measurements rather than guesses. Every command is non-interactive. Add `--json` to
`sim`, `bench`, `inspect`, `list`, or `doctor` to read one object from stdout. Use `--report <file>`
on `sim` and `bench` to keep a JSON artifact alongside Markdown logs. [reference.md](reference.md#output)
specifies the formats.

````markdown
## Performance work

Benchmarks are `#[bench]` functions run by `swole`. Use `#[bench(setup = make, each = prepare)]`
for a fresh input that borrows from long-lived state. Take it by reference to exclude both
preparation and drop from the measurement. Use `#[bench(self_timed)]` only for your own clock,
consume every `swole::Iterations` index (including all worker shares from `split`), and return
the total nonzero duration. Measure before and after every change:

1. `swole doctor --json` once per host. `degraded` names each check that limits a mode; that
   check's entry in `checks` lists the commands that grant it under `fix`. Ask before running
   any that need root.
   Before editing, record the commit to compare against as `<base>` (`git rev-parse HEAD`), and
   reuse that SHA for every comparison below, even after committing the change.
2. `swole sim --report target/swole-before.json` to see where time goes. Read each benchmark's
   `functions` (hottest by self cost, with callers) and `findings` (ranked hints such as
   `alloc-churn`, `ll-misses`, `hot-code-bloat`).
3. `swole inspect <benchmark>` on the benchmark to improve: its hottest source lines and
   annotated disassembly. For code `sim` cannot run (AVX-512 and the other features SwoleSim
   hides) or real cache and branch behavior, `swole inspect --native <benchmark>` samples it on
   the hardware with Intel PEBS or AMD IBS; it needs `perf_event_paranoid` at most 0 or
   `CAP_PERFMON`, and takes no `<base>`.
4. Edit the code.
   For a focused iteration, preview names with `swole list --filter benches/encode.rs::`
   and run `swole sim <base> --filter benches/encode.rs::`. Repeat `--filter` to include
   more substrings. Each must match on at least one side. A file prefix lets swole
   narrow Cargo's build when dependency features stay the same.
5. `swole sim <base>` after each edit and before proposing the change: exact counts (or, marked `~`, sampled ones), the `likely cause` of each
   regression, and the functions and allocation sites that moved. `swole inspect <benchmark>
   <base>` diffs the hot code.
6. `swole bench <base> --report target/swole-bench.json` when the change targets wall-clock
   time or hardware effects `sim` cannot model (SIMD paths, threads, I/O). Read each
   benchmark's `change.verdict` (`unchanged`, `slower`, `faster`, or `unresolved`) and its interval
   in the report. An `unchanged` verdict with an interval crossing either 2% cutoff is
   inconclusive. For `unresolved`, inspect `change.reason` (`mixed_window` or
   `short_per_call_window`) and `windows`. When identical sources time apart on Unix, compare the
   two `executable_blake3` digests to check whether the builds produced identical files.

Report the `sim <base>` table in the PR. For an exact selection, pipe one full name per line
to `swole sim --benchmarks -` or save that list in a file. When a regression's commit is unknown, start from a clean
working tree and `git bisect run` a script that deletes `report.json`, runs `swole sim --benchmarks
<file> --allow-missing --report report.json`, and reads the measure that regressed:
`benchmarks.<name>.head.instructions`, or `benchmarks.<name>.head["estimated cycles"]` when only the
cycles moved, as a cache-locality change can. It exits 125 when the run fails, that key is missing, or the counts seen fall on both sides of the
cutoff; else 0 when they are all on the good side and 1 when all on the bad side. An exact count is
one `value`; a sampled one also has `lower` and `upper`, so judge it by those, never by `value`
alone.
````

## Why this order

- **`doctor` first.** `sim` needs x86_64 Linux and skips a benchmark gated on a CPU feature
  SwoleSim hides, which `doctor` names; `bench` without perf access times by wall clock alone,
  saying so. `doctor` says what to grant before a run
  spends its build.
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

## What to read in each output

| output | read | means |
|---|---|---|
| standalone `sim`'s headline table | `estimated cycles` | the cost it ranks benchmarks and hot functions by, beside `instructions` |
| headline table | `change` | for `sim`, instructions (and `cycles` when estimated cycles moved); for `bench`, time |
| headline table | `likely cause` | `memory-bound`, `branch mispredicts`, `more instructions`, `off-CPU`, … with the measures that show it |
| functions table | `(not in base)` | code the change added to the hot path |
| sites table | `demo::fields` → `…` | the workspace function whose allocations changed, and what it called |
| any value | `~` | sampled across runs because other threads ran: compare by spread, not as an exact count |
| `sim --report` | `self_timed: true` | counts the whole call, including work outside its own timer. Single-threaded comparisons remain exact. Use `each` to narrow the window and enable `inspect --native`. |
| `--report` | `findings` | standalone runs only: where to look first, with `severity` and `evidence` |
