use super::*;

#[test]
fn a_wake_between_unlock_and_wait_prevents_syscall_entry() {
	let before = epoch();
	// SAFETY: an all-zero context has a PC outside the wait stub.
	let mut context: libc::ucontext_t = unsafe { std::mem::zeroed() };
	wake(WAKE, std::ptr::null_mut(), (&raw mut context).cast());
	// A non-blocking syscall makes an erroneously entered wait observable without hanging.
	assert_eq!(wait(libc::SYS_gettid, &[0; 6], before), -(libc::EINTR as i64));
}

#[test]
fn a_wake_after_the_check_skips_entry_but_preserves_a_completed_wait() {
	// SAFETY: the handler only accesses the saved PC.
	let mut context: libc::ucontext_t = unsafe { std::mem::zeroed() };
	let entered = (&raw const swolesim_entered).addr() as i64;
	let interrupted = (&raw const swolesim_interrupted).addr() as i64;
	let rip = libc::REG_RIP as usize;
	for (pc, expected) in [
		((&raw const swolesim_checked).addr() as i64, interrupted),
		(entered - 2, interrupted),
		(entered, entered),
	] {
		context.uc_mcontext.gregs[rip] = pc;
		wake(WAKE, std::ptr::null_mut(), (&raw mut context).cast());
		assert_eq!(context.uc_mcontext.gregs[rip], expected);
	}
}
