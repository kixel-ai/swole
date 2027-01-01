use std::collections::BTreeSet;

use super::*;

#[test]
fn the_launch_counts_on_from_its_own_id() {
	let ids: Vec<_> = std::iter::successors(Some(PID + 1), |&id| Some(following(id)))
		.take(4)
		.collect();
	assert_eq!(ids, [4243, 4244, 4245, 4246]);
}

/// No process gives an id twice to its own threads and children, nor the launch's ids, nor one
/// past Linux's own limit.
#[test]
fn a_process_never_repeats_an_id() {
	for parent in PID + 1..PID + 200 {
		let first = block(parent);
		assert_eq!(first % BLOCK, 0);
		let ids: Vec<_> = std::iter::successors(Some(first), |&id| Some(following(id)))
			.take(1000)
			.collect();
		assert!(ids.iter().all(|id| (BLOCKS..PID_MAX).contains(id)));
		assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len(), "{parent}");
	}
}

/// The host can answer two threads' waits with one child, and the one that only looks may resume
/// after the one that took it.
#[test]
fn a_wait_names_a_child_another_wait_took() {
	let (_code, mut d) = crate::dispatch::test_dbt();
	d.launch.children.insert(4243, 99);
	let wait = |call, out, keep| {
		// SAFETY: a siginfo_t is valid at zero.
		let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
		info.si_signo = libc::SIGCHLD;
		info.si_code = libc::CLD_EXITED;
		// SAFETY: the kernel's layout, whose fifth word is the child's id.
		unsafe { (&raw mut info).cast::<i32>().add(4).write(99) };
		Reaped {
			call,
			out,
			keep,
			status: 0,
			info,
		}
	};
	assert_eq!(wait(libc::SYS_wait4, 0, false).reap(&mut d, 99), 4243);
	assert!(d.launch.children.is_empty());
	assert_eq!(wait(libc::SYS_waitid, 0, true).reap(&mut d, 0), 0);
	assert_eq!(d.reaped.get(&99), Some(&4243));
}
