//! Native Windows process accounting, which other threads ran, and the edges of each counted
//! call that swole's ETW session counts between.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

type Handle = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Memory {
	size: u32,
	faults: u32,
	peak: usize,
	working: usize,
	quotas_and_pagefile: [usize; 6],
}

#[link(name = "kernel32")]
unsafe extern "system" {
	fn GetCurrentProcess() -> Handle;
	fn GetProcessTimes(process: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
	fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> i32;
	fn K32GetProcessMemoryInfo(process: Handle, memory: *mut Memory, size: u32) -> i32;
	fn GetThreadId(thread: Handle) -> u32;
	fn QueryThreadCycleTime(thread: Handle, cycles: *mut u64) -> i32;
	fn CloseHandle(handle: Handle) -> i32;
	fn GetCurrentThreadId() -> u32;
	fn QueryPerformanceCounter(count: *mut i64) -> i32;
	fn CreateWaitableTimerExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> Handle;
	fn SetWaitableTimer(
		timer: Handle,
		due: *const i64,
		period: i32,
		routine: *const c_void,
		argument: *const c_void,
		resume: i32,
	) -> i32;
	fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

/// `CreateWaitableTimerExW`'s flag for a timer that expires at a finer grain than the system tick.
const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x2;
/// The access that sets and waits on a timer.
const TIMER_ALL_ACCESS: u32 = 0x1F_0003;
/// What `WaitForSingleObject` returns once the object is signaled.
const WAIT_OBJECT_0: u32 = 0;
/// `WaitForSingleObject`'s timeout that never ends.
const INFINITE: u32 = u32::MAX;

// Undocumented but stable since Vista: it walks one process's threads, where a Toolhelp snapshot
// copies every thread on the host, which on a busy one takes tens of milliseconds a sample.
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
	fn NtGetNextThread(
		process: Handle,
		thread: Handle,
		access: u32,
		attributes: u32,
		flags: u32,
		next: *mut Handle,
	) -> i32;
}

/// What `NtGetNextThread` returns past the last thread.
const NO_MORE_ENTRIES: i32 = 0x8000_001A_u32 as i32;

/// The access `GetThreadId` needs.
const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;

static BASELINE: OnceLock<BTreeSet<u32>> = OnceLock::new();

pub fn baseline() -> Result<(), String> {
	let _ = BASELINE.set(snapshot()?.into_keys().collect());
	Ok(())
}

/// How many threads the process has beside those it started with, for a heap pass, whose
/// interposer counts any thread's allocations: one there, even idle, may allocate.
pub fn threads() -> Result<usize, String> {
	let baseline = BASELINE.get().ok_or("missing initial thread snapshot")?;
	Ok(1 + snapshot()?.keys().filter(|id| !baseline.contains(id)).count())
}

/// `DLL_THREAD_ATTACH` and `DLL_THREAD_DETACH`, a TLS callback's reasons for a thread's start and end.
const THREAD_ATTACH: u32 = 2;
const THREAD_DETACH: u32 = 3;

/// How many threads started or ended since the process did, as this executable's TLS callback was
/// told. The loader's own workers start and end without telling it, so one it adds or retires
/// under load is no worker of the benchmark's, while a thread the benchmark or the system thread
/// pool starts is.
static LIFETIMES: AtomicU64 = AtomicU64::new(0);

/// The IDs of the threads the TLS callback was told started and not yet told ended, each in a
/// slot of its own, 0 where empty, since no thread's ID is 0. A fixed table, since the callback
/// must not allocate: a heap pass counts every allocation.
static ATTACHED: [AtomicU32; 1024] = [const { AtomicU32::new(0) }; 1024];

/// Whether a thread found the table full, after which every thread counts as told of.
static OVERFLOWED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn lifetime(_: *mut c_void, reason: u32, _: *mut c_void) {
	let (from, to) = match reason {
		THREAD_ATTACH => (0, current()),
		THREAD_DETACH => (current(), 0),
		_ => return,
	};
	LIFETIMES.fetch_add(1, Ordering::Relaxed);
	let held = ATTACHED.iter().any(|slot| {
		slot.compare_exchange(from, to, Ordering::Relaxed, Ordering::Relaxed)
			.is_ok()
	});
	if !held && reason == THREAD_ATTACH {
		OVERFLOWED.store(true, Ordering::Relaxed);
	}
}

/// The calling thread's ID.
fn current() -> u32 {
	// SAFETY: it takes no arguments and cannot fail.
	unsafe { GetCurrentThreadId() }
}

/// The loader calls each TLS callback in this section of the executable, as std's own.
#[used]
#[unsafe(link_section = ".CRT$XLB")]
static LIFETIME: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) = lifetime;

/// What the threads the TLS callback was told of, other than the calling one, had run by a moment:
/// their cycles, which grow only while a thread runs, and how many threads started or ended. Two
/// of them around a sample tell whether another thread ran inside it, where a thread's mere
/// presence does not, and leave out the loader's own workers, which it starts late, and runs,
/// whenever it is starved of CPU.
pub struct Activity {
	lifetimes: u64,
	cycles: BTreeMap<u32, u64>,
}

impl Activity {
	pub fn now() -> Result<Self, String> {
		// Read through a volatile load, as std does, so the linker keeps the callback's section.
		// SAFETY: the static is a valid, initialized function pointer.
		let _ = unsafe { std::ptr::read_volatile(&raw const LIFETIME) };
		let lifetimes = LIFETIMES.load(Ordering::Relaxed);
		let me = current();
		let mut cycles = snapshot()?;
		if !OVERFLOWED.load(Ordering::Relaxed) {
			let attached: BTreeSet<u32> = ATTACHED.iter().map(|slot| slot.load(Ordering::Relaxed)).collect();
			cycles.retain(|id, _| attached.contains(id));
		}
		cycles.remove(&me);
		Ok(Self { lifetimes, cycles })
	}

	/// Whether another thread ran between `before` and this: one started or ended, or one told of
	/// at this one's moment ran cycles since `before`'s, all of them if it was not told of then.
	pub fn ran_since(&self, before: &Self) -> bool {
		self.lifetimes != before.lifetimes
			|| self
				.cycles
				.iter()
				.any(|(id, cycles)| *cycles > before.cycles.get(id).copied().unwrap_or(0))
	}
}

/// The IDs of this process's threads, each with the cycles it has run.
fn snapshot() -> Result<BTreeMap<u32, u64>, String> {
	let mut ids = BTreeMap::new();
	let mut thread: Handle = std::ptr::null_mut();
	// SAFETY: the pseudo-handle names this process, each handle it returns is closed once the next
	// is taken from it, and `next` is a writable handle.
	unsafe {
		let process = GetCurrentProcess();
		loop {
			let mut next: Handle = std::ptr::null_mut();
			let status = NtGetNextThread(process, thread, THREAD_QUERY_LIMITED_INFORMATION, 0, 0, &mut next);
			if !thread.is_null() {
				CloseHandle(thread);
			}
			match status {
				0 => {}
				NO_MORE_ENTRIES => break,
				status => return Err(format!("cannot enumerate this process's threads: NTSTATUS {status:#x}")),
			}
			thread = next;
			let id = GetThreadId(thread);
			if id == 0 {
				let err = io::Error::last_os_error();
				CloseHandle(thread);
				return Err(format!("cannot read a thread's ID: {err}"));
			}
			let mut cycles = 0;
			if QueryThreadCycleTime(thread, &mut cycles) == 0 {
				let err = io::Error::last_os_error();
				CloseHandle(thread);
				return Err(format!("cannot read thread {id}'s cycles: {err}"));
			}
			ids.insert(id, cycles);
		}
	}
	if ids.is_empty() {
		return Err("found none of this process's threads".to_owned());
	}
	Ok(ids)
}

/// The edges of each counted call, which swole pairs with the hardware counts its ETW session
/// attaches to every context switch: each edge has the calling thread wait on a timer, so the
/// scheduler switches it out and back in, and a call's count runs from the switch in at its start
/// to the switch out at its end. The harness reads no counter itself.
pub struct Counters {
	/// A high-resolution timer, whose wait takes about half a millisecond, where `Sleep(1)` takes a
	/// whole system tick.
	timer: Handle,
	thread: u32,
	/// The open window's first two clock reads, before and after its opening edge.
	opened: Cell<[i64; 2]>,
	/// Each closed window's four clock reads: before and after its opening edge, then before and
	/// after its closing one.
	windows: RefCell<Vec<[i64; 4]>>,
}

impl Counters {
	pub fn open() -> Result<Self, String> {
		// SAFETY: no attributes or name, and the access the edges need.
		let timer = unsafe {
			CreateWaitableTimerExW(
				std::ptr::null(),
				std::ptr::null(),
				CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
				TIMER_ALL_ACCESS,
			)
		};
		if timer.is_null() {
			return Err(format!(
				"cannot create a high-resolution timer for the count's edges: {}",
				io::Error::last_os_error()
			));
		}
		Ok(Self {
			timer,
			// SAFETY: it reads the calling thread's ID, which runs every counted call.
			thread: unsafe { GetCurrentThreadId() },
			opened: Cell::new([0; 2]),
			windows: RefCell::new(Vec::with_capacity(crate::COUNTED_CALLS as usize)),
		})
	}

	/// Opens a window: the switch back in after the edge is where its count starts.
	#[inline(always)]
	pub fn start(&self) {
		let before = now();
		self.edge();
		self.opened.set([before, now()]);
	}

	/// Closes the window: the switch out at the edge is where its count ends.
	#[inline(always)]
	pub fn stop(&self) {
		let before = now();
		self.edge();
		let after = now();
		let [first, opened] = self.opened.get();
		self.windows.borrow_mut().push([first, opened, before, after]);
	}

	/// The calling thread's ID, then each window's clock reads.
	pub fn read(self) -> Result<Vec<u64>, String> {
		let windows = self.windows.borrow();
		Ok(std::iter::once(u64::from(self.thread))
			.chain(windows.iter().flatten().map(|&at| at as u64))
			.collect())
	}

	/// Waits on the timer, set half a millisecond out, so the thread switches out and back in: one
	/// due sooner may expire at a tick just ahead, before the wait has switched the thread out.
	fn edge(&self) {
		let due: i64 = -5000;
		// SAFETY: the timer is this one's, and the due time a valid relative 500 µs.
		let waited = unsafe {
			SetWaitableTimer(self.timer, &due, 0, std::ptr::null(), std::ptr::null(), 0) != 0
				&& WaitForSingleObject(self.timer, INFINITE) == WAIT_OBJECT_0
		};
		assert!(
			waited,
			"cannot wait on the count's timer: {}",
			io::Error::last_os_error()
		);
	}
}

impl Drop for Counters {
	fn drop(&mut self) {
		// SAFETY: the handle is this one's, and closed once.
		unsafe { CloseHandle(self.timer) };
	}
}

/// The performance counter, the clock ETW stamps swole's session's events with.
#[inline(always)]
fn now() -> i64 {
	let mut count = 0;
	// SAFETY: it writes one i64, and cannot fail from Windows XP on.
	unsafe { QueryPerformanceCounter(&mut count) };
	count
}

#[derive(Clone, Copy, Default)]
pub struct Usage {
	user: u64,
	kernel: u64,
	peak: usize,
	faults: u32,
	cycles: u64,
}
impl Usage {
	pub fn now() -> Self {
		let (mut creation, mut exit, mut kernel, mut user, mut cycles) = (0, 0, 0, 0, 0);
		let size = size_of::<Memory>() as u32;
		let mut memory = Memory {
			size,
			..Memory::default()
		};
		// SAFETY: the pseudo-handle names this process. All outputs match the Windows structures and sizes.
		unsafe {
			let process = GetCurrentProcess();
			assert_ne!(
				GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user),
				0,
				"GetProcessTimes: {}",
				io::Error::last_os_error()
			);
			assert_ne!(
				QueryProcessCycleTime(process, &mut cycles),
				0,
				"QueryProcessCycleTime: {}",
				io::Error::last_os_error()
			);
			assert_ne!(
				K32GetProcessMemoryInfo(process, &mut memory, size),
				0,
				"K32GetProcessMemoryInfo: {}",
				io::Error::last_os_error()
			);
		}
		Self {
			user,
			kernel,
			cycles,
			peak: memory.peak,
			faults: memory.faults,
		}
	}

	pub fn add_since(self, start: Self, total: &mut Self) {
		total.user += self.user - start.user;
		total.kernel += self.kernel - start.kernel;
		total.cycles += self.cycles - start.cycles;
		total.faults = total
			.faults
			.checked_add(self.faults.wrapping_sub(start.faults))
			.expect("page fault total overflow");
		total.peak = self.peak;
	}

	pub fn fields(&self) -> String {
		format!(
			"windows {} {} {} {} {}",
			self.user * 100,
			self.kernel * 100,
			self.peak,
			self.faults,
			self.cycles
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::process::Command;
	use std::time::{Duration, Instant};

	#[test]
	fn lists_a_running_thread_and_forgets_it_once_joined() {
		let before = snapshot().unwrap();
		assert!(before.contains_key(&unsafe { GetCurrentThreadId() }));
		let (tx, rx) = std::sync::mpsc::channel::<()>();
		let (ready_tx, ready_rx) = std::sync::mpsc::channel();
		let thread = std::thread::spawn(move || {
			ready_tx.send(unsafe { GetCurrentThreadId() }).unwrap();
			rx.recv().unwrap();
		});
		let id = ready_rx.recv().unwrap();
		assert!(snapshot().unwrap().contains_key(&id));
		tx.send(()).unwrap();
		thread.join().unwrap();
		assert!(!snapshot().unwrap().contains_key(&id));
	}

	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn TrySubmitThreadpoolCallback(
			callback: unsafe extern "system" fn(*mut c_void, *mut c_void),
			context: *mut c_void,
			environment: *const c_void,
		) -> i32;
	}

	#[link(name = "ntdll", kind = "raw-dylib")]
	unsafe extern "system" {
		fn NtCreateThreadEx(
			thread: *mut Handle,
			access: u32,
			attributes: *const c_void,
			process: Handle,
			start: unsafe extern "system" fn(*mut c_void) -> u32,
			argument: *mut c_void,
			flags: u32,
			zero_bits: usize,
			stack: usize,
			maximum_stack: usize,
			attributes_list: *const c_void,
		) -> i32;
	}

	/// Every access to a thread.
	const THREAD_ALL_ACCESS: u32 = 0x1F_FFFF;
	/// `NtCreateThreadEx`'s flag for a thread that calls no attach or detach notification, as the
	/// loader starts its workers with.
	const THREAD_CREATE_FLAGS_SKIP_THREAD_ATTACH: u32 = 0x2;

	/// Spins until the `AtomicBool` at `stop` is set.
	unsafe extern "system" fn untold(stop: *mut c_void) -> u32 {
		// SAFETY: the test passes a flag that outlives the thread.
		let stop = unsafe { &*stop.cast::<AtomicBool>() };
		while !stop.load(Ordering::Relaxed) {
			spin(1000);
		}
		0
	}

	fn spin(n: u64) -> u64 {
		(0..n).fold(0, |sum, i| std::hint::black_box(sum.wrapping_add(i)))
	}

	/// Whether another thread ran over `f`.
	fn ran(f: impl FnOnce()) -> bool {
		let before = Activity::now().unwrap();
		f();
		Activity::now().unwrap().ran_since(&before)
	}

	unsafe extern "system" fn pooled(_: *mut c_void, done: *mut c_void) {
		spin(10_000);
		unsafe { &*done.cast::<std::sync::atomic::AtomicBool>() }.store(true, std::sync::atomic::Ordering::Release);
	}

	#[test]
	fn sees_a_thread_run_only_when_it_does() {
		// Isolate the process's threads from other unit tests running concurrently.
		const CHILD: &str = "SWOLE_TEST_ACTIVITY";
		if std::env::var_os(CHILD).is_none() {
			let out = Command::new(std::env::current_exe().unwrap())
				.args([
					"--exact",
					"windows::tests::sees_a_thread_run_only_when_it_does",
					"--nocapture",
				])
				.env(CHILD, "1")
				.output()
				.unwrap();
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
			return;
		}
		assert!(!ran(|| {
			spin(1_000_000);
		}));
		// Started and joined inside, so no look at the live threads finds it.
		assert!(ran(|| {
			std::thread::spawn(|| spin(10_000)).join().unwrap();
		}));
		// One that starts and runs on past the window without telling the TLS callback, as the
		// loader's own workers do.
		let stop = AtomicBool::new(false);
		let mut untold_thread: Handle = std::ptr::null_mut();
		assert!(!ran(|| {
			// SAFETY: a start routine that touches no thread-local storage, which a thread that
			// skips its attach notifications has none of, a flag that outlives it, and a writable
			// handle.
			let status = unsafe {
				NtCreateThreadEx(
					&mut untold_thread,
					THREAD_ALL_ACCESS,
					std::ptr::null(),
					GetCurrentProcess(),
					untold,
					(&raw const stop).cast_mut().cast(),
					THREAD_CREATE_FLAGS_SKIP_THREAD_ATTACH,
					0,
					0,
					0,
					std::ptr::null(),
				)
			};
			assert_eq!(status, 0, "NtCreateThreadEx: {status:#x}");
			spin(1_000_000);
		}));
		stop.store(true, Ordering::Relaxed);
		// SAFETY: the handle is the thread's, waited on and closed once.
		unsafe {
			assert_eq!(WaitForSingleObject(untold_thread, INFINITE), WAIT_OBJECT_0);
			CloseHandle(untold_thread);
		}
		// One there before, handed work.
		let (work, recv) = std::sync::mpsc::channel::<u64>();
		let (send, done) = std::sync::mpsc::channel();
		let worker = std::thread::spawn(move || {
			for n in recv {
				send.send(spin(n)).unwrap();
			}
		});
		work.send(1).unwrap();
		done.recv().unwrap();
		assert!(ran(|| {
			work.send(100_000).unwrap();
			done.recv().unwrap();
		}));
		// The system thread pool's, whose workers the pool may have started before or reuse.
		for _ in 0..2 {
			assert!(ran(|| {
				let done = std::sync::atomic::AtomicBool::new(false);
				let context = (&raw const done).cast_mut().cast();
				assert_ne!(
					unsafe { TrySubmitThreadpoolCallback(pooled, context, std::ptr::null()) },
					0
				);
				while !done.load(std::sync::atomic::Ordering::Acquire) {
					std::hint::spin_loop();
				}
			}));
		}
		drop(work);
		worker.join().unwrap();
	}

	#[test]
	fn charges_cpu_time_while_running_and_little_while_blocked() {
		// Isolate whole-process accounting from other unit tests running concurrently.
		const CHILD: &str = "SWOLE_TEST_PROCESS_TIMES";
		if std::env::var_os(CHILD).is_none() {
			let out = Command::new(std::env::current_exe().unwrap())
				.args([
					"--exact",
					"windows::tests::charges_cpu_time_while_running_and_little_while_blocked",
					"--nocapture",
				])
				.env(CHILD, "1")
				.output()
				.unwrap();
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
			return;
		}

		// Each window spans many OS accounting ticks. Compare process CPU time independently
		// of the cycle counter, which has no portable conversion to elapsed time.
		let window = Duration::from_millis(500);
		let start = Usage::now();
		let began = Instant::now();
		while began.elapsed() < window {
			std::hint::spin_loop();
		}
		let busy = Usage::now();
		std::thread::sleep(window);
		let blocked = Usage::now();
		let cpu =
			|end: Usage, start: Usage| Duration::from_nanos(100 * (end.user - start.user + end.kernel - start.kernel));
		let running = cpu(busy, start);
		let sleeping = cpu(blocked, busy);
		assert!(
			running > window / 4 && sleeping < running / 4,
			"busy {running:?}, blocked {sleeping:?}"
		);
	}
}
