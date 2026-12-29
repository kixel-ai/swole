//! The benchmarks swole's tests count and time: a loop of known length alone, by argument, with
//! an output to drop, in a module, in an order that changes, behind a setup and between steps
//! whose own work must go uncounted, across a sleep, on another thread, and timing itself, some declaring what each call processes.

use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use swole::{Iterations, bench};

/// `n` iterations of a loop the optimizer keeps.
fn spin(n: u64) -> u64 {
	let mut sum = 0u64;
	for i in 0..n {
		sum = black_box(sum.wrapping_add(i));
	}
	sum
}

/// A thousand spins, each an item.
#[bench(items = 1000)]
fn alone() -> u64 {
	spin(1000)
}

/// An output with a drop to run, which does nothing.
struct Dropped;

impl Drop for Dropped {
	fn drop(&mut self) {}
}

/// Counts as `alone` does: an output's drop changes neither its count nor how counting brackets
/// its calls.
#[bench]
fn dropped() -> (u64, Dropped) {
	(spin(1000), Dropped)
}

/// Counts as `alone` does, but for the sleep's own work and a line it leaves unfinished, which
/// the harness's records follow: the thread leaves the CPU mid-call, and its counters with it.
#[bench]
fn slept() -> u64 {
	std::thread::sleep(Duration::from_millis(1));
	print!("slept");
	spin(1000)
}

/// Its literals are `u64`s, as `sized` takes them, which the first would overflow as an `i32`.
/// Each spin stands for a byte, so every case processes as fast as the others.
#[bench(args = [1000, 2000, 4_294_967_296_000 >> 30], bytes = |n| n)]
fn sized(n: u64) -> u64 {
	spin(n)
}

/// An input that costs a million iterations to build and a megabyte to free.
struct Heavy(Vec<u64>);

fn heavy() -> Heavy {
	spin(1_000_000);
	Heavy(vec![1; 1 << 17])
}

/// Counts as `alone` does: neither building nor freeing its input counts.
#[bench(setup = heavy)]
fn borrowed(heavy: &Heavy) -> u64 {
	spin(1000) + heavy.0[0]
}

/// The arguments `word` takes, borrowed as `&&str`, which its call coerces to `&str`.
const WORDS: [&str; 1] = ["word"];

/// A setup whose argument's type only the benchmark's parameter decides.
fn same<T>(t: T) -> T {
	t
}

/// Named as it runs: `same` passes on `u64`s, and the words coerce to `&str`.
#[bench(args = [4_294_967_296_000 >> 30], setup = same)]
extern "C" fn generic(n: u64) -> u64 {
	spin(n / 4) + spin(WORDS.len() as u64 - 1)
}

/// A step that costs a million iterations.
fn touch(heavy: &mut Heavy) {
	heavy.0[0] = spin(1_000_000) & 1;
}

/// Counts as `alone` does: neither step around it counts.
#[bench(setup = heavy, before = touch, after = touch)]
fn stepped(heavy: &mut Heavy) -> u64 {
	spin(1000) + heavy.0[0]
}

/// Counts as `alone` does, its output borrowing from the `String` its setup built. With nothing to
/// drop, a sample's calls share one clock.
#[bench(setup = || String::from("a word"))]
fn parsed(text: &str) -> &str {
	&text[(spin(1000) & 1) as usize..]
}

/// Slices of an input, which cost a million iterations to drop.
struct Fields<'a>(Vec<&'a [u8]>);

impl Drop for Fields<'_> {
	fn drop(&mut self) {
		black_box(&self.0);
		spin(1_000_000);
	}
}

/// Counts as `alone` does, but for its vector: the slices drop before the next call, uncounted.
#[bench(args = [64], setup = |len| vec![b','; len])]
fn fields(line: &[u8]) -> Fields<'_> {
	spin(1000);
	Fields(line.chunks(32).collect())
}

/// Counts as `alone` does: neither closure around it counts, and the first keeps its state from one
/// call to the next.
#[bench(
	setup = || vec![0],
	before = {
		let mut calls = 0;
		move |log| {
			assert_eq!(log[0], calls);
			calls += 1;
			spin(1_000_000);
		}
	},
	after = |_: &mut [u64]| {
		spin(1_000_000);
	},
)]
fn logged(log: &mut [u64]) -> &mut u64 {
	spin(1000);
	log[0] += 1;
	&mut log[0]
}

/// Counts as `alone` does, its setup keeping state too: each input is greater than the last.
#[bench(args = [1], setup = {
	let mut seed = 0;
	move |step| {
		seed += step;
		seed
	}
})]
fn seeded(seed: u64) -> u64 {
	static LAST: AtomicU64 = AtomicU64::new(0);
	assert!(LAST.swap(seed, Ordering::Relaxed) < seed);
	spin(1000)
}

/// A call borrows the setup until its step drops. Both preparing and dropping cost a
/// thousand times the call, so either would dominate if it landed inside the bracket.
struct Step<'a>(&'a mut u64);

fn prepare(state: &mut u64) -> Step<'_> {
	assert_eq!(*state, 1000);
	spin(1_000_000);
	Step(state)
}

impl Drop for Step<'_> {
	fn drop(&mut self) {
		assert_eq!(*self.0, 0);
		*self.0 = 1000;
		spin(1_000_000);
	}
}

#[bench(args = [1000], setup = same, each = prepare, items = |n| n)]
fn prepared(step: &mut Step<'_>) -> u64 {
	spin(std::mem::take(step.0))
}

type Runs = Iterations;
type Elapsed = Duration;

/// Counts near `alone`, called for one iteration: its clock's reads count too.
#[bench(self_timed, items = 1000)]
fn timed(iterations: Runs) -> Elapsed {
	let start = Instant::now();
	for _ in iterations {
		black_box(spin(1000));
	}
	start.elapsed()
}

#[bench(args = &WORDS)]
fn word(word: &str) -> u64 {
	spin(1000) + word.len() as u64 - 4
}

/// The arguments in an order that differs each time the expression is evaluated, as a
/// `HashSet`'s does: a case named for one argument must still run it.
fn shuffled() -> [u64; 2] {
	static FLIP: AtomicBool = AtomicBool::new(false);
	if FLIP.fetch_xor(true, Ordering::Relaxed) {
		[8000, 1000]
	} else {
		[1000, 8000]
	}
}

#[bench(args = shuffled())]
fn unstable(n: u64) -> u64 {
	spin(n)
}

/// Spins `n` times on a thread of its own, which a count includes.
#[bench(args = [10_000, 100_000])]
fn spawned(n: u64) -> u64 {
	std::thread::spawn(move || spin(n)).join().unwrap()
}

/// A thread its setup started, which spins as many times as it is sent and sends the sum back.
struct Worker {
	send: std::sync::mpsc::Sender<u64>,
	recv: std::sync::mpsc::Receiver<u64>,
}

/// Fails unless the process may use more than one CPU, as a benchmark sizing its threads to the
/// host checks at setup, before its first call shows swole it runs other threads; but under
/// `sim`, which pins every count to one CPU.
fn worker() -> Worker {
	let cpus = std::thread::available_parallelism().unwrap();
	assert!(
		cpus.get() > 1 || std::env::var_os("SWOLE_ONE_CPU").is_some(),
		"this process may use {cpus} CPU"
	);
	let (send, work) = std::sync::mpsc::channel();
	let (done, recv) = std::sync::mpsc::channel();
	std::thread::spawn(move || {
		for n in work {
			done.send(spin(n)).unwrap();
		}
	});
	Worker { send, recv }
}

/// Spins 100,000 times on a thread that ran before the count started, which it includes.
#[bench(setup = worker)]
fn handed(worker: &Worker) -> u64 {
	worker.send.send(100_000).unwrap();
	worker.recv.recv().unwrap()
}

mod inner {
	/// `heavy`, built from the case's argument.
	fn from(arg: &str) -> super::Heavy {
		let mut heavy = super::heavy();
		heavy.0[0] = arg.len() as u64;
		heavy
	}

	#[swole::bench(args = ["a", "bc"], setup = from)]
	fn nested(heavy: &mut super::Heavy) -> u64 {
		heavy.0[0] += 1;
		super::spin(1000)
	}
}

fn main() {
	swole::main();
}

/// Fourth invocation in a measured process is the terminal count. The startup
/// probe, one-call warmup and kept sample each execute once before it.
#[bench]
fn spike_late() -> u64 {
    static CALL: AtomicU64 = AtomicU64::new(0);
    if CALL.fetch_add(1, Ordering::Relaxed)==3 {
        std::thread::spawn(|| black_box(spin(1000))).join().unwrap();
    }
    spin(8_000_000)
}
