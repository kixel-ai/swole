# swole

Benchmarks as plain functions marked `#[bench]`, which [swole](https://github.com/kixel-ai/swole/blob/main/README.md) counts in
instructions under Valgrind or with the host's perf counters, each alone in its own process, in
parallel, and times by wall clock, alone or paired with a base commit's, for Kixel Quest's `metrics.json` or a local compare. A
benchmark written for it needs no other benchmarking crate.

Add the harness with `cargo add --dev swole`, add this to `Cargo.toml`, and put the Rust code
below in `benches/example.rs`. Use a runner and harness from the same release: install the
[runner](https://github.com/kixel-ai/swole/blob/main/README.md) with `cargo install --locked cargo-swole`, and upgrade both together.
It refuses a harness whose version differs from its own.

```toml
[[bench]]
name = "example"
harness = false
```

```rust
use std::hint::black_box;
use std::time::{Duration, Instant};

use swole::{Iterations, bench};

#[bench]
fn empty() -> Vec<u8> {
	Vec::new()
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

fn buffer() -> Vec<u8> {
	Vec::with_capacity(1024)
}

#[bench(setup = buffer, before = Vec::clear)]
fn append(buffer: &mut Vec<u8>) {
	buffer.extend_from_slice(b"payload");
}

#[bench]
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
swole sim           # each one counted under Valgrind
swole sim main      # each one's change from main
swole quick         # each one counted with this host's perf counters
swole bench         # each one timed, with every counter
swole bench main    # each one timed beside main's
```

A target whose `#[bench]` functions are all compiled out, such as Linux-only ones on macOS, or
whose args all come out empty, runs none, and swole names it and measures the other targets.

## What a benchmark is

A function, its body the only thing counted or timed. A count calls it twice and counts the
second, so what it does once a process, such as a library's lazy setup, stays out; a time calls
it many times, in samples of as many calls as fill a millisecond. It takes one input at most:

- With neither key, none.
- `args = <expr>`, an expression a `for` loop takes, such as an array or a `const`, declares
  one case an argument, named `[<arg>]` by the argument's `Display`. Without `setup` the
  function takes the argument itself, moved in: each call a clone of it, so it must be
  `Clone`. The expression is evaluated once, so an iterable of unstable order, such as a
  `HashSet`, still runs each case the argument it is named for; its items must own what they
  hold, or borrow only from statics. Args that come out empty are no cases, so a benchmark
  drops a row its build or host lacks by returning none.
- `setup = <path>` names a function that builds the benchmark's input before the count or the
  clock starts, taking the case's argument when there are args. The benchmark takes the input
  by `&`, `&mut`, or by value, as its parameter's type says. Borrowed, the input is built once
  and kept across every call, so a `&mut` benchmark sees what the calls before it left;
  moved in, each call gets one of its own, built just before it outside the clock, and drops
  it where the benchmark does, so only one is live at a time.

## Throughput

A benchmark may declare what each call processes, for swole to divide its measures by:
`bytes = <expr>` or `items = <expr>`, one of them, once. Without args it is the count, any
integer; with args, a function of the case's argument, such as a closure `|n| n` or a path,
called with a clone of it as `setup` is, so each case scales by its own. A count that is zero,
negative, or over a `u64` fails the run, since such a call processes nothing to divide by.
swole then reports each count its mode measured per byte or item, such as `instructions/byte`
and `estimated cycles/byte` under `sim` and each perf counter's under `quick` and `bench`, the
allocations, allocated bytes, and retained bytes per byte or item where swole counts them, and under `bench`, which alone
times natively, a `throughput` in `bytes/s` or `items/s` over its calls' wall clock; a benchmark that times itself
returns a time that may not be one, so it gets the per-byte or per-item counts and no rate. A benchmark that declares neither
reports as it would without.

A borrowed input may take steps between calls that neither the count nor the clock sees:
`before = <path>` names a function run on it before each call, and `after = <path>` one run
after each, such as a step that undoes what the call did. Each takes the input as the benchmark
borrows it, `&` or `&mut`. A step makes the clock read around each call rather than around a
sample's, which costs a few dozen nanoseconds a call, as does an input or a return value that
needs dropping; neither steps, inputs built between calls, nor drops count against the
millisecond a sample fills, up to 50 ms a sample.

A benchmark whose time is not its calls' wall clock, such as a server's own busy time, a thread's
CPU time, or a fixture sized by how many calls it serves, times itself: its last parameter is
`Iterations`, the calls it is to make, which a `for` loop takes, and it returns the
`std::time::Duration` they took, after its one input if it has one. `swole bench --out` records
these durations in `own time (<host>)`, in nanoseconds per call. A paired run times both sides
independently when the timer kind changes. A count calls it for one iteration and counts all of
it, untimed parts included.

What the function returns goes through `black_box` and drops after the count or the call's
clock stops, before the next call, so returning a value keeps its computation and its free out
of both, and a returned guard never blocks the next call; it must own what it holds. The argument or input goes through `black_box`, and the function is called
through a pointer the optimizer cannot see through, so it compiles as written rather than
folded into its caller. A function that is async, unsafe, generic, or a method, or that takes
more than that one input, fails to compile, saying why: an async benchmark builds its runtime
in setup, or in a `static` when its input is moved in, and blocks on its future inside it.

## Recorded counts

A benchmark may count something of its own, such as how many worker turns a call took, with a
`swole::Counter`: a static it declares and adds to inside its call.

```rust
static TURNS: swole::Counter = swole::Counter::new("worker_turns");

#[swole::bench]
fn turns() {
	TURNS.add(3);
}
```

swole reports what each call added under the counter's name, unit `count`, beside its own
measures, and as zero in a call of the benchmark that never added to it; see
[Recorded counts](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#recorded-counts) for how each mode reads them. A name takes
`[a-z0-9_]` alone, up to 28 bytes, which the static checks as it compiles, and no name a measure
of swole's takes, such as `instructions` or `alloc_count`, which fails the run. An add is an
atomic add, and the first links the counter into the harness's list, lock-free, so recording
allocates nothing and costs a few nanoseconds; add once a call rather than in a hot loop, since
under `bench` the add is in the time and under `sim` in the instructions, alike on both sides.

The benchmark fails, naming the counter, if the measurement's total exceeds `u64::MAX`, if a
second counter takes the same name, or if an add lands while no call is measured: in setup, a
`before` or `after` step, between samples, in the drop of what the call returned, or from a thread
that outlived its call. A late add that lands while a later call is measured counts toward that
call, so gather a worker's count in the call itself, such as from the worker's stats before and
after it.

## Names

A benchmark is named by its file, relative to the workspace root, then its module path within
the crate, its function, and its argument, such as `rs/net/benches/varint.rs::encode[300]`
or `ffi/moq/bench/export.rs::rust::call`. Two of one name fail the run, as does a name holding a control character, such as
an argument that shows a line break: swole reads names a line each. Cargo names a member's file relative to the
workspace root; a file it names by an absolute path, as for a target whose path lies outside
its package, fails to compile, since a name holding a host's path would never match another
host's: remap it with `--remap-path-prefix`, as [`just ffi bench-build`](https://github.com/kixel-ai/rust2/blob/main/ffi/justfile)
does.

## How it runs

`swole::main()` runs every benchmark once, sorted by name, setting up each case
and bracketing its call with Callgrind's client requests, then prints `swole ran <name>`
after it, starting its records on a fresh line, as the benchmark's own output may not have ended one,
and before that `swole throughput <bytes|items> <n> <name>` for one that declares it, and
`swole recorded <value> <counter> <name>` for each [counter](#recorded-counts) the call added to. Natively the requests are instructions that do nothing, so `cargo bench` and
`cargo test --benches` run each case once as a check. With `SWOLE_BENCH` set to a name, it
runs that benchmark alone, which swole sets on each job. With `SWOLE_LIST=1` it prints
`swole version <version>`, its crate's, then each
`swole ran <name>` without setting up or calling any, as `swole list` reads them. Under either,
it runs only when `SWOLE_VERSION` names its own version, as swole of the same release sets it. It takes no arguments but
Cargo's own `--bench` and `--quiet`; swole's `--benchmarks` chooses benchmarks.

With `SWOLE_TIME=1` as well, it sets that benchmark up and then times it, a sample for
each iteration count a line of stdin holds. Before the first sample, it prints `swole throughput`
if throughput is declared and `swole timer own <name>` if the benchmark times itself. It prints
`swole sample <nanoseconds>` on a
line of its own after each, until stdin ends; on 64-bit Unix, after a `swole rusage` line of what the process
used over the sample: user and system CPU nanoseconds, peak resident bytes, minor (`-` where
macOS's count fell during the sample, so how many it took is unknown) and major page faults, and voluntary and involuntary context switches, and, when one clock times the whole
sample, with no step, setup, or drop between calls, a `swole wall <nanoseconds>` line of the wall
clock that covers, and a `swole recorded` line of each counter's total over the sample's calls that added to it.
swole drives it so, and reads a
benchmark's own output on stdout around its samples.

With `SWOLE_PROFILE=1` beside `SWOLE_TIME`, on Linux, it starts every perf event swole opened on
the process with a `prctl` just after its clock starts and stops them just before the clock stops,
around the calls of a sample or each call its clock brackets alone, so all they record lies within
the time, or around each call of a benchmark that times itself. Before its first sample it prints
`swole profiles <window>`, so `swole inspect --native` samples what a time holds and nothing else. The
window says what its clock brackets: `sample`, a sample's calls at once, `call`, each call alone,
or `own`, each run of a benchmark that times itself, whose calls may hold work its time leaves
out, so swole samples none of it.

Under Valgrind with `--instr-atstart=no`, as swole runs it, each case's count is
everything its call executes on every thread, between `ZERO_STATS` and
`START_INSTRUMENTATION` before it and `STOP_INSTRUMENTATION` and `DUMP_STATS_AT <name>` after:
the body, its call, and the requests' own few dozen instructions at most. A program whose benchmarks swole runs as a
`--program` runs every case in one process, each dumped under its own name.

The requests are x86_64's and aarch64's; elsewhere the harness requests nothing, and
swole fails a job that measured no benchmark.

Under swole's preload, it tells the preload when each counted call starts and ends, through
the preload's `swole_measuring`, so swole fails an exact count whose call
[reads a variable or a file](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#what-a-benchmark-reads): read it in the benchmark's
setup instead.

Run by swole, it prints `swole threaded <name>` for a case beside which the process had another
thread: one there when its call started or ended, or, under swole's preload or its macOS
interposer, one its call started. On Windows, where the loader adds idle workers of its own under
load, it names a case only when another thread ran inside its sample or call: one whose cycles grew,
or that started or ended, as the harness's TLS callback is told (a heap pass, whose allocation
library counts every thread's, also names one there idle). Windows leaves coverage unknown when it
names no thread, because a thread created to skip those notifications goes unseen however long it
lives. With the thread-start interposer a case it names no thread for ran alone, so swole counts a case
again under Valgrind only when it names one, or when the program is a `--program`, whose threads
swole cannot see. It prints `swole timer own <name>` beside the count of a case that times itself,
whose count spans the whole call, setup and teardown its own clock leaves out among it.

With `SWOLE_COUNTERS` set to how many Linux perf counters swole opened on the process before it
ran the target, as `<rdpmc>+<read>` for a pass without inheritance, it starts them all after the
case's setup and reads the
first `<rdpmc>` in user space with `rdpmc`, then reads those again after its call and stops them
all, so a count `rdpmc` reads holds no system call. It reads each of the rest once with `read()`
after the last call, which holds what it counted from each system call that started it to the one
that stopped it, a little wider than the calls. swole passes
its software counters, and every counter of a pass `rdpmc` cannot read, such as Intel's top-down
metrics, as `read()`'s. It counts only under swole's preload, or its build that counts threads alone, whose thread count
tells swole whether another thread, whose work the counters cannot see, ran beside a call. For
such a case, which it reads no counters of, swole counts again with `SWOLE_INHERIT=1` beside
`SWOLE_COUNTERS`: counters every thread inherits, which the kernel maps no page for. The harness
uses the sum of both fields as the number of counters to read. It starts and stops them around
each call with the same `prctl`s and reads each once after the last call with `read()`, every
thread's count summed. Measured natively on Linux, it prints its `swole libc` line first. It
then prints a `swole rusage` line of what the process used over the call and
`swole counted <value>... <name>`, each counter's value in the order swole opened them, before
`swole ran <name>`. The benchmark itself needs no privilege: swole opens the counters with its
own. `swole quick` sets no `SWOLE_ITERATIONS` (counting one call after a single uncounted one). `swole bench` sets
both `SWOLE_COUNTERS` and `SWOLE_ITERATIONS`: the harness first replays the uncounted calls `bench`
warms it up with before timing, one call and then batches doubled from one up to that many, then
calls it that many times, counting a deterministic stratified subset of up to 64 of those calls
(while watching every call for worker threads), and prints `swole calls <n> <name>`, how many its
counts cover, or a benchmark that times itself once, for that many iterations. See the
[reference](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#quick).

On Windows, `SWOLE_COUNTERS` has the harness read no counter: swole's elevated ETW session
counts every thread of the process at each context switch. The harness marks each counted call's
edges, a wait on a half-millisecond timer before the call and after it, so its thread switches out
and back in, and reads the performance counter, the clock ETW stamps its events with, before and
after each wait. It prints `swole windows-told <thread> <told> <ids>... <reads>... <name>` in
place of `swole counted`: the ID of the thread that called the benchmark; how many threads its TLS
callback was told started, or `18446744073709551615` once too many did to keep, then their IDs;
then each counted call's four reads, from which swole sums the call's count. Only a told thread
running inside a call marks it threaded. A harness of 0.1.3 or older prints
`swole windows <thread> <reads>... <name>` instead, for which every thread counts.

With `SWOLE_HEAP=1`, under the allocation interposer swole preloads (or on macOS, inserts, and on
Windows, injects), it
first allocates once through the program's global allocator to see that the interposer counts
it, then sets the case up and calls it twice, the interposer counting only from just before the
second call to just after it, and prints `swole allocs <allocations> <bytes> <peak bytes> <name>`
and `swole retained <bytes> <name>`, the bytes the second call
allocated less every byte it freed, which may be negative, and `swole setup <bytes> <name>`, the
bytes allocated less every byte freed from just before the case's setup to just before the second
call, its setup, steps, and first call included; or `swole allocs bypassed <name>` when
that first allocation never reached the interposer. Without
the interposer, as in a static executable, it fails. See the
[reference](https://github.com/kixel-ai/swole/blob/main/docs/reference.md#allocations).
