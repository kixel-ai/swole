use std::collections::BTreeSet;

use super::describe;

#[test]
fn names_known_x86_64_calls_and_leaves_unknown_numbers_numeric() {
	assert_eq!(describe(0), "0 (read)");
	assert_eq!(describe(332), "332 (statx)");
	assert_eq!(describe(424), "424 (pidfd_send_signal)");
	assert_eq!(describe(337), "337");
	assert_eq!(describe(9999), "9999");
}

/// Every system call the runtime's own source names has a name here, so no refusal of one shows a
/// bare number.
#[test]
fn names_every_call_the_runtime_dispatches() {
	let named: BTreeSet<String> = (0..1000)
		.filter_map(|nr| Some(describe(nr).split_once(" (")?.1.trim_end_matches(')').to_owned()))
		.collect();
	let mut dispatched = BTreeSet::new();
	for source in [
		include_str!("../dispatch/mod.rs"),
		include_str!("../dispatch/mem.rs"),
		include_str!("../dispatch/path.rs"),
		include_str!("../dispatch/syscall.rs"),
		include_str!("../dispatch/vfile.rs"),
		include_str!("../process.rs"),
		include_str!("../reactor.rs"),
		include_str!("../reactor/inet.rs"),
		include_str!("../reactor/poll.rs"),
		include_str!("../reactor/uring.rs"),
		include_str!("../signal.rs"),
		include_str!("../thread.rs"),
	] {
		dispatched.extend(source.split("libc::SYS_").skip(1).map(|rest| {
			let end = rest
				.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
				.unwrap_or(rest.len());
			rest[..end].to_owned()
		}));
	}
	assert!(dispatched.len() > 100, "found only {} calls", dispatched.len());
	let missing: Vec<_> = dispatched.difference(&named).collect();
	assert!(missing.is_empty(), "unnamed: {missing:?}");
}
