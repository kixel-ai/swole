use super::*;

#[cfg(target_arch = "x86_64")]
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

fn synthetic_state(tid: u64) -> State {
	#[cfg(target_arch = "x86_64")]
	{
		// SAFETY: zero is a valid State for synthetic tests that do not execute translated code.
		let mut s: State = unsafe { std::mem::zeroed() };
		s.tid = tid;
		s
	}
	#[cfg(target_arch = "aarch64")]
	{
		State { tid, ..State::default() }
	}
}

#[cfg(target_arch = "x86_64")]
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

#[cfg(target_arch = "x86_64")]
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

#[cfg(target_arch = "x86_64")]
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
	wake_only((&raw mut context).cast());
	// A non-blocking syscall makes an erroneously entered wait observable without hanging.
	assert_eq!(wait(libc::SYS_gettid, &[0; 6], before), -(libc::EINTR as i64));
}

#[test]
fn a_wake_after_the_check_skips_entry_but_preserves_a_completed_wait() {
	// SAFETY: the handler only accesses the saved PC.
	let mut context: libc::ucontext_t = unsafe { std::mem::zeroed() };
	let checked = (&raw const swolesim_checked).addr();
	let entered = (&raw const swolesim_entered).addr();
	let interrupted = (&raw const swolesim_interrupted).addr();
	#[cfg(target_arch = "x86_64")]
	let syscall_size = 2usize;
	#[cfg(target_arch = "aarch64")]
	let syscall_size = 4usize;
	for (pc, expected) in [
		(checked, interrupted),
		(entered - syscall_size, interrupted),
		(entered, entered),
	] {
		#[cfg(target_arch = "x86_64")]
		{
			context.uc_mcontext.gregs[libc::REG_RIP as usize] = pc as i64;
			wake_only((&raw mut context).cast());
			assert_eq!(context.uc_mcontext.gregs[libc::REG_RIP as usize], expected as i64);
		}
		#[cfg(target_arch = "aarch64")]
		{
			context.uc_mcontext.pc = pc as u64;
			wake_only((&raw mut context).cast());
			assert_eq!(context.uc_mcontext.pc, expected as u64);
		}
	}
}

#[test]
fn wake_under_zero_rlimit_sigpending_never_fails_with_eagain() {
	crate::test_support::isolated(|| {
		let _alt = install();
		// Tight RLIMIT_SIGPENDING inside this isolated child only: never touch the host user queue.
		let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
		// SAFETY: lowers only this child process's RLIMIT_SIGPENDING.
		assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_SIGPENDING, &zero) }, 0);
		let (_code, mut d) = crate::dispatch::test_dbt();
		let mut sender = synthetic_state(1);
		d.threads.insert(1, crate::thread::Thread::new(&mut sender, 0));
		start(&mut d, 0);

		let gate = std::sync::Arc::new(std::sync::Mutex::new((0usize, false)));
		let gate_peer = gate.clone();
		let (ready_tx, ready_rx) = std::sync::mpsc::channel();
		let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
		let woken_peer = woken.clone();
		let peer_handle = std::thread::spawn(move || {
			let _alt = host_thread();
			// SAFETY: SYS_gettid has no preconditions.
			let host = unsafe { libc::syscall(libc::SYS_gettid) as i32 };
			ready_tx.send(host).unwrap();
			static IDLE: u32 = 0;
			let mut seen = 0usize;
			loop {
				let before = {
					let guard = gate_peer.lock().unwrap();
					if guard.0 > seen {
						seen = guard.0;
						woken_peer.store(seen, Ordering::SeqCst);
						continue;
					}
					if guard.1 {
						break;
					}
					epoch()
				};
				let ret = wait(
					libc::SYS_futex,
					&[
						&raw const IDLE as u64,
						(libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG) as u64,
						0,
						0,
						0,
						libc::FUTEX_BITSET_MATCH_ANY as u32 as u64,
					],
					before,
				);
				assert_eq!(ret, -(libc::EINTR as i64));
			}
		});
		let peer_host = ready_rx.recv().unwrap();
		let mut peer_state = synthetic_state(2);
		let mut peer = crate::thread::Thread::new(&mut peer_state, 0);
		peer.set_host(peer_host);
		d.threads.insert(2, peer);

		// Repeated wakes under RLIMIT_SIGPENDING=0 must never fail with EAGAIN, must never lose
		// a wake, and must never leak into CAUGHT as a guest signal.
		for round in 1..=32 {
			{
				let mut guard = gate.lock().unwrap();
				guard.0 = round;
				assert_eq!(send(&mut d, &mut sender, Some(2), libc::SIGUSR1 as u64), 0);
			}
			while woken.load(Ordering::SeqCst) < round {
				std::thread::yield_now();
			}
		}
		assert_eq!(CAUGHT.load(Ordering::SeqCst), 0, "internal wakes leaked into CAUGHT");
		{
			let mut guard = gate.lock().unwrap();
			guard.1 = true;
			assert_eq!(send(&mut d, &mut sender, Some(2), libc::SIGUSR1 as u64), 0);
		}
		peer_handle.join().unwrap();
	});
}

#[test]
fn guest_sigusr2_and_signal_64_work_alongside_internal_wakes() {
	crate::test_support::isolated(|| {
		let _alt = install();
		let (_code, mut d) = crate::dispatch::test_dbt();
		let mut s = synthetic_state(1);
		d.threads.insert(1, crate::thread::Thread::new(&mut s, 0));
		let init_ignored = bit(libc::SIGPIPE) | bit(libc::SIGUSR2) | bit(64);
		start(&mut d, init_ignored);
		assert_eq!(ignored(&d), init_ignored);
		let handler = [0x4000, SA_RESTORER, 0x5000, 0];
		let tid = s.tid;
		for sig in [libc::SIGUSR2, 64] {
			assert!(action(&mut d, sig as u64, Some(handler)).is_ok(), "signal {sig} refused");
			assert_eq!(send(&mut d, &mut s, Some(tid), sig as u64), 0);
			assert_eq!(ready(&mut d, &mut s), Some(sig));
			s.pending &= !bit(sig);
		}
		// An external SIGUSR2 from another process must wake a blocked thread and reach CAUGHT
		// even under RLIMIT_SIGPENDING=0 while WAKE remains installed as the host handler.
		// Run the receiver in a forked single-threaded child so libtest's main thread cannot
		// intercept the process-directed kill() and race waitpid().
		let mut ready_pipe = [0i32; 2];
		// SAFETY: two writable file descriptors.
		assert_eq!(unsafe { libc::pipe2(ready_pipe.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
		// SAFETY: fork a single-threaded child to receive the external SIGUSR2 cleanly.
		let child = unsafe { libc::fork() };
		assert!(child >= 0);
		if child == 0 {
			// SAFETY: single-threaded child; closes unused read end, lowers its own RLIMIT_SIGPENDING,
			// notifies the parent, waits in `signal::wait`, verifies `CAUGHT`, and exits via `_exit`.
			unsafe {
				libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
				libc::close(ready_pipe[0]);
				CAUGHT.store(0, Ordering::SeqCst);
				let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
				if libc::setrlimit(libc::RLIMIT_SIGPENDING, &zero) != 0 {
					libc::_exit(2);
				}
				let before = epoch();
				let byte = 1u8;
				if libc::write(ready_pipe[1], (&raw const byte).cast(), 1) != 1 {
					libc::_exit(3);
				}
				libc::close(ready_pipe[1]);
				static IDLE: u32 = 0;
				let ret = wait(
					libc::SYS_futex,
					&[
						&raw const IDLE as u64,
						(libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG) as u64,
						0,
						0,
						0,
						libc::FUTEX_BITSET_MATCH_ANY as u32 as u64,
					],
					before,
				);
				if ret != -(libc::EINTR as i64) {
					libc::_exit(4);
				}
				if epoch() <= before {
					libc::_exit(5);
				}
				if CAUGHT.load(Ordering::SeqCst) & bit(libc::SIGUSR2) == 0 {
					libc::_exit(6);
				}
				if ready(&mut d, &mut s) != Some(libc::SIGUSR2) {
					libc::_exit(7);
				}
				libc::_exit(0);
			}
		}
		// SAFETY: close unused write end, wait for child readiness byte, send external SIGUSR2, reap child.
		unsafe {
			libc::close(ready_pipe[1]);
			let mut byte = 0u8;
			assert_eq!(libc::read(ready_pipe[0], (&raw mut byte).cast(), 1), 1);
			libc::close(ready_pipe[0]);
			assert_eq!(libc::kill(child, libc::SIGUSR2), 0);
			let mut status = 0;
			assert_eq!(libc::waitpid(child, &mut status, 0), child);
			assert!(
				libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
				"external SIGUSR2 child failed with status {status:#x} (exit {:?})",
				libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status))
			);
		}
		// `process::kill` must no longer reject SIGUSR2 or signal 64 as SwoleSim's own.
		for sig in [libc::SIGUSR2 as u64, 64] {
			assert_eq!(
				crate::process::kill(&d, d.vpid() + 999, sig),
				-(libc::ESRCH as i64),
				"process::kill refused signal {sig}"
			);
		}
		// `prepare_exec` mirrors an ignored WAKE onto the host so execve preserves SIG_IGN.
		let host_wake_handler = || {
			let mut old = [0u64; 4];
			// SAFETY: reads the kernel sigaction for WAKE into `old`.
			let ret = unsafe {
				libc::syscall(
					libc::SYS_rt_sigaction,
					WAKE,
					std::ptr::null::<u64>(),
					old.as_mut_ptr(),
					8,
				)
			};
			assert_eq!(ret, 0);
			old[0]
		};
		prepare_exec(0);
		assert_eq!(host_wake_handler(), wake as *const () as u64);
		prepare_exec(bit(WAKE));
		assert_eq!(host_wake_handler(), libc::SIG_IGN as u64);
	});
}

#[test]
fn interrupt_failure_reports_os_errno() {
	crate::test_support::isolated(|| {
		let _alt = install();
		let (_code, mut d) = crate::dispatch::test_dbt();
		let mut sender = synthetic_state(1);
		d.threads.insert(1, crate::thread::Thread::new(&mut sender, 0));
		let mut peer_state = synthetic_state(2);
		let mut peer = crate::thread::Thread::new(&mut peer_state, 0);
		// A nonexistent tid in this process fails tgkill with ESRCH.
		peer.set_host(i32::MAX);
		d.threads.insert(2, peer);
		let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			send(&mut d, &mut sender, Some(2), libc::SIGUSR1 as u64);
		}))
		.unwrap_err();
		let msg = err
			.downcast_ref::<String>()
			.map(String::as_str)
			.or_else(|| err.downcast_ref::<&str>().copied())
			.unwrap_or("");
		assert!(
			msg.contains("os error") || msg.contains("No such process"),
			"interrupt panic did not include OS errno: {msg}"
		);
	});
}

/// Exhaustive interleaving model check driving the real `arm_wake()`, `wake()`, `wait()`,
/// `Wake`, `CAUGHT`, `INTERRUPTS`, and `swolesim_wait` PC-redirection code across:
/// - the dispatcher lock, `before = epoch()`, `swolesim_wait`, and kernel sleep,
/// - Linux's per-thread (`t->pending`) and process-shared (`shared_pending`) standard-signal
///   coalescing under both normal and `RLIMIT_SIGPENDING = 0` (`si_pid == 0`) modes,
/// - back-to-back wait rounds where a delayed round-1 wake races into round 2, and
/// - concurrent external `kill(pid, SIGUSR2)` and external `tgkill(pid, tid, SIGUSR2)`.
#[test]
fn wake_protocol_model_check_proves_no_lost_wake_or_spurious_signal() {
	crate::test_support::isolated(|| {
		use std::collections::{HashSet, VecDeque};

		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		enum Lock {
			Free,
			Target,
			Sender,
		}
		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		enum WaitRes {
			Eintr,
			Completed,
		}
		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		enum TargetPc {
			Start,
			LockedReadEpoch,
			LockedCheckWork,
			LockedUnlock,
			BeforeCheck,
			Checked,
			AtSyscall,
			InKernel,
			Returned(WaitRes),
			Done,
		}
		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		enum SenderPc {
			Idle,
			Locked,
			Armed,
		}
		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		enum SigKind {
			InternalNormal,
			InternalExhausted,
			ExternalKill,
			ExternalTgkill,
		}
		#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
		struct Model {
			lock: Lock,
			target: TargetPc,
			sender: SenderPc,
			kernel_private: Option<SigKind>,
			kernel_shared: Option<SigKind>,
			wake_pending: bool,
			interrupts: u8,
			before: u8,
			caught: bool,
			external_observed: bool,
			work_posted: bool,
			external_sent: bool,
			round: u8,
			wakes_left: u8,
		}

		let my_pid = host_pid();
		let my_tid = host_tid();
		let slot = Wake::register(my_tid);
		let checked = (&raw const swolesim_checked).addr();
		let entered = (&raw const swolesim_entered).addr();
		let interrupted = (&raw const swolesim_interrupted).addr();
		#[cfg(target_arch = "x86_64")]
		let syscall_size = 2usize;
		#[cfg(target_arch = "aarch64")]
		let syscall_size = 4usize;

		let make_siginfo = |code: i32, pid: i32| -> libc::siginfo_t {
			// SAFETY: Linux's 64-bit `siginfo_t` places `si_pid` at offset 16 (asserted below).
			unsafe {
				let mut info: libc::siginfo_t = std::mem::zeroed();
				info.si_signo = WAKE;
				info.si_code = code;
				*(&raw mut info).cast::<u8>().add(16).cast::<i32>() = pid;
				assert_eq!(info.si_pid(), pid);
				info
			}
		};

		let deliver_via_real_wake = |s: Model, kind: SigKind, from_private: bool| -> Model {
			let mut n = s;
			if from_private {
				n.kernel_private = None;
			} else {
				n.kernel_shared = None;
			}
			let resume = if n.target == TargetPc::InKernel {
				TargetPc::Returned(WaitRes::Eintr)
			} else {
				n.target
			};
			let pc_before = match resume {
				TargetPc::Checked => checked,
				TargetPc::AtSyscall => entered - syscall_size,
				TargetPc::Returned(_) => entered,
				_ => 0,
			};
			let mut info = match kind {
				SigKind::InternalNormal => make_siginfo(SI_TKILL, my_pid),
				SigKind::InternalExhausted => make_siginfo(libc::SI_USER, 0),
				SigKind::ExternalKill => make_siginfo(libc::SI_USER, my_pid + 1),
				SigKind::ExternalTgkill => make_siginfo(SI_TKILL, my_pid + 1),
			};
			// SAFETY: `wake` only reads/writes the saved PC field of `ucontext_t`.
			let mut ctx: libc::ucontext_t = unsafe { std::mem::zeroed() };
			#[cfg(target_arch = "x86_64")]
			{
				ctx.uc_mcontext.gregs[libc::REG_RIP as usize] = pc_before as i64;
			}
			#[cfg(target_arch = "aarch64")]
			{
				ctx.uc_mcontext.pc = pc_before as u64;
			}
			slot.pending.store(n.wake_pending, Ordering::SeqCst);
			CAUGHT.store(if n.caught { bit(WAKE) } else { 0 }, Ordering::SeqCst);
			INTERRUPTS.store(u64::from(n.interrupts), Ordering::SeqCst);
			wake(WAKE, &raw mut info, (&raw mut ctx).cast());
			#[cfg(target_arch = "x86_64")]
			let pc_after = ctx.uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
			#[cfg(target_arch = "aarch64")]
			let pc_after = ctx.uc_mcontext.pc as usize;

			n.wake_pending = slot.pending.load(Ordering::SeqCst);
			n.caught = CAUGHT.load(Ordering::SeqCst) & bit(WAKE) != 0;
			let got_interrupts = INTERRUPTS.load(Ordering::SeqCst);
			assert_eq!(got_interrupts, u64::from(s.interrupts) + 1);
			n.interrupts = got_interrupts as u8;
			match resume {
				TargetPc::Checked | TargetPc::AtSyscall => {
					assert_eq!(pc_after, interrupted, "wake failed to redirect PC inside wait window");
					n.target = TargetPc::Returned(WaitRes::Eintr);
				}
				TargetPc::Returned(res) => {
					assert_eq!(pc_after, entered, "wake overwrote completed/returned wait PC");
					n.target = TargetPc::Returned(res);
				}
				other => {
					assert_eq!(pc_after, pc_before);
					n.target = other;
				}
			}
			n
		};

		let check_config = |rlimit_exhausted: bool, can_complete: bool, external_kind: SigKind| -> usize {
			let init = Model {
				lock: Lock::Free,
				target: TargetPc::Start,
				sender: SenderPc::Idle,
				kernel_private: None,
				kernel_shared: None,
				wake_pending: false,
				interrupts: 0,
				before: 0,
				caught: false,
				external_observed: false,
				work_posted: false,
				external_sent: false,
				round: 0,
				wakes_left: 2,
			};
			let mut visited = HashSet::new();
			let mut queue = VecDeque::new();
			visited.insert(init);
			queue.push_back(init);

			while let Some(s) = queue.pop_front() {
				assert!(
					s.external_sent || (!s.caught && !s.external_observed),
					"spurious CAUGHT bit without external SIGUSR2: {s:?}"
				);
				let mut nexts = Vec::new();
				match s.target {
					TargetPc::Start if s.lock == Lock::Free => {
						nexts.push(Model {
							lock: Lock::Target,
							target: TargetPc::LockedReadEpoch,
							..s
						});
					}
					TargetPc::LockedReadEpoch => {
						nexts.push(Model {
							before: s.interrupts,
							target: TargetPc::LockedCheckWork,
							..s
						});
					}
					TargetPc::LockedCheckWork => {
						let mut n = s;
						if n.work_posted || n.caught {
							n.work_posted = false;
							if n.caught {
								n.caught = false;
								n.external_observed = true;
							}
							n.lock = Lock::Free;
							n.target = TargetPc::Done;
						} else {
							n.target = TargetPc::LockedUnlock;
						}
						nexts.push(n);
					}
					TargetPc::LockedUnlock => {
						nexts.push(Model {
							lock: Lock::Free,
							target: TargetPc::BeforeCheck,
							..s
						});
					}
					TargetPc::BeforeCheck => {
						// Drive the real `swolesim_wait` assembly epoch check.
						INTERRUPTS.store(u64::from(s.interrupts), Ordering::SeqCst);
						let ret = wait(libc::SYS_gettid, &[0; 6], u64::from(s.before));
						let next_pc = if ret == -(libc::EINTR as i64) {
							TargetPc::Returned(WaitRes::Eintr)
						} else {
							assert_eq!(ret, i64::from(my_tid));
							TargetPc::Checked
						};
						nexts.push(Model { target: next_pc, ..s });
					}
					TargetPc::Checked => nexts.push(Model { target: TargetPc::AtSyscall, ..s }),
					TargetPc::AtSyscall => nexts.push(Model { target: TargetPc::InKernel, ..s }),
					TargetPc::InKernel if can_complete => {
						nexts.push(Model {
							target: TargetPc::Returned(WaitRes::Completed),
							..s
						});
					}
					TargetPc::Returned(_) if s.lock == Lock::Free => {
						let mut n = s;
						n.work_posted = false;
						if n.caught {
							n.caught = false;
							n.external_observed = true;
						}
						n.target = TargetPc::Done;
						nexts.push(n);
					}
					TargetPc::Done if s.round == 0 && s.lock == Lock::Free => {
						nexts.push(Model {
							round: 1,
							target: TargetPc::Start,
							..s
						});
					}
					_ => {}
				}

				if let Some(kind) = s.kernel_private {
					nexts.push(deliver_via_real_wake(s, kind, true));
				}
				if let Some(kind) = s.kernel_shared {
					nexts.push(deliver_via_real_wake(s, kind, false));
				}

				match s.sender {
					SenderPc::Idle if s.wakes_left > 0 && s.lock == Lock::Free => {
						nexts.push(Model {
							lock: Lock::Sender,
							sender: SenderPc::Locked,
							..s
						});
					}
					SenderPc::Locked => {
						slot.pending.store(s.wake_pending, Ordering::SeqCst);
						let send = arm_wake(slot);
						let mut n = s;
						n.work_posted = true;
						n.wakes_left -= 1;
						n.wake_pending = slot.pending.load(Ordering::SeqCst);
						if send {
							n.sender = SenderPc::Armed;
						} else {
							n.lock = Lock::Free;
							n.sender = SenderPc::Idle;
						}
						nexts.push(n);
					}
					SenderPc::Armed => {
						let mut n = s;
						if n.kernel_private.is_none() {
							n.kernel_private = Some(if rlimit_exhausted {
								SigKind::InternalExhausted
							} else {
								SigKind::InternalNormal
							});
						}
						n.lock = Lock::Free;
						n.sender = SenderPc::Idle;
						nexts.push(n);
					}
					_ => {}
				}

				if !s.external_sent {
					match external_kind {
						SigKind::ExternalKill => {
							let mut n = s;
							n.external_sent = true;
							n.kernel_shared = Some(SigKind::ExternalKill);
							nexts.push(n);
						}
						SigKind::ExternalTgkill if s.kernel_private.is_none() => {
							// External tgkill queued before an internal tgkill coalesces the
							// later internal tgkill into it (exercising foreign-SI_TKILL clearing).
							let mut n = s;
							n.external_sent = true;
							n.kernel_private = Some(SigKind::ExternalTgkill);
							nexts.push(n);
						}
						_ => {}
					}
				}

				let quiescent = s.sender == SenderPc::Idle
					&& s.kernel_private.is_none()
					&& s.kernel_shared.is_none();
				if quiescent {
					assert!(
						!(s.target == TargetPc::InKernel && (s.work_posted || s.caught)),
						"lost wake: Target blocked in kernel with pending work/signal: {s:?}"
					);
					assert!(
						!s.external_sent || s.caught || s.external_observed,
						"lost external SIGUSR2 in quiescent state: {s:?}"
					);
				}

				for n in nexts {
					if visited.insert(n) {
						queue.push_back(n);
					}
				}
			}
			visited.len()
		};

		for rlimit_exhausted in [false, true] {
			for can_complete in [false, true] {
				for external_kind in [SigKind::ExternalKill, SigKind::ExternalTgkill] {
					let states = check_config(rlimit_exhausted, can_complete, external_kind);
					assert!(
						states > 500,
						"model check explored too few states ({states}) for exhausted={rlimit_exhausted}, complete={can_complete}, ext={external_kind:?}"
					);
				}
			}
		}
		slot.release();
	});
}
