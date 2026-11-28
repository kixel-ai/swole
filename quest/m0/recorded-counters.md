# [L] Counts a benchmark records itself

## Goal

A benchmark reports named counts of its own, such as how many worker turns a call took, through a small harness API, and swole carries them through the tables, `--report`, `--out`'s `metrics.json`, and `<base>` compares in `sim`, `quick`, and `bench`. The counter is named in code and needs no config key. Misuse fails the run naming the counter: two counters of one name, a count added while no call is being measured, or a name a measure of swole's already takes.

The first consumer is moq-uring's `worker_request_reply` bench, in its `worker_turns` target, which counts each round's turns, passes, ring enters, and received datagrams; since moq's move from Criterion to swole ([moq-dev/moq#9854](https://github.com/moq-dev/moq/pull/9854)) it prints them to stderr, which swole captures, so they reach no terminal or report.

## Plan

Decided 2026-11-28 (maintainer, `/quest-run`): ✅ plan this beside [the heap a call still holds](/quest/m0/retained-bytes.md) (rejected: a `swole::untimed` region inside a call, which only moq-json `window::push` wanted and which `sim` cannot exclude exactly).

Recommendations for the implementer:

- A counter is a static the benchmark declares, `static TURNS: swole::Counter = swole::Counter::new("worker_turns");`, and adds to inside its call, `TURNS.add(n)`. `Counter::new` is a `const fn` that rejects a name outside `[a-z0-9_]` at compile time, so the name fits a record line and a series name. Each holds an atomic count and a link the harness threads it onto at its first add, so recording allocates nothing (keeping the allocation pass's counts clean) and takes no dependency. A free function taking the name, `swole::count("worker_turns", n)`, was considered: it looks the name up on every add and cannot tell two counters of one name apart.
- Misuse is a sticky error the harness reports after the case, failing it, rather than a panic, which a worker thread's runtime could swallow: a second counter of a name already registered, and an add while no window is open (in setup, a `before` or `after` step, between samples, or from a thread that outlived the call). A count a worker makes is best gathered by the call itself, as `worker_request_reply` already reads its worker's stats before and after each round. The runner fails a counter that shares a name with any measure it reports, so the bare name reads as swole's own series do (`worker_turns (<fingerprint>)`) and a later swole measure that collides fails loudly instead of merging two series.
- The harness prints each registered counter's value per window on a new line, such as `swole recorded <value> <counter> <name>`, a counter the window never added to as zero. A counter registers at its first add, so a counter added only on some path can be missing from earlier samples or from some of a sampled benchmark's runs: the runner counts it as zero in each sample or run of that benchmark, on that side, that lacks it, rather than dropping them, which would bias the median. A runner then reads a harness that predates this as having no recorded counts, and one that predates it ignores the line.
- `sim` reads them from the Callgrind run's output. An add's few instructions count in `Ir` as any of the benchmark's code does, the same on both sides of a compare. A call alone repeats exactly under the preload, so its recorded counts are exact; one beside another thread runs five times and reports the median and spread (`~`), as its instructions do. They enter no fingerprint: they are the benchmark's output, as its instructions are.
- `quick` reads them from its counting call, threaded calls likewise sampled; the allocation pass ignores them.
- `bench` reads them from its timed samples, each sample's total over its calls (or a self-timed benchmark's iterations) divided by them, so each side has one value per sample. A paired run pairs them as it pairs times: the change is the median of each pair's head-over-base ratio with the order-statistic 95% interval, and when a base sample is zero, the change of the medians with no interval. Native counts can move, so `bench` labels them with their interval and never as exact. An add's cost lands in the time, equally on both sides; adding once per call keeps it a few nanoseconds. Counter passes ignore them.
- Divide each by a declared `bytes` or `items`, as other counts are; unit `count`.
- Document the API in `crates/swole/README.md` and the record line beside the harness's others.

Verify on the built `swole`:

- Harness unit tests: a duplicate name, an add during setup, a step, and between samples, and an add from a thread after the call each fail their case naming the counter; a name outside `[a-z0-9_]` fails to compile.
- A fixture target with a deterministic counter and a threaded one, run through the built `swole`: `sim` twice, from two checkouts at different paths, gives identical exact values and a spread for the threaded one; `quick` and `bench` report them in the table, `--report`, and `--out`; `swole bench HEAD` (an A/A) and `swole sim <base>` show their change; a `<base>` whose harness predates this reads as having none.
- On moq, with swole patched in: `worker_request_reply` records `turns`, `passes`, `enters`, and `rx_datagrams` instead of printing them, and `swole bench -- -p moq-uring --bench worker_turns` on a Linux host with io_uring reports each per call, matching what the stderr lines printed for the same rounds.
- `swole bench` on macOS (mini over SSH) reports a fixture's counters.

## Hosts

- linux - `sim` and `quick` run only there, and moq-uring needs io_uring
- macos - `bench` runs the harness there, so the API must build and record on it

## Related

- [Report the heap a call still holds when it returns](/quest/m0/retained-bytes.md) - the other measure moq's move from Criterion lost
