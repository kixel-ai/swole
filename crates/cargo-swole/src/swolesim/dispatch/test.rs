use super::*;
use crate::swolesim::sim::{D1MR, IR};

fn dbt(code: &mut [u8]) -> Dbt {
	// Exercise signal delivery and return on 8 KiB stacks even on hosts without AMX.
	let mut leaves = vec![[0; 4]; 19];
	leaves[0] = [0x600e7, 11008, 11008, 0];
	leaves[18] = [8192, 2816, 0, 0]; // XTILEDATA size and offset
	let mut cpu = Cpuid::default();
	cpu.0.insert(0xd, crate::swolesim::Leaf::Indexed(leaves));
	Dbt::new(
		cpu,
		process::Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	)
}

fn scratch(d: &mut Dbt, memory: &mut [u8], tid: u64) -> *mut State {
	// SAFETY: page-aligned zero-filled translator scratch, held for the duration of the test.
	let s = unsafe { &mut *memory.as_mut_ptr().cast::<State>() };
	s.tid = tid;
	Dbt::reset_trace(s);
	d.threads.insert(tid, Thread::new(s, 0));
	s
}

fn trace(s: &mut State, entries: &[u64]) {
	// SAFETY: the small fixture trace fits in the thread's scratch.
	unsafe { std::ptr::copy_nonoverlapping(entries.as_ptr(), s.trace_ptr as *mut u64, entries.len()) };
	s.trace_ptr += entries.len() as u64 * 8;
}

#[test]
fn handoff_orders_cache_accesses_and_keeps_each_call_on_its_thread() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut buffers = [(); 2].map(|_| memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap());
	let a = scratch(&mut d, &mut buffers[0], 1);
	let b = scratch(&mut d, &mut buffers[1], 2);
	// SAFETY: disjoint scratch mappings owned by this test.
	let (a, b) = unsafe { (&mut *a, &mut *b) };
	d.mode = 1;
	// call, load, return, resume, and the other thread's load.
	let blocks: [&[u8]; 5] = [
		&[0xe8, 0, 0, 0, 0],
		&[0x8b, 7, 0x0f, 5],
		&[0xc3],
		&[0x0f, 5],
		&[0x8b, 6, 0x0f, 5],
	];
	let ids = blocks.map(|bytes| {
		let rip = bytes.as_ptr() as u64;
		d.mem
			.insert(rip, rip + bytes.len() as u64, libc::PROT_READ | libc::PROT_EXEC, None);
		d.code_for(rip, 1);
		u64::from(d.jit.infos.last().unwrap().first_event)
	});
	let [call, load, ret, resume, worker] = ids;
	d.unpark(a);
	trace(a, &[call, 0x8000, 0x8000, load, 0x1000]);
	d.park(a, None);
	d.unpark(b);
	trace(b, &[worker, 0x1000]);
	d.drain(b);
	let (_, costs) = d.sim.block_costs(&d.jit.infos).find(|&(b, _)| b == 4).unwrap();
	assert_eq!(costs.0[D1MR], 0, "the first thread warmed the line");
	assert_eq!(d.sim.stack(), [4]);
	d.park(b, None);
	d.unpark(a);
	assert_eq!(d.sim.stack(), [1, 0]);
	// A signal interrupts the same call. The handler runs on its own call chain,
	// and sigreturn restores the interrupted chain even after a stack switch.
	let mut alt = [0u8; libc::SIGSTKSZ];
	let base = alt.as_mut_ptr() as u64;
	let size = std::mem::size_of_val(&alt) as u64;
	d.mem
		.insert(base, base + size, libc::PROT_READ | libc::PROT_WRITE, None);
	a.altstack = [base, 0, size];
	a.gpr[reg::RSP] = 0x8000;
	a.pending = signal::bit(libc::SIGUSR1);
	d.sigactions[libc::SIGUSR1 as usize - 1] = [0x4000, libc::SA_ONSTACK as u64, 0x5000, 0];
	assert_eq!(signal::deliver(&mut d, a, 0x3000), 0x4000);
	assert!(d.sim.stack().is_empty());
	trace(a, &[worker, 0x1000]);
	a.gpr[reg::RSP] += 8;
	assert_eq!(signal::sigreturn(&mut d, a), 0x3000);
	assert_eq!(d.sim.stack(), [1, 0]);
	// Another handler leaves via siglongjmp, bypassing the restorer. Its indirect
	// jump lands back in the interrupted function, still inside the call.
	a.pending = signal::bit(libc::SIGUSR1);
	assert_eq!(signal::deliver(&mut d, a, 0x3000), 0x4000);
	trace(a, &[worker, 0x1000]);
	a.gpr[reg::RSP] = 0x8000;
	a.ibl_target = blocks[2].as_ptr() as u64;
	a.exit = 0;
	assert!(matches!(exit(&mut d, a), Step::Resume));
	assert!(d.threads[&a.tid].saved.is_empty());
	trace(a, &[ret, 0x8000, 0x8008, resume]);
	d.drain(a);
	assert_eq!(d.sim.calls[&1].costs.0[IR], 3, "only the load, syscall and return");
}

#[test]
fn draining_for_attribution_does_not_extend_a_turn() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	s.blocks_left = 1;
	d.drain(s);
	assert_eq!(s.blocks_left, 1, "the next block must check for a waiting peer");
}

#[test]
fn allocation_resuming_in_another_window_is_live_but_not_charged() {
	use crate::swolesim::heap::Fn;
	for measuring in [false, true] {
		let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let mut d = dbt(&mut code);
		let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
		// SAFETY: this test owns the thread's scratch.
		let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
		let ret = 0x4000u64;
		s.gpr[reg::RSP] = (&raw const ret).addr() as u64;
		s.gpr[reg::RDI] = 42;
		d.heap.enter(Fn::Malloc, &s.gpr, None);
		s.gpr[reg::RSP] += 8;
		s.gpr[reg::RAX] = 0x7000;
		d.heap.returned(ret, &s.gpr);
		s.gpr[reg::RSP] -= 8;
		if measuring {
			d.heap.start();
			s.gpr[reg::RDI] = 0x7000;
			s.gpr[reg::RSI] = 84;
			d.heap.enter(Fn::Realloc, &s.gpr, Some(vec![0]));
		} else {
			d.heap.enter(Fn::Malloc, &s.gpr, None);
		}
		d.park(s, None);
		if measuring {
			d.heap.stop();
		}
		d.heap.start();
		d.unpark(s);
		s.gpr[reg::RSP] += 8;
		s.gpr[reg::RAX] = 0x8000;
		d.heap.returned(ret, &s.gpr);
		assert!(d.heap.contains(0x8000));
		assert_eq!(d.heap.contains(0x7000), !measuring);
		assert_eq!(d.heap.counts.allocs, 0);
		assert_eq!(d.heap.counts.retained, 0);
		assert!(d.heap.stacks.is_empty());
	}
}

#[test]
fn a_signal_during_a_yield_cannot_restart_a_completed_sleep() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut stack = [0u64; 1024];
	let base = stack.as_mut_ptr() as u64;
	d.mem
		.insert(base, base + 8192, libc::PROT_READ | libc::PROT_WRITE, None);
	d.jit.blocks[0].insert(0x4000, state::CODE);
	let ts = [0u64, 10_000_000];
	for flags in [libc::SA_RESTART, 0] {
		d.sigactions[libc::SIGUSR1 as usize - 1] = [0x4000, flags as u64, 0x5000, 0];
		s.gpr[reg::RSP] = base + 8192;
		s.gpr[reg::RAX] = libc::SYS_nanosleep as u64;
		s.gpr[reg::RDI] = ts.as_ptr() as u64;
		let before = d.clock;
		let Outcome::Block(blocked) = syscall(&mut d, s, 0x3000) else {
			panic!()
		};
		assert_eq!(d.clock - before, ts[1]);
		s.pending = signal::bit(libc::SIGUSR1);
		assert!(matches!(
			unblocked(&mut d, s, blocked, -(libc::EINTR as i64)),
			Step::Resume
		));
		s.gpr[reg::RSP] += 8;
		assert_eq!(signal::sigreturn(&mut d, s), 0x3000);
		assert_eq!(s.gpr[reg::RAX], 0);
	}
}

#[test]
fn executable_invalidation_precedes_resume() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns its thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let bytes = [0x0fu8, 5];
	let rip = bytes.as_ptr() as u64;
	d.mem.insert(rip, rip + 2, libc::PROT_READ | libc::PROT_EXEC, None);
	d.code_for(rip, 0);
	d.mem.dropped_code.push(0x1000..0x2000);
	s.gpr[reg::RAX] = libc::SYS_getpid as u64;
	s.exit = d.jit.exits.len() as u64;
	d.jit.exits.push(Exit::Special {
		kind: Special::Syscall,
		next: rip,
		mode: 0,
	});
	assert!(matches!(exit(&mut d, s), Step::Resume));
	assert_eq!(d.jit.blocks[0].get(&rip), Some(&s.next));
}

#[test]
fn ignored_signals_do_not_interrupt_a_wait() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// SAFETY: zero is a valid initial guest state, no scratch access is needed.
	let mut s: State = unsafe { std::mem::zeroed() };
	s.pending = signal::bit(libc::SIGWINCH);
	assert_eq!(signal::restarts(&mut d, &mut s), None);
	d.sigactions[libc::SIGUSR1 as usize - 1][0] = 1;
	s.pending = signal::bit(libc::SIGUSR1);
	assert_eq!(signal::restarts(&mut d, &mut s), None);
}

#[test]
fn sysinfo_reports_the_pinned_guest_view() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut out = std::mem::MaybeUninit::<libc::sysinfo>::uninit();
	let address = out.as_mut_ptr() as u64;
	d.mem.insert(
		address,
		address + std::mem::size_of::<libc::sysinfo>() as u64,
		libc::PROT_READ | libc::PROT_WRITE,
		None,
	);
	s.gpr[reg::RAX] = libc::SYS_sysinfo as u64;
	s.gpr[reg::RDI] = address;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	// SAFETY: sysinfo filled the output after the guest range was registered.
	let info = unsafe { out.assume_init() };
	assert_eq!(info.totalram, 16 * 1024 * 1024 * 1024);
	assert_eq!(info.freeram, info.totalram);
	assert_eq!(info.procs, 1);
	assert_eq!(info.mem_unit, 1);
}

#[test]
fn prlimit64_tracks_nofile_and_rejects_untrusted_changes() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut new_limit: [u64; 2] = [4096, 4096];
	let mut old_limit: [u64; 2] = [0, 0];
	let new_address = new_limit.as_mut_ptr() as u64;
	let old_address = old_limit.as_mut_ptr() as u64;
	for address in [new_address, old_address] {
		d.mem
			.insert(address, address + 16, libc::PROT_READ | libc::PROT_WRITE, None);
	}
	s.gpr[reg::RAX] = libc::SYS_prlimit64 as u64;
	s.gpr[reg::RDI] = 0;
	s.gpr[reg::RSI] = libc::RLIMIT_NOFILE as u64;
	s.gpr[reg::RDX] = new_address;
	s.gpr[10] = old_address;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(old_limit, [1024, 4096]);
	new_limit = [0, 0];
	std::hint::black_box(new_limit);
	s.gpr[reg::RDX] = 0;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(old_limit, [4096, 4096]);

	new_limit = [4097, 4096];
	std::hint::black_box(new_limit);
	s.gpr[reg::RDX] = new_address;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(v) if v == -(libc::EINVAL as i64)));
	new_limit = [4096, 4097];
	std::hint::black_box(new_limit);
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(v) if v == -(libc::EPERM as i64)));

	for (resource, limit) in [
		(libc::RLIMIT_NOFILE, [4095, 4096]),
		(libc::RLIMIT_NOFILE, [1024, 2048]),
		(libc::RLIMIT_STACK, [state::STACK_SIZE - 1, state::STACK_SIZE]),
		(libc::RLIMIT_NPROC, [1, 4096]),
	] {
		new_limit = limit;
		std::hint::black_box(new_limit);
		s.gpr[reg::RSI] = resource as u64;
		assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| syscall(&mut d, s, 0))).is_err());
	}
}

#[test]
fn capget_negotiates_versions_and_returns_no_capabilities() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut header = [0xdead_beefu32, 0];
	let mut data = [0xffff_ffffu32; 6];
	let header_address = header.as_mut_ptr() as u64;
	let data_address = data.as_mut_ptr() as u64;
	d.mem.insert(
		header_address,
		header_address + 8,
		libc::PROT_READ | libc::PROT_WRITE,
		None,
	);
	d.mem.insert(
		data_address,
		data_address + 24,
		libc::PROT_READ | libc::PROT_WRITE,
		None,
	);
	s.gpr[reg::RAX] = libc::SYS_capget as u64;
	s.gpr[reg::RDI] = header_address;
	s.gpr[reg::RSI] = 0;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(header[0], 0x2008_0522);
	s.gpr[reg::RSI] = data_address;
	header[0] = 0xdead_beef;
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(v) if v == -(libc::EINVAL as i64)));
	header[0] = 0x2008_0522;
	std::hint::black_box(header[0]);
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(data, [0; 6]);
	header[0] = 0x1998_0330;
	data = [0xffff_ffff; 6];
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(&data[..3], &[0; 3]);
	assert_eq!(&data[3..], &[0xffff_ffff; 3]);
	header[0] = 0x2008_0522;
	header[1] = (d.vpid() + 1) as u32;
	std::hint::black_box(header[1]);
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(v) if v == -(libc::ESRCH as i64)));
	let mut peer = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	scratch(&mut d, &mut peer, header[1] as u64);
	data.fill(u32::MAX);
	assert!(matches!(syscall(&mut d, s, 0), Outcome::Return(0)));
	assert_eq!(data, [0; 6]);
}

#[test]
fn fork_detaches_translations_and_registers_the_surviving_host_thread() {
	let mut code = mem::code().unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	let pid = d.vpid();
	// SAFETY: this test owns its thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, pid) };
	d.threads.get_mut(&pid).unwrap().host = -1;
	d.jit.blocks[0].insert(0x2000, state::CODE);
	let tag = (s.base() + state::ibl_tags(0)) as *mut u64;
	// SAFETY: this is the first tag in the table.
	unsafe { tag.write(123) };
	d.forked();
	// SAFETY: only this test owns the fixed RX mapping from mem::code.
	unsafe { libc::munmap(state::CODE as *mut _, state::CODE_SIZE as usize) };
	assert_eq!(d.threads[&pid].host, pid as i32);
	assert!(d.jit.blocks[0].is_empty());
	// SAFETY: the tag is still mapped.
	assert_eq!(unsafe { tag.read() }, 0);
}

#[test]
fn process_signal_wakes_an_unmasked_peer() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// SAFETY: zero is a valid initial guest state. Neither thread runs guest code.
	let [mut sender, mut peer]: [State; 2] = unsafe { std::mem::zeroed() };
	sender.tid = 1;
	sender.sigmask = signal::bit(libc::SIGUSR1);
	peer.tid = 2;
	d.threads.insert(2, Thread::new(&mut peer, 0));
	// SAFETY: block the translator's wake on this test thread alone and consume it
	// synchronously before restoring the original mask.
	let received = unsafe {
		let mut set = std::mem::zeroed();
		let mut old = std::mem::zeroed();
		libc::sigemptyset(&mut set);
		libc::sigaddset(&mut set, signal::WAKE);
		assert_eq!(libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old), 0);
		signal::send(&mut d, &mut sender, None, libc::SIGUSR1 as u64);
		let received = libc::sigtimedwait(&set, std::ptr::null_mut(), &libc::timespec { tv_sec: 0, tv_nsec: 0 });
		libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
		received
	};
	assert_eq!(received, signal::WAKE);
	assert_eq!(signal::restarts(&mut d, &mut peer), Some(false));
}

/// The handoff that stalled a Tokio worker: a peer moved a futex word and woke it before its
/// thread entered the kernel, then the deadlock check's interrupt ended that wait with EINTR. The
/// retried wait must answer EAGAIN at once, so the driver's untimed epoll that follows finds a
/// thread still running instead of the deadlock the check had set out to verify.
#[test]
fn a_futex_wait_whose_word_moved_never_sleeps() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// SAFETY: zero is a valid initial guest state. Neither thread runs guest code.
	let [mut main, mut driver]: [State; 2] = unsafe { std::mem::zeroed() };
	main.tid = 1;
	driver.tid = 2;
	d.threads.insert(1, Thread::new(&mut main, 0));
	d.threads.insert(2, Thread::new(&mut driver, 0));
	d.threads.get_mut(&2).unwrap().sleep = Some(reactor::Sleep::Io { timed: false });
	let word = 0u32;
	let addr = (&raw const word).addr() as u64;
	d.mem.insert(addr, addr + 4, libc::PROT_READ | libc::PROT_WRITE, None);
	d.jit.blocks[0].insert(0x3000, state::CODE);
	// The check already interrupted every futex sleeper, and no guest code ran since.
	d.checking_waits = true;
	let wait = [addr, (libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG) as u64, 1, 0, 0, 0];
	let Outcome::Block(blocked) = futex(&mut d, wait, 0x3000) else {
		panic!("an untimed futex wait blocks")
	};
	assert!(matches!(sleep(&mut d, &mut main, blocked), Err(Step::Resume)));
	assert_eq!(main.gpr[reg::RAX] as i64, -(libc::EAGAIN as i64));
	assert!(d.threads[&1].sleep.is_none());
	reactor::check_deadlock(&mut d, driver.tid);
}

#[test]
#[should_panic(expected = "hooked Malloc")]
fn writing_code_beside_a_hook_fails() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let at = page.as_ptr() as u64;
	let rwx = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
	d.mem.insert(at, at + mem::PAGE, rwx, None);
	d.heap.hooks.insert(at + 16, crate::swolesim::heap::Fn::Malloc);
	d.mem.code_pages.insert(at);
	d.output(at + 64, 8);
}

#[test]
fn growing_the_heap_keeps_a_reprotected_top() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let heap = memmap2::MmapMut::map_anon(2 * mem::PAGE as usize).unwrap();
	let start = heap.as_ptr() as u64;
	// SAFETY: the second page of this test's own mapping, which brk maps again.
	unsafe { libc::munmap((start + mem::PAGE) as *mut _, mem::PAGE as usize) };
	let rwx = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
	d.mem.brk_start = start;
	d.mem.brk = start + mem::PAGE;
	d.mem.insert(start, start + mem::PAGE, rwx, None);
	assert_eq!(brk(&mut d, start + 2 * mem::PAGE), (start + 2 * mem::PAGE) as i64);
	assert_eq!(d.mem.find(start).unwrap().1.prot, rwx);
	assert_eq!(
		d.mem.find(start + mem::PAGE).unwrap().1.prot,
		libc::PROT_READ | libc::PROT_WRITE
	);
}

#[test]
fn serves_only_its_own_command_line() {
	for own in [
		&b"/proc/self/cmdline"[..],
		b"/proc/thread-self/cmdline",
		b"/proc/42/cmdline",
	] {
		assert!(own_cmdline(own, 42), "{}", String::from_utf8_lossy(own));
	}
	for other in [
		&b"/proc/1/cmdline"[..],
		b"/proc/420/cmdline",
		b"/proc/self/environ",
		b"/proc/42/task/42/cmdline",
	] {
		assert!(!own_cmdline(other, 42), "{}", String::from_utf8_lossy(other));
	}
}
