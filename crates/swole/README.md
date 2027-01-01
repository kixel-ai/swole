# swole

Write a benchmark as a plain Rust function marked `#[bench]`. The same benchmark runs under
SwoleSim for repeatable instruction counts and on real hardware for wall-clock timing.

## Write a benchmark

Install the [runner](https://github.com/kixel-ai/swole/blob/main/README.md) and add the
harness to the crate you want to benchmark.

```bash
cargo binstall cargo-swole   # or: cargo install --locked cargo-swole
cargo add --dev swole
```

Add a target to `Cargo.toml` and put the Rust code below in `benches/example.rs`.

```toml
[[bench]]
name = "example"
harness = false
```

```rust
use std::time::{Duration, Instant};

use swole::{Iterations, bench, black_box};

#[bench]
fn copy_payload() -> Vec<u8> {
	black_box(b"payload").to_vec()
}

#[bench(args = [1, 300, 70000])]
fn encode(n: u64) -> [u8; 8] {
	n.to_le_bytes()
}

fn frames(size: usize) -> Vec<Vec<u8>> {
	vec![vec![0; size]; 100]
}

#[bench(args = [100, 16384], setup = frames, bytes = |size| 100 * size)]
fn fill(frames: &mut [Vec<u8>]) {
	for frame in frames {
		frame.fill(1);
	}
}

#[bench(setup = || Vec::with_capacity(1024), before = |buffer| buffer.clear())]
fn append(buffer: &mut Vec<u8>) {
	buffer.extend_from_slice(b"payload");
}

#[bench(setup = || b"GET /index.html".to_vec())]
fn split(request: &[u8]) -> Vec<&[u8]> {
	request.split(|&byte| byte == b' ').collect()
}

// Each call gets a fresh iterator borrowing the frames set up once.
fn prepare(frames: &[Vec<u8>]) -> std::slice::Iter<'_, Vec<u8>> {
	frames.iter()
}

#[bench(args = [100, 16384], setup = frames, each = prepare)]
fn lengths(frames: &mut std::slice::Iter<'_, Vec<u8>>) -> usize {
	frames.map(Vec::len).sum()
}

#[bench(self_timed)]
fn checksum(iterations: Iterations) -> Duration {
	let payload = [1_u8; 1024];
	let start = Instant::now();
	for _ in iterations {
		let sum: u64 = black_box(&payload).iter().map(|&byte| u64::from(byte)).sum();
		black_box(sum);
	}
	start.elapsed()
}

fn main() {
	swole::main();
}
```

Run the example with the matching runner on `PATH`.

```bash
cargo bench         # each benchmark once, natively
swole sim           # each one counted under SwoleSim
swole sim main      # compare counts with the main branch
swole bench         # each one timed, with basic counters
swole bench main    # pair timing samples with the main branch
```

If a target has no cases, for example because all its benchmarks are Linux-only and you're
on macOS, swole names it and measures the other targets. A run with no cases at all fails.

## What a benchmark is

Write a safe, synchronous free function with no generic parameters. `swole sim` warms it up
once and counts the second call from the function's first instruction through its outermost
return. This keeps harness instructions and one-time work such as lazy initialization out of
the count. `swole bench` times many calls in samples. A benchmark takes at most one input.

- A bare `#[bench]` takes no input.
- `args = <expr>` accepts anything a `for` loop can iterate over. Each item creates a case
  named with the argument's `Display` value in brackets, such as `encode[300]`. An empty
  iterator creates no cases. The harness evaluates the expression once per registration
  pass and keeps each item with its name, so items must be owned or borrow static data.
  Without `setup`, each call takes its argument by value. The harness copies a `Copy`
  argument from one stored value and clones other arguments just before each call.
  The parameter cannot be `&mut`.
- `setup = <function>` builds the input outside the measurement. Name a function or write a
  closure. It takes the case's argument if you specified `args`. Borrow its result with `&`
  or `&mut` to reuse one input across calls. Mutations carry over to the next call. Take the
  result by value to build a fresh input just before every call.
- `setup = <function>, each = <path>` keeps the setup across all calls. Before every call,
  including warm-up, `each` receives `&mut Setup` or `&Setup` and returns the input to that
  call. It can own the input or borrow from setup, as `prepare` does above. Take it by
  `&` or `&mut` to leave both preparation and destruction outside the count, clock, and
  native profile. The harness drops the output first, then the prepared input. Taking
  the input by value transfers ownership to the benchmark. Return the value to defer
  its drop. Use `each` without `before`, `after`, or `self_timed`.

For borrowed inputs, use `before = <function>` or `after = <function>` to run a step outside
the measurement before or after each call. The step takes the same kind of reference as the
benchmark and returns nothing. In the example, a closure empties the buffer before every
`append`. The path `Vec::clear` would do the same.

Return the result you want to keep the optimizer from discarding. The harness passes the
input and return value through `black_box` and calls the function through an opaque pointer.
The result can own its data or, as in `split`, borrow from the input `setup` built.
With `each`, it can borrow the prepared input. Name a borrowing result's type.
An `impl Trait` result of a function that borrows its input
must own its data, and edition 2024 needs `+ use<>` on it to say so. The harness drops the
result after measurement and before the next call, so returning a guard releases it in time
for the next call. Use `swole::black_box` inside the function for intermediate results that
would otherwise go unused. If the compiler leaves an empty body or a single block that
just returns a constant, `sim` fails with the benchmark's name. Pass constant inputs
through `black_box` too, since the check cannot detect partial optimization.

For `sim`, [read files and environment variables](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#what-a-benchmark-reads)
in setup. Reading them in the measured call fails the run.

### Async work

A benchmark that returns a `Future` fails to compile because the harness would drop it
without polling it. Build the runtime in `setup`, borrow it in the benchmark, and call `runtime.block_on(future)`
inside the function. With Tokio, use `tokio::runtime::Builder::new_current_thread()` for
exact `sim` counts. If another thread runs during the measured call, `sim` samples the count
and marks it `~`. Use a multithreaded runtime when concurrency is part of the workload.

## Timing windows

By default, `swole bench` times a whole sample of calls together
(a `sample` window). It times each call separately (a `call` window) when you use `each`, `before`
or `after`, take a `setup` result by value, pass a non-`Copy` argument without `setup`, or
return a value that needs dropping. That keeps setup, steps, cloning, and destruction of
the returned value outside the timer. Dropping an input inside your function still counts.

For example, returning a `Vec<u8>` requires per-call timing. Returning a `usize` can use
one clock interval for the sample if nothing else requires per-call timing. Keep the same
window on both sides of a comparison. Paired `bench` reports
[`unresolved`](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#verdicts)
when the timers or windows differ, when the two sides declare different amounts or units of
work, or when a call is too short for the host clock's resolution or read overhead.

### Timing your own loop

Use `#[bench(self_timed)]` for a measure such as a server's busy time. Take `swole::Iterations`
last, after any input. Return the **total** `std::time::Duration` for all iterations,
as `checksum` does above. Combine `self_timed` with `args`, `setup`, `bytes` or `items`, and run
any steps between iterations yourself. Rust accepts type aliases and rejects unrelated types
with the same name.

```compile_fail
struct Iterations;
#[swole::bench(self_timed)]
fn wrong(_: Iterations) -> std::time::Duration { std::time::Duration::from_secs(1) }
# fn main() {}
```

```compile_fail
struct Duration;
#[swole::bench(self_timed)]
fn wrong(_: swole::Iterations) -> Duration { Duration }
# fn main() {}
```

Run one operation per index in `for i in iterations`. Use `iterations.remaining()` to
size a fixture. `iterations.split(workers)` divides the remaining indices into contiguous
shares as evenly as possible. Earlier workers get one extra index each until the remainder
is gone. A share may be empty. Consume and drop every share and wait for the workers
before returning. Reading the count or handing work out consumes nothing. A short loop
fails the run, including during warm-up. The harness checks indices consumed, so the
benchmark still has to do the work and time it correctly. A zero duration fails the counted
call in `sim` and any sample `bench` keeps. A native warm-up can take less than a clock tick.

`swole bench --out` records nanoseconds per iteration in `own time (<host>)`. When only one
side times itself, the two sides run independently. `sim` passes one iteration and counts
the entire function, including work outside your timer. It labels that scope with
`self_timed: true` in the report. Counts remain exact when the call runs alone.
`inspect --native` requires a harness-timed call.

## Throughput

Declare how much each call processes with `bytes` or `items`. Use an integer expression
such as `bytes = 64` or `items = BATCH`, even with `args`. For a count that depends on the
argument, use a closure like `bytes = |s| s.len()` or a function like `bytes = str::len`.
It receives a clone of the argument. The harness evaluates the expression once when it
builds the selected case. Listing cases and running siblings leave it alone.

When the count depends on the fixture, return `swole::with_bytes(value, n)` or
`swole::with_items(value, n)` from setup. The benchmark and its steps still receive the
inner value. For example, one setup can build the data and count its items together.

```rust
fn rows() -> swole::WithThroughput<Vec<u32>> {
	let rows: Vec<_> = (0..100).filter(|i| i % 3 == 0).collect();
	let count = rows.len();
	swole::with_items(rows, count)
}

#[swole::bench(setup = rows)]
fn total(rows: &[u32]) -> u32 {
	rows.iter().sum()
}

fn main() {
	swole::main();
}
```

Declare throughput in just one place. Declaring it both in `#[bench]` and by returning
`with_bytes`/`with_items` from setup is a compile error, as is a literal zero or negative
`bytes`/`items` count. Other counts are checked when the case runs and must be positive
and fit a `u64`. A by-value input is still built once per call, and every setup of the
same case must report the same unit and count.

swole reports counts per byte or item, including simulated instructions and cycles,
hardware counters, and allocation counts and bytes where available. For wall-clock
benchmarks, `swole bench` also reports `bytes/s` or `items/s`. Self-timed benchmarks
get per-unit counts only because their timer may measure something other than wall time.

## Recorded counts

Declare a static `swole::Counter` for a total or `swole::Peak` for a maximum.
Update it inside the measured function.

```rust
static TURNS: swole::Counter = swole::Counter::new("worker_turns");
static DELAY: swole::Peak = swole::Peak::new("delay").in_ns();
static PAYLOAD: swole::Counter = swole::Counter::new("payload").in_bytes();

#[swole::bench]
fn turns() {
	TURNS.add(3);
	DELAY.record(45);
	DELAY.record(12);
	PAYLOAD.add(256);
}
```

`Counter::new` sums the values passed to `.add`. In `bench`, swole divides each sample's
sum by its iteration count. `Peak::new` keeps the largest value passed to `.record` across all calls in
the sample. In the example, a sample of ten calls reports 3 worker turns, a peak delay
of 45 ns and 256 bytes of payload. A sample that skips a counter contributes zero.
The default unit is `count`. The const builders
`.in_ns()` and `.in_bytes()` label the values you supply without converting them.
See [Recorded counts](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#recorded-counts)
for how each mode summarizes samples.

A static checks the name at compile time. It takes 1 to 28 bytes of `[a-z0-9_]`.
The reserved names are `instructions`, `time`, `throughput`, `alloc_churn`, `alloc_count`,
`alloc_bytes`, `peak_bytes`, `peak_live_bytes`, `retained_bytes` and `setup_bytes`.
Each update is atomic and the first links the counter into the harness's list without
locking or allocating. Recording costs time in `bench` and instructions in `sim`, so
collect values locally and record once per call when possible.

Share one module-level static per name across benchmarks. Two swole counters with the same name
fail in one process, even if their declarations agree. Across processes, `sim` and `bench`
require the same unit and aggregation for that name throughout the suite and across
revisions of a matching benchmark. To change either, give the metric a new name.

The benchmark also fails if a sum exceeds `u64::MAX` or an update lands outside a
measured call, including in setup, a
`before`, `after` or `each` step, between samples, in the drop of what the call returned, or from a thread
that outlived its call. A late update that lands while a later call is measured counts toward that
call, so gather a worker's count in the call itself, such as from the worker's stats before and
after it.

## Names

A benchmark is named by its file, relative to the workspace root, then its module path within
the crate, its function, and its argument, such as `rs/net/benches/varint.rs::encode[300]`
or `ffi/moq/bench/export.rs::rust::call`. Duplicate names or control characters such as a
line break in an argument fail the run. Cargo normally uses workspace-relative paths. If it
passes an absolute path for a target outside its package, compilation fails. Remap that
path with `--remap-path-prefix` so names stay the same across hosts.

## How it runs

Call `swole::main()` once in your benchmark target. `cargo bench` and `cargo test --benches`
run each case once, in name order, as a native check. For measurements, `swole sim` runs
each case in its own SwoleSim process on x86_64 or aarch64 Linux. `swole bench` times repeated calls
on the host and collects the hardware counters it can access.

Use `swole list` to see case names without running setup or the benchmarks. On `list`,
`sim` and `bench`, repeat `--filter <pattern>` to select names containing any pattern,
or use `--benchmarks <file|->` for exact names, one per line from a file or stdin.
The runner handles
the [wire protocol](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#wire-protocol)
and tells you which crate to upgrade if the versions are incompatible.
