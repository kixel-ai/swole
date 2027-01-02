//! Guest signals: dispositions, masks, and pending signals kept in the translator; a frame
//! built on the guest's stack at a block boundary, as Linux builds one on return to user space;
//! and the host's signals turned into the guest's: a fault in translated code, mapped back to the
//! guest instruction that faulted, and any signal the guest handles, which the next block
//! boundary delivers.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};

use super::dispatch::Dbt;
#[cfg(target_arch = "x86_64")]
use super::jit;
#[cfg(target_arch = "x86_64")]
use super::state::{self, reg};
use super::state::{Fault, State};

/// Linux's highest signal number.
const MAX_SIGNAL: i32 = 64;
/// Interrupts a host thread blocked for its guest thread when another wakes or signals it.
/// Using a standard signal (< SIGRTMIN) avoids `EAGAIN` when `RLIMIT_SIGPENDING` is exhausted
/// because Linux still sets the pending bit and wakes the target without queuing a `siginfo`.
pub const WAKE: i32 = libc::SIGUSR2;
/// The signals a fault raises, which the host always catches to map back to the guest.
const FAULTS: [i32; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGFPE, libc::SIGILL, libc::SIGTRAP];
/// Linux's x86-64 `SA_RESTORER`, through which a handler returns.
const SA_RESTORER: u64 = 0x0400_0000;
const SS_AUTODISARM: u64 = 1 << 31;
const SI_TKILL: i32 = -6;
#[cfg(target_arch = "x86_64")]
const SI_KERNEL: i32 = 0x80;
#[cfg(target_arch = "x86_64")]
const ILL_ILLOPN: i32 = 2;
/// A fault on a page mapped without the access it tried.
const SEGV_ACCERR: i32 = 2;
/// Linux's `struct ucontext`, `struct siginfo`, and where `uc_stack` and `uc_mcontext` start.
#[cfg(target_arch = "x86_64")]
const UC_SIZE: u64 = 304;
#[cfg(target_arch = "x86_64")]
const UC_STACK: u64 = 16;
#[cfg(target_arch = "x86_64")]
const UC_MCONTEXT: u64 = 40;
#[cfg(target_arch = "x86_64")]
const UC_SIGMASK: u64 = UC_MCONTEXT + 256;
#[cfg(target_arch = "x86_64")]
const INFO_SIZE: u64 = 128;
/// The red zone below a guest's stack pointer, which a frame skips.
#[cfg(target_arch = "x86_64")]
const RED_ZONE: u64 = 128;
/// XSAVE component for the tile registers, which require ARCH_REQ_XCOMP_PERM.
#[cfg(target_arch = "x86_64")]
const XTILEDATA: u32 = 18;
/// The general registers of a `sigcontext`, and of glibc's `gregs`, in their order.
#[cfg(target_arch = "x86_64")]
const SIGCONTEXT: [usize; 16] = [8, 9, 10, 11, 12, 13, 14, 15, 7, 6, 5, 3, 2, 0, 1, 4];
/// The flags `rt_sigreturn` restores: CF, PF, AF, ZF, SF, DF, OF and AC.
#[cfg(target_arch = "x86_64")]
const RESTORED_FLAGS: u64 = 0x1 | 0x4 | 0x10 | 0x40 | 0x80 | 0x400 | 0x800 | 0x4_0000;
/// The flags a handler starts with clear: TF, DF and RF.
#[cfg(target_arch = "x86_64")]
const HANDLER_CLEARS: u64 = 0x100 | 0x400 | 0x1_0000;

/// Signals the host caught for the guest, not yet taken by a guest thread.
static CAUGHT: AtomicU64 = AtomicU64::new(0);

/// Lock-free per-thread wake slot. Nodes are never freed (only recycled by clearing `host` to 0)
/// so the `WAKE` handler can scan them without locks, allocation, or TLS/FS access on any stack.
pub struct Wake {
	host: AtomicI32,
	pending: AtomicBool,
	next: AtomicPtr<Wake>,
}

static WAKES: AtomicPtr<Wake> = AtomicPtr::new(std::ptr::null_mut());

impl Wake {
	/// Claims a recycled slot or allocates one for the live host thread `host`.
	pub fn register(host: i32) -> &'static Self {
		let mut cur = WAKES.load(Ordering::Acquire);
		while !cur.is_null() {
			// SAFETY: nodes pushed to `WAKES` live for the remainder of the process.
			let node = unsafe { &*cur };
			if node.host.load(Ordering::Relaxed) == 0
				&& node
					.host
					.compare_exchange(0, host, Ordering::AcqRel, Ordering::Acquire)
					.is_ok()
			{
				node.pending.store(false, Ordering::SeqCst);
				return node;
			}
			cur = node.next.load(Ordering::Acquire);
		}
		let node: &'static Self = Box::leak(Box::new(Self {
			host: AtomicI32::new(host),
			pending: AtomicBool::new(false),
			next: AtomicPtr::new(std::ptr::null_mut()),
		}));
		let ptr = std::ptr::from_ref(node).cast_mut();
		let mut head = WAKES.load(Ordering::Acquire);
		loop {
			node.next.store(head, Ordering::Relaxed);
			match WAKES.compare_exchange_weak(head, ptr, Ordering::AcqRel, Ordering::Acquire) {
				Ok(_) => return node,
				Err(actual) => head = actual,
			}
		}
	}

	/// Updates this slot's host tid (for the surviving thread after `fork()`).
	pub fn set_host(&self, host: i32) {
		self.pending.store(false, Ordering::SeqCst);
		self.host.store(host, Ordering::SeqCst);
	}

	/// Releases this slot after its host thread has retired and masked host signals.
	pub fn release(&self) {
		self.pending.store(false, Ordering::SeqCst);
		self.host.store(0, Ordering::Release);
	}
}

/// Clears any pending internal wake flags registered for `tid`, returning whether one was set.
fn take_wake_pending(tid: i32) -> bool {
	let mut took = false;
	let mut cur = WAKES.load(Ordering::Acquire);
	while !cur.is_null() {
		// SAFETY: nodes pushed to `WAKES` live for the remainder of the process.
		let node = unsafe { &*cur };
		if node.host.load(Ordering::Acquire) == tid {
			took |= node.pending.swap(false, Ordering::SeqCst);
		}
		cur = node.next.load(Ordering::Acquire);
	}
	took
}

#[cfg(target_arch = "x86_64")]
fn raw_syscall0(nr: i64) -> i64 {
	let ret: i64;
	// SAFETY: `SYS_getpid` and `SYS_gettid` take no pointers, touch no TLS/FS, and cannot fail.
	unsafe {
		std::arch::asm!(
			"syscall",
			in("rax") nr,
			lateout("rax") ret,
			out("rcx") _,
			out("r11") _,
			options(nostack),
		);
	}
	ret
}

#[cfg(target_arch = "aarch64")]
fn raw_syscall0(nr: i64) -> i64 {
	let ret: i64;
	// SAFETY: `SYS_getpid` and `SYS_gettid` take no pointers, touch no TLS, and cannot fail.
	unsafe {
		std::arch::asm!(
			"svc #0",
			in("x8") nr,
			lateout("x0") ret,
			options(nostack),
		);
	}
	ret
}

fn host_pid() -> i32 {
	raw_syscall0(libc::SYS_getpid) as i32
}

fn host_tid() -> i32 {
	raw_syscall0(libc::SYS_gettid) as i32
}

pub fn bit(signal: i32) -> u64 {
	1 << (signal - 1)
}

/// Signals no mask blocks.
pub const UNBLOCKABLE: u64 = 1 << (libc::SIGKILL - 1) | 1 << (libc::SIGSTOP - 1);

/// What one delivery tells a handler in its `siginfo`.
#[derive(Clone, Copy)]
pub struct Info {
	restore: u64,
	pub code: i32,
	/// The sender, for a signal a process sent.
	pub pid: u64,
	/// The faulting address, for a fault.
	pub addr: u64,
}

/// In a forked child, which inherits none of its parent's pending signals.
pub fn forked(d: &mut Dbt, s: &mut State) {
	CAUGHT.store(0, Ordering::SeqCst);
	let mut cur = WAKES.load(Ordering::Acquire);
	while !cur.is_null() {
		// SAFETY: nodes pushed to `WAKES` live for the remainder of the process.
		let node = unsafe { &*cur };
		node.pending.store(false, Ordering::SeqCst);
		cur = node.next.load(Ordering::Acquire);
	}
	d.pending = 0;
	s.pending = 0;
}

/// Installs the host handlers that every guest needs, and an alternate stack for this thread.
pub fn install() -> AltStack {
	for signal in FAULTS {
		host_action(signal, faulted as *const () as usize, libc::SA_NODEFER);
	}
	host_action(WAKE, wake as *const () as usize, 0);
	host_thread()
}

/// The host stack a fault on a guest's overflowed stack runs its handler on.
pub struct AltStack {
	_stack: memmap2::MmapMut,
}

impl Drop for AltStack {
	fn drop(&mut self) {
		let ss = libc::stack_t {
			ss_sp: std::ptr::null_mut(),
			ss_flags: libc::SS_DISABLE,
			ss_size: 0,
		};
		// SAFETY: stops a handler on this thread from running on the stack about to go.
		unsafe { libc::sigaltstack(&ss, std::ptr::null_mut()) };
	}
}

/// Gives the calling translator thread an alternate stack of its own.
pub fn host_thread() -> AltStack {
	let stack = memmap2::MmapMut::map_anon(64 << 10).expect("cannot map a signal stack");
	let ss = libc::stack_t {
		ss_sp: stack.as_ptr() as *mut _,
		ss_flags: 0,
		ss_size: stack.len(),
	};
	// SAFETY: the stack outlives the thread's use of it, as the thread holds it.
	assert_eq!(unsafe { libc::sigaltstack(&ss, std::ptr::null_mut()) }, 0);
	AltStack { _stack: stack }
}

// The host's handlers return through this, as glibc's do through its own.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(".globl swolesim_restore", "swolesim_restore:", "mov x8, 139", "svc 0");
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(".globl swolesim_restore", "swolesim_restore:", "mov eax, 15", "syscall");

unsafe extern "C" {
	fn swolesim_restore();
}

/// Sets the host's action for `signal` with the kernel's own call, which, unlike glibc's, takes
/// the signals glibc keeps for itself, that a guest's glibc uses.
fn host_action(signal: i32, handler: usize, flags: i32) {
	let flags = flags as u64
		| SA_RESTORER
		| if handler > 1 {
			(libc::SA_SIGINFO | libc::SA_ONSTACK) as u64
		} else {
			0
		};
	let action = [handler as u64, flags, swolesim_restore as *const () as u64, 0];
	// SAFETY: a kernel sigaction, with a restorer that returns from the handler.
	let ret = unsafe {
		libc::syscall(
			libc::SYS_rt_sigaction,
			signal,
			action.as_ptr(),
			std::ptr::null_mut::<u64>(),
			8,
		)
	};
	assert_eq!(ret, 0, "cannot set the host's action for signal {signal}");
}

/// `rt_sigaction`: the guest's disposition of `signal`, which the host mirrors unless a fault
/// raises it.
pub fn action(d: &mut Dbt, signal: u64, new: Option<[u64; 4]>) -> Result<[u64; 4], i64> {
	let einval = Err(-(libc::EINVAL as i64));
	let Ok(signal @ 1..=64) = i32::try_from(signal) else {
		return einval;
	};
	let old = d.sigactions[signal as usize - 1];
	if let Some(new) = new {
		if matches!(signal, libc::SIGKILL | libc::SIGSTOP) {
			return einval;
		}
		set(d, signal, new);
	}
	Ok(old)
}

fn set(d: &mut Dbt, signal: i32, action: [u64; 4]) {
	let [handler, flags, ..] = action;
	require!(
		d,
		cfg!(target_arch = "aarch64") || handler <= 1 || flags & SA_RESTORER != 0,
		"a guest handler for signal {signal} without a restorer"
	);
	d.sigactions[signal as usize - 1] = action;
	// Keep the host wake and fault handlers permanently installed so internal wakes work
	// regardless of the guest's disposition while the guest's own `WAKE` handlers remain virtual.
	if signal != WAKE && !FAULTS.contains(&signal) {
		let keep = if signal == libc::SIGCHLD {
			flags as i32 & (libc::SA_NOCLDSTOP | libc::SA_NOCLDWAIT)
		} else {
			0
		};
		// The host's own default for a broken pipe would end the guest before it reports what it
		// measured, so the guest's next boundary takes that default instead.
		let taken = handler > 1 || signal == libc::SIGPIPE && handler == libc::SIG_DFL as u64;
		host_action(
			signal,
			if taken {
				caught as *const () as usize
			} else {
				handler as usize
			},
			keep,
		);
	}
}

/// Starts a guest image, which ignores the signals in `ignored` that the image before it did and
/// defaults the rest, whatever the worker inherited: a launcher's `nohup`, or the `SIGPIPE` std
/// ignores as the worker starts.
pub fn start(d: &mut Dbt, ignored: u64) {
	for signal in (1..=MAX_SIGNAL).filter(|&signal| !matches!(signal, libc::SIGKILL | libc::SIGSTOP)) {
		let handler = if ignored & bit(signal) != 0 { libc::SIG_IGN } else { libc::SIG_DFL };
		set(d, signal, [handler as u64, 0, 0, 0]);
	}
	// A signal the launcher blocked would never reach the guest, whose own mask is virtual.
	let none = 0u64;
	// SAFETY: the kernel reads one x86-64 signal mask.
	let ret = unsafe {
		libc::syscall(
			libc::SYS_rt_sigprocmask,
			libc::SIG_SETMASK,
			&none,
			std::ptr::null::<u64>(),
			8,
		)
	};
	assert_eq!(ret, 0);
}

/// The signals the guest ignores, which an `execve` keeps.
pub fn ignored(d: &Dbt) -> u64 {
	(1..=MAX_SIGNAL)
		.filter(|&signal| d.sigactions[signal as usize - 1][0] == libc::SIG_IGN as u64)
		.fold(0, |mask, signal| mask | bit(signal))
}

/// Sends `signal` to the guest thread `tid`, or to the process, as `tgkill` and `kill` do.
pub fn send(d: &mut Dbt, s: &mut State, tid: Option<u64>, signal: u64) -> i64 {
	let Ok(signal @ 0..=64) = i32::try_from(signal) else {
		return -(libc::EINVAL as i64);
	};
	let Some(tid) = tid else {
		if signal != 0 {
			process(d, s, bit(signal));
		}
		return 0;
	};
	if tid == s.tid {
		if signal != 0 {
			s.pending |= bit(signal);
		}
		return 0;
	}
	let Some(thread) = d.threads.get_mut(&tid) else {
		return -(libc::ESRCH as i64);
	};
	if signal != 0 {
		// SAFETY: the thread is parked, as the caller holds the lock.
		let target = unsafe { &mut *thread.state };
		target.pending |= bit(signal);
		if target.sigmask & bit(signal) == 0 {
			thread.sleep = None;
			interrupt(thread);
		}
	}
	0
}

/// Before `execve`, mirror a guest-ignored `WAKE` onto the host so Linux keeps ignoring it
/// across exec until the new worker runs `install()`.
pub fn prepare_exec(ignored: u64) {
	if ignored & bit(WAKE) != 0 {
		host_action(WAKE, libc::SIG_IGN, 0);
	}
}

/// Arms `wake` for an internal `tgkill`, returning `false` when one is already in flight.
fn arm_wake(wake: &Wake) -> bool {
	!wake.pending.swap(true, Ordering::SeqCst)
}

pub fn interrupt(thread: &super::thread::Thread) {
	// An in-flight internal wake has not yet cleared `pending`, so it has not yet incremented
	// `INTERRUPTS` either and will still interrupt any wait whose `epoch()` was read before the
	// caller took the dispatcher lock. Skipping a redundant `tgkill` also keeps `pending` exact
	// under `RLIMIT_SIGPENDING` exhaustion, where Linux coalesces standard signals with `si_pid=0`.
	if !arm_wake(thread.wake) {
		return;
	}
	// SAFETY: this registered host thread stays live while we hold the lock.
	let result = unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), thread.host, WAKE) };
	if result != 0 {
		let err = std::io::Error::last_os_error();
		thread.wake.pending.store(false, Ordering::SeqCst);
		panic!("cannot interrupt guest thread on host tid {}: {err}", thread.host);
	}
}

/// Keep process signals pending until delivery. When this thread masks one, another
/// eligible thread may be asleep in a host wait and never reach a block boundary.
fn process(d: &mut Dbt, s: &State, signals: u64) {
	d.pending |= signals;
	let mut masked = signals & s.sigmask;
	if masked == 0 {
		return;
	}
	for (&tid, thread) in &mut d.threads {
		if tid == s.tid {
			continue;
		}
		// SAFETY: the other thread is parked under the dispatcher lock.
		let eligible = masked & !unsafe { (*thread.state).sigmask };
		if eligible != 0 {
			thread.sleep = None;
			interrupt(thread);
			masked &= !eligible;
			if masked == 0 {
				break;
			}
		}
	}
}

fn ignores(signal: i32, handler: u64) -> bool {
	handler == 1 || (handler == 0 && matches!(signal, libc::SIGCHLD | libc::SIGURG | libc::SIGWINCH | libc::SIGCONT))
}

/// A retired host thread (including the parked process leader) must no longer
/// catch signals that could leave every surviving thread asleep.
pub fn retire(d: &mut Dbt, s: &mut State) {
	let all = u64::MAX;
	// SAFETY: the kernel reads a single x86-64 signal mask. This host thread will
	// never run another guest instruction.
	let ret = unsafe {
		libc::syscall(
			libc::SYS_rt_sigprocmask,
			libc::SIG_BLOCK,
			&all,
			std::ptr::null::<u64>(),
			8,
		)
	};
	assert_eq!(ret, 0);
	s.sigmask = all;
	process(d, s, CAUGHT.swap(0, Ordering::SeqCst));
}

/// Discard ignored signals before choosing which signal interrupts a wait.
fn ready(d: &mut Dbt, s: &mut State) -> Option<i32> {
	process(d, s, CAUGHT.swap(0, Ordering::SeqCst));
	loop {
		let ready = (s.pending | d.pending) & !s.sigmask;
		if ready == 0 {
			return None;
		}
		let signal = ready.trailing_zeros() as i32 + 1;
		if !ignores(signal, d.sigactions[signal as usize - 1][0]) {
			return Some(signal);
		}
		s.pending &= !bit(signal);
		d.pending &= !bit(signal);
	}
}

/// Whether a signal the calling thread would take now restarts a call it interrupted.
pub fn restarts(d: &mut Dbt, s: &mut State) -> Option<bool> {
	let signal = ready(d, s)?;
	let [handler, flags, ..] = d.sigactions[signal as usize - 1];
	Some(handler > 1 && flags & libc::SA_RESTART as u64 != 0)
}

/// Delivers the signals the calling thread takes before it runs the guest at `rip`, as Linux
/// does on return to user space, returning where the guest continues.
pub fn deliver(d: &mut Dbt, s: &mut State, rip: u64) -> u64 {
	deliver_masked(d, s, rip, s.sigmask)
}

/// A pwait selects under its temporary mask but sigreturn restores the old mask.
pub fn deliver_masked(d: &mut Dbt, s: &mut State, rip: u64, restore: u64) -> u64 {
	if s.pending | d.pending | CAUGHT.load(Ordering::Relaxed) == 0 {
		return rip;
	}
	if let Some(signal) = ready(d, s) {
		let directed = s.pending & bit(signal) != 0;
		if directed {
			s.pending &= !bit(signal);
		} else {
			d.pending &= !bit(signal);
		}
		let info = Info {
			restore,
			code: if directed { SI_TKILL } else { libc::SI_USER },
			pid: d.vpid(),
			addr: 0,
		};
		return take(d, s, signal, info, rip, None);
	}
	rip
}

/// A fault in translated code, or a trapping instruction: the guest's handler for it, or the
/// process dies of it, since Linux forces a fault the guest blocks or ignores to its default.
pub fn fault(d: &mut Dbt, s: &mut State, fault: &Fault) -> u64 {
	let signal = fault.signal as i32;
	let [handler, ..] = d.sigactions[signal as usize - 1];
	if handler <= 1 || s.sigmask & bit(signal) != 0 {
		die(d, s, signal, fault.rip, Some(fault.addr));
	}
	let info = Info {
		restore: s.sigmask,
		code: fault.code as i32,
		pid: 0,
		addr: fault.addr,
	};
	take(d, s, signal, info, fault.rip, Some(fault))
}

/// A trapping instruction's fault, as Linux describes it.
#[cfg(target_arch = "x86_64")]
pub fn trap(signal: i32, rip: u64) -> Fault {
	let (code, addr, trapno) = match signal {
		libc::SIGTRAP => (SI_KERNEL, 0, 3),
		libc::SIGILL => (ILL_ILLOPN, rip, 6),
		_ => (SI_KERNEL, 0, 13),
	};
	Fault {
		signal: signal as u64,
		code: code as u64,
		addr,
		rip,
		trapno,
		err: 0,
	}
}

/// Takes a non-ignored signal through its handler or default action.
fn take(d: &mut Dbt, s: &mut State, signal: i32, info: Info, rip: u64, fault: Option<&Fault>) -> u64 {
	let action = d.sigactions[signal as usize - 1];
	if action[0] == 0 {
		if matches!(signal, libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU) {
			d.refuse_at(
				rip,
				&format!("unsupported guest stop by signal {signal}"),
				super::NATIVE,
			)
		}
		die(d, s, signal, rip, None)
	}
	frame(d, s, signal, info, rip, fault, action)
}

/// Ends the process by `signal`, as its default action does natively.
pub(super) fn die(d: &mut Dbt, s: &mut State, signal: i32, rip: u64, addr: Option<u64>) -> ! {
	let addr = addr.map_or_else(String::new, |addr| format!(" accessing {addr:#x}"));
	eprintln!("swole: SwoleSim's guest died of signal {signal} at {rip:#x}{addr}");
	d.check_vfork();
	// What it measured before still counts, as Callgrind's dumps outlive a process a program
	// kills.
	d.drain(s);
	d.report();
	// SAFETY: restores the default action, which ends this process, and raises it unblocked.
	unsafe {
		libc::signal(signal, libc::SIG_DFL);
		let mut set: libc::sigset_t = std::mem::zeroed();
		libc::sigemptyset(&mut set);
		libc::sigaddset(&mut set, signal);
		libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
		libc::raise(signal);
		libc::_exit(128 + signal)
	}
}

fn write<T: Copy>(at: u64, value: T) {
	// SAFETY: the frame lies on the guest's stack, writable as Linux requires; a frame that
	// cannot be written ends the guest, as it would natively.
	unsafe { (at as *mut T).write_unaligned(value) };
}

fn read<T: Copy>(at: u64) -> T {
	// SAFETY: the guest's frame, as the handler returned it.
	unsafe { (at as *const T).read_unaligned() }
}

/// Whether `sp` lies on the guest thread's alternate signal stack.
fn on_altstack(s: &State, sp: u64) -> bool {
	let [base, flags, size] = s.altstack;
	flags & libc::SS_DISABLE as u64 == 0 && sp > base && sp - base <= size
}

#[cfg(target_arch = "x86_64")]
fn frame_top(sp: u64, switch: bool, altstack: [u64; 3]) -> Option<u64> {
	if switch {
		altstack[0].checked_add(altstack[2])
	} else {
		sp.checked_sub(RED_ZONE)
	}
}

#[cfg(target_arch = "x86_64")]
fn xsave_reserved_header_is_zero(fpstate: u64) -> bool {
	(528..576).step_by(8).all(|at| read::<u64>(fpstate + at) == 0)
}

/// How much of the standard XSAVE area Linux puts on the guest's signal stack.
#[cfg(target_arch = "x86_64")]
pub fn xsave_size(cpu: &super::Cpuid) -> u64 {
	// CPUID and AT_MINSIGSTKSZ account for all of XCR0. Linux omits dynamic tile data
	// until the process requests it, which guests cannot do. Keep any later components
	// at their standard offsets, truncating only when tile data occupies the tail.
	let full = cpu.get(0xd, 0)[1];
	let [size, offset, ..] = cpu.get(0xd, XTILEDATA);
	let end = if offset + size == full { offset } else { full };
	u64::from(end.max(512 + 64))
}

/// Builds `signal`'s frame on the guest's stack, as Linux's `setup_rt_frame` does, and starts
/// its handler, whose address it returns.
#[cfg(target_arch = "x86_64")]
fn frame(
	d: &mut Dbt,
	s: &mut State,
	signal: i32,
	info: Info,
	rip: u64,
	fault: Option<&Fault>,
	[handler, flags, restorer, mask]: [u64; 4],
) -> u64 {
	let sp = s.gpr[reg::RSP];
	let on = on_altstack(s, sp);
	let switch = flags & libc::SA_ONSTACK as u64 != 0 && s.altstack[1] & libc::SS_DISABLE as u64 == 0 && !on;
	let top = frame_top(sp, switch, s.altstack);
	let Some(top) = top else {
		die(d, s, libc::SIGSEGV, rip, None)
	};
	let Some(fpstate) = top.checked_sub(d.xsave_size).map(|v| v & !63) else {
		die(d, s, libc::SIGSEGV, rip, None)
	};
	let Some(frame) = fpstate
		.checked_sub(8 + UC_SIZE + INFO_SIZE)
		.and_then(|v| (v & !15).checked_sub(8))
	else {
		die(d, s, libc::SIGSEGV, rip, None)
	};
	let uc = frame + 8;
	// The handler's ret leaves RSP at uc for the restorer. An indirect jump
	// beyond it, or off the alternate stack, abandoned this frame instead.
	let bottom = if switch || on { s.altstack[0] } else { 0 };
	if frame < bottom || d.prepare_output(frame, top - frame).is_err() {
		die(d, s, libc::SIGSEGV, rip, Some(frame));
	}
	d.park(s, Some(bottom..=uc));
	jit::Jit::clear_ibl(s.base());
	let info_at = uc + UC_SIZE;
	write(frame, restorer);
	write(uc, 0u64);
	write(uc + 8, 0u64);
	let mut stack = s.altstack;
	if on {
		stack[1] |= libc::SS_ONSTACK as u64;
	}
	write(uc + UC_STACK, stack[0]);
	write(uc + UC_STACK + 8, stack[1]);
	write(uc + UC_STACK + 16, stack[2]);
	let mc = uc + UC_MCONTEXT;
	for (k, &r) in SIGCONTEXT.iter().enumerate() {
		write(mc + 8 * k as u64, s.gpr[r]);
	}
	let faulted = fault.is_some();
	let fault = fault.copied().unwrap_or(Fault {
		signal: signal as u64,
		code: 0,
		addr: 0,
		rip,
		trapno: 0,
		err: 0,
	});
	// rip, eflags, then cs, gs, fs and ss, err, trapno, oldmask, cr2, and the vector state.
	for (k, value) in [
		rip,
		s.rflags,
		0x33 | 0x2b << 48,
		fault.err,
		fault.trapno,
		info.restore,
		fault.addr,
		fpstate,
	]
	.into_iter()
	.enumerate()
	{
		write(mc + 8 * (16 + k as u64), value);
	}
	for k in 24..32 {
		write(mc + 8 * k, 0u64);
	}
	write(uc + UC_SIGMASK, info.restore);
	// SAFETY: the info is written whole, then its fields.
	unsafe { std::ptr::write_bytes(info_at as *mut u8, 0, INFO_SIZE as usize) };
	write(info_at, signal);
	write(info_at + 8, info.code);
	if faulted {
		write(info_at + 16, info.addr);
	} else {
		write(info_at + 16, info.pid as u32);
		write(info_at + 20, 1000u32);
	}
	let xsave = s.base() + state::XSAVE;
	// SAFETY: the frame's vector state lies below its top, and the save area is the thread's.
	unsafe {
		std::ptr::copy_nonoverlapping(xsave as *const u8, fpstate as *mut u8, d.xsave_size as usize);
		// The handler starts with the initial vector state: XSTATE_BV clear, MXCSR its default.
		std::ptr::write_bytes(xsave as *mut u8, 0, 576);
		*((xsave + 24) as *mut u32) = 0x1f80;
	}
	s.gpr[reg::RDI] = signal as u64;
	s.gpr[reg::RSI] = info_at;
	s.gpr[reg::RDX] = uc;
	s.gpr[reg::RAX] = 0;
	s.gpr[reg::RSP] = frame;
	s.rflags &= !HANDLER_CLEARS;
	s.sigmask |= mask & !UNBLOCKABLE;
	if flags & libc::SA_NODEFER as u64 == 0 {
		s.sigmask |= bit(signal);
	}
	if flags & libc::SA_RESETHAND as u64 != 0 {
		set(d, signal, [0; 4]);
	}
	if switch && s.altstack[1] & SS_AUTODISARM != 0 {
		s.altstack = [0, libc::SS_DISABLE as u64, 0];
	}
	handler
}

/// `rt_sigreturn`: the guest state its frame holds, returning where it resumes.
#[cfg(target_arch = "x86_64")]
pub fn sigreturn(d: &mut Dbt, s: &mut State) -> u64 {
	d.drain(s);
	d.unpark(s);
	let uc = s.gpr[reg::RSP];
	if d.mem.access(uc, UC_SIZE, libc::PROT_READ).is_err() {
		die(d, s, libc::SIGSEGV, uc, Some(uc));
	}
	let mc = uc + UC_MCONTEXT;
	for (k, &r) in SIGCONTEXT.iter().enumerate() {
		s.gpr[r] = read(mc + 8 * k as u64);
	}
	let rip: u64 = read(mc + 8 * 16);
	let flags: u64 = read(mc + 8 * 17);
	s.rflags = s.rflags & !RESTORED_FLAGS | flags & RESTORED_FLAGS;
	let fpstate: u64 = read(mc + 8 * 23);
	let xsave = s.base() + state::XSAVE;
	if fpstate == 0 {
		// SAFETY: the thread's own save area.
		unsafe {
			std::ptr::write_bytes(xsave as *mut u8, 0, 576);
			*((xsave + 24) as *mut u32) = 0x1f80;
		}
	} else {
		if d.mem.access(fpstate, d.xsave_size, libc::PROT_READ).is_err() {
			die(d, s, libc::SIGSEGV, rip, Some(fpstate));
		}
		let (features, compacted): (u64, u64) = (read(fpstate + 512), read(fpstate + 520));
		let permitted = super::xcr0() & !(1 << XTILEDATA);
		if features & !permitted != 0
			|| compacted != 0
			|| read::<u32>(fpstate + 24) & !0xffff != 0
			|| !xsave_reserved_header_is_zero(fpstate)
		{
			die(d, s, libc::SIGSEGV, rip, None);
		}
		// SAFETY: copies a checked standard-format save area into the thread's.
		unsafe { std::ptr::copy_nonoverlapping(fpstate as *const u8, xsave as *mut u8, d.xsave_size as usize) };
	}
	s.sigmask = read::<u64>(uc + UC_SIGMASK) & !UNBLOCKABLE;
	let flags = u64::from(read::<u32>(uc + UC_STACK + 8));
	s.altstack = [
		read(uc + UC_STACK),
		flags & !(libc::SS_ONSTACK as u64),
		read(uc + UC_STACK + 16),
	];
	rip
}

/// `sigaltstack`, for the calling guest thread.
pub fn altstack(d: &mut Dbt, s: &mut State, new: u64, old: u64) -> i64 {
	let on = on_altstack(s, s.sp());
	if old != 0
		&& let Err(e) = d.mem.access(old, 24, libc::PROT_WRITE)
	{
		return e;
	}
	let replacement = if new != 0 {
		if let Err(e) = d.mem.access(new, 24, libc::PROT_READ) {
			return e;
		}
		let (sp, flags, size): (u64, u32, u64) = (read(new), read(new + 8), read(new + 16));
		if on {
			return -(libc::EPERM as i64);
		}
		let flags = u64::from(flags);
		if flags & !(libc::SS_DISABLE as u64 | SS_AUTODISARM) != 0 {
			return -(libc::EINVAL as i64);
		}
		Some(if flags & libc::SS_DISABLE as u64 != 0 {
			[0, libc::SS_DISABLE as u64, 0]
		} else if size < libc::MINSIGSTKSZ as u64 {
			return -(libc::ENOMEM as i64);
		} else {
			[sp, flags, size]
		})
	} else {
		None
	};
	if old != 0 {
		d.output(old, 24);
		let mut current = s.altstack;
		if on {
			current[1] |= libc::SS_ONSTACK as u64;
		}
		write(old, current[0]);
		write(old + 8, current[1] as u32);
		write(old + 16, current[2]);
	}
	if let Some(replacement) = replacement {
		s.altstack = replacement;
	}
	0
}

/// Snapshot before checking pending signals under the lock. A wake on any thread
/// since this snapshot is reason to check again before sleeping.
static INTERRUPTS: AtomicU64 = AtomicU64::new(0);

pub fn epoch() -> u64 {
	INTERRUPTS.load(Ordering::SeqCst)
}

// Linux x86-64 syscall ABI. Between the last check and entry into the kernel,
// the signal handler redirects the interrupted PC to the EINTR return. After
// entry the kernel supplies EINTR or a completed result, which must stand.
#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
	".globl swolesim_wait, swolesim_checked, swolesim_entered, swolesim_interrupted",
	"swolesim_wait:",
	"mov rax, rdi",
	"mov r11, rdx",
	"mov rdi, [rsi]",
	"mov rdx, [rsi + 16]",
	"mov r10, [rsi + 24]",
	"mov r8, [rsi + 32]",
	"mov r9, [rsi + 40]",
	"mov rsi, [rsi + 8]",
	"cmp r11, [rip + {interrupts}]",
	"swolesim_checked:",
	"jne swolesim_interrupted",
	"syscall",
	"swolesim_entered:",
	"ret",
	"swolesim_interrupted:",
	"mov rax, -{eintr}",
	"ret",
	interrupts = sym INTERRUPTS,
	eintr = const libc::EINTR,
);

#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
	".globl swolesim_wait, swolesim_checked, swolesim_entered, swolesim_interrupted",
	"swolesim_wait:",
	"mov x8, x0",
	"mov x6, x2",
	"ldp x4, x5, [x1, #32]",
	"ldp x2, x3, [x1, #16]",
	"ldp x0, x1, [x1]",
	"adrp x7, {interrupts}",
	"add x7, x7, :lo12:{interrupts}",
	"ldar x7, [x7]",
	"swolesim_checked:",
	"cmp x6, x7",
	"b.ne swolesim_interrupted",
	"svc 0",
	"swolesim_entered:",
	"ret",
	"swolesim_interrupted:",
	"mov x0, #-{eintr}",
	"ret",
	interrupts = sym INTERRUPTS,
	eintr = const libc::EINTR,
);

unsafe extern "C" {
	fn swolesim_wait(nr: i64, args: *const u64, before: u64) -> i64;
	static swolesim_checked: u8;
	static swolesim_entered: u8;
	static swolesim_interrupted: u8;
}

/// Run the checked host wait, returning a negative errno on failure.
pub fn wait(nr: i64, args: &[u64; 6], before: u64) -> i64 {
	// SAFETY: the six arguments are live throughout the syscall the dispatcher selected.
	unsafe { swolesim_wait(nr, args.as_ptr(), before) }
}

/// Notes a signal the host caught for the guest, which the next block boundary delivers.
extern "C" fn caught(signal: i32, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
	CAUGHT.fetch_or(bit(signal), Ordering::SeqCst);
	wake_only(context);
}

/// Handles `WAKE` (`SIGUSR2`), distinguishing internal wakes from real guest signals without
/// touching TLS/FS or allocating. Clearing `pending` precedes incrementing `INTERRUPTS` so any
/// sender seeing `pending == true` knows the handler has not yet advanced the epoch.
extern "C" fn wake(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
	let internal = if !info.is_null() {
		// SAFETY: SA_SIGINFO supplies a valid kernel siginfo_t.
		let (code, sender) = unsafe { ((*info).si_code, (*info).si_pid()) };
		let pid = host_pid();
		if sender != 0 && sender != pid {
			// An external `tgkill` shares this thread's private pending queue and can coalesce
			// an in-flight internal `tgkill` into it; clear `pending` while still queueing the
			// external signal in `CAUGHT`. Plain `kill()` uses the separate shared queue.
			if code == SI_TKILL {
				take_wake_pending(host_tid());
			}
			false
		} else if code == SI_TKILL && sender == pid {
			// Same-process tgkill from SwoleSim's interrupt (or test harness).
			take_wake_pending(host_tid());
			true
		} else if sender == 0 {
			// Under RLIMIT_SIGPENDING exhaustion, Linux synthesizes SI_USER with si_pid == 0
			// when tgkill could not queue a siginfo; fall back to this thread's wake flag.
			take_wake_pending(host_tid())
		} else {
			// Same-process non-tgkill (e.g. kill(getpid(), SIGUSR2)).
			false
		}
	} else {
		take_wake_pending(host_tid())
	};
	if !internal {
		CAUGHT.fetch_or(bit(signal), Ordering::SeqCst);
	}
	wake_only(context);
}

fn wake_only(context: *mut libc::c_void) {
	INTERRUPTS.fetch_add(1, Ordering::SeqCst);
	#[cfg(target_arch = "aarch64")]
	// SAFETY: SA_SIGINFO supplies the interrupted kernel context.
	let pc = unsafe { &mut (*context.cast::<libc::ucontext_t>()).uc_mcontext.pc };
	#[cfg(target_arch = "x86_64")]
	// SAFETY: SA_SIGINFO supplies the interrupted thread's writable kernel context.
	let pc = unsafe { &mut (*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RIP as usize] };
	let window = (&raw const swolesim_checked).addr()..(&raw const swolesim_entered).addr();
	if window.contains(&(*pc as usize)) {
		*pc = (&raw const swolesim_interrupted).addr() as _;
	}
}

#[repr(C)]
struct KernelSigaction {
	handler: u64,
	flags: u64,
	restorer: u64,
	mask: u64,
}

unsafe fn reset_host_signal(signal: i32) {
	let action = KernelSigaction {
		handler: libc::SIG_DFL as u64,
		flags: 0,
		restorer: 0,
		mask: 0,
	};
	// SAFETY: this is the async-signal-safe raw kernel operation. The fourth argument is the
	// x86-64 kernel sigset size, which is one u64.
	let _ = unsafe {
		libc::syscall(
			libc::SYS_rt_sigaction,
			signal,
			&action,
			std::ptr::null::<KernelSigaction>(),
			8,
		)
	};
}

/// A fault: in translated code, the guest's, which resumes in the dispatcher with the guest's
/// registers as they were before the faulting instruction; elsewhere, the translator's own, which
/// ends it as it did before this handler. This runs with the guest's FS base, so it touches no
/// thread-local, allocates nothing, and calls nothing that can set `errno`.
#[cfg(target_arch = "x86_64")]
extern "C" fn faulted(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
	// SAFETY: the kernel passes the interrupted context, and the fault's details.
	let (g, info) = unsafe { (&mut (*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs, &*info) };
	let pc = g[libc::REG_RIP as usize] as u64;
	if !(state::CODE..state::CODE + state::CODE_SIZE).contains(&pc) {
		// SAFETY: restores the default action, which the returning fault raises again.
		unsafe { reset_host_signal(signal) };
		return;
	}
	// SAFETY: translated code runs on a thread whose scratch is installed, under the lock.
	let s = unsafe { &mut *state::state() };
	// SAFETY: the dispatcher is idle while its thread runs guest code.
	let d = unsafe { &*s.dbt };
	// A guest write to code it may write, which its host page refuses while translations of it
	// live: let the write through, and leave at the next block's entry to drop what it made stale.
	// The block runs to its end, its trace whole, as a block translated from writable code ends at
	// its first instruction there.
	if signal == libc::SIGSEGV && info.si_code == SEGV_ACCERR && g[libc::REG_ERR as usize] & 2 != 0 {
		// SAFETY: a fault's siginfo holds its address.
		let page = super::mem::down(unsafe { info.si_addr() } as u64);
		if d.mem.code_pages.contains(&page) {
			let guest_fs = state::swap_fs(s.dbt_fs);
			// SAFETY: a guest page the guest may read and write; with the translator's FS base, as
			// mprotect may set errno.
			let ret = unsafe {
				libc::mprotect(
					page as *mut _,
					super::mem::PAGE as usize,
					libc::PROT_READ | libc::PROT_WRITE,
				)
			};
			state::swap_fs(guest_fs);
			if ret == 0 {
				s.written = pc;
				s.blocks_left = 1;
				return;
			}
		}
	}
	for (k, &r) in SIGCONTEXT.iter().enumerate() {
		s.gpr[r] = g[k] as u64;
	}
	s.rflags = g[libc::REG_EFL as usize] as u64;
	let point = d.jit.point(pc);
	if let Some(point) = point {
		s.gpr[reg::RSP] = s.gpr[reg::RSP].wrapping_add(point.undo.rsp);
		for (r, slot) in point.undo.regs.into_iter().flatten() {
			// SAFETY: the slot is in this thread's scratch.
			s.gpr[r] = unsafe { *((s.base() + state::at(slot)) as *const u64) };
		}
		// The block's entries so far stand for a whole block: drop them, as the block never ended.
		s.trace_ptr -= 8 * point.entries;
	}
	s.fault = Fault {
		signal: signal as u64,
		code: info.si_code as u64,
		// SAFETY: a fault's siginfo holds its address.
		addr: unsafe { info.si_addr() } as u64,
		rip: point.map_or(0, |point: jit::Point| point.rip),
		trapno: g[libc::REG_TRAPNO as usize] as u64,
		err: g[libc::REG_ERR as usize] as u64,
	};
	s.exit = jit::FAULT as u64;
	g[libc::REG_RIP as usize] = state::swolesim_fault as *const () as i64;
}

#[cfg(test)]
mod test;

#[cfg(target_arch = "aarch64")]
include!("aarch64/linux/delivery.rs");
