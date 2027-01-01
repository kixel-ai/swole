use super::*;
use crate::{Cpuid, process::Launch, state};

#[test]
fn invalid_sqe_is_dropped_once_and_the_next_slot_runs() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	let (ring, _fd) = Ring::new(2, 4, true);
	let array = ring.array.unwrap();
	ring.word(array).store(2, Ordering::Relaxed);
	ring.word(at::SQ_TAIL).store(2, Ordering::Release);
	assert_eq!(ring.submit(&mut d, 2), INVALID);
	assert_eq!(ring.word(at::SQ_HEAD).load(Ordering::Acquire), 1);
	assert_eq!(ring.ready(), 0);
	assert_eq!(ring.submit(&mut d, 2), 1);
	assert_eq!(ring.word(at::SQ_DROPPED).load(Ordering::Relaxed), 1);
	assert_eq!(ring.ready(), 1);
}

#[test]
fn guest_pointer_faults_are_errno_results() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	let mut page = memmap2::MmapMut::map_anon(crate::mem::PAGE as usize).unwrap();
	let addr = page.as_mut_ptr() as u64;
	// A logical PROT_NONE mapping is enough to exercise every checked accessor. The
	// host page remains writable, so a missing permission check would be observable.
	d.mem.insert(addr, addr + crate::mem::PAGE, libc::PROT_NONE, None);
	assert_eq!(inet::store(&mut d, addr, &[1]), -(libc::EFAULT as i64));
	assert_eq!(d.mem.access(addr, 1, libc::PROT_READ), Err(-(libc::EFAULT as i64)));
	assert_eq!(d.mem.access(u64::MAX - 1, 8, libc::PROT_READ), Err(-(libc::EFAULT as i64)));
	let host_heap_storage = [0u8; 1];
	let host_heap = host_heap_storage.as_ptr() as u64;
	assert_eq!(d.mem.access(host_heap, 1, libc::PROT_READ), Err(-(libc::EFAULT as i64)));
}

#[test]
fn io_uring_futex_pointer_fault_posts_efault() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	let (ring, _fd) = Ring::new(2, 4, false);
	let mut sqe = [0u8; SQE as usize];
	sqe[0] = OP_FUTEX_WAIT;
	sqe[4..8].copy_from_slice(&((FUTEX2_SIZE_U32 | FUTEX2_PRIVATE) as u32).to_le_bytes());
	sqe[8..16].copy_from_slice(&1u64.to_le_bytes());
	sqe[16..24].copy_from_slice(&0xdead_beec_u64.to_le_bytes());
	sqe[32..40].copy_from_slice(&7u64.to_le_bytes());
	sqe[48..56].copy_from_slice(&1u64.to_le_bytes());
	ring.issue(&mut d, &sqe);
	assert_eq!(ring.ready(), 1);
	let tail = ring.word(at::CQ_TAIL).load(Ordering::Acquire);
	let slot = at::CQES + (tail.wrapping_sub(1) & (ring.cq_entries - 1)) * CQE;
	// SAFETY: the ring wrote a complete CQE at this slot before publishing its tail.
	let result = unsafe { (ring.memory.view.add(slot as usize + 8) as *const i32).read_unaligned() };
	assert_eq!(result, -(libc::EFAULT));
}

#[test]
fn io_uring_futex_wait_completes_when_thread_exit_wakes_clear_tid() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	let mut buffers = [(); 2].map(|_| memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap());
	// SAFETY: each scratch mapping is owned by this test and remains live below.
	let exiting = unsafe { &mut *buffers[0].as_mut_ptr().cast::<State>() };
	// SAFETY: this second scratch mapping is disjoint and owned by this test.
	let survivor = unsafe { &mut *buffers[1].as_mut_ptr().cast::<State>() };
	exiting.tid = 1;
	survivor.tid = 2;
	Dbt::reset_trace(exiting);
	Dbt::reset_trace(survivor);

	let mut clear_tid = 1u32;
	let clear_tid_addr = (&raw mut clear_tid).addr() as u64;
	d.mem.insert(
		clear_tid_addr,
		clear_tid_addr + 4,
		libc::PROT_READ | libc::PROT_WRITE,
		None,
	);
	d.threads.insert(1, crate::thread::Thread::new(exiting, clear_tid_addr));
	d.threads.insert(2, crate::thread::Thread::new(survivor, 0));

	let (ring, fd) = Ring::new(2, 4, false);
	let ring = Rc::new(File {
		nonblock: Cell::new(false),
		kind: Kind::Uring(ring),
	});
	let fd = fd.into_raw_fd();
	d.reactor.insert(fd, libc::O_CLOEXEC, ring.clone());
	let Kind::Uring(ring) = &ring.kind else { unreachable!() };
	let mut sqe = [0u8; SQE as usize];
	sqe[0] = OP_FUTEX_WAIT;
	sqe[4..8].copy_from_slice(&((FUTEX2_SIZE_U32 | FUTEX2_PRIVATE) as u32).to_le_bytes());
	sqe[8..16].copy_from_slice(&1u64.to_le_bytes());
	sqe[16..24].copy_from_slice(&clear_tid_addr.to_le_bytes());
	sqe[32..40].copy_from_slice(&0x1234u64.to_le_bytes());
	sqe[48..56].copy_from_slice(&1u64.to_le_bytes());
	ring.issue(&mut d, &sqe);
	assert_eq!(ring.ready(), 0);

	// `exit_thread` performs the kernel's clear-child-tid store and wakes the matching
	// io_uring futex waiter before it removes the guest thread.
	// SAFETY: pthread_sigmask writes the current thread mask to the zeroed sigset.
	let mut old = unsafe { std::mem::zeroed() };
	// SAFETY: a null `set` queries the current mask without changing it.
	unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), &mut old) };
	assert!(matches!(d.exit_thread(exiting, 0), crate::dispatch::Step::Stop));
	// SAFETY: `old` came from pthread_sigmask on this thread.
	unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut()) };
	assert_eq!(clear_tid, 0);
	assert_eq!(d.threads.len(), 1);
	assert_eq!(ring.ready(), 1);
	let tail = ring.word(at::CQ_TAIL).load(Ordering::Acquire);
	let slot = at::CQES + (tail.wrapping_sub(1) & (ring.cq_entries - 1)) * CQE;
	// SAFETY: `futex_wake` published this CQE before returning.
	let result = unsafe { (ring.memory.view.add(slot as usize + 8) as *const i32).read_unaligned() };
	assert_eq!(result, 0);
}
