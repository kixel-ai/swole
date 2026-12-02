//! Strict waits and repeatable scheduling perturbations for native test processes.

use super::{Relaxed, TICK, Timespec, c_char, c_int, c_long, c_void};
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

/// Read a seed while the loader is still running the constructor.
fn seed(name: &core::ffi::CStr) -> Option<u64> {
	// SAFETY: the name is NUL-terminated and the environment is stable during initialization.
	let value = unsafe { getenv(name.as_ptr()) };
	if value.is_null() {
		return None;
	}
	let bytes = unsafe { core::ffi::CStr::from_ptr(value) }.to_bytes();
	Some(decimal(bytes).unwrap_or_else(|| super::refuse(b"swole test: invalid preload seed")))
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
	if let Some(seed) = seed(c"SWOLE_TEST_SEED") {
		super::DRAWN.store(seed, Relaxed);
	}
	if let Some(seed) = seed(c"SWOLE_TEST_WARP") {
		STEP.store(seed, Relaxed);
		WARP.store(true, Relaxed);
	}
}

#[used]
#[unsafe(link_section = ".init_array")]
static INIT: extern "C" fn() = init;

fn draw() -> u64 {
	let mut z = STEP.fetch_add(0x9e37_79b9_7f4a_7c15, Relaxed);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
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

pub(super) const IO_URING_ENTER: c_long = 426; // x86_64 and AArch64
const GETEVENTS: c_long = 1;
const EXT_ARG: c_long = 1 << 3;
const ABS_TIMER: c_long = 1 << 5;
const EXT_ARG_REG: c_long = 1 << 6;

#[repr(C)]
#[derive(Clone, Copy)]
struct GetEvents {
	sigmask: u64,
	sigmask_sz: u32,
	min_wait_usec: u32,
	ts: *const Timespec,
}

/// Kernel rings use either MONOTONIC or BOOTTIME. Those share one virtual clock, so a
/// relative interval works for both, including when the host slept since boot.
pub(super) unsafe fn enter(
	real: super::Syscall,
	ring: c_long,
	submit: c_long,
	min: c_long,
	flags: c_long,
	arg: c_long,
	size: c_long,
) -> c_long {
	let required = GETEVENTS | EXT_ARG;
	let mut flags = flags;
	let mut arg = arg;
	let mut translated;
	let span;
	if flags & (GETEVENTS | ABS_TIMER | EXT_ARG_REG) == GETEVENTS | ABS_TIMER | EXT_ARG_REG {
		super::refuse(b"swole test: registered io_uring absolute waits need --real-time\n");
	}
	if flags & required == required
		&& flags & (ABS_TIMER | EXT_ARG_REG) == ABS_TIMER
		&& size == size_of::<GetEvents>() as c_long
		&& arg != 0
	{
		// SAFETY: EXT_ARG supplies an io_uring_getevents_arg of the checked size.
		translated = unsafe { (arg as *const GetEvents).read_unaligned() };
		if let Some(at) = unsafe { translated.ts.as_ref() }
			&& let Some(ns) = super::ahead(super::MONOTONIC, at)
		{
			span = Timespec::from_ns(ns);
			translated.ts = &span;
			flags &= !ABS_TIMER;
			arg = &translated as *const GetEvents as c_long;
		}
	}
	// SAFETY: all kernel pointers are the caller's or live until the syscall returns.
	let result = unsafe { real(IO_URING_ENTER, ring, submit, min, flags, arg, size) };
	if result == -1 && super::errno() == 62 {
		// ETIME
		denied(b"io_uring_enter");
	}
	result
}
