//! Counts a benchmark records itself, such as how many worker turns a call took, which the harness
//! reports beside its own measures.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU64, Ordering};

/// A count your benchmark records alongside swole's own measurements.
///
/// Declare a static counter and call [`add`](Self::add) inside the measured function.
///
/// ```
/// static TURNS: swole::Counter = swole::Counter::new("worker_turns");
///
/// #[swole::bench]
/// fn turns() {
///     TURNS.add(3);
/// }
///
/// fn main() {
///     swole::main();
/// }
/// ```
///
/// swole reports the total per call in units of `count`. A call that skips the counter
/// contributes zero. Names must be unique, use only `[a-z0-9_]`, and fit in 1 to 28 bytes.
/// Avoid built-in measure names such as `instructions`. A static checks length and characters
/// at compile time.
///
/// ```compile_fail
/// static TURNS: swole::Counter = swole::Counter::new("worker-turns");
/// ```
///
/// An add fails the benchmark, naming the counter, when no call is being measured: in setup, a
/// `before` or `after` step, between samples, or from a thread that outlived its call. Exceeding
/// [`u64::MAX`] over a measurement or using a name another counter took also fails the benchmark.
/// A late add that lands while a later call is measured counts toward that call, so gather a
/// worker's count in the call itself.
pub struct Counter {
	name: &'static str,
	count: AtomicU64,
	/// Whether an add touched it since [`reset`], so a benchmark reports only the counters it adds
	/// to, never another's that the same process ran before it.
	touched: AtomicBool,
	/// Whether an add has claimed the counter's registration, which happens once.
	claimed: AtomicBool,
	/// The counter registered before it, in the list `HEAD` starts.
	next: AtomicPtr<Counter>,
}

impl Counter {
	/// Creates a counter named with 1 to 28 bytes of lowercase ASCII letters, digits, or `_`.
	pub const fn new(name: &'static str) -> Self {
		let bytes = name.as_bytes();
		if bytes.is_empty() {
			panic!("a swole::Counter's name is empty");
		}
		// So the name, with a fingerprint and an environment's hash after it, fits a measure name
		// Kixel Quest takes.
		if bytes.len() > MAX_NAME {
			panic!("a swole::Counter's name is longer than 28 bytes");
		}
		let mut i = 0;
		while i < bytes.len() {
			if !matches!(bytes[i], b'a'..=b'z' | b'0'..=b'9' | b'_') {
				panic!("a swole::Counter's name takes only [a-z0-9_]");
			}
			i += 1;
		}
		Self {
			name,
			count: AtomicU64::new(0),
			touched: AtomicBool::new(false),
			claimed: AtomicBool::new(false),
			next: AtomicPtr::new(std::ptr::null_mut()),
		}
	}

	/// Adds `n` to what the call being measured counted.
	#[inline]
	pub fn add(&'static self, n: u64) {
		if !self.claimed.load(Ordering::Relaxed) {
			self.register();
		}
		if !OPEN.load(Ordering::Relaxed) {
			misuse(Misuse::Outside, self);
		}
		let previous = self.count.fetch_add(n, Ordering::Relaxed);
		if previous.checked_add(n).is_none() {
			misuse(Misuse::Overflow, self);
		}
		// Read first, so threads adding at once share the line rather than each writing it.
		if !self.touched.load(Ordering::Relaxed) {
			self.touched.store(true, Ordering::Relaxed);
		}
	}

	/// Links the counter into the list the harness reports, at its first add, refusing a second
	/// counter of its name. Lock-free, so it allocates nothing and never blocks the call.
	#[cold]
	fn register(&'static self) {
		if self.claimed.swap(true, Ordering::AcqRel) {
			return;
		}
		let me = self as *const Counter as *mut Counter;
		let mut head = HEAD.load(Ordering::Acquire);
		loop {
			self.next.store(head, Ordering::Relaxed);
			match HEAD.compare_exchange_weak(head, me, Ordering::AcqRel, Ordering::Acquire) {
				Ok(_) => break,
				Err(now) => head = now,
			}
		}
		// Of two counters of one name, the later to link finds the earlier below it.
		if each_from(head).any(|other| other.name == self.name) {
			misuse(Misuse::Duplicate, self);
		}
	}
}

/// The longest name a counter takes.
const MAX_NAME: usize = 28;

/// The last counter registered, which links to the rest.
static HEAD: AtomicPtr<Counter> = AtomicPtr::new(std::ptr::null_mut());

/// Whether a call is being measured, which every add checks.
static OPEN: AtomicBool = AtomicBool::new(false);

/// How a counter was misused first, as [`Misuse`]'s discriminant, or 0.
static MISUSED: AtomicU8 = AtomicU8::new(0);

/// The counter misused first.
static MISUSED_BY: AtomicPtr<Counter> = AtomicPtr::new(std::ptr::null_mut());

#[derive(Clone, Copy)]
#[repr(u8)]
enum Misuse {
	Outside = 1,
	Duplicate = 2,
	Overflow = 3,
}

/// Records the first misuse, which fails the benchmark once the harness checks, rather than a
/// panic a worker thread's runtime could swallow.
#[cold]
fn misuse(how: Misuse, counter: &'static Counter) {
	if MISUSED
		.compare_exchange(0, how as u8, Ordering::AcqRel, Ordering::Acquire)
		.is_ok()
	{
		MISUSED_BY.store(counter as *const Counter as *mut Counter, Ordering::Release);
	}
}

/// Each counter from `head` down the list.
fn each_from(head: *mut Counter) -> impl Iterator<Item = &'static Counter> {
	// SAFETY: only `&'static Counter`s are ever linked, and a link never changes once published.
	std::iter::successors(unsafe { head.as_ref() }, |counter| unsafe {
		counter.next.load(Ordering::Acquire).as_ref()
	})
}

/// Each registered counter.
fn each() -> impl Iterator<Item = &'static Counter> {
	each_from(HEAD.load(Ordering::Acquire))
}

/// Starts measuring a call, whose adds count.
#[inline(always)]
pub(crate) fn open() {
	OPEN.store(true, Ordering::Relaxed);
}

/// Stops measuring a call, after which an add is a misuse.
#[inline(always)]
pub(crate) fn close() {
	OPEN.store(false, Ordering::Relaxed);
}

/// Zeroes every counter, before the calls a report covers.
pub(crate) fn reset() {
	for counter in each() {
		counter.count.store(0, Ordering::Relaxed);
		counter.touched.store(false, Ordering::Relaxed);
	}
}

/// Each counter added to since [`reset`], by name, and what it counted.
pub(crate) fn values() -> Vec<(&'static str, u64)> {
	let mut values: Vec<_> = each()
		.filter(|counter| counter.touched.load(Ordering::Relaxed))
		.map(|counter| (counter.name, counter.count.load(Ordering::Relaxed)))
		.collect();
	values.sort_unstable();
	values
}

/// Fails naming the counter first misused, if any was.
pub(crate) fn check() -> Result<(), String> {
	let how = MISUSED.load(Ordering::Acquire);
	if how == 0 {
		return Ok(());
	}
	// SAFETY: set to a `&'static Counter` before or just after `MISUSED`; spin out that gap.
	let counter = loop {
		if let Some(counter) = unsafe { MISUSED_BY.load(Ordering::Acquire).as_ref() } {
			break counter;
		}
		std::hint::spin_loop();
	};
	let name = counter.name;
	Err(if how == Misuse::Duplicate as u8 {
		format!("two swole::Counters are named {name}")
	} else if how == Misuse::Overflow as u8 {
		format!("the swole::Counter {name} overflowed")
	} else {
		format!(
			"the swole::Counter {name} was added to while no call was measured: in setup, a before or after step, \
			 between samples, or from a thread that outlived its call"
		)
	})
}

/// Forgets a misuse, so one test's does not fail the next.
#[cfg(test)]
pub(crate) fn forgive() {
	MISUSED_BY.store(std::ptr::null_mut(), Ordering::Release);
	MISUSED.store(0, Ordering::Release);
}
