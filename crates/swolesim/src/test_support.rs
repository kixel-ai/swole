//! Small helpers shared by platform-specific tests.

/// Run a test body in a fresh copy of the test binary.
///
/// Native oracle tests deliberately use fixed guest addresses and may change the host FS base.
/// The child keeps those effects away from libtest and lets the body compare native and
/// translated execution in one process.
pub(crate) fn isolated(test: impl FnOnce()) {
	let thread = std::thread::current();
	isolated_as(thread.name().expect("isolated test must have a libtest name"), test);
}

/// [`isolated`] for a caller that knows the full path of its libtest test.
pub(crate) fn isolated_as(name: &str, test: impl FnOnce()) {
	const CHILD: &str = "SWOLESIM_ISOLATED_TEST";
	if std::env::var(CHILD).as_deref() == Ok(name) {
		test();
		return;
	}
	let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
		.args(["--exact", name, "--include-ignored", "--format", "pretty", "--nocapture"])
		.env(CHILD, name)
		.output()
		.expect("spawn isolated test");
	if output.status.success() {
		eprint!("{}", String::from_utf8_lossy(&output.stderr));
	}
	let stdout = String::from_utf8_lossy(&output.stdout);
	assert!(
		output.status.success() && stdout.contains("1 passed"),
		"{stdout}\n{}",
		String::from_utf8_lossy(&output.stderr)
	);
}

#[test]
fn isolated_runs_an_explicitly_selected_ignored_test() {
	isolated_as("test_support::ignored_fixture", || unreachable!());
}

#[test]
#[ignore = "selected by isolated_runs_an_explicitly_selected_ignored_test"]
fn ignored_fixture() {
	isolated(|| {});
}

pub(crate) mod pmu {
	use std::io::{self, Read};

	pub(crate) fn open_error<T>(err: io::Error) -> io::Result<Option<T>> {
		match err.raw_os_error() {
			Some(libc::EACCES | libc::EPERM | libc::ENOENT | libc::ENODEV | libc::ENOSYS | libc::EOPNOTSUPP) => Ok(None),
			_ => Err(err),
		}
	}

	// Cumulative time_enabled, time_running, instructions and far branches (0 if unwitnessed).
	pub(crate) type Totals = [u64; 4];

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub(crate) struct Reading {
		pub(crate) instructions: u64,
		pub(crate) enabled: u64,
		pub(crate) running: u64,
		pub(crate) far_branches: Option<u64>,
	}

	#[derive(Clone, Copy)]
	pub(crate) enum Format {
		Single,
		Group { witnessed: bool },
	}

	pub(crate) fn read_interval(mut fd: impl Read, format: Format, totals: &mut Totals) -> io::Result<Reading> {
		let mut bytes = [0; size_of::<u64>() + size_of::<Totals>()];
		let words = match format {
			Format::Single => 3,
			Format::Group { witnessed } => 4 + usize::from(witnessed),
		};
		match fd.read(&mut bytes)? {
			0 => {
				return Err(io::Error::other(
					"pinned instructions:u counter could not be scheduled (EOF)",
				));
			}
			n if n != words * size_of::<u64>() => {
				return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short perf counter read"));
			}
			_ => (),
		}
		let raw: [u64; 5] = std::array::from_fn(|i| u64::from_ne_bytes(bytes.as_chunks::<8>().0[i]));
		// A single value precedes its times. PERF_FORMAT_GROUP puts the member count
		// first, then the times, then all values in group order.
		let total = match format {
			Format::Single => [raw[1], raw[2], raw[0], 0],
			Format::Group { witnessed } => {
				let [nr, total @ ..] = raw;
				let members = 1 + u64::from(witnessed);
				if nr != members {
					return Err(io::Error::other(format!("perf group has {nr} members, expected {members}")));
				}
				total
			}
		};
		let mut interval = [0; 4];
		for (i, (now, before)) in total.iter().zip(*totals).enumerate() {
			interval[i] = now
				.checked_sub(before)
				.ok_or_else(|| io::Error::other("perf counter went backwards"))?;
		}
		let [enabled, running, instructions, far_branches] = interval;
		if enabled == 0 {
			return Err(io::Error::other("instructions:u time_enabled is zero"));
		}
		if running != enabled {
			return Err(io::Error::other(format!(
				"multiplexed instructions:u (time_enabled={enabled}, time_running={running})"
			)));
		}
		*totals = total;
		Ok(Reading {
			instructions,
			enabled,
			running,
			far_branches: matches!(format, Format::Group { witnessed: true }).then_some(far_branches),
		})
	}

	#[test]
	fn counter_read_checks_each_interval() {
		let previous = [130, 130, 60, 1];
		let read = |words: &[u64], witnessed| {
			let bytes: Vec<_> = words.iter().copied().flat_map(u64::to_ne_bytes).collect();
			let mut totals = previous;
			let result = read_interval(&bytes[..], Format::Group { witnessed }, &mut totals);
			if result.is_err() {
				assert_eq!(totals, previous);
			}
			result
		};
		let mut expected = Reading {
			instructions: 24,
			enabled: 92,
			running: 92,
			far_branches: Some(2),
		};
		assert_eq!(read(&[2, 222, 222, 84, 3], true).unwrap(), expected);
		// An unwitnessed group has one member, and its witness total stays zero.
		expected.far_branches = None;
		let single: Vec<_> = [1u64, 92, 92, 24].into_iter().flat_map(u64::to_ne_bytes).collect();
		assert_eq!(read_interval(&single[..], Format::Group { witnessed: false }, &mut [0; 4]).unwrap(), expected);
		let mut totals = [0; 4];
		let ungrouped: Vec<_> = [24u64, 92, 92].into_iter().flat_map(u64::to_ne_bytes).collect();
		assert_eq!(read_interval(&ungrouped[..], Format::Single, &mut totals).unwrap(), expected);
		assert_eq!(totals, [92, 92, 24, 0]);
		for (words, reason) in [
			([2, 222, 221, 84, 2], "multiplexed"),
			([2, 130, 130, 84, 2], "time_enabled is zero"),
			([2, 222, 222, 59, 2], "backwards"),
			([2, 222, 222, 84, 0], "backwards"),
			([2, 129, 129, 84, 2], "backwards"),
			([2, 222, 129, 84, 2], "backwards"),
			([1, 222, 222, 84, 2], "1 members, expected 2"),
		] {
			let error = read(&words, true).unwrap_err();
			assert!(error.to_string().contains(reason), "{error}");
		}
		let eof = read(&[], true).unwrap_err();
		assert!(eof.to_string().contains("could not be scheduled (EOF)"), "{eof}");
		// A read missing the witness is as short as a truncated one.
		for (words, witnessed) in [(&[1, 222, 222, 84][..], true), (&[1][..], false)] {
			assert_eq!(read(words, witnessed).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
		}
	}

	#[test]
	fn only_unavailable_events_can_skip_parity() {
		for errno in [
			libc::EACCES,
			libc::EPERM,
			libc::ENOENT,
			libc::ENODEV,
			libc::ENOSYS,
			libc::EOPNOTSUPP,
		] {
			assert!(open_error::<()>(io::Error::from_raw_os_error(errno)).unwrap().is_none());
		}
		for errno in [libc::EINVAL, libc::EMFILE, libc::EBUSY, libc::EFAULT] {
			assert_eq!(
				open_error::<()>(io::Error::from_raw_os_error(errno))
					.unwrap_err()
					.raw_os_error(),
				Some(errno)
			);
		}
	}
}
