//! Benchmarks that record counts of their own, which swole's tests carry end to end: one that
//! records the same each call, and one whose count a thread the call starts adds.

use std::hint::black_box;

use swole::{Counter, bench};

static TURNS: Counter = Counter::new("turns");
static PASSES: Counter = Counter::new("passes");
static WORKER: Counter = Counter::new("worker_adds");

/// Three turns and two passes a call, each call of four items.
#[bench(items = 4)]
fn steady() -> u64 {
	TURNS.add(3);
	PASSES.add(2);
	(0..1000u64).map(black_box).sum()
}

/// Five adds a call, from a thread the call starts and joins.
#[bench]
fn threaded() {
	std::thread::spawn(|| WORKER.add(5)).join().unwrap();
}

fn main() {
	swole::main();
}
