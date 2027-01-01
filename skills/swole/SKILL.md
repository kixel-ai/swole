---
name: swole
description: Write, run, and compare Rust benchmarks with swole. Use when optimizing Rust code, writing or reviewing `#[bench]` functions, checking a change for a performance regression, or migrating from Criterion or Divan.
---

# swole

One `#[bench]` function, measured two ways from the same build:

- `swole sim` counts instructions and estimates cycles in a simulator. Exact counts repeat bit for bit on hosts that
  share its fingerprint, so any change is real. Iterate and gate merges with it. It and `swole inspect` need x86_64
  or aarch64 Linux with glibc; elsewhere, only `bench` measures.
- `swole bench` times real hardware (Linux, macOS, Windows). Use it for wall-clock claims, SIMD, threads, and I/O.

Every command is non-interactive. `swole <command> --help` lists its options.

## Install

```bash
cargo binstall cargo-swole           # the runner, prebuilt
cargo install --locked cargo-swole   # or from source
cargo add --dev swole                # the harness, in the crate with the benchmarks
swole doctor --json                  # what this host can measure
```

In `doctor`'s output, `degraded` names each check that limits a mode, and that check's entry in `checks` lists the
commands that grant it under `fix`. Ask the user before running any that need root.

If the runner and harness versions are incompatible, the error names the one to upgrade.

## Write a benchmark

```toml
# Cargo.toml
[[bench]]
name = "codec"
harness = false
```

```rust
// benches/codec.rs
use std::time::{Duration, Instant};

use swole::{Counter, Iterations, Peak, bench, black_box};

// Return the result so the optimizer keeps the work.
#[bench(args = [16, 4096], setup = |n| vec![1_u8; n], bytes = |n| n)]
fn sum(data: &[u8]) -> u64 {
    data.iter().map(|&byte| u64::from(byte)).sum()
}

// `before` and `after` run around each call, unmeasured.
#[bench(setup = || Vec::with_capacity(64), before = |buffer| buffer.clear(), bytes = 7)]
fn append(buffer: &mut Vec<u8>) {
    buffer.extend_from_slice(black_box(b"payload"));
}

// `setup` runs once, and `each` borrows from it to prepare every call's input.
fn words() -> Vec<String> {
    vec!["swole".to_owned(); 100]
}

fn iter(words: &[String]) -> std::slice::Iter<'_, String> {
    words.iter()
}

#[bench(setup = words, each = iter, items = 100)]
fn lengths(words: &mut std::slice::Iter<'_, String>) -> usize {
    words.map(|word| word.len()).sum()
}

// When only the fixture knows its size, setup returns the count beside it.
fn odds() -> swole::WithThroughput<Vec<u32>> {
    let odds: Vec<u32> = (0..100).filter(|n| n % 2 == 1).collect();
    let count = odds.len();
    swole::with_items(odds, count)
}

#[bench(setup = odds)]
fn max(odds: &[u32]) -> Option<u32> {
    odds.iter().copied().max()
}

// Your own counts, reported beside swole's.
static CHUNKS: Counter = Counter::new("chunks");
static LARGEST: Peak = Peak::new("largest").in_bytes();

#[bench(setup = || vec![0_u8; 1000])]
fn chunk(data: &[u8]) -> usize {
    let chunks = black_box(data).chunks(300);
    CHUNKS.add(chunks.len() as u64);
    LARGEST.record(300);
    chunks.map(|chunk| chunk.len()).sum()
}

// Your own clock: run every iteration and return their total time.
#[bench(self_timed)]
fn busy(iterations: Iterations) -> Duration {
    let start = Instant::now();
    for i in iterations {
        black_box(black_box(i) * 3);
    }
    start.elapsed()
}

fn main() {
    swole::main();
}
```

A benchmark is a synchronous, non-generic function with at most one input:

| attribute | does |
|---|---|
| `args = <iterable>` | one case per item, named `sum[16]`; without `setup`, the item is the input |
| `setup = <fn>` | builds the input, from the arg if there is one: once if taken by `&` or `&mut`, before every call if by value |
| `each = <fn>` | with `setup`, derives a fresh input from it before every call; not with `before`, `after`, or `self_timed` |
| `before`, `after = <fn>` | an unmeasured step around each call, on a borrowed input |
| `bytes`, `items = <n or fn of the arg>` | throughput; or return `swole::with_bytes(value, n)` or `with_items(value, n)` from `setup`, never both |
| `self_timed` | takes `Iterations` last and returns the total nonzero `Duration`; `split(workers)` shares the indices, and all must be consumed |

- Dropping a by-value input inside the function counts. Take it by `&mut` through `each`, or return it, to leave its
  drop out.
- `black_box` constant inputs and unused intermediate results. `sim` rejects bodies that compile to nothing or fold to
  returning a constant. Partial optimization inside real work still requires `black_box`.
- Read files and environment variables in `setup`: a `sim` call that reads them fails.
- For async code, build the runtime in `setup` and call `runtime.block_on(..)` in the benchmark. Use
  `tokio::runtime::Builder::new_current_thread()`: other threads make `sim` counts sampled instead of exact.
- Use `Counter::new` with `.add(n)` for sums and `Peak::new` with `.record(n)` for maxima. Label units with `.in_ns()` or `.in_bytes()`.
- Share one module-level static per name. Keep its unit and aggregation consistent across the suite and matching benchmarks in comparisons. Rename the metric if either changes.
- Names are `<file>::<module>::<function>[<arg>]`, such as `benches/codec.rs::sum[16]` at the crate root.

`swole sim --program '<command>'` counts an external program, such as a Rust or C binary, that brackets its
benchmarks with Callgrind's client requests. `--build '<command>'` builds it first. Use native `swole bench`
for multi-language runtimes, real I/O, or unsupported kernel calls.

### Migrate from Criterion or Divan

Convert a target at a time; swole names and skips a target still on Criterion. Keep `harness = false` and make `main`
call `swole::main()`.

| Criterion | Divan | swole |
|---|---|---|
| `bench_function`, `iter` | `#[divan::bench]` | `#[bench]` returning the result |
| `bench_with_input`, `BenchmarkId` | `args = [..]` | `args = [..]`, with `setup` to build the input |
| `iter_batched` | `with_inputs(..).bench_values(..)` | `setup`, taken by value |
| `iter_batched_ref` | `with_inputs(..).bench_refs(..)` | `setup` with `each`, taken by `&mut` |
| `iter_custom` | | `self_timed` |
| `Throughput::Bytes`, `Elements` | `BytesCount`, `ItemsCount` | `bytes`, `items` |
| `criterion_group!`, `criterion_main!` | `divan::main()` | `swole::main()` |
| generic helper | `types`, `consts` | one plain function per type |

Delete sample sizes, warm-up, and measurement times: swole chooses them.

## Optimize

1. Record the base before editing, and compare with that SHA throughout, even after committing: `git rev-parse HEAD`.
2. Find where time goes: `swole sim --report target/swole-before.json`. Read each benchmark's `functions` (hottest
   first, with callers) and `findings` (ranked hints, such as `alloc-churn` or `ll-misses`).
3. Read the hot code: `swole inspect <benchmark>` prints its hottest lines and annotated assembly.
4. Edit, then `swole sim <base>`. It prints each change, a regression's likely cause, and the functions and allocation
   sites that moved. `swole inspect <benchmark> <base>` diffs the assembly.
5. Repeat 3 and 4, then run the whole suite's `swole sim <base>` and put its table in the PR.
6. If the claim is about time, or `sim` cannot model the change, run `swole bench <base>`.

`<base>` is any commit, and the other side is the working tree, uncommitted changes included.

Narrow a run to keep it fast:

```bash
swole list --filter codec.rs::                    # preview the names, measuring nothing
swole sim main --filter sum --filter lengths      # names containing any of these
swole sim main --benchmarks names.txt             # exact names, one per line; - reads stdin
swole sim main -p my-crate --bench codec --features simd
swole sim -- --locked                             # Cargo's other flags go after --
```

`sim` exposes AVX-512 when the host supports it. It hides CPU features it cannot run, such as AMX, and on aarch64 every
feature past Armv8.0-A and its crypto extensions (AES, PMULL, SHA-1, and SHA-256), such as LSE atomics, SHA-512, and SVE. Code that detects them at run time counts its fallback, a
benchmark listed only where they exist is skipped with a warning (selected by name, it fails), and code built to
require them fails. Time those with `bench`, or on x86_64 Linux sample them on real hardware with `swole inspect --native <benchmark>`,
which takes no `<base>` and needs `perf_event_paranoid` at most 0 or `CAP_PERFMON`.

## Read the results

`sim`, `bench`, `inspect`, `list`, and `doctor` take `--json` for one object on stdout. `sim` and `bench` also take
`--report <file>` to save it and keep the Markdown tables:

```bash
swole sim --json | jq '.benchmarks | map_values(.head.instructions)'
swole sim main --json | jq '.benchmarks | map_values(.change.instructions)'
swole bench main --json | jq '.benchmarks | map_values(.change)'
```

- **Exact counts** carry no `~`. Any difference between comparable exact `sim` counts is real.
- **Sampled counts** carry `~`. Compare intervals (`lower` to `upper`), treating an exact value `v` as `[v, v]`.
  Even touching intervals count as `within spread`. Only disjoint intervals count as `beyond spread`.
- **`sim` reports** use `schema_version: 4`. For an `unresolved` change, read `change.<measure>.reason` before
  interpreting its delta. Match `self_timed` on both sides for `scope_changed`. For `throughput_changed`, compare
  per byte or per item if only the amount changed. Sampled `alloc_churn` has no interval (`no_spread`).
- **`cycles` moved but instructions did not**: REP string width/bytes, cache, or branch behavior changed. Read the likely cause.
- **`bench` verdicts** (report schema_version 6). `faster` and `slower` put the whole 95% interval beyond ±2%.
  `unchanged` keeps the whole interval within ±2%. An interval crossing either cutoff is `inconclusive`.
- **`unresolved`**. Read `change.reason`. Match the timer for `timer_changed` (no ratio or bounds) or the timing
  window for `mixed_window`. For `throughput_changed`, match the work per call or compare rates in the same unit.
  With `short_per_call_window`, one tick (`clock_resolution_ns`) reaches 2% or clock overhead (`clock_overhead_ns`)
  reaches 10% of either per-call median. Do more work per call or use `sim`.

Report failures as failures: swole stops rather than print a number it cannot trust.

## Bisect a regression

Save the regressed names to `names.txt` and choose a cutoff between the good and bad counts. From a clean tree, have
`git bisect run` a script that deletes `report.json`, then runs:

```bash
swole sim --benchmarks names.txt --allow-missing --report report.json
```

`--allow-missing` tolerates commits without the benchmark. Read `.benchmarks[<name>].head.instructions`, or
`.head["estimated cycles"]` if only cycles moved. Exit 125 (skip) if the run fails, the key is missing, or the values
straddle the cutoff; 0 if all are on the good side; 1 if all are on the bad side. Judge a sampled count by its `lower`
and `upper`.

Full specification: https://github.com/kixel-ai/swole/blob/main/docs/reference.md
