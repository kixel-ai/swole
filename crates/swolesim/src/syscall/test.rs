use std::collections::BTreeSet;

use super::describe;

#[test]
fn names_known_calls_and_leaves_unknown_numbers_numeric() {
	#[cfg(target_arch = "x86_64")]
	let (read, statx, last) = (0, 332, 336);
	#[cfg(target_arch = "aarch64")]
	let (read, statx, last) = (63, 291, 294);
	assert_eq!(describe(read), format!("{read} (read)"));
	assert_eq!(describe(statx), format!("{statx} (statx)"));
	assert!(describe(last).ends_with(')'));
	assert_eq!(describe(last + 1), (last + 1).to_string());
	assert_eq!(describe(423), "423");
	assert_eq!(describe(424), "424 (pidfd_send_signal)");
	assert_eq!(describe(9999), "9999");
	// libc's own numbers name the same calls.
	for (number, name) in [
		(libc::SYS_ioctl, "ioctl"),
		(libc::SYS_epoll_pwait, "epoll_pwait"),
		(libc::SYS_sched_setaffinity, "sched_setaffinity"),
		(libc::SYS_getpriority, "getpriority"),
		(libc::SYS_openat, "openat"),
		(libc::SYS_mmap, "mmap"),
		(libc::SYS_clone, "clone"),
		(libc::SYS_wait4, "wait4"),
		(libc::SYS_execveat, "execveat"),
		(libc::SYS_clone3, "clone3"),
	] {
		assert_eq!(describe(number as u64), format!("{number} ({name})"));
	}
	// No call has these numbers.
	#[cfg(target_arch = "aarch64")]
	assert_eq!([244, 259].map(describe), ["244", "259"]);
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
	#[cfg(target_arch = "x86_64")]
	let legacy: [&str; 0] = [];
	// The calls ARM64 Linux never had, which only the x86-64 runtime dispatches.
	#[cfg(target_arch = "aarch64")]
	let legacy = [
		"access",
		"arch_prctl",
		"dup2",
		"epoll_wait",
		"fork",
		"getpgrp",
		"inotify_init",
		"lstat",
		"mkdir",
		"open",
		"pause",
		"pipe",
		"poll",
		"readlink",
		"rename",
		"rmdir",
		"stat",
		"time",
		"unlink",
		"vfork",
	];
	assert_eq!(missing, legacy, "calls without a name");
}
