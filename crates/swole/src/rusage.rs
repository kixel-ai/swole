//! What the operating system accounts a process for, from `getrusage`, on Linux and macOS.

/// What the process used over a window, but for its peak memory, which is the process's own.
/// Each count is none over a window where it fell, which no read recovers.
#[derive(Clone, Copy)]
pub struct Usage {
	pub user_ns: u64,
	pub system_ns: u64,
	/// Whether the CPU time splits into user and system as read: not over a window where either
	/// fell, whose CPU time is then all in `system_ns`.
	pub split: bool,
	/// The most memory the process has held resident, in bytes, at any time it ran.
	pub max_rss: u64,
	pub minor_faults: Option<u64>,
	pub major_faults: Option<u64>,
	pub voluntary_switches: Option<u64>,
	pub involuntary_switches: Option<u64>,
}

impl Default for Usage {
	fn default() -> Self {
		Self {
			user_ns: 0,
			system_ns: 0,
			split: true,
			max_rss: 0,
			minor_faults: Some(0),
			major_faults: Some(0),
			voluntary_switches: Some(0),
			involuntary_switches: Some(0),
		}
	}
}

impl Usage {
	/// What the whole process, every thread of it, has used so far.
	pub fn now() -> Self {
		let mut usage = Rusage::default();
		// SAFETY: `usage` is a `struct rusage`, which the call fills.
		let done = unsafe { getrusage(RUSAGE_SELF, &mut usage) };
		assert_eq!(done, 0, "getrusage takes RUSAGE_SELF");
		let ns = |time: Timeval| time.sec as u64 * 1_000_000_000 + time.usec as u64 * 1_000;
		Self {
			user_ns: ns(usage.utime),
			system_ns: ns(usage.stime),
			split: true,
			max_rss: usage.maxrss as u64 * MAX_RSS_UNIT,
			minor_faults: Some(usage.minflt as u64),
			major_faults: Some(usage.majflt as u64),
			voluntary_switches: Some(usage.nvcsw as u64),
			involuntary_switches: Some(usage.nivcsw as u64),
		}
	}

	/// What was used from `start` to `self`, added to `total`, whose peak memory becomes this one's.
	pub fn add_since(self, start: Self, total: &mut Self) {
		// macOS splits the process's CPU time between user and system as it reads it, so either can
		// fall between two reads while their sum does not: then the sum's rise is known, but not
		// how it splits.
		let cpu = (self.user_ns + self.system_ns).saturating_sub(start.user_ns + start.system_ns);
		match (
			self.user_ns.checked_sub(start.user_ns),
			self.system_ns.checked_sub(start.system_ns),
		) {
			(Some(user), Some(system)) => {
				total.user_ns += user;
				total.system_ns += system;
			}
			_ => {
				total.system_ns += cpu;
				total.split = false;
			}
		}
		total.max_rss = self.max_rss;
		// A count can fall too: macOS reports minor faults as all faults less page-ins, two counters
		// it reads apart, and drops the counts of threads that exit. A count that fell is unknown.
		let since = |total: &mut Option<u64>, end: Option<u64>, start: Option<u64>| {
			*total = (|| Some(total.as_ref()? + end?.checked_sub(start?)?))();
		};
		since(&mut total.minor_faults, self.minor_faults, start.minor_faults);
		since(&mut total.major_faults, self.major_faults, start.major_faults);
		since(
			&mut total.voluntary_switches,
			self.voluntary_switches,
			start.voluntary_switches,
		);
		since(
			&mut total.involuntary_switches,
			self.involuntary_switches,
			start.involuntary_switches,
		);
	}

	/// The usage as the harness prints it, after `swole rusage `: `-` for a count that fell, and
	/// for the user time of a window whose split is unknown, beside its whole CPU time.
	pub fn fields(&self) -> String {
		let count = |count: Option<u64>| count.map_or_else(|| "-".to_owned(), |count| count.to_string());
		let (user, cpu) = if self.split {
			(self.user_ns.to_string(), self.system_ns)
		} else {
			("-".to_owned(), self.user_ns + self.system_ns)
		};
		format!(
			"{} {} {} {} {} {} {}",
			user,
			cpu,
			self.max_rss,
			count(self.minor_faults),
			count(self.major_faults),
			count(self.voluntary_switches),
			count(self.involuntary_switches)
		)
	}
}

const RUSAGE_SELF: i32 = 0;

/// Linux counts peak memory in KiB, macOS in bytes.
#[cfg(target_os = "macos")]
const MAX_RSS_UNIT: u64 = 1;
#[cfg(not(target_os = "macos"))]
const MAX_RSS_UNIT: u64 = 1024;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Timeval {
	sec: i64,
	#[cfg(not(target_os = "macos"))]
	usec: i64,
	/// macOS's is a 32-bit field, then padding.
	#[cfg(target_os = "macos")]
	usec: i32,
	#[cfg(target_os = "macos")]
	_pad: i32,
}

/// `struct rusage`, whose fields after the times are each a `long`.
#[repr(C)]
#[derive(Default)]
struct Rusage {
	utime: Timeval,
	stime: Timeval,
	maxrss: i64,
	ixrss: i64,
	idrss: i64,
	isrss: i64,
	minflt: i64,
	majflt: i64,
	nswap: i64,
	inblock: i64,
	oublock: i64,
	msgsnd: i64,
	msgrcv: i64,
	nsignals: i64,
	nvcsw: i64,
	nivcsw: i64,
}

unsafe extern "C" {
	fn getrusage(who: i32, usage: *mut Rusage) -> i32;
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_cpu_time_split_that_falls_is_unknown() {
		let read = |user_ns, system_ns| Usage {
			user_ns,
			system_ns,
			..Usage::default()
		};
		let mut total = Usage::default();
		read(1100, 1000).add_since(read(1000, 1000), &mut total);
		assert_eq!((total.user_ns, total.system_ns, total.split), (100, 0, true));
		// 100 ns more CPU, though the split moved 30 ns of the start's user time to the system: the
		// rise is known, its split is not, from then on.
		read(970, 1130).add_since(read(1000, 1000), &mut total);
		assert_eq!(total.user_ns + total.system_ns, 200);
		assert!(!total.split);
		// A count that fell is unknown from then on, and printed so; the others still add.
		let faults = |minor, major| Usage {
			minor_faults: Some(minor),
			major_faults: Some(major),
			..Usage::default()
		};
		faults(9, 1).add_since(faults(5, 0), &mut total);
		assert_eq!((total.minor_faults, total.major_faults), (Some(4), Some(1)));
		faults(5, 2).add_since(faults(9, 1), &mut total);
		assert_eq!((total.minor_faults, total.major_faults), (None, Some(2)));
		faults(9, 3).add_since(faults(5, 2), &mut total);
		assert_eq!(total.minor_faults, None);
		assert_eq!(total.fields(), "- 200 0 - 3 0 0");
	}
}
