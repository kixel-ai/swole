//! Strict waits and repeatable scheduling perturbations for native test processes.

use super::{Relaxed, TICK, Timespec, c_char, c_int, c_long, c_void};
use core::sync::atomic::{AtomicBool, AtomicU64};

unsafe extern "C" {
	fn write(fd: c_int, buffer: *const c_void, len: usize) -> isize;
	fn getenv(name: *const c_char) -> *const c_char;
	fn close(fd: c_int) -> c_int;
	fn getpid() -> c_int;
	fn process_vm_readv(
		pid: c_int,
		dst: *const IoVec,
		dst_len: usize,
		src: *const IoVec,
		src_len: usize,
		flags: usize,
	) -> isize;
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
const REGISTERED_RING: c_long = 1 << 4;
const ABS_TIMER: c_long = 1 << 5;
const EXT_ARG_REG: c_long = 1 << 6;
const SQ_WAKEUP: c_long = 1 << 1;
const SQ_WAIT: c_long = 1 << 2;
const IO_URING_REGISTER: c_long = 427; // x86_64 and AArch64
const REGISTER_RING_FDS: c_long = 20;
const UNREGISTER_RING_FDS: c_long = 21;
const EBADF: c_int = 9;
const EOPNOTSUPP: c_int = 95;

#[repr(C)]
#[derive(Clone, Copy)]
struct GetEvents {
	sigmask: u64,
	sigmask_sz: u32,
	min_wait_usec: u32,
	ts: *const Timespec,
}

#[repr(C)]
struct IoVec {
	base: *mut c_void,
	len: usize,
}

/// Let the kernel copy this process's syscall argument so even an unaligned or inaccessible
/// user pointer has Linux's normal behavior. Only plain kernel structs with no invalid bit
/// patterns may be copied this way.
unsafe fn copy_arg<T: Copy>(src: *const T) -> Option<T> {
	let mut value = core::mem::MaybeUninit::<T>::uninit();
	let len = size_of::<T>();
	let dst = IoVec {
		base: value.as_mut_ptr().cast(),
		len,
	};
	let src = IoVec {
		base: src.cast_mut().cast(),
		len,
	};
	// SAFETY: both vectors are live; the kernel validates src, writing at most len into value.
	let copied = unsafe { process_vm_readv(getpid(), &dst, 1, &src, 1, 0) };
	if copied == len as isize {
		// SAFETY: the kernel initialized every byte of the plain struct.
		return Some(unsafe { value.assume_init() });
	}
	if copied < 0 && super::errno() != super::EFAULT {
		super::refuse(b"swole test: cannot inspect io_uring deadline: allow process_vm_readv or pass --real-time\n");
	}
	None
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
	// SAFETY: pass through the caller's unmodified syscall ABI for kernel validation.
	let original = || unsafe { real(IO_URING_ENTER, ring, submit, min, flags, arg, size) };
	if flags & GETEVENTS == 0 || flags & EXT_ARG == 0 {
		return original();
	}
	let registered_wait = flags & EXT_ARG_REG != 0;
	let mut copied;
	let mut flags = flags;
	let mut arg = arg;
	let span;
	if registered_wait {
		if flags & ABS_TIMER != 0 {
			super::refuse(b"swole test: registered io_uring absolute waits need --real-time\n");
		}
	} else {
		if size != size_of::<GetEvents>() as c_long {
			return original();
		}
		// SAFETY: every bit pattern is valid for Linux's io_uring_getevents_arg.
		let Some(ext) = (unsafe { copy_arg(arg as *const GetEvents) }) else {
			return original();
		};
		if ext.ts.is_null() {
			return original();
		}
		copied = ext;
		if flags & ABS_TIMER != 0 {
			// SAFETY: kernel timespec consists of two signed integers.
			let Some(at) = (unsafe { copy_arg(ext.ts) }) else {
				return original();
			};
			let Some(ns) = super::ahead(super::MONOTONIC, &at) else {
				return original();
			};
			span = Timespec::from_ns(ns);
			copied.ts = &span;
			flags &= !ABS_TIMER;
		}
		arg = &copied as *const GetEvents as c_long;
	}
	// Linux returns the submission count in preference to the wait error. Submit first
	// so that a timeout is observable. A task-local registration pins the same open file
	// across both syscalls without spending a descriptor the caller may need.
	let split = submit as u32 != 0 && min as u32 != 0;
	if !split {
		return wait(real, ring, submit, min, flags, arg, size);
	}
	let owned = if flags & REGISTERED_RING == 0 {
		match unsafe { register(real, ring) } {
			Ok(index) => Some(index),
			Err(()) => return original(),
		}
	} else {
		None
	};
	let fd = ring;
	let ring = owned.map_or(ring, c_long::from);
	let flags = flags | if owned.is_some() { REGISTERED_RING } else { 0 };
	// SAFETY: without GETEVENTS the kernel only consumes SQEs and ignores arg.
	let submitted = unsafe { real(IO_URING_ENTER, ring, submit, 0, flags & !GETEVENTS, 0, 0) };
	if submitted == c_long::from(submit as u32) {
		// SQPOLL wakeup and SQ-space waits belong to the submission, not the deadline.
		wait(real, ring, 0, min, flags & !(SQ_WAKEUP | SQ_WAIT), arg, size);
	}
	if let Some(index) = owned {
		let errno = super::errno();
		unsafe { unregister(real, fd, index) };
		super::set_errno(errno);
	}
	submitted
}

fn wait(real: super::Syscall, ring: c_long, submit: c_long, min: c_long, flags: c_long, arg: c_long, size: c_long) -> c_long {
	// SAFETY: arg is either a registered offset or a live copy of the kernel structure.
	let result = unsafe { real(IO_URING_ENTER, ring, submit, min, flags, arg, size) };
	if result == -1 && super::errno() == 62 {
		// ETIME
		denied(b"io_uring_enter");
	}
	result
}

#[repr(C)]
struct RingUpdate {
	offset: u32,
	resv: u32,
	data: u64,
}

/// Registers the ring in this task's own table, returning its index. Errs when `ring` is not
/// an io_uring descriptor, so the caller's syscall reports the kernel's own error.
unsafe fn register(real: super::Syscall, ring: c_long) -> Result<u32, ()> {
	let mut update = RingUpdate {
		offset: u32::MAX, // any free slot
		resv: 0,
		data: ring as u64,
	};
	// SAFETY: the kernel reads and writes back exactly one live update.
	let added = unsafe { real(IO_URING_REGISTER, ring, REGISTER_RING_FDS, &mut update as *mut RingUpdate, 1) };
	if added == 1 {
		return Ok(update.offset);
	}
	match super::errno() {
		EBADF | EOPNOTSUPP => Err(()),
		_ => super::refuse(b"swole test: cannot register io_uring for a timed submission: needs Linux 5.18 or pass --real-time\n"),
	}
}

unsafe fn unregister(real: super::Syscall, ring: c_long, index: u32) {
	let mut update = RingUpdate { offset: index, resv: 0, data: 0 };
	// SAFETY: as in register; the index names the slot register filled. Any io_uring
	// descriptor reaches the task-local table, and naming the caller's own works from Linux
	// 5.18, where unregistering by index needs 6.3.
	let removed = unsafe { real(IO_URING_REGISTER, ring, UNREGISTER_RING_FDS, &mut update as *mut RingUpdate, 1) };
	if removed != 1 {
		super::refuse(b"swole test: cannot unregister io_uring: needs Linux 5.18 or pass --real-time\n");
	}
}
