//! Guest threads, each on a host thread of its own, running translated code one at a time
//! under a first-come, first-served lock as Valgrind's do: the code cache, address space, and
//! simulator stay single-threaded, and the order threads take turns in can vary, which is why
//! `sim` resamples a count another thread ran beside and labels it threaded.

use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(target_arch = "x86_64")]
use super::dispatch::Dbt;
use super::state::State;
#[cfg(target_arch = "x86_64")]
use super::state::{self, reg};

/// A ticket lock: the guest thread holding it runs translated code or the dispatcher.
struct Lock {
	next: AtomicU32,
	serving: AtomicU32,
}

static LOCK: Lock = Lock {
	next: AtomicU32::new(0),
	serving: AtomicU32::new(0),
};

fn futex(word: &AtomicU32, op: i32, value: u32) {
	// SAFETY: a private futex operation on a static word, with no timeout.
	unsafe {
		libc::syscall(
			libc::SYS_futex,
			word.as_ptr(),
			op | libc::FUTEX_PRIVATE_FLAG,
			value,
			std::ptr::null::<libc::timespec>(),
		)
	};
}

/// Waits for the calling thread's turn: a thread that releases and takes the lock again runs
/// after every thread already waiting.
pub fn acquire() {
	let ticket = LOCK.next.fetch_add(1, Ordering::SeqCst);
	loop {
		let now = LOCK.serving.load(Ordering::SeqCst);
		if now == ticket {
			return;
		}
		futex(&LOCK.serving, libc::FUTEX_WAIT, now);
	}
}

pub fn release() {
	let now = LOCK.serving.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
	if LOCK.next.load(Ordering::SeqCst) != now {
		futex(&LOCK.serving, libc::FUTEX_WAKE, i32::MAX as u32);
	}
}

/// Whether another thread waits for its turn.
pub fn contended() -> bool {
	LOCK.next.load(Ordering::SeqCst) != LOCK.serving.load(Ordering::SeqCst).wrapping_add(1)
}

/// In a forked child, whose one thread holds the lock that the parent's other threads waited on.
pub fn forked() {
	LOCK.next
		.store(LOCK.serving.load(Ordering::SeqCst).wrapping_add(1), Ordering::SeqCst);
}

/// A guest thread the dispatcher knows of, with what its calls in flight left when it last
/// let another thread run.
pub struct Thread {
	pub sleep: Option<super::reactor::Sleep>,
	pub state: *mut State,
	/// Its host thread, which a signal sent to the guest thread interrupts.
	pub host: i32,
	/// Where its id is cleared and woken when it ends, as `CLONE_CHILD_CLEARTID` asks.
	pub clear_tid: u64,
	/// Interrupted calls, innermost last, plus this thread's current calls while parked.
	pub saved: Vec<Calls>,
	/// Its host thread's handle, which the process's first thread has none of.
	pub join: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
pub struct Calls {
	pub syscall: Option<(u64, u64)>,
	/// Stack pointers still inside the signal handler that interrupted these calls.
	pub handler: Option<std::ops::RangeInclusive<u64>>,
	pub shadow: super::sim::Shadow,
	pub heap: Option<super::heap::Pending>,
	pub lookup: Option<super::observe::Lookup>,
}

// SAFETY: only the lock holder accesses the state. Its host thread keeps the scratch
// mapped from registration until the dispatcher removes it.
unsafe impl Send for Thread {}

impl Thread {
	pub fn new(state: *mut State, clear_tid: u64) -> Self {
		Self {
			sleep: None,
			state,
			// SAFETY: SYS_gettid has no preconditions.
			host: unsafe { libc::syscall(libc::SYS_gettid) as libc::pid_t },
			clear_tid,
			saved: Vec::new(),
			join: None,
		}
	}
}

/// What a new guest thread starts from: its parent's registers and vector state at the clone.
#[cfg(target_arch = "x86_64")]
struct Start {
	dbt: *mut Dbt,
	gpr: [u64; 16],
	rflags: u64,
	fs: u64,
	xsave: Vec<u8>,
	rip: u64,
	sigmask: u64,
	tid: u64,
	clear_tid: u64,
}

#[cfg(target_arch = "x86_64")]
// SAFETY: the dispatcher is used only under the lock, which the new thread takes first.
unsafe impl Send for Start {}

/// The `clone` flags of a new thread in the same process, as `pthread_create` passes them.
#[cfg(target_arch = "x86_64")]
pub const THREAD: u64 = (libc::CLONE_VM
	| libc::CLONE_FS
	| libc::CLONE_FILES
	| libc::CLONE_SIGHAND
	| libc::CLONE_THREAD
	| libc::CLONE_SYSVSEM) as u64;
/// The flags a new thread may add.
#[cfg(target_arch = "x86_64")]
pub const THREAD_OPTIONS: u64 =
	(libc::CLONE_SETTLS | libc::CLONE_PARENT_SETTID | libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID) as u64;

/// What a `clone` or `clone3` for a new thread asks for.
pub struct Clone {
	pub flags: u64,
	pub stack: u64,
	pub parent_tid: u64,
	pub child_tid: u64,
	#[cfg(target_arch = "x86_64")]
	pub tls: u64,
}

/// Starts a guest thread on a host thread of its own, returning its id or an error.
#[cfg(target_arch = "x86_64")]
pub fn spawn(d: &mut Dbt, s: &State, clone: &Clone, next: u64) -> i64 {
	require!(
		d,
		clone.flags & !THREAD_OPTIONS == THREAD,
		"unsupported thread flags {:#x}",
		clone.flags
	);
	require!(d, clone.stack != 0, "a new guest thread needs a stack");
	if clone.flags & libc::CLONE_SETTLS as u64 != 0 && clone.tls >= state::TASK_SIZE_MAX {
		return -(libc::EINVAL as i64);
	}
	require!(d, d.vfork.is_none(), "unsupported thread in a vfork child");
	let tid = d.next_id();
	let mut gpr = s.gpr;
	gpr[reg::RAX] = 0;
	gpr[reg::RSP] = clone.stack;
	gpr[reg::RCX] = next;
	gpr[reg::R11] = s.rflags;
	let flag = |f: i32| clone.flags & f as u64 != 0;
	let start = Start {
		dbt: s.dbt,
		gpr,
		rflags: s.rflags,
		fs: if flag(libc::CLONE_SETTLS) { clone.tls } else { s.fs },
		// SAFETY: the calling thread's save area, which the dispatcher entry just wrote.
		xsave: unsafe {
			std::slice::from_raw_parts((s.base() + state::XSAVE) as *const u8, state::XSAVE_SIZE as usize)
		}
		.to_vec(),
		rip: next,
		sigmask: s.sigmask,
		tid,
		clear_tid: if flag(libc::CLONE_CHILD_CLEARTID) {
			clone.child_tid
		} else {
			0
		},
	};
	// The parent still owns the lock. Publish the child's scratch before clone returns,
	// so it can receive signals and counts as live even if the parent exits immediately.
	let (ready, registered) = std::sync::mpsc::sync_channel(0);
	let Ok(join) = std::thread::Builder::new()
		.name(format!("guest-{tid}"))
		.stack_size(8 << 20)
		.spawn(move || run(start, ready))
	else {
		return -(libc::EAGAIN as i64);
	};
	let mut thread = registered.recv().expect("guest thread setup");
	thread.join = Some(join);
	d.threads.insert(tid, thread);
	for (set, at) in [
		(flag(libc::CLONE_PARENT_SETTID), clone.parent_tid),
		(flag(libc::CLONE_CHILD_SETTID), clone.child_tid),
	] {
		if set {
			// The dispatcher checked the TID outputs before cloning.
			// SAFETY: a four-byte id in guest memory, which the new thread shares.
			unsafe { (at as *mut u32).write_unaligned(tid as u32) };
		}
	}
	tid as i64
}

#[cfg(target_arch = "x86_64")]
fn run(start: Start, ready: std::sync::mpsc::SyncSender<Thread>) {
	let scratch = state::install().unwrap_or_else(|err| panic!("{err}"));
	let _altstack = super::signal::host_thread();
	// SAFETY: this thread's scratch, installed above, starts zeroed.
	let s = unsafe { &mut *state::state() };
	s.gpr = start.gpr;
	s.rflags = start.rflags;
	s.fs = start.fs;
	s.enter = state::swolesim_enter as *const () as u64;
	s.dbt = start.dbt;
	s.tid = start.tid;
	s.sigmask = start.sigmask;
	s.altstack = [0, libc::SS_DISABLE as u64, 0];
	// SAFETY: the save area is XSAVE_SIZE bytes of this thread's scratch.
	unsafe {
		std::ptr::copy_nonoverlapping(
			start.xsave.as_ptr(),
			(s.base() + state::XSAVE) as *mut u8,
			start.xsave.len(),
		)
	};
	Dbt::reset_trace(s);
	ready
		.send(Thread::new(s, start.clear_tid))
		.expect("parent waiting for guest thread");
	acquire();
	// SAFETY: the lock is held, so no other thread uses the dispatcher.
	let d = unsafe { &mut *start.dbt };
	// SAFETY: the parent has finished registering this scratch and released the lock.
	let s = unsafe { &mut *state::state() };
	d.unpark(s);
	d.go(s, start.rip);
	// SAFETY: the guest's context and the code cache are live; the dispatcher releases the lock
	// and returns here once the guest thread ends.
	unsafe { state::swolesim_run() };
	drop(scratch);
}
