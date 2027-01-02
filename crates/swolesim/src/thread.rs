//! Guest threads, each on a host thread of its own, running translated code one at a time
//! under a first-come, first-served lock as Valgrind's do: the code cache, address space, and
//! simulator stay single-threaded, and the order threads take turns in can vary, which is why
//! `sim` resamples a count another thread ran beside and labels it threaded.

use std::sync::atomic::{AtomicU32, Ordering};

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
			// The last holder may have rewritten the code cache from another CPU. Its cache
			// maintenance reaches every CPU, but not what this one already fetched, and an
			// uncontended turn enters no kernel that would resynchronize it.
			#[cfg(target_arch = "aarch64")]
			// SAFETY: a context synchronization barrier, which touches no register or memory.
			unsafe {
				std::arch::asm!("isb", options(nostack, preserves_flags));
			}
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
	/// The host descriptors its call in flight holds while it waits.
	pub files: Vec<i32>,
	pub state: *mut State,
	/// Its host thread, which a signal sent to the guest thread interrupts.
	pub host: i32,
	/// Lock-free per-thread wake slot read by the `WAKE` signal handler.
	pub wake: &'static super::signal::Wake,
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
		// SAFETY: SYS_gettid has no preconditions.
		let host = unsafe { libc::syscall(libc::SYS_gettid) as libc::pid_t };
		Self {
			sleep: None,
			files: Vec::new(),
			state,
			host,
			wake: super::signal::Wake::register(host),
			clear_tid,
			saved: Vec::new(),
			join: None,
		}
	}

	pub fn set_host(&mut self, host: i32) {
		self.host = host;
		self.wake.set_host(host);
	}
}

impl Drop for Thread {
	fn drop(&mut self) {
		self.wake.release();
	}
}

/// What a new guest thread starts from: its parent's registers and vector state at the clone.
struct Start {
	dbt: *mut Dbt,
	cpu: Context,
	next: u64,
	sigmask: u64,
	tid: u64,
	clear_tid: u64,
}

// SAFETY: the dispatcher is used only under the lock, which the new thread takes first.
unsafe impl Send for Start {}

/// The `clone` flags of a new thread in the same process, as `pthread_create` passes them.
const THREAD: u64 = (libc::CLONE_VM
	| libc::CLONE_FS
	| libc::CLONE_FILES
	| libc::CLONE_SIGHAND
	| libc::CLONE_THREAD
	| libc::CLONE_SYSVSEM) as u64;
/// The flags a new thread may add.
const THREAD_OPTIONS: u64 =
	(libc::CLONE_SETTLS | libc::CLONE_PARENT_SETTID | libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID) as u64;

/// What a `clone` or `clone3` for a new thread asks for.
pub struct Clone {
	pub flags: u64,
	pub stack: u64,
	pub parent_tid: u64,
	pub child_tid: u64,
	pub tls: u64,
}

/// Starts a guest thread on a host thread of its own, returning its id or an error.
pub fn spawn(d: &mut Dbt, s: &State, clone: &Clone, next: u64) -> i64 {
	require!(
		d,
		clone.flags & !THREAD_OPTIONS == THREAD,
		"unsupported thread flags {:#x}",
		clone.flags
	);
	require!(d, clone.stack != 0, "a new guest thread needs a stack");
	require!(d, d.vfork.is_none(), "unsupported thread in a vfork child");
	let flag = |f: i32| clone.flags & f as u64 != 0;
	let cpu = match Context::child(s, clone.stack, flag(libc::CLONE_SETTLS).then_some(clone.tls), next) {
		Ok(cpu) => cpu,
		Err(err) => return err,
	};
	let tid = d.next_id();
	let start = Start {
		dbt: s.dbt,
		cpu,
		next,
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

/// The parent's architectural state, as the clone leaves the child's.
#[cfg(target_arch = "x86_64")]
struct Context {
	gpr: [u64; 16],
	rflags: u64,
	fs: u64,
	xsave: Vec<u8>,
}

#[cfg(target_arch = "x86_64")]
impl Context {
	fn child(s: &State, stack: u64, tls: Option<u64>, next: u64) -> Result<Self, i64> {
		if tls.is_some_and(|tls| tls >= state::TASK_SIZE_MAX) {
			return Err(-(libc::EINVAL as i64));
		}
		let mut gpr = s.gpr;
		gpr[reg::RAX] = 0;
		gpr[reg::RSP] = stack;
		gpr[reg::RCX] = next;
		gpr[reg::R11] = s.rflags;
		Ok(Self {
			gpr,
			rflags: s.rflags,
			fs: tls.unwrap_or(s.fs),
			// SAFETY: the calling thread's save area, which the dispatcher entry just wrote.
			xsave: unsafe {
				std::slice::from_raw_parts((s.base() + state::XSAVE) as *const u8, state::XSAVE_SIZE as usize)
			}
			.to_vec(),
		})
	}

	fn install(self, s: &mut State) {
		s.gpr = self.gpr;
		s.rflags = self.rflags;
		s.fs = self.fs;
		s.enter = state::swolesim_enter as *const () as u64;
		// SAFETY: the save area is XSAVE_SIZE bytes of this thread's scratch.
		unsafe {
			std::ptr::copy_nonoverlapping(
				self.xsave.as_ptr(),
				(s.base() + state::XSAVE) as *mut u8,
				self.xsave.len(),
			)
		};
	}
}

/// The parent's architectural state, as the clone leaves the child's: Linux copies every
/// register, the FP control and status included, then sets the result, the stack and the TLS.
#[cfg(target_arch = "aarch64")]
struct Context(crate::aarch64::GuestState);

#[cfg(target_arch = "aarch64")]
impl Context {
	fn child(s: &State, stack: u64, tls: Option<u64>, _: u64) -> Result<Self, i64> {
		let mut guest = s.cpu.guest.clone();
		guest.x[0] = 0;
		guest.sp = stack;
		// TPIDR_EL0 holds any value: Linux checks it no more than an MSR does.
		guest.tpidr_el0 = tls.unwrap_or(guest.tpidr_el0);
		Ok(Self(guest))
	}

	fn install(self, s: &mut State) {
		s.cpu.guest = self.0;
	}
}

/// Readies the new thread's state and hands it to the parent, which waits for it with the lock.
fn register(s: &mut State, start: Start, ready: std::sync::mpsc::SyncSender<Thread>) {
	start.cpu.install(s);
	s.dbt = start.dbt;
	s.tid = start.tid;
	s.sigmask = start.sigmask;
	s.altstack = [0, libc::SS_DISABLE as u64, 0];
	Dbt::reset_trace(s);
	ready
		.send(Thread::new(s, start.clear_tid))
		.expect("parent waiting for guest thread");
}

/// A host thread's whole life: one guest thread, from its clone to its exit.
fn run(start: Start, ready: std::sync::mpsc::SyncSender<Thread>) {
	#[cfg(target_arch = "x86_64")]
	let scratch = state::install().unwrap_or_else(|err| panic!("{err}"));
	#[cfg(target_arch = "aarch64")]
	let mut scratch = State::default();
	let _altstack = super::signal::host_thread();
	#[cfg(target_arch = "x86_64")]
	let at = state::state();
	#[cfg(target_arch = "aarch64")]
	let at = &raw mut scratch;
	let (dbt, next) = (start.dbt, start.next);
	// SAFETY: this thread's scratch, installed above, which nothing else refers to yet.
	register(unsafe { &mut *at }, start, ready);
	acquire();
	// SAFETY: the lock is held, so no other thread uses the dispatcher.
	let d = unsafe { &mut *dbt };
	// SAFETY: the parent has finished registering this scratch and released the lock.
	let s = unsafe { &mut *at };
	d.unpark(s);
	d.go(s, next);
	// The guest's context and the code cache are live; the dispatcher releases the lock and
	// returns here once the guest thread ends.
	#[cfg(target_arch = "x86_64")]
	// SAFETY: as above, with this thread's scratch installed.
	unsafe {
		state::swolesim_run()
	};
	#[cfg(target_arch = "aarch64")]
	super::dispatch::run(at);
	drop(scratch);
}
