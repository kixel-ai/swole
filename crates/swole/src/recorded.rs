//! Counts a benchmark records itself, such as how many worker turns a call took, which the harness
//! reports beside its own measures.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU64, Ordering};

enum Aggregation {
	Sum,
	Max,
}

enum Unit {
	Count,
	Ns,
	Bytes,
}

/// A sum your benchmark records alongside swole's own measurements.
///
/// Declare a static counter and call [`add`](Self::add) inside the measured function.
///
/// ```
/// static TURNS: swole::Counter = swole::Counter::new("worker_turns");
/// static DELAY: swole::Peak = swole::Peak::new("delay").in_ns();
///
/// #[swole::bench]
/// fn turns() {
///     TURNS.add(3);
///     DELAY.record(45);
///     DELAY.record(12); // The peak stays at 45 ns.
/// }
///
/// fn main() {
///     swole::main();
/// }
/// ```
///
/// [`Counter::new`] sums the values and [`Peak`] keeps the largest. Both default to
/// `count`. Use [`Counter::in_ns`] or [`Counter::in_bytes`] to label the values without converting
/// them. A sample that never adds to a benchmark's counter counts as zero.
///
/// Share one module-level static per name across benchmarks. A static checks at compile time
/// that the name uses 1 to 28 bytes of `[a-z0-9_]` and avoids swole's reserved names.
///
/// ```compile_fail
/// static TURNS: swole::Counter = swole::Counter::new("worker-turns");
/// ```
///
/// ```compile_fail
/// static INSTRUCTIONS: swole::Counter = swole::Counter::new("instructions");
/// ```
///
/// An add fails the benchmark, naming the counter, when no call is being measured: in setup, a
/// `before`, `after` or `each` step, between samples, or from a thread that outlived its call. Exceeding
/// [`u64::MAX`] over a measurement or using a name another counter took also fails the benchmark.
/// A late add that lands while a later call is measured counts toward that call, so gather a
/// worker's count in the call itself.
pub struct Counter(Recorded);

impl Counter {
	/// Sums values over the measured call. In `bench`, each sample reports its sum per iteration.
	/// Use 1 to 28 bytes of lowercase ASCII letters, digits, or `_` for the name.
	pub const fn new(name: &'static str) -> Self {
		Self(Recorded::make(name, Aggregation::Sum))
	}

	/// Declares that this counter's values are nanoseconds.
	#[must_use]
	pub const fn in_ns(mut self) -> Self {
		self.0.unit = Unit::Ns;
		self
	}

	/// Declares that this counter's values are bytes.
	#[must_use]
	pub const fn in_bytes(mut self) -> Self {
		self.0.unit = Unit::Bytes;
		self
	}

	/// Adds `n` to the sum, failing the measurement on overflow.
	#[inline]
	pub fn add(&'static self, n: u64) {
		self.0.touch();
		let previous = self.0.value.fetch_add(n, Ordering::Relaxed);
		if previous.checked_add(n).is_none() {
			misuse(Misuse::Overflow, &self.0);
		}
	}
}

/// The largest value passed to [`record`](Self::record) across all calls in a sample.
///
/// As with [`Counter`], share one module-level static per name, record only inside a
/// measured call, and use the same unit and aggregation throughout the suite.
///
/// ```compile_fail
/// static DELAY: swole::Peak = swole::Peak::new("max-delay");
/// ```
///
/// ```compile_fail
/// static ALLOCS: swole::Peak = swole::Peak::new("alloc_count");
/// ```
///
/// ```compile_fail
/// static DELAY: swole::Peak = swole::Peak::new("delay");
/// DELAY.add(1);
/// ```
pub struct Peak(Recorded);

impl Peak {
	/// Creates a peak in counts. The name follows the same rules as [`Counter::new`].
	pub const fn new(name: &'static str) -> Self {
		Self(Recorded::make(name, Aggregation::Max))
	}

	/// Declares that this peak's values are nanoseconds.
	#[must_use]
	pub const fn in_ns(mut self) -> Self {
		self.0.unit = Unit::Ns;
		self
	}

	/// Declares that this peak's values are bytes.
	#[must_use]
	pub const fn in_bytes(mut self) -> Self {
		self.0.unit = Unit::Bytes;
		self
	}

	/// Raises the sample's peak to `n` if it is larger.
	#[inline]
	pub fn record(&'static self, n: u64) {
		self.0.touch();
		self.0.value.fetch_max(n, Ordering::Relaxed);
	}
}

#[repr(align(64))]
struct Recorded {
	name: &'static str,
	value: AtomicU64,
	aggregation: Aggregation,
	unit: Unit,
	/// Report only counters touched since the last reset.
	touched: AtomicBool,
	/// Registration happens once, even when several threads first touch the same static.
	claimed: AtomicBool,
	next: AtomicPtr<Recorded>,
}

impl Recorded {
	const fn make(name: &'static str, aggregation: Aggregation) -> Self {
		let bytes = name.as_bytes();
		if bytes.is_empty() {
			panic!("a swole counter's name is empty");
		}
		// So the name, with a fingerprint and an environment's hash after it, fits a measure name
		// Kixel Quest takes.
		if bytes.len() > MAX_NAME {
			panic!("a swole counter's name is longer than 28 bytes");
		}
		let mut i = 0;
		while i < bytes.len() {
			if !matches!(bytes[i], b'a'..=b'z' | b'0'..=b'9' | b'_') {
				panic!("a swole counter's name takes only [a-z0-9_]");
			}
			i += 1;
		}
		if matches!(
			bytes,
			b"instructions"
				| b"time" | b"throughput"
				| b"alloc_churn"
				| b"alloc_count"
				| b"alloc_bytes"
				| b"peak_bytes"
				| b"peak_live_bytes"
				| b"retained_bytes"
				| b"setup_bytes"
		) {
			panic!("a swole counter's name is reserved by swole");
		}
		Self {
			name,
			value: AtomicU64::new(0),
			aggregation,
			unit: Unit::Count,
			touched: AtomicBool::new(false),
			claimed: AtomicBool::new(false),
			next: AtomicPtr::new(std::ptr::null_mut()),
		}
	}

	#[inline]
	fn touch(&'static self) {
		if !self.claimed.load(Ordering::Relaxed) {
			self.register();
		}
		if !OPEN.load(Ordering::Relaxed) {
			misuse(Misuse::Outside, self);
		}
		// Read first, so threads adding at once share the line rather than each writing it.
		if !self.touched.load(Ordering::Relaxed) {
			self.touched.store(true, Ordering::Relaxed);
		}
	}

	/// Links the counter into the list the harness reports, at its first update, refusing a second
	/// counter of its name. Lock-free, so it allocates nothing and never blocks the call.
	#[cold]
	fn register(&'static self) {
		if self.claimed.swap(true, Ordering::AcqRel) {
			return;
		}
		let me = self as *const Recorded as *mut Recorded;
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
static HEAD: AtomicPtr<Recorded> = AtomicPtr::new(std::ptr::null_mut());

/// Whether a call is being measured, which every update checks.
static OPEN: AtomicBool = AtomicBool::new(false);

/// How a counter was misused first, as [`Misuse`]'s discriminant, or 0.
static MISUSED: AtomicU8 = AtomicU8::new(0);

/// The counter misused first.
static MISUSED_BY: AtomicPtr<Recorded> = AtomicPtr::new(std::ptr::null_mut());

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
fn misuse(how: Misuse, counter: &'static Recorded) {
	if MISUSED
		.compare_exchange(0, how as u8, Ordering::AcqRel, Ordering::Acquire)
		.is_ok()
	{
		MISUSED_BY.store(counter as *const Recorded as *mut Recorded, Ordering::Release);
	}
}

/// Each counter from `head` down the list.
fn each_from(head: *mut Recorded) -> impl Iterator<Item = &'static Recorded> {
	// SAFETY: only `&'static Recorded`s are ever linked, and a link never changes once published.
	std::iter::successors(unsafe { head.as_ref() }, |counter| unsafe {
		counter.next.load(Ordering::Acquire).as_ref()
	})
}

/// Each registered counter.
fn each() -> impl Iterator<Item = &'static Recorded> {
	each_from(HEAD.load(Ordering::Acquire))
}

/// Starts measuring a call, whose updates count.
#[inline(always)]
pub(crate) fn open() {
	OPEN.store(true, Ordering::Relaxed);
}

/// Stops measuring a call, after which an update is a misuse.
#[inline(always)]
pub(crate) fn close() {
	OPEN.store(false, Ordering::Relaxed);
}

/// Zeroes every counter, before the calls a report covers.
pub(crate) fn reset() {
	for counter in each() {
		counter.value.store(0, Ordering::Relaxed);
		counter.touched.store(false, Ordering::Relaxed);
	}
}

/// A snapshot taken before the sampler drops, formatted the same for counted and timed runs.
pub(crate) struct Reading {
	counter: &'static Recorded,
	value: u64,
}

impl std::fmt::Display for Reading {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let aggregation = match self.counter.aggregation {
			Aggregation::Sum => "sum",
			Aggregation::Max => "max",
		};
		let unit = match self.counter.unit {
			Unit::Count => "count",
			Unit::Ns => "ns",
			Unit::Bytes => "bytes",
		};
		write!(f, "{aggregation} {unit} {} {}", self.value, self.counter.name)
	}
}

/// Each counter updated since [`reset`], by name, and what it counted.
pub(crate) fn values() -> Vec<Reading> {
	let mut values: Vec<_> = each()
		.filter(|counter| counter.touched.load(Ordering::Relaxed))
		.map(|counter| Reading {
			counter,
			value: counter.value.load(Ordering::Relaxed),
		})
		.collect();
	values.sort_unstable_by_key(|reading| reading.counter.name);
	values
}

/// Fails naming the counter first misused, if any was.
pub(crate) fn check() -> Result<(), String> {
	let how = MISUSED.load(Ordering::Acquire);
	if how == 0 {
		return Ok(());
	}
	let counter = loop {
		// SAFETY: MISUSED_BY is null or points to a &'static Recorded, published by misuse.
		if let Some(counter) = unsafe { MISUSED_BY.load(Ordering::Acquire).as_ref() } {
			break counter;
		}
		std::hint::spin_loop();
	};
	let name = counter.name;
	Err(if how == Misuse::Duplicate as u8 {
		format!("two swole counters are named {name}: share one module-level static across benchmarks, or rename one")
	} else if how == Misuse::Overflow as u8 {
		format!("the swole::Counter {name} overflowed")
	} else {
		let (kind, action) = match counter.aggregation {
			Aggregation::Sum => ("Counter", "added to"),
			Aggregation::Max => ("Peak", "recorded"),
		};
		format!(
			"the swole::{kind} {name} was {action} while no call was measured: in setup, a before, after or each step, \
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn counters_are_cache_line_aligned() {
		assert!(align_of::<Counter>() >= 64);
		assert!(align_of::<Peak>() >= 64);
		assert!(size_of::<Counter>() >= 64);
		assert!(size_of::<Peak>() >= 64);
	}
}
