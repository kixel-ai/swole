use super::*;
use super::super::mem;
use crate::sim::{D1MR, IR};

mod lifecycle;

fn dbt(code: &mut [u8]) -> Dbt {
	// Exercise signal delivery and return on 8 KiB stacks even on hosts without AMX.
	let mut leaves = vec![[0; 4]; 19];
	leaves[0] = [0x600e7, 11008, 11008, 0];
	leaves[18] = [8192, 2816, 0, 0]; // XTILEDATA size and offset
	let mut cpu = Cpuid::default();
	cpu.0.insert(0xd, crate::Leaf::Indexed(leaves));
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
fn a_benchmark_waits_for_its_thread_and_outer_stack_depth() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut buffers = [(); 2].map(|_| memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap());
	// SAFETY: disjoint scratch mappings owned by this test.
	let owner = unsafe { &mut *scratch(&mut d, &mut buffers[0], 1) };
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let peer = unsafe { &mut *scratch(&mut d, &mut buffers[1], 2) };
	let ret = 0x4000u64;
	let sp = (&raw const ret).addr() as u64;
	d.mem.insert(sp, sp + 8, libc::PROT_READ, None);
	let entry = 0x3000;
	d.benchmark = Some(Benchmark::Armed { tid: owner.tid, entry });
	d.benchmark_transfer(peer, entry);
	assert_eq!(d.mode, 0);
	owner.gpr[reg::RSP] = sp;
	d.benchmark_transfer(owner, entry);
	assert_eq!(d.mode, 1);
	d.park(owner, None);
	d.unpark(peer);
	peer.gpr[reg::RSP] = sp + 8;
	d.benchmark_transfer(peer, ret);
	assert_eq!(d.mode, 1);
	d.park(peer, None);
	d.unpark(owner);
	// A recursive call through the same call site must keep that return uncached.
	owner.gpr[reg::RSP] = sp - 8;
	assert!(d.benchmark_transfer(owner, ret));
	assert_eq!(d.mode, 1);
	owner.gpr[reg::RSP] = sp + 8;
	d.benchmark_transfer(owner, ret);
	assert_eq!(d.mode, 0);
}

#[test]
#[should_panic(expected = "benchmark return address outside readable guest memory")]
fn refuses_a_benchmark_without_a_readable_return_slot() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	d.benchmark = Some(Benchmark::Armed {
		tid: s.tid,
		entry: 0x3000,
	});
	d.benchmark_transfer(s, 0x3000);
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
		d.code_for(a, rip);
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
	use crate::heap::Fn;
	for measuring in [false, true] {
		let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let mut d = dbt(&mut code);
		let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
		// SAFETY: this test owns the thread's scratch.
		let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
		let ret = 0x4000u64;
		s.gpr[reg::RSP] = (&raw const ret).addr() as u64;
	d.mem.insert(s.sp(),s.sp()+8,libc::PROT_READ,None);
		s.gpr[reg::RDI] = 42;
		d.heap.enter(Fn::Malloc, s.call(&d.mem).unwrap(), None);
		s.gpr[reg::RSP] += 8;
		s.gpr[reg::RAX] = 0x7000;
		d.heap.returned(ret, s.sp(), s.result(), &d.mem).unwrap();
		s.gpr[reg::RSP] -= 8;
		if measuring {
			d.heap.start();
			s.gpr[reg::RDI] = 0x7000;
			s.gpr[reg::RSI] = 84;
			d.heap.enter(Fn::Realloc, s.call(&d.mem).unwrap(), Some(vec![0]));
		} else {
			d.heap.enter(Fn::Malloc, s.call(&d.mem).unwrap(), None);
		}
		d.park(s, None);
		if measuring {
			d.heap.stop();
		}
		d.heap.start();
		d.unpark(s);
		s.gpr[reg::RSP] += 8;
		s.gpr[reg::RAX] = 0x8000;
		d.heap.returned(ret, s.sp(), s.result(), &d.mem).unwrap();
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
	let ts_addr = ts.as_ptr() as u64;
	d.mem.insert(ts_addr, ts_addr + 16, libc::PROT_READ, None);
	for flags in [libc::SA_RESTART, 0] {
		d.sigactions[libc::SIGUSR1 as usize - 1] = [0x4000, flags as u64, 0x5000, 0];
		s.gpr[reg::RSP] = base + 8192;
		s.gpr[reg::RAX] = libc::SYS_nanosleep as u64;
		s.gpr[reg::RDI] = ts_addr;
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
	d.code_for(s, rip);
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
	for resource in [libc::RLIMIT_AS, libc::RLIMIT_DATA] {
		let args = [0, resource as u64, 0, old_address, 0, 0];
		assert_eq!(call(&mut d, s, libc::SYS_prlimit64, args), 0);
		assert_eq!(old_limit, [libc::RLIM_INFINITY; 2]);
	}
	let limit = [0, libc::F_DUPFD as u64, 1024, 0, 0, 0];
	assert_eq!(call(&mut d, s, libc::SYS_fcntl, limit), -i64::from(libc::EINVAL));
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

/// Calls `nr` as the guest does.
fn call(d: &mut Dbt, s: &mut State, nr: i64, args: [u64; 6]) -> i64 {
	s.gpr[reg::RAX] = nr as u64;
	for (at, arg) in [reg::RDI, reg::RSI, reg::RDX, 10, 8, 9].into_iter().zip(args) {
		s.gpr[at] = arg;
	}
	let Outcome::Return(ret) = syscall(d, s, 0) else {
		panic!("syscall {nr} did not return")
	};
	ret
}

#[test]
fn reactor_syscalls_reject_inaccessible_guest_buffers() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let addr = page.as_mut_ptr() as u64;
	let fd = call(&mut d, s, libc::SYS_eventfd2, [0; 6]);
	assert!(fd >= 0);
	d.mem.insert(addr, addr + mem::PAGE, libc::PROT_NONE, None);
	// SAFETY: the host page is writable, and the fixture records the guest iovec before
	// changing its architectural permissions.
	unsafe {
		(addr as *mut libc::iovec).write_unaligned(libc::iovec {
			iov_base: addr as *mut libc::c_void,
			iov_len: 1,
		});
	}
	for prot in [libc::PROT_NONE, libc::PROT_READ] {
		d.mem.protect(addr, addr + mem::PAGE, prot);
		for nr in [libc::SYS_read, libc::SYS_readv, libc::SYS_recvfrom] {
			let args = if nr == libc::SYS_readv {
				[fd as u64, addr, 1, 0, 0, 0]
			} else {
				[fd as u64, addr, 8, 0, 0, 0]
			};
			assert_eq!(call(&mut d, s, nr, args), -(libc::EFAULT as i64), "syscall {nr} prot {prot}");
		}
	}
	assert_eq!(call(&mut d, s, libc::SYS_close, [fd as u64, 0, 0, 0, 0, 0]), 0);
}

#[test]
fn af_unix_shutdown_read_closes_the_peer_write_side() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let out = page.as_mut_ptr() as u64;
	d.mem.insert(out, out + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	assert_eq!(call(&mut d, s, libc::SYS_socketpair, [libc::AF_UNIX as u64, libc::SOCK_STREAM as u64, 0, out, 0, 0]), 0);
	// SAFETY: socketpair wrote two guest ints into the checked output page.
	let pair = unsafe { (out as *const [i32; 2]).read_unaligned() };
	assert_eq!(call(&mut d, s, libc::SYS_shutdown, [pair[0] as u64, libc::SHUT_RD as u64, 0, 0, 0, 0]), 0);
	assert_eq!(call(&mut d, s, libc::SYS_write, [pair[1] as u64, out, 1, 0, 0, 0]), -(libc::EPIPE as i64));
	for fd in pair {
		assert_eq!(call(&mut d, s, libc::SYS_close, [fd as u64, 0, 0, 0, 0, 0]), 0);
	}
}

#[test]
fn empty_indirect_tags_miss_null_and_noncanonical_targets() {
	for slot in [0, 1, 0x8000, 0xffff] {
		let empty = state::ibl_empty(slot);
		for target in [slot as u64, (state::TASK_SIZE_MAX - 1) & !0xffff | slot as u64, u64::MAX - 1] {
			if target & 0xffff == slot as u64 {
				assert_ne!(empty.wrapping_add(target), 0, "empty tag hit {target:#x}");
			}
		}
	}
}

/// Startup must see only filenames, even for libraries installed at host-specific paths.
#[test]
fn proc_self_maps_omits_directories() {
	let mut mem = Mem::default();
	for (start, file) in [(0x10000, "/usr/lib/libc.so.6"), (0x20000, "/work/target/program")] {
		mem.insert(start, start + mem::PAGE, libc::PROT_READ, Some((file.to_owned(), 0)));
	}
	let maps = mem.proc_maps();
	assert!(maps.contains(" libc.so.6\n") && maps.contains(" program\n"), "{maps}");
	assert!(!maps.contains('/'), "{maps}");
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
	assert_eq!(call(&mut d, s, libc::SYS_sysinfo, [address, 0, 0, 0, 0, 0]), 0);
	// SAFETY: sysinfo filled the output after the guest range was registered.
	let info = unsafe { out.assume_init() };
	assert_eq!(info.totalram, 16 * 1024 * 1024 * 1024);
	assert_eq!(info.freeram, info.totalram);
	assert_eq!(info.procs, 1);
	assert_eq!(info.mem_unit, 1);
}

/// Reject unsupported startup requests and keep host input out of measured calls.
#[test]
fn unsupported_and_setup_only_calls_fail_with_a_hint() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let mut page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let maps = format!("/proc/{}/maps ", d.vpid());
	page[64..64 + maps.len()].copy_from_slice(maps.as_bytes());
	let out = page.as_ptr() as u64;
	d.mem
		.insert(out, out + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	// SAFETY: the page is this test's and holds the two descriptors a call left there.
	let pair = || unsafe { (out as *const [i32; 2]).read_volatile() }.map(|fd| fd as u64);
	let nonblock = libc::O_NONBLOCK as u64;
	let packets = (libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC) as u64;
	assert_eq!(call(&mut d, s, libc::SYS_socketpair, [1, packets, 0, out, 0, 0]), 0);
	let exec = pair();
	use std::os::unix::fs::OpenOptionsExt as _;
	let file = std::fs::OpenOptions::new()
		.write(true)
		.custom_flags(libc::O_TMPFILE)
		.open(".")
		.unwrap();
	let written = std::os::fd::AsRawFd::as_raw_fd(&file) as u64;
	d.written_fds.insert(written as i32);
	let copy = call(&mut d, s, libc::SYS_dup, [1, 0, 0, 0, 0, 0]);
	assert!(copy >= 0);
	assert!(d.launch.outputs.contains(&(copy as i32)));
	assert_eq!(call(&mut d, s, libc::SYS_close, [copy as u64, 0, 0, 0, 0, 0]), 0);
	let peek = libc::MSG_PEEK as u64;
	let measured = "its measured call";
	for (mode, nr, args, expected) in [
		(
			0,
			libc::SYS_getpriority,
			[0; 6],
			"unsupported syscall 140 (getpriority)",
		),
		(0, 400, [0; 6], "unsupported syscall 400\nhint:"),
		(0, 9999, [0; 6], "unsupported syscall 9999\nhint:"),
		(0, libc::SYS_getrusage, [0; 6], "unsupported syscall"),
		(0, libc::SYS_clock_getres, [0; 6], "unsupported syscall"),
		(0, libc::SYS_capget, [0; 6], "unsupported syscall"),
		(0, libc::SYS_sched_getscheduler, [0; 6], "unsupported syscall"),
		(0, libc::SYS_sched_getparam, [0; 6], "unsupported syscall"),
		(0, libc::SYS_ioctl, [1, libc::FIOCLEX, 0, 0, 0, 0], "unsupported ioctl"),
		(
			0,
			libc::SYS_ioctl,
			[1, libc::FIONBIO, out, 0, 0, 0],
			"unsupported ioctl",
		),
		(
			0,
			libc::SYS_lseek,
			[1, 0, libc::SEEK_CUR as u64, 0, 0, 0],
			"read from an unobserved",
		),
		(
			0,
			libc::SYS_lseek,
			[written, 0, libc::SEEK_CUR as u64, 0, 0, 0],
			"read from an unobserved",
		),
		(
			0,
			libc::SYS_pipe2,
			[out, nonblock, 0, 0, 0, 0],
			"unsupported pipe flags",
		),
		(
			0,
			libc::SYS_socketpair,
			[1, packets | nonblock, 0, out, 0, 0],
			"unsupported socketpair",
		),
		(
			0,
			libc::SYS_fcntl,
			[1, libc::F_SETFL as u64, nonblock, 0, 0, 0],
			"unsupported F_SETFL",
		),
		(
			0,
			libc::SYS_recvfrom,
			[exec[0], out, 8, peek, 0, 0],
			"unsupported recvfrom",
		),
		(1, libc::SYS_recvfrom, [exec[0], out, 8, 0, 0, 0], measured),
		(0, libc::SYS_open, [out + 64, 0, 0, 0, 0, 0], "unsupported read of"),
	] {
		d.mode = mode;
		let failure =
			std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(&mut d, s, nr, args))).expect_err(expected);
		let message = failure
			.downcast_ref::<String>()
			.cloned()
			.or_else(|| failure.downcast_ref::<&str>().map(|text| (*text).to_owned()))
			.unwrap();
		assert!(message.contains(expected), "{expected}: {message}");
		assert!(
			message.contains(if mode == 0 {
				super::super::NATIVE
			} else {
				super::super::SETUP
			}),
			"{message}"
		);
	}
	for fd in exec {
		assert_eq!(call(&mut d, s, libc::SYS_close, [fd, 0, 0, 0, 0, 0]), 0);
	}
	assert_eq!(call(&mut d, s, libc::SYS_pidfd_open, [0; 6]), -(libc::ENOSYS as i64));
	assert_eq!(
		call(
			&mut d,
			s,
			libc::SYS_prctl,
			[libc::PR_SET_VMA as u64, libc::PR_SET_VMA_ANON_NAME as u64, 0, 0, 0, 0],
		),
		-(libc::EINVAL as i64)
	);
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
	assert_eq!(unsafe { tag.read() }, state::ibl_empty(0));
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
fn invalid_futex_wait_bitset_does_not_enter_deadlock_detection() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// SAFETY: zero is a valid initial guest state. Neither thread runs guest code.
	let mut s: State = unsafe { std::mem::zeroed() };
	s.tid = 1;
	d.threads.insert(1, Thread::new(&mut s, 0));
	let word = 1u32;
	let addr = (&raw const word).addr() as u64;
	d.mem.insert(addr, addr + 4, libc::PROT_READ, None);
	let wait = [
		addr,
		(libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG) as u64,
		1,
		0,
		0,
		0,
	];
	assert!(matches!(futex(&mut d, wait, 0x3000), Outcome::Return(e) if e == -(libc::EINVAL as i64)));
	assert!(d.threads[&1].sleep.is_none());
}

#[test]
fn signal_waiting_epoll_pwait_is_not_an_unbounded_deadlock() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	// SAFETY: zero is a valid initial guest state. Neither thread runs guest code.
	let [mut current, mut peer]: [State; 2] = unsafe { std::mem::zeroed() };
	current.tid = 1;
	peer.tid = 2;
	d.threads.insert(1, Thread::new(&mut current, 0));
	d.threads.insert(2, Thread::new(&mut peer, 0));
	Dbt::reset_trace(&mut current);
	Dbt::reset_trace(&mut peer);
	d.threads.get_mut(&2).unwrap().sleep = Some(reactor::Sleep::Io { timed: false });
	let epoll = reactor::create(&mut d, libc::SYS_epoll_create1, [0; 6]);
	assert!(epoll >= 0);
	let mut events = [0u8; std::mem::size_of::<libc::epoll_event>()];
	let events_addr = (&raw mut events).addr() as u64;
	let mask = signal::bit(libc::SIGUSR1);
	let mask_addr = (&raw const mask).addr() as u64;
	d.mem.insert(
		events_addr,
		events_addr + events.len() as u64,
		libc::PROT_READ | libc::PROT_WRITE,
		None,
	);
	d.mem.insert(mask_addr, mask_addr + 8, libc::PROT_READ, None);
	let args = [epoll as u64, events_addr, 1, u64::from(u32::MAX), mask_addr, 8];
	let Outcome::Block(blocked) = reactor::syscall(&mut d, &mut current, libc::SYS_epoll_pwait, args, 0x3000) else {
		panic!("an untimed signal wait did not block")
	};
	assert!(sleep(&mut d, &mut current, blocked).is_ok());
	assert!(matches!(d.threads[&1].sleep, Some(reactor::Sleep::Io { timed: true })));
	// A signal can interrupt this wait, so it must not be diagnosed as an unbounded cycle.
	reactor::check_deadlock(&mut d, current.tid);
}

#[test]
#[should_panic(expected = "guest deadlock: all threads in unbounded waits [syscall 232 (epoll_wait)]")]
fn the_last_runnable_thread_exiting_reports_a_parked_wait() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut buffers = [(); 2].map(|_| memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap());
	// SAFETY: disjoint scratch mappings owned by this test.
	let waiter = unsafe { &mut *scratch(&mut d, &mut buffers[0], 1) };
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let worker = unsafe { &mut *scratch(&mut d, &mut buffers[1], 2) };
	d.syscall = Some((libc::SYS_epoll_wait as u64, 0x2000));
	d.threads.get_mut(&waiter.tid).unwrap().sleep = Some(reactor::Sleep::Io { timed: false });
	d.park(waiter, None);
	d.unpark(worker);
	d.syscall = Some((libc::SYS_exit as u64, 0x3000));
	d.exit_thread(worker, 0);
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
	d.heap.hooks.insert(at + 16, crate::heap::Fn::Malloc);
	d.mem.code_pages.insert(at);
	d.output(at + 64, 8);
}

#[test]
fn growing_the_heap_keeps_a_reprotected_top() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	let rwx = rw | libc::PROT_EXEC;
	// The guest's own heap address, where the kernel places no other test's mapping.
	let start = state::BRK;
	mem::map_new(start, mem::PAGE, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
	d.mem.brk_start = start;
	d.mem.brk = start + mem::PAGE;
	d.mem.insert(start, start + mem::PAGE, rwx, None);
	assert_eq!(brk(&mut d, start + 2 * mem::PAGE), (start + 2 * mem::PAGE) as i64);
	assert_eq!(d.mem.find(start).unwrap().1.prot, rwx);
	assert_eq!(d.mem.find(start + mem::PAGE).unwrap().1.prot, rw);
	// Unmaps both pages.
	assert_eq!(brk(&mut d, start), start as i64);
}

#[test]
fn invalid_guest_syscall_buffers_return_efault() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let read_only = page.as_ptr() as u64;
	d.mem.insert(read_only, read_only + mem::PAGE, libc::PROT_READ, None);
	let fault = -(libc::EFAULT as i64);
	assert_eq!(call(&mut d, s, libc::SYS_getrandom, [read_only, 1, 0, 0, 0, 0]), fault);
	assert_eq!(
		call(&mut d, s, libc::SYS_clock_gettime, [0, read_only, 0, 0, 0, 0]),
		fault
	);
	assert_eq!(
		call(&mut d, s, libc::SYS_nanosleep, [0xdead_beef, 0, 0, 0, 0, 0]),
		fault
	);
	assert_eq!(
		call(
			&mut d,
			s,
			libc::SYS_rt_sigprocmask,
			[libc::SIG_SETMASK as u64, 0, read_only, 8, 0, 0]
		),
		fault
	);
}

#[test]
fn zero_length_memory_calls_and_overflowing_brk_are_bounded() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let page = memmap2::MmapMut::map_anon(mem::PAGE as usize).unwrap();
	let at = page.as_ptr() as u64;
	d.mem
		.insert(at, at + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	assert_eq!(
		call(&mut d, s, libc::SYS_mprotect, [at, 0, libc::PROT_READ as u64, 0, 0, 0]),
		0
	);
	assert_eq!(
		call(
			&mut d,
			s,
			libc::SYS_madvise,
			[at, 0, libc::MADV_DONTNEED as u64, 0, 0, 0]
		),
		0
	);
	assert_eq!(
		call(&mut d, s, libc::SYS_munmap, [at, 0, 0, 0, 0, 0]),
		-(libc::EINVAL as i64)
	);
	d.mem.brk_start = state::BRK;
	d.mem.brk = state::BRK;
	assert_eq!(brk(&mut d, u64::MAX), state::BRK as i64);
}

#[test]
fn unmap_and_advise_apply_to_mapped_pieces_around_a_hole() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let start = state::ANON + 0x20_0000;
	let len = 3 * mem::PAGE;
	mem::map_new(
		start,
		len,
		libc::PROT_READ | libc::PROT_WRITE,
		libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
		-1,
		0,
	)
	.unwrap();
	d.mem
		.insert(start, start + len, libc::PROT_READ | libc::PROT_WRITE, None);
	let middle = start + mem::PAGE;
	assert_eq!(call(&mut d, s, libc::SYS_munmap, [middle, mem::PAGE, 0, 0, 0, 0]), 0);
	assert_eq!(
		call(
			&mut d,
			s,
			libc::SYS_madvise,
			[start, len, libc::MADV_DONTNEED as u64, 0, 0, 0]
		),
		-(libc::ENOMEM as i64)
	);
	assert_eq!(call(&mut d, s, libc::SYS_munmap, [start, len, 0, 0, 0, 0]), 0);
	assert!(d.mem.ranges(start, start + len).is_empty());
}

#[test]
fn mremap_of_a_covered_subrange_stays_fail_loud() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let page = memmap2::MmapMut::map_anon((2 * mem::PAGE) as usize).unwrap();
	let at = page.as_ptr() as u64;
	d.mem
		.insert(at, at + 2 * mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
	let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
		call(
			&mut d,
			s,
			libc::SYS_mremap,
			[at, mem::PAGE, 2 * mem::PAGE, libc::MREMAP_MAYMOVE as u64, 0, 0],
		)
	}));
	assert!(result.is_err());
}

#[test]
fn reallocarray_updates_live_allocation_tracking() {
	use crate::heap::Fn;
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let ret = 0x4000u64;
	s.gpr[reg::RSP] = (&raw const ret).addr() as u64;
	d.mem.insert(s.sp(),s.sp()+8,libc::PROT_READ,None);
	s.gpr[reg::RDI] = 0;
	d.heap.enter(Fn::ReallocArray, s.call(&d.mem).unwrap(), None);
	s.gpr[reg::RSP] += 8;
	s.gpr[reg::RAX] = 0x7000;
	d.heap.returned(ret, s.sp(), s.result(), &d.mem).unwrap();
	assert!(d.heap.contains(0x7000));
	s.gpr[reg::RSP] -= 8;
	s.gpr[reg::RDI] = 0x7000;
	s.gpr[reg::RSI] = 3;
	s.gpr[reg::RDX] = 7;
	d.heap.enter(Fn::ReallocArray, s.call(&d.mem).unwrap(), None);
	s.gpr[reg::RSP] += 8;
	s.gpr[reg::RAX] = 0x8000;
	d.heap.returned(ret, s.sp(), s.result(), &d.mem).unwrap();
	assert!(!d.heap.contains(0x7000));
	assert!(d.heap.contains(0x8000));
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

#[test]
fn getenv_null_returns_to_the_caller_without_a_lookup() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: this test owns the thread's scratch.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let body = [0xc3u8];
	let ret = body.as_ptr() as u64;
	let rsp = (&raw const ret).addr() as u64;
	d.mem.insert(ret, ret + 1, libc::PROT_READ | libc::PROT_EXEC, None);
	d.mem.insert(rsp, rsp + 8, libc::PROT_READ, None);
	s.gpr[reg::RSP] = rsp;
	s.gpr[reg::RAX] = 1;
	s.gpr[reg::RDI] = 0;
	let hook = Special::Environment(observe::EnvCall::Getenv);
	assert!(matches!(special(&mut d, s, hook, jit::BODY), Step::Resume));
	assert_eq!(s.gpr[reg::RAX], 0);
	assert_eq!(s.gpr[reg::RSP], rsp + 8);
	assert_eq!(s.next, d.jit.blocks[0][&ret]);
	assert!(d.observe.lookup.is_none());
}

#[test]
fn rejects_noncanonical_fs_bases_before_resume() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	for fs in [state::TASK_SIZE_MAX, state::TASK_SIZE_MAX + 1, u64::MAX] {
		assert_eq!(
			call(&mut d, s, libc::SYS_arch_prctl, [0x1002, fs, 0, 0, 0, 0]),
			-(libc::EINVAL as i64)
		);
	}
}

#[test]
fn an_invalid_jump_delivers_one_guest_sigsegv() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = dbt(&mut code);
	let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
	// SAFETY: the test owns this separate scratch mapping and borrows its State exclusively.
	let s = unsafe { &mut *scratch(&mut d, &mut memory, 1) };
	let handler_bytes = [0xc3u8];
	let handler = handler_bytes.as_ptr() as u64;
	d.mem.insert(handler, handler + 1, libc::PROT_READ | libc::PROT_EXEC, None);
	let stack = memmap2::MmapMut::map_anon(2 * mem::PAGE as usize).unwrap();
	let stack_start = stack.as_ptr() as u64;
	let stack_end = stack_start + 2 * mem::PAGE;
	d.mem.insert(stack_start, stack_end, libc::PROT_READ | libc::PROT_WRITE, None);
	s.gpr[reg::RSP] = stack_end;
	d.sigactions[libc::SIGSEGV as usize - 1] = [handler, 0, 0, 0];
	assert!(matches!(d.go(s, 0xdead_beef), Step::Resume));
	assert_eq!(s.next, d.jit.blocks[d.mode][&handler]);
}
