use super::{Clock, Duration, Sample, Side};

pub(super) fn clock(resolution_ns: f64) -> Clock {
	Clock {
		resolution_ns,
		overhead_ns: 15.0,
	}
}

/// A side whose samples take what `nanos` says an iteration takes, given the sample's index,
/// and `step` nanoseconds more an iteration untimed, recording each request in a log shared
/// with another side.
pub(super) struct Fake<'a> {
	pub(super) name: &'static str,
	pub(super) nanos: fn(usize) -> u64,
	pub(super) step: u64,
	pub(super) log: &'a std::cell::RefCell<Vec<(&'static str, u64)>>,
}

impl Side for Fake<'_> {
	fn sample(&mut self, iterations: u64) -> Result<Sample, String> {
		let mut log = self.log.borrow_mut();
		let index = log.iter().filter(|(name, _)| *name == self.name).count();
		log.push((self.name, iterations));
		let nanos = (self.nanos)(index) * iterations;
		Ok(Sample {
			nanos,
			wall: Duration::from_nanos(nanos + self.step * iterations),
			usage: None,
			window: None,
			recorded: Vec::new(),
		})
	}
}
