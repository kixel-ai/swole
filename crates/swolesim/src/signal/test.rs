use super::*;

fn fixture(code: &mut [u8], memory: &mut memmap2::MmapMut) -> (*mut State, Dbt) {
	let mut d = Dbt::new(
		crate::Cpuid::default(),
		crate::process::Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	// SAFETY: the test owns this scratch mapping for the duration of the fixture.
	let s = unsafe { &mut *memory.as_mut_ptr().cast::<State>() };
	s.tid = 1;
	Dbt::reset_trace(s);
	d.threads.insert(1, crate::thread::Thread::new(s, 0));
	(s, d)
}

#[test]
fn signal_frame_round_trips_registers_and_mask() {
	let mut code = memmap2::MmapMut::map_anon(crate::state::CODE_SIZE as usize).unwrap();
	let mut scratch = memmap2::MmapMut::map_anon(crate::state::REGION_SIZE as usize).unwrap();
	let (s, mut d) = fixture(&mut code, &mut scratch);
	// SAFETY: the scratch mapping remains live and exclusively borrowed in this test.
	let s = unsafe { &mut *s };
	let mut stack = memmap2::MmapMut::map_anon(4 * crate::mem::PAGE as usize).unwrap();
	let base = stack.as_mut_ptr() as u64;
	d.mem.insert(base, base + 4 * crate::mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	s.gpr[reg::RAX] = 0x1122_3344_5566_7788;
	s.gpr[reg::RBX] = 0x8877_6655_4433_2211;
	s.gpr[reg::RSP] = base + 4 * crate::mem::PAGE;
	s.rflags = 0x246;
	s.sigmask = bit(libc::SIGUSR2);
	s.pending = bit(libc::SIGUSR1);
	d.sigactions[libc::SIGUSR1 as usize - 1] = [0x4000, 0, 0x5000, bit(libc::SIGUSR2)];
	assert_eq!(deliver(&mut d, s, 0x3000), 0x4000);
	let frame = s.gpr[reg::RSP];
	s.gpr[reg::RSP] = frame + 8;
	assert_eq!(sigreturn(&mut d, s), 0x3000);
	assert_eq!(s.gpr[reg::RAX], 0x1122_3344_5566_7788);
	assert_eq!(s.gpr[reg::RBX], 0x8877_6655_4433_2211);
	assert_eq!(s.gpr[reg::RSP], base + 4 * crate::mem::PAGE);
	assert_eq!(s.sigmask, bit(libc::SIGUSR2));
}

#[test]
fn signal_frame_autodisarm_and_rsp_wraparound_are_fail_closed() {
	let mut code = memmap2::MmapMut::map_anon(crate::state::CODE_SIZE as usize).unwrap();
	let mut scratch = memmap2::MmapMut::map_anon(crate::state::REGION_SIZE as usize).unwrap();
	let (s, mut d) = fixture(&mut code, &mut scratch);
	// SAFETY: the scratch mapping remains live and exclusively borrowed in this test.
	let s = unsafe { &mut *s };
	let mut stack = memmap2::MmapMut::map_anon(4 * crate::mem::PAGE as usize).unwrap();
	let base = stack.as_mut_ptr() as u64;
	d.mem.insert(base, base + 4 * crate::mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	s.gpr[reg::RSP] = base + crate::mem::PAGE;
	s.altstack = [base + 2 * crate::mem::PAGE, SS_AUTODISARM, 2 * crate::mem::PAGE];
	s.pending = bit(libc::SIGUSR1);
	d.sigactions[libc::SIGUSR1 as usize - 1] = [0x4000, libc::SA_ONSTACK as u64, 0, 0];
	deliver(&mut d, s, 0x3000);
	assert_eq!(s.altstack, [0, libc::SS_DISABLE as u64, 0]);
	assert!(frame_top(0, false, [0; 3]).is_none());
}

#[test]
fn sigreturn_rejects_nonzero_xsave_reserved_header() {
	let mut bytes = [0u8; 576];
	let at = bytes.as_mut_ptr() as u64;
	assert!(xsave_reserved_header_is_zero(at));
	// SAFETY: the test's array covers the complete reserved header range.
	unsafe { (at as *mut u64).add(528 / 8).write_unaligned(1) };
	assert!(!xsave_reserved_header_is_zero(at));
}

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
