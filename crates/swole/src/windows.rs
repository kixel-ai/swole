//! Native Windows process accounting, and which threads a process has beside those it started
//! with, for wall-clock `bench`.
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
	fn GetThreadId(thread: Handle) -> u32;
	fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
	fn CloseHandle(handle: Handle) -> i32;
	fn GetProcessTimes(process: Handle, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
	fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> i32;
	fn K32GetProcessMemoryInfo(process: Handle, memory: *mut Memory, size: u32) -> i32;
}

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

/// The access `WaitForSingleObject` needs.
const SYNCHRONIZE: u32 = 0x0010_0000;

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;

/// The threads the process started with, before any benchmark ran.
static BASELINE: OnceLock<BTreeSet<u32>> = OnceLock::new();

/// Notes the threads the process has now, which [`threads`] leaves out.
pub fn baseline() -> Result<(), String> {
	let _ = BASELINE.set(snapshot()?);
	Ok(())
}

/// How many threads the process has beside those it started with, plus the calling one: a loader
/// worker started since counts too, so a lone benchmark may be labeled threaded, never the reverse.
pub fn threads() -> Result<usize, String> {
	let baseline = BASELINE.get().ok_or("missing initial thread snapshot")?;
	Ok(1 + snapshot()?.difference(baseline).count())
}

/// The IDs of this process's running threads.
fn snapshot() -> Result<BTreeSet<u32>, String> {
	let mut ids = BTreeSet::new();
	each_thread(|_, id| {
		ids.insert(id);
		Ok(())
	})?;
	if ids.is_empty() {
		return Err("found none of this process's threads".to_owned());
	}
	Ok(ids)
}

/// Whether a thread has exited, though an open handle keeps it listed. Its exit code cannot tell,
/// since a thread may exit with `STILL_ACTIVE`.
fn exited(thread: Handle) -> Result<bool, String> {
	// SAFETY: it reads no memory of ours, and fails on a handle that is not open for waiting.
	match unsafe { WaitForSingleObject(thread, 0) } {
		WAIT_OBJECT_0 => Ok(true),
		WAIT_TIMEOUT => Ok(false),
		_ => Err(format!(
			"cannot tell whether a thread exited: {}",
			io::Error::last_os_error()
		)),
	}
}

/// Calls `f` with each of this process's running threads, open for limited queries and waiting,
/// and its ID.
fn each_thread(mut f: impl FnMut(Handle, u32) -> Result<(), String>) -> Result<(), String> {
	let mut thread: Handle = std::ptr::null_mut();
	// SAFETY: the pseudo-handle names this process, each handle it returns is closed once the next
	// is taken from it, or once `f` fails, and `next` is a writable handle.
	unsafe {
		let process = GetCurrentProcess();
		loop {
			let mut next: Handle = std::ptr::null_mut();
			let status = NtGetNextThread(
				process,
				thread,
				THREAD_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
				0,
				0,
				&mut next,
			);
			if !thread.is_null() {
				CloseHandle(thread);
			}
			match status {
				0 => {}
				NO_MORE_ENTRIES => return Ok(()),
				status => return Err(format!("cannot enumerate this process's threads: NTSTATUS {status:#x}")),
			}
			thread = next;
			let result = exited(thread).and_then(|exited| {
				if exited {
					return Ok(());
				}
				match GetThreadId(thread) {
					0 => Err(format!("cannot read a thread's ID: {}", io::Error::last_os_error())),
					id => f(thread, id),
				}
			});
			if let Err(err) = result {
				CloseHandle(thread);
				return Err(err);
			}
		}
	}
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
		total.user = total
			.user
			.checked_add(self.user.saturating_sub(start.user))
			.expect("user time total overflow");
		total.kernel = total
			.kernel
			.checked_add(self.kernel.saturating_sub(start.kernel))
			.expect("kernel time total overflow");
		total.cycles = total
			.cycles
			.checked_add(self.cycles.saturating_sub(start.cycles))
			.expect("cycle total overflow");
		total.faults = total
			.faults
			.checked_add(self.faults.saturating_sub(start.faults))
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
	use std::os::windows::io::AsHandle;
	use std::process::Command;
	use std::time::{Duration, Instant};

	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn GetCurrentThreadId() -> u32;
	}

	/// The calling thread's ID.
	fn current() -> u32 {
		// SAFETY: it takes no arguments and cannot fail.
		unsafe { GetCurrentThreadId() }
	}

	#[test]
	fn lists_a_running_thread_and_forgets_it_once_joined() {
		let before = snapshot().unwrap();
		assert!(before.contains(&current()));
		let (tx, rx) = std::sync::mpsc::channel::<()>();
		let (ready_tx, ready_rx) = std::sync::mpsc::channel();
		let thread = std::thread::spawn(move || {
			ready_tx.send(current()).unwrap();
			rx.recv().unwrap();
		});
		let id = ready_rx.recv().unwrap();
		assert!(snapshot().unwrap().contains(&id));
		tx.send(()).unwrap();
		thread.join().unwrap();
		assert!(!snapshot().unwrap().contains(&id));
	}

	#[test]
	fn leaves_out_an_exited_thread_whose_handle_is_open() {
		let thread = std::thread::spawn(current);
		let _open = thread.as_handle().try_clone_to_owned().unwrap();
		let id = thread.join().unwrap();
		assert!(!snapshot().unwrap().contains(&id));
	}

	#[test]
	fn non_monotonic_usage_does_not_underflow_since_totals() {
		let start = Usage {
			user: 20,
			kernel: 30,
			peak: 4,
			faults: 40,
			cycles: 50,
		};
		let end = Usage {
			user: 10,
			kernel: 20,
			peak: 8,
			faults: 30,
			cycles: 40,
		};
		let mut total = Usage::default();
		end.add_since(start, &mut total);
		assert_eq!(total.user, 0);
		assert_eq!(total.kernel, 0);
		assert_eq!(total.faults, 0);
		assert_eq!(total.cycles, 0);
		assert_eq!(total.peak, 8);
	}

	#[test]
	fn fails_when_it_cannot_tell_whether_a_thread_exited() {
		let err = exited(std::ptr::null_mut()).unwrap_err();
		assert!(err.starts_with("cannot tell whether a thread exited: "), "{err}");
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
