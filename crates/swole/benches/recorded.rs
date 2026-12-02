//! Benchmarks that exercise steady, threaded, and overflowing counters through swole.

use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};

use swole::{Counter, bench};

static TURNS: Counter = Counter::new("turns");
static PASSES: Counter = Counter::new("passes");
static WORKER: Counter = Counter::new("worker_adds");
static ZERO: Counter = Counter::new("zero");

/// Three turns and two passes a call, each call of four items.
#[bench(items = 4)]
fn steady() -> u64 {
	TURNS.add(3);
	PASSES.add(2);
	ZERO.add(0);
	(0..1000u64).map(black_box).sum()
}

/// Five adds a call, from a thread the call starts and joins.
#[bench]
fn threaded() {
	std::thread::spawn(|| WORKER.add(5)).join().unwrap();
}

#[bench]
fn overflowing() {
	static TOTAL: Counter = Counter::new("audit_total");
	static WARMED: AtomicBool = AtomicBool::new(false);
	// Leave the first call valid so `cargo test --all-targets` can run the fixture natively.
	if WARMED.swap(true, Ordering::Relaxed) {
		TOTAL.add(u64::MAX);
		TOTAL.add(1);
		TOTAL.add(7);
	}
}

fn main() {
	swole::main();
}
