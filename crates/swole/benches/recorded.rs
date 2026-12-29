//! Benchmarks that exercise steady, threaded, and overflowing counters through swole.

use std::hint::black_box;

use swole::{Counter, Peak, bench};

static TURNS: Counter = Counter::new("turns");
static PASSES: Counter = Counter::new("passes");
static WORKER: Counter = Counter::new("worker_adds");
static DELAY: Peak = Peak::new("delay").in_ns();
static PAYLOAD: Counter = Counter::new("payload").in_bytes();
static QUEUE: Peak = Peak::new("queue");
static ZERO: Counter = Counter::new("zero");

/// Three turns and two passes a call, each call of four items.
#[bench(items = 4)]
fn steady() -> u64 {
	TURNS.add(3);
	PASSES.add(2);
	ZERO.add(0);
	DELAY.record(17);
	DELAY.record(5);
	PAYLOAD.add(32);
	PAYLOAD.add(16);
	(0..1000u64).map(black_box).sum()
}

/// Five adds a call, from a thread the call starts and joins.
#[bench]
fn threaded() {
	let worker = std::thread::spawn(|| {
		WORKER.add(5);
		QUEUE.record(7);
	});
	QUEUE.record(2);
	worker.join().unwrap();
}

// Only the CLI rejection test lists this deliberately invalid case.
#[bench(args = std::env::var_os("SWOLE_TEST_COUNTER_OVERFLOW").map(|_| "enabled"))]
fn overflowing(_: &str) {
	static TOTAL: Counter = Counter::new("audit_total");
	TOTAL.add(u64::MAX);
	TOTAL.add(1);
	TOTAL.add(7);
}

fn main() {
	swole::main();
}
