use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The work requested of a `#[bench(self_timed)]` benchmark. Run one operation for each
/// index in `for i in iterations`, then return the total time. The harness rejects a short
/// loop even during warm-up. For parallel work, see [`Self::split`].
/// `swole bench` reports time per iteration. `swole sim` passes one iteration and counts
/// the entire function, including code outside your timer.
///
/// ```
/// use std::time::{Duration, Instant};
/// use swole::{Iterations, bench, black_box};
///
/// #[bench(self_timed)]
/// fn push(iterations: Iterations) -> Duration {
///     let mut values = Vec::with_capacity(iterations.remaining() as usize);
///     let start = Instant::now();
///     for i in iterations {
///         values.push(i);
///     }
///     let elapsed = start.elapsed();
///     black_box(values);
///     elapsed
/// }
///
/// fn main() {
///     swole::main();
/// }
/// ```
#[derive(Debug)]
pub struct Iterations {
	work: Range<u64>,
	ran: u64,
	total: Arc<AtomicU64>,
}

impl Iterations {
	/// How many iterations remain, for sizing a fixture. Reading this consumes none.
	pub fn remaining(&self) -> u64 {
		self.work.end - self.work.start
	}

	/// Divide the remaining indices evenly among `workers` disjoint iterators. Earlier
	/// workers get the remainder, so some shares may be empty (in particular under `sim`).
	/// Consume the shares and join the work before returning. Panics for zero workers.
	///
	/// ```
	/// # fn run(iterations: swole::Iterations) {
	/// std::thread::scope(|scope| {
	///     for share in iterations.split(4) {
	///         scope.spawn(move || {
	///             for i in share {
	///                 std::hint::black_box(i);
	///             }
	///         });
	///     }
	/// });
	/// # }
	/// ```
	pub fn split(self, workers: usize) -> impl ExactSizeIterator<Item = Self> {
		assert!(workers > 0, "cannot split iterations among zero workers");
		let (width, extra) = (self.remaining() / workers as u64, self.remaining() % workers as u64);
		let first = self.work.start;
		let total = self.total.clone();
		(0..workers).map(move |i| {
			let i = i as u64;
			let start = first + i * width + i.min(extra);
			let end = start + width + u64::from(i < extra);
			Self {
				work: start..end,
				ran: 0,
				total: total.clone(),
			}
		})
	}

	/// Check outside the meter or profile, including warm-ups and the one-iteration count.
	pub(crate) fn verify(
		total: &Arc<AtomicU64>,
		expected: u64,
		call: impl FnOnce(Self) -> Duration,
	) -> Result<Duration, String> {
		let elapsed = call(Self {
			work: 0..expected,
			ran: 0,
			total: total.clone(),
		});
		let ran = total.load(Ordering::Relaxed);
		if ran != expected {
			return Err(format!("expected {expected} iterations, ran {ran}"));
		}
		Ok(elapsed)
	}
}

impl Iterator for Iterations {
	type Item = u64;

	#[inline]
	fn next(&mut self) -> Option<u64> {
		let i = self.work.next()?;
		self.ran += 1;
		Some(i)
	}
}

impl Drop for Iterations {
	fn drop(&mut self) {
		// Publish once per share, keeping atomic operations out of the benchmark's loop.
		// No index can contribute twice: split consumes its source and partitions only the tail.
		self.total.fetch_add(self.ran, Ordering::Relaxed);
	}
}

#[cfg(test)]
mod test;
