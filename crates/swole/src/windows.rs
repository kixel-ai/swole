//! Native Windows process accounting, live thread observations, and the edges of each counted
//! call that swole's ETW session counts between.
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::sync::OnceLock;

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
	let _ = BASELINE.set(snapshot()?);
	Ok(())
}

pub fn threads() -> Result<usize, String> {
	let baseline = BASELINE.get().ok_or("missing initial thread snapshot")?;
	Ok(1 + snapshot()?.difference(baseline).count())
}

/// The IDs of this process's threads.
fn snapshot() -> Result<BTreeSet<u32>, String> {
	let mut ids = BTreeSet::new();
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
			match GetThreadId(thread) {
				0 => {
					let err = io::Error::last_os_error();
					CloseHandle(thread);
					return Err(format!("cannot read a thread's ID: {err}"));
				}
				id => {
					ids.insert(id);
				}
			}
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
		assert!(before.contains(&unsafe { GetCurrentThreadId() }));
		let (tx, rx) = std::sync::mpsc::channel::<()>();
		let (ready_tx, ready_rx) = std::sync::mpsc::channel();
		let thread = std::thread::spawn(move || {
			ready_tx.send(unsafe { GetCurrentThreadId() }).unwrap();
			rx.recv().unwrap();
		});
		let id = ready_rx.recv().unwrap();
		assert!(snapshot().unwrap().contains(&id));
		tx.send(()).unwrap();
		thread.join().unwrap();
		assert!(!snapshot().unwrap().contains(&id));
	}

	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn GetCurrentThreadId() -> u32;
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
