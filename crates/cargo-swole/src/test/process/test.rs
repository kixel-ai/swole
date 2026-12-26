use super::*;

#[test]
fn an_interrupt_during_spawn_kills_the_group_and_reaps_the_leader() {
	// Keep both processes alive on their stdin until the group is signalled. Closing the
	// pipes on a test failure also lets them exit if group cleanup regresses.
	let start = |group| {
		Command::new("cat")
			.stdin(Stdio::piped())
			.process_group(group)
			.spawn()
			.unwrap()
	};
	let mut leader = start(0);
	let pid = leader.id() as i32;
	let mut member = start(pid);
	// The watcher set the flag while the slot still held its reservation.
	let group = AtomicI32::new(-1);
	register(&mut leader, &group, &AtomicBool::new(true));
	assert_eq!(group.load(Ordering::SeqCst), 0);
	// SAFETY: only probe this test's own child, without collecting a status.
	let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
	assert_eq!(waited, -1);
	assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ECHILD));
	assert_eq!(leader.wait().unwrap().signal(), Some(SIGKILL));
	assert_eq!(member.wait().unwrap().signal(), Some(SIGKILL));
}
