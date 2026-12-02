//! Strict waits and repeatable scheduling perturbations for native test processes.

use super::{Relaxed, TICK, c_char, c_int, c_void};
use core::sync::atomic::{AtomicBool, AtomicU64};

unsafe extern "C" {
	fn write(fd: c_int, buffer: *const c_void, len: usize) -> isize;
	fn getenv(name: *const c_char) -> *const c_char;
	fn close(fd: c_int) -> c_int;
	fn unsetenv(name: *const c_char) -> c_int;
	fn prctl(option: c_int, ...) -> c_int;
	fn sched_yield() -> c_int;
}

pub(super) fn log(line: &[u8]) {
	let line = line.strip_suffix(&[0]).unwrap_or(line);
	// SAFETY: stderr reads exactly these bytes.
	unsafe { write(2, line.as_ptr().cast(), line.len()) };
}

pub(super) fn denied(call: &[u8]) -> ! {
	// This is an intentional abort. A system core-dump handler could keep the crashing
	// test alive beyond the watchdog and hide the diagnostic behind a timeout.
	unsafe { prctl(4, 0usize, 0usize, 0usize, 0usize) }; // PR_SET_DUMPABLE
	log(b"swole test: ");
	log(call);
	super::refuse(b" waited on real time: pause the test clock or pass --real-time\n");
}

static WARP: AtomicBool = AtomicBool::new(false);
static STEP: AtomicU64 = AtomicU64::new(0);

fn decimal(bytes: &[u8]) -> Option<u64> {
	if bytes.is_empty() {
		return None;
	}
	bytes.iter().try_fold(0u64, |n, &byte| {
		if !byte.is_ascii_digit() {
			return None;
		}
		n.checked_mul(10)?.checked_add((byte - b'0') as u64)
	})
}

extern "C" fn init() {
	// Only the initial exec inherits the witness. Child execs inherit the preload, while the
	// descriptor number can then belong to something else.
	let witness = unsafe { getenv(c"SWOLE_TEST_LOADED_FD".as_ptr()) };
	if !witness.is_null() {
		let bytes = unsafe { core::ffi::CStr::from_ptr(witness) }.to_bytes();
		let Some(fd) = decimal(bytes).and_then(|n| c_int::try_from(n).ok()) else {
			super::refuse(b"swole test: invalid preload witness\n");
		};
		unsafe {
			if unsetenv(c"SWOLE_TEST_LOADED_FD".as_ptr()) != 0
				|| write(fd, b"1".as_ptr().cast(), 1) != 1
				|| close(fd) != 0
			{
				super::refuse(b"swole test: cannot confirm preload loaded\n");
			}
		}
	}
	// SAFETY: the loader runs this constructor before the program starts.
	let seed = unsafe { getenv(c"SWOLE_TEST_WARP".as_ptr()) };
	if !seed.is_null() {
		let seed = unsafe { core::ffi::CStr::from_ptr(seed) }.to_bytes();
		let Some(seed) = decimal(seed) else {
			super::refuse(b"swole test: invalid time-warp seed\n");
		};
		STEP.store(seed, Relaxed);
		WARP.store(true, Relaxed);
	}
}

#[used]
#[unsafe(link_section = ".init_array")]
static INIT: extern "C" fn() = init;

fn draw() -> u64 {
	super::mix(STEP.fetch_add(0x9e37_79b9_7f4a_7c15, Relaxed))
}

pub(super) fn tick() -> u64 {
	if WARP.load(Relaxed) {
		1 + draw() % (2 * TICK)
	} else {
		TICK
	}
}

pub(super) fn perturb() {
	if WARP.load(Relaxed) && draw() & 3 == 0 {
		unsafe { sched_yield() };
	}
}
