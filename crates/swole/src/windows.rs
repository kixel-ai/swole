//! Native Windows process accounting and live thread observations.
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
