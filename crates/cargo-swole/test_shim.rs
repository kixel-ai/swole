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
	log(b"swole test: ");
	log(call);
	fatal(b" waited on real time: pause the test clock or pass --real-time\n");
}

fn fatal(line: &[u8]) -> ! {
	// This is an intentional abort. A system core-dump handler could keep the crashing
	// test alive beyond the watchdog and hide the diagnostic behind a timeout.
	unsafe { prctl(4, 0usize, 0usize, 0usize, 0usize) }; // PR_SET_DUMPABLE
	super::refuse(line);
}

static WARP: AtomicBool = AtomicBool::new(false);
/// The clock's and the scheduler's draws advance separate counters, so how often threads contend
/// on a lock never changes the steps the clock takes.
static TICK_STEP: AtomicU64 = AtomicU64::new(0);
static PERTURB_STEP: AtomicU64 = AtomicU64::new(0);
/// Keeps the scheduler's draws from repeating the clock's under one seed.
const PERTURB_SALT: u64 = 0xd1b5_4a32_d192_ed03;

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
		TICK_STEP.store(seed, Relaxed);
		PERTURB_STEP.store(seed ^ PERTURB_SALT, Relaxed);
		WARP.store(true, Relaxed);
	}
	// Checked now, so a process that lost the trace fails even if it never reads a path.
	cache::trace();
}

#[used]
#[unsafe(link_section = ".init_array")]
static INIT: extern "C" fn() = init;

fn draw(step: &AtomicU64) -> u64 {
	let mut z = step.fetch_add(0x9e37_79b9_7f4a_7c15, Relaxed);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

pub(super) fn tick() -> u64 {
	if WARP.load(Relaxed) {
		1 + draw(&TICK_STEP) % (2 * TICK)
	} else {
		TICK
	}
}

pub(super) fn perturb() {
	if WARP.load(Relaxed) && draw(&PERTURB_STEP) & 3 == 0 {
		unsafe { sched_yield() };
	}
}

/// Whether glibc's `syscall` hands the call `n` to [`syscall`].
pub(super) fn intercepts(n: c_long) -> bool {
	n == IO_URING_ENTER || cache::SYSCALLS.contains(&n)
}

/// The raw calls this module handles: io_uring waits, and filesystem reads the cache traces.
pub(super) unsafe fn syscall(
	real: super::Syscall,
	n: c_long,
	a: c_long,
	b: c_long,
	c: c_long,
	d: c_long,
	e: c_long,
	f: c_long,
) -> c_long {
	if n == IO_URING_ENTER {
		// SAFETY: the caller's arguments, as io_uring_enter takes them.
		return unsafe { enter(real, a, b, c, d, e, f) };
	}
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { cache::syscall(real, n, a, b, c, d, e, f) }
}

const IO_URING_ENTER: c_long = 426; // x86_64 and AArch64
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
unsafe fn enter(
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

/// What a cached pass is keyed on: each path a test process observes, as the call named it,
/// written to the descriptor `SWOLE_TEST_TRACE_FD` names as `<tag><path>\0`, one `write` a
/// record so processes and threads sharing the descriptor never interleave. The runner
/// normalizes and classifies the paths. While it traces, directory listings are served sorted,
/// so a pass cannot depend on the filesystem's order.
///
/// Only glibc's exported entry points are seen: glibc's own internal calls (`scandir`, `nftw`,
/// `glob`, `realpath`'s lookups, `execl`), inline `syscall` instructions (rustix's linux_raw
/// backend, Go), io_uring, and static executables escape it. Tags:
///
/// - `F`: the path exists, as a call that succeeded, or failed other than for a missing path, saw.
/// - `M`: a call failed with `ENOENT` or `ENOTDIR`.
/// - `D`: the directory was opened for listing.
/// - `G`: a raw `getdents` listed the directory, which this module cannot sort.
/// - `X`: an exec ran a program this library will not load into.
mod cache {
	use super::super::{RTLD_NEXT, Syscall, abort, dlsym, dlvsym, errno, set_errno};
	use super::{c_char, c_int, c_long, c_void, close, decimal, fatal, getenv, write};
	use core::cell::UnsafeCell;
	use core::ffi::{CStr, c_uint};
	use core::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering::*};

	unsafe extern "C" {
		static environ: *const *const c_char;
		fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char;
		fn pread64(fd: c_int, buf: *mut c_void, len: usize, offset: i64) -> isize;
		fn getxattr(path: *const c_char, name: *const c_char, value: *mut c_void, size: usize) -> isize;
		fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
		fn mremap(old: *mut c_void, old_len: usize, new_len: usize, flags: c_int, ...) -> *mut c_void;
		fn munmap(addr: *mut c_void, len: usize) -> c_int;
		fn __register_atfork(
			prepare: Option<extern "C" fn()>,
			parent: Option<extern "C" fn()>,
			child: Option<extern "C" fn()>,
			dso: *mut c_void,
		) -> c_int;
	}

	const ENOENT: c_int = 2;
	const EBADF: c_int = 9;
	const EFAULT: c_int = 14;
	const ENOTDIR: c_int = 20;
	const EINVAL: c_int = 22;
	const ENAMETOOLONG: c_int = 36;
	const AT_FDCWD: c_int = -100;
	const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
	const AT_EMPTY_PATH: c_int = 0x1000;
	const O_RDONLY: c_int = 0;
	const O_CLOEXEC: c_int = 0o2000000;
	const O_PATH: c_int = 0o10000000;
	#[cfg(target_arch = "x86_64")]
	const O_NOFOLLOW: c_int = 0o400000;
	#[cfg(target_arch = "aarch64")]
	const O_NOFOLLOW: c_int = 0o100000;
	const X_OK: c_int = 1;
	const S_IFMT: u32 = 0o170000;
	const S_IFREG: u32 = 0o100000;
	const S_ISUID: u32 = 0o4000;
	/// Set-group-ID takes effect only with group execute; without it, it marks mandatory locking.
	const S_SETGID: u32 = 0o2010;
	const STATX_BASIC_STATS: c_long = 0x7ff;
	const PROT_READ_WRITE: c_int = 3;
	const MAP_PRIVATE_ANONYMOUS: c_int = 0x22;
	const MREMAP_MAYMOVE: c_int = 1;
	const PATH_MAX: usize = 4096;
	#[cfg(target_arch = "x86_64")]
	const ELF_MACHINE: u64 = 62;
	#[cfg(target_arch = "aarch64")]
	const ELF_MACHINE: u64 = 183;

	#[cfg(target_arch = "x86_64")]
	mod sys {
		use super::c_long;
		pub const OPEN: c_long = 2;
		pub const STAT: c_long = 4;
		pub const LSTAT: c_long = 6;
		pub const ACCESS: c_long = 21;
		pub const GETDENTS: c_long = 78;
		pub const READLINK: c_long = 89;
		pub const GETDENTS64: c_long = 217;
		pub const OPENAT: c_long = 257;
		pub const NEWFSTATAT: c_long = 262;
		pub const READLINKAT: c_long = 267;
		pub const FACCESSAT: c_long = 269;
		pub const STATX: c_long = 332;
		pub const OPENAT2: c_long = 437;
		pub const FACCESSAT2: c_long = 439;
		pub const ALL: [c_long; 14] = [
			OPEN, STAT, LSTAT, ACCESS, GETDENTS, READLINK, GETDENTS64, OPENAT, NEWFSTATAT, READLINKAT, FACCESSAT,
			STATX, OPENAT2, FACCESSAT2,
		];
	}

	#[cfg(target_arch = "aarch64")]
	mod sys {
		use super::c_long;
		pub const FACCESSAT: c_long = 48;
		pub const OPENAT: c_long = 56;
		pub const GETDENTS64: c_long = 61;
		pub const READLINKAT: c_long = 78;
		pub const NEWFSTATAT: c_long = 79;
		pub const STATX: c_long = 291;
		pub const OPENAT2: c_long = 437;
		pub const FACCESSAT2: c_long = 439;
		pub const ALL: [c_long; 8] =
			[FACCESSAT, OPENAT, GETDENTS64, READLINKAT, NEWFSTATAT, STATX, OPENAT2, FACCESSAT2];
	}

	pub(super) const SYSCALLS: &[c_long] = &sys::ALL;

	const LOST: &[u8] = b"swole test: this process lost the cache trace its parent inherited (closed or close-on-exec descriptors): pass --no-cache\n";
	const TOO_LONG: &[u8] = b"swole test: a path is too long for the cache trace: pass --no-cache\n";

	/// What [`TRACE`] holds until the environment is read.
	const UNREAD: c_int = -2;

	/// The trace's descriptor, or -1 in a process that traces nothing.
	static TRACE: AtomicI32 = AtomicI32::new(UNREAD);

	/// The values this process was started with, which a child must inherit to be traced too.
	static FD_VALUE: AtomicPtr<c_char> = AtomicPtr::new(core::ptr::null_mut());
	static ID_VALUE: AtomicPtr<c_char> = AtomicPtr::new(core::ptr::null_mut());
	static PRELOAD_VALUE: AtomicPtr<c_char> = AtomicPtr::new(core::ptr::null_mut());

	/// The trace's descriptor while this process traces. Read on first use, as a library whose
	/// constructor runs before this one's may already read paths.
	pub(super) fn trace() -> Option<c_int> {
		let mut fd = TRACE.load(Relaxed);
		if fd == UNREAD {
			let err = errno();
			fd = start();
			set_errno(err);
		}
		(fd >= 0).then_some(fd)
	}

	fn start() -> c_int {
		let Some(fd) = var(c"SWOLE_TEST_TRACE_FD", &FD_VALUE) else {
			TRACE.store(-1, Relaxed);
			return -1;
		};
		let fd = decimal(fd).and_then(|fd| c_int::try_from(fd).ok());
		let id = var(c"SWOLE_TEST_TRACE_ID", &ID_VALUE).and_then(|id| {
			let (dev, ino) = id.split_at_checked(id.iter().position(|&byte| byte == b':')?)?;
			Some((decimal(dev)?, decimal(ino.get(1..)?)?))
		});
		let (Some(fd), Some(id)) = (fd, id) else {
			fatal(b"swole test: invalid SWOLE_TEST_TRACE_FD or SWOLE_TEST_TRACE_ID\n");
		};
		var(c"LD_PRELOAD", &PRELOAD_VALUE);
		// The number alone could name something else by now, such as a descriptor a parent
		// opened after closing the trace.
		if inode(fd, c"".as_ptr(), AT_EMPTY_PATH).map(|node| (node.dev, node.ino)) != Some(id) {
			fatal(LOST);
		}
		// SAFETY: glibc's own registration, which pthread_atfork wraps; this library is never
		// unloaded, so it names no DSO.
		unsafe { __register_atfork(None, None, Some(forked), core::ptr::null_mut()) };
		TRACE.store(fd, Relaxed);
		fd
	}

	/// The environment's value of `name`, also kept in `value`.
	fn var(name: &CStr, value: &AtomicPtr<c_char>) -> Option<&'static [u8]> {
		// SAFETY: the name is a C string, and the process's initial environment strings are never
		// freed, so the pointer stays valid even once the variable is changed.
		let found = unsafe { getenv(name.as_ptr()) };
		value.store(found.cast_mut(), Relaxed);
		// SAFETY: as above.
		(!found.is_null()).then(|| unsafe { CStr::from_ptr(found) }.to_bytes())
	}

	struct Inode {
		mode: u32,
		dev: u64,
		ino: u64,
	}

	#[repr(C, align(8))]
	struct Statx([u8; 256]);

	impl Statx {
		fn u32(&self, at: usize) -> u32 {
			self.0.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map_or(0, u32::from_ne_bytes)
		}

		fn u64(&self, at: usize) -> u64 {
			self.0.get(at..at + 8).and_then(|bytes| bytes.try_into().ok()).map_or(0, u64::from_ne_bytes)
		}
	}

	/// What `statx` says of `path` relative to `dir`, through the kernel directly so it is not
	/// itself traced.
	fn inode(dir: c_int, path: *const c_char, flags: c_int) -> Option<Inode> {
		let mut buf = Statx([0; 256]);
		let syscall = real!("syscall": Syscall);
		// SAFETY: statx writes at most the 256 bytes of its struct.
		let done = unsafe {
			syscall(
				sys::STATX,
				dir as c_long,
				path as c_long,
				flags as c_long,
				STATX_BASIC_STATS,
				&mut buf as *mut Statx as c_long,
			)
		};
		if done != 0 {
			return None;
		}
		let (major, minor) = (buf.u32(136) as u64, buf.u32(140) as u64);
		Some(Inode {
			mode: buf.u32(28) & 0xffff,
			// glibc's makedev, which `st_dev` and std's `MetadataExt::dev` use.
			dev: (major & 0xffff_f000) << 32 | (major & 0xfff) << 8 | (minor & 0xffff_ff00) << 12 | (minor & 0xff),
			ino: buf.u64(32),
		})
	}

	/// The tag a call that read a path earns, or `None` when it failed before looking the path up.
	fn seen(ok: bool, err: c_int) -> Option<u8> {
		match (ok, err) {
			(true, _) => Some(b'F'),
			(false, ENOENT | ENOTDIR) => Some(b'M'),
			(false, EINVAL | EFAULT | EBADF | ENAMETOOLONG) => None,
			(false, _) => Some(b'F'),
		}
	}

	// Nothing here may panic: a panic's formatting pulls in code of core's that needs
	// `rust_eh_personality`, which this library, linking no std, lacks. Every index is checked.

	/// Writes `parts` one after another into `to`, returning their length, or `None` when they do
	/// not fit.
	fn join(to: &mut [u8], parts: &[&[u8]]) -> Option<usize> {
		let mut len = 0;
		for part in parts {
			let end = len + part.len();
			for (to, from) in to.get_mut(len..end)?.iter_mut().zip(*part) {
				*to = *from;
			}
			len = end;
		}
		Some(len)
	}

	/// `/proc/self/fd/<fd>`, NUL-terminated.
	fn proc_fd(fd: c_int) -> [u8; 32] {
		let mut digits = [0u8; 10];
		let mut at = digits.len();
		let mut n = fd as u32;
		while let Some(digit) = at.checked_sub(1).and_then(|i| digits.get_mut(i)) {
			*digit = b'0' + (n % 10) as u8;
			at -= 1;
			n /= 10;
			if n == 0 {
				break;
			}
		}
		let mut link = [0u8; 32];
		join(&mut link, &[b"/proc/self/fd/", digits.get(at..).unwrap_or_default()]);
		link
	}

	/// One record, written whole: a tag, a path, and a NUL.
	struct Record {
		buf: [u8; 2 * PATH_MAX + 2],
		len: usize,
	}

	impl Record {
		fn new(tag: u8) -> Self {
			let mut record = Self { buf: [0; 2 * PATH_MAX + 2], len: 0 };
			record.push(&[tag]);
			record
		}

		fn push(&mut self, bytes: &[u8]) {
			let Some(len) = join(self.buf.get_mut(self.len..).unwrap_or_default(), &[bytes]) else {
				fatal(TOO_LONG);
			};
			self.len += len;
		}

		/// Appends what `dir` names: the working directory for `AT_FDCWD`, or an open descriptor's
		/// path. False when that is no path, as a pipe's `pipe:[N]` is not.
		fn base(&mut self, dir: c_int) -> bool {
			let room = self.buf.get_mut(self.len..).unwrap_or_default();
			let len =
				if dir == AT_FDCWD {
					// SAFETY: `room` is writable for its length.
					if unsafe { getcwd(room.as_mut_ptr().cast(), room.len()) }.is_null() {
						fatal(b"swole test: cannot read the working directory for the cache trace: pass --no-cache\n");
					}
					room.iter().position(|&byte| byte == 0).unwrap_or(0)
				} else {
					let link = proc_fd(dir);
					let readlink = real!("readlink": unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> isize);
					// SAFETY: `link` is NUL-terminated, and `room` writable for its length.
					let len = unsafe { readlink(link.as_ptr().cast(), room.as_mut_ptr().cast(), room.len()) };
					if len < 0 {
						fatal(b"swole test: cannot name a descriptor for the cache trace: mount /proc or pass --no-cache\n");
					}
					if len as usize >= room.len() {
						fatal(TOO_LONG);
					}
					len as usize
				};
			let named = room.first() == Some(&b'/');
			self.len += len;
			named
		}

		fn path(&self) -> &[u8] {
			self.buf.get(1..self.len).unwrap_or_default()
		}

		fn emit(mut self, trace: c_int) {
			self.push(&[0]);
			// SAFETY: the record's bytes are initialized.
			if unsafe { write(trace, self.buf.as_ptr().cast(), self.len) } != self.len as isize {
				fatal(b"swole test: cannot write the cache trace: pass --no-cache\n");
			}
		}
	}

	/// Records what descriptor `fd` names.
	fn described(trace: c_int, tag: u8, fd: c_int) {
		let mut record = Record::new(tag);
		if record.base(fd) {
			record.emit(trace);
		}
	}

	/// Whether an absolute path normalizes to `/proc/self/exe` or `/proc/thread-self/exe`.
	fn is_self_exe(path: &[u8]) -> bool {
		if path.first() != Some(&b'/') {
			return false;
		}
		let mut parts = path.split(|&byte| byte == b'/').filter(|part| !part.is_empty() && *part != b".");
		matches!(
			(parts.next(), parts.next(), parts.next(), parts.next()),
			(Some(b"proc"), Some(b"self" | b"thread-self"), Some(b"exe"), None)
		)
	}

	/// Records `tag` for `path` as a call named it relative to `dir`, with `flags`'s
	/// `AT_EMPTY_PATH` naming `dir` itself when `ok`. On a content open of `/proc/self/exe` or
	/// `/proc/thread-self/exe` (`resolve_self_exe`), resolves `/proc/self/exe` inside this process
	/// so the runner observes the actual binary read (distinguishing the test binary from spawned
	/// children without penalizing `readlink` probes like `std::env::current_exe()`).
	///
	/// # Safety
	///
	/// `path` is a C string or null whenever `tag` is some: the call read it.
	unsafe fn note(
		trace: c_int,
		dir: c_int,
		path: *const c_char,
		flags: c_int,
		ok: bool,
		tag: Option<u8>,
		resolve_self_exe: bool,
	) {
		let Some(tag) = tag else { return };
		if path.is_null() {
			return;
		}
		// SAFETY: the caller hands a C string.
		let path = unsafe { CStr::from_ptr(path) }.to_bytes();
		if path.is_empty() {
			if ok && flags & AT_EMPTY_PATH != 0 {
				described(trace, tag, dir);
			}
			return;
		}
		let mut record = Record::new(tag);
		if path.first() != Some(&b'/') {
			if !record.base(dir) {
				return;
			}
			record.push(b"/");
		}
		record.push(path);
		if resolve_self_exe && tag == b'F' && is_self_exe(record.path()) {
			let mut resolved = Record::new(tag);
			let room = resolved.buf.get_mut(resolved.len..).unwrap_or_default();
			let readlink = real!("readlink": unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> isize);
			// SAFETY: the literal is NUL-terminated, and `room` is writable for its length.
			let len = unsafe { readlink(c"/proc/self/exe".as_ptr(), room.as_mut_ptr().cast(), room.len()) };
			if len < 0 {
				fatal(b"swole test: cannot resolve /proc/self/exe for the cache trace: mount /proc or pass --no-cache\n");
			}
			if len as usize >= room.len() {
				fatal(TOO_LONG);
			}
			resolved.len += len as usize;
			resolved.emit(trace);
			return;
		}
		record.emit(trace);
	}

	type Ok<R> = fn(&R, c_int) -> bool;

	fn opened(fd: &c_int, _: c_int) -> bool {
		*fd >= 0
	}

	fn zero(done: &c_int, _: c_int) -> bool {
		*done == 0
	}

	fn found<T>(ptr: &*mut T, _: c_int) -> bool {
		!ptr.is_null()
	}

	/// `EINVAL` means the path exists and is no symbolic link.
	fn linked(len: &isize, err: c_int) -> bool {
		*len >= 0 || err == EINVAL
	}

	/// Defines functions that read a path: each forwards the call, then records what it saw.
	macro_rules! reads {
		($($name:ident $(@ $version:literal)? ($($arg:ident: $ty:ty),*) -> $ret:ty, $dir:expr, $path:ident, $flags:expr, $ok:expr, $resolve_self_exe:expr;)*) => {$(
			#[unsafe(no_mangle)]
			pub unsafe extern "C" fn $name($($arg: $ty),*) -> $ret {
				let real = real!(@load concat!(stringify!($name), "\0"), [$($version)?], unsafe extern "C" fn($($ty),*) -> $ret);
				// SAFETY: the caller's arguments, as it passed them.
				let out = unsafe { real($($arg),*) };
				let err = errno();
				if let Some(trace) = trace() {
					let ok: Ok<$ret> = $ok;
					let ok = ok(&out, err);
					// SAFETY: the call read the path unless it failed before looking it up.
					unsafe { note(trace, $dir, $path, $flags, ok, seen(ok, err), $resolve_self_exe) };
					set_errno(err);
				}
				out
			}
		)*};
	}

	type Path = *const c_char;

	reads! {
		open(path: Path, flags: c_int, mode: c_uint) -> c_int, AT_FDCWD, path, 0, opened, true;
		open64(path: Path, flags: c_int, mode: c_uint) -> c_int, AT_FDCWD, path, 0, opened, true;
		__open_2(path: Path, flags: c_int) -> c_int, AT_FDCWD, path, 0, opened, true;
		__open64_2(path: Path, flags: c_int) -> c_int, AT_FDCWD, path, 0, opened, true;
		openat(dir: c_int, path: Path, flags: c_int, mode: c_uint) -> c_int, dir, path, 0, opened, true;
		openat64(dir: c_int, path: Path, flags: c_int, mode: c_uint) -> c_int, dir, path, 0, opened, true;
		__openat_2(dir: c_int, path: Path, flags: c_int) -> c_int, dir, path, 0, opened, true;
		__openat64_2(dir: c_int, path: Path, flags: c_int) -> c_int, dir, path, 0, opened, true;
		fopen(path: Path, mode: Path) -> *mut c_void, AT_FDCWD, path, 0, found, true;
		fopen64(path: Path, mode: Path) -> *mut c_void, AT_FDCWD, path, 0, found, true;
		stat(path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		stat64(path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		lstat(path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		lstat64(path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		fstatat(dir: c_int, path: Path, buf: *mut c_void, flags: c_int) -> c_int, dir, path, flags, zero, false;
		fstatat64(dir: c_int, path: Path, buf: *mut c_void, flags: c_int) -> c_int, dir, path, flags, zero, false;
		statx(dir: c_int, path: Path, flags: c_int, mask: c_uint, buf: *mut c_void) -> c_int, dir, path, flags, zero, false;
		__xstat(ver: c_int, path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		__xstat64(ver: c_int, path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		__lxstat(ver: c_int, path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		__lxstat64(ver: c_int, path: Path, buf: *mut c_void) -> c_int, AT_FDCWD, path, 0, zero, false;
		__fxstatat(ver: c_int, dir: c_int, path: Path, buf: *mut c_void, flags: c_int) -> c_int, dir, path, flags, zero, false;
		__fxstatat64(ver: c_int, dir: c_int, path: Path, buf: *mut c_void, flags: c_int) -> c_int, dir, path, flags, zero, false;
		access(path: Path, mode: c_int) -> c_int, AT_FDCWD, path, 0, zero, false;
		eaccess(path: Path, mode: c_int) -> c_int, AT_FDCWD, path, 0, zero, false;
		euidaccess(path: Path, mode: c_int) -> c_int, AT_FDCWD, path, 0, zero, false;
		faccessat(dir: c_int, path: Path, mode: c_int, flags: c_int) -> c_int, dir, path, flags, zero, false;
		readlink(path: Path, buf: *mut c_char, size: usize) -> isize, AT_FDCWD, path, 0, linked, false;
		// An empty path reads the link `dir` itself is open on.
		readlinkat(dir: c_int, path: Path, buf: *mut c_char, size: usize) -> isize, dir, path, AT_EMPTY_PATH, linked, false;
		// The pre-2.3 version refuses a null buffer.
		realpath @ "GLIBC_2.3" (path: Path, resolved: *mut c_char) -> *mut c_char, AT_FDCWD, path, 0, found, false;
		canonicalize_file_name(path: Path) -> *mut c_char, AT_FDCWD, path, 0, found, false;
	}

	/// The raw calls of [`SYSCALLS`], recorded as their glibc functions are.
	///
	/// # Safety
	///
	/// The caller's arguments, as it passed them.
	pub(super) unsafe fn syscall(
		real: Syscall,
		n: c_long,
		a: c_long,
		b: c_long,
		c: c_long,
		d: c_long,
		e: c_long,
		f: c_long,
	) -> c_long {
		// SAFETY: the caller's arguments, as it passed them.
		let out = unsafe { real(n, a, b, c, d, e, f) };
		let err = errno();
		let Some(trace) = trace() else { return out };
		let ok = out >= 0;
		let (dir, path) = (a as c_int, b as Path);
		// SAFETY: each call took a path where this reads one.
		unsafe {
			match n {
				sys::OPENAT | sys::OPENAT2 => note(trace, dir, path, 0, ok, seen(ok, err), true),
				sys::FACCESSAT => note(trace, dir, path, 0, ok, seen(ok, err), false),
				sys::NEWFSTATAT | sys::FACCESSAT2 => note(trace, dir, path, d as c_int, ok, seen(ok, err), false),
				sys::STATX => note(trace, dir, path, c as c_int, ok, seen(ok, err), false),
				sys::READLINKAT => {
					let ok = linked(&(out as isize), err);
					note(trace, dir, path, AT_EMPTY_PATH, ok, seen(ok, err), false);
				}
				sys::GETDENTS64 if ok => described(trace, b'G', dir),
				#[cfg(target_arch = "x86_64")]
				sys::GETDENTS if ok => described(trace, b'G', dir),
				#[cfg(target_arch = "x86_64")]
				sys::OPEN => note(trace, AT_FDCWD, a as Path, 0, ok, seen(ok, err), true),
				#[cfg(target_arch = "x86_64")]
				sys::STAT | sys::LSTAT | sys::ACCESS => note(trace, AT_FDCWD, a as Path, 0, ok, seen(ok, err), false),
				#[cfg(target_arch = "x86_64")]
				sys::READLINK => {
					let ok = linked(&(out as isize), err);
					note(trace, AT_FDCWD, a as Path, 0, ok, seen(ok, err), false);
				}
				_ => {}
			}
		}
		set_errno(err);
		out
	}

	/// glibc's `getdents64`, a listing in the kernel's order, which this library cannot sort.
	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn getdents64(fd: c_int, buf: *mut c_void, len: usize) -> isize {
		let real = real!("getdents64": unsafe extern "C" fn(c_int, *mut c_void, usize) -> isize);
		// SAFETY: the caller's arguments, as it passed them.
		let out = unsafe { real(fd, buf, len) };
		let err = errno();
		if let Some(trace) = trace()
			&& out >= 0
		{
			described(trace, b'G', fd);
			set_errno(err);
		}
		out
	}

	// Execs: the program is recorded as read, and `X` marks one whose own reads go unseen.

	type Env = *const *const c_char;

	/// Records the program an exec of `path`, relative to `dir`, is about to run.
	///
	/// # Safety
	///
	/// `path` is a C string or null, and `env` a null-terminated array of C strings or null.
	unsafe fn launching(trace: c_int, dir: c_int, path: Path, flags: c_int, env: Env) {
		if path.is_null() {
			return;
		}
		let link = proc_fd(dir);
		// SAFETY: the caller hands a C string.
		let by_fd = flags & AT_EMPTY_PATH != 0 && unsafe { *path } == 0;
		let probe_path = if by_fd { link.as_ptr().cast() } else { path };
		let nofollow = if flags & AT_SYMLINK_NOFOLLOW != 0 { O_NOFOLLOW } else { 0 };
		let openat = real!("openat": unsafe extern "C" fn(c_int, Path, c_int, c_uint) -> c_int);
		// SAFETY: a C string, opened for no access, only to look the program up once.
		let probe = unsafe { openat(dir, probe_path, O_PATH | O_CLOEXEC | nofollow, 0) };
		if probe < 0 {
			let err = errno();
			// SAFETY: the caller hands a C string.
			unsafe { note(trace, dir, path, flags, false, seen(false, err), false) };
			return;
		}
		// SAFETY: as above.
		unsafe { note(trace, dir, path, flags, true, Some(b'F'), false) };
		// SAFETY: the caller hands an environment or null.
		if !unsafe { inherits(env) } || unfollowed(probe) {
			// SAFETY: as above.
			unsafe { note(trace, dir, path, flags, true, Some(b'X'), false) };
		}
		// SAFETY: the descriptor opened above.
		unsafe { close(probe) };
	}

	/// Whether `env` passes on the trace and this library, as this process was started with them.
	///
	/// # Safety
	///
	/// `env` is a null-terminated array of C strings or null.
	unsafe fn inherits(env: Env) -> bool {
		let same = |name: &[u8], value: &AtomicPtr<c_char>| {
			let ours = value.load(Relaxed);
			// SAFETY: a value getenv returned, which stays valid.
			let ours = (!ours.is_null()).then(|| unsafe { CStr::from_ptr(ours) }.to_bytes());
			let mut theirs = None;
			let mut at = env;
			// SAFETY: the caller hands a null-terminated array of C strings.
			while !at.is_null() && !unsafe { *at }.is_null() {
				// SAFETY: as above.
				let entry = unsafe { CStr::from_ptr(*at) }.to_bytes();
				if let Some(value) = entry.strip_prefix(name) {
					theirs = Some(value);
					break;
				}
				// SAFETY: the array runs to its null.
				at = unsafe { at.add(1) };
			}
			ours == theirs
		};
		same(b"SWOLE_TEST_TRACE_FD=", &FD_VALUE)
			&& same(b"SWOLE_TEST_TRACE_ID=", &ID_VALUE)
			&& same(b"LD_PRELOAD=", &PRELOAD_VALUE)
	}

	/// Whether the kernel runs the program open as `probe` without this library: set-ID or with
	/// file capabilities, where the loader ignores `LD_PRELOAD`; or an ELF with no interpreter, or
	/// for another machine.
	fn unfollowed(probe: c_int) -> bool {
		let Some(node) = inode(probe, c"".as_ptr(), AT_EMPTY_PATH) else {
			return false;
		};
		if node.mode & S_ISUID != 0 || node.mode & S_SETGID == S_SETGID {
			return true;
		}
		// Anything else, such as a FIFO an open would block on, cannot be executed.
		if node.mode & S_IFMT != S_IFREG {
			return false;
		}
		let link = proc_fd(probe);
		// SAFETY: both are C strings, and a null buffer asks for the size alone.
		if unsafe { getxattr(link.as_ptr().cast(), c"security.capability".as_ptr(), core::ptr::null_mut(), 0) } > 0 {
			return true;
		}
		let open = real!("open": unsafe extern "C" fn(Path, c_int, c_uint) -> c_int);
		// SAFETY: a C string.
		let file = unsafe { open(link.as_ptr().cast(), O_RDONLY | O_CLOEXEC, 0) };
		if file < 0 {
			return false;
		}
		let unfollowed = foreign_elf(file);
		// SAFETY: the descriptor opened above.
		unsafe { close(file) };
		unfollowed
	}

	/// Whether `file` is an ELF executable this library cannot load into: one without
	/// `PT_INTERP`, which no loader starts, or another machine's. Anything else, such as a
	/// script, is not, and a malformed ELF fails the exec itself.
	fn foreign_elf(file: c_int) -> bool {
		let read = |buf: &mut [u8], at: u64| {
			// SAFETY: `buf` is writable for its length.
			let len = unsafe { pread64(file, buf.as_mut_ptr().cast(), buf.len(), at as i64) };
			len == buf.len() as isize
		};
		let mut head = [0u8; 64];
		if !read(&mut head, 0) || !head.starts_with(b"\x7fELF") {
			return false;
		}
		let le = |bytes: &[u8], at: usize, len: usize| {
			bytes.get(at..at + len).map_or(0, |bytes| bytes.iter().rev().fold(0u64, |n, &byte| n << 8 | byte as u64))
		};
		// ELFCLASS64, ELFDATA2LSB.
		if le(&head, 4, 1) != 2 || le(&head, 5, 1) != 1 || le(&head, 18, 2) != ELF_MACHINE {
			return true;
		}
		let (phoff, size, count) = (le(&head, 32, 8), le(&head, 54, 2), le(&head, 56, 2));
		for i in 0..count {
			let mut kind = [0u8; 4];
			if !read(&mut kind, phoff.saturating_add(i * size)) {
				return false;
			}
			// PT_INTERP
			if le(&kind, 0, 4) == 3 {
				return false;
			}
		}
		true
	}

	/// Records the program an exec searching `PATH` for `file` runs: glibc's search, which takes
	/// the caller's `PATH` even when the exec passes another environment.
	///
	/// # Safety
	///
	/// As [`launching`].
	unsafe fn searching(trace: c_int, file: Path, env: Env) {
		if file.is_null() {
			return;
		}
		// SAFETY: the caller hands a C string.
		let name = unsafe { CStr::from_ptr(file) }.to_bytes();
		if name.is_empty() {
			return;
		}
		if name.iter().any(|&byte| byte == b'/') {
			// SAFETY: as the caller's.
			return unsafe { launching(trace, AT_FDCWD, file, 0, env) };
		}
		// SAFETY: a C string; getenv returns one or null.
		let path = unsafe { getenv(c"PATH".as_ptr()) };
		// SAFETY: as above.
		let path = if path.is_null() { b"/bin:/usr/bin" } else { unsafe { CStr::from_ptr(path) }.to_bytes() };
		let access = real!("access": unsafe extern "C" fn(Path, c_int) -> c_int);
		let mut candidate = [0u8; PATH_MAX];
		for dir in path.split(|&byte| byte == b':') {
			// An empty entry is the working directory.
			let slash: &[u8] = if dir.is_empty() { b"" } else { b"/" };
			if join(&mut candidate, &[dir, slash, name, b"\0"]).is_none() {
				continue;
			}
			let at = candidate.as_ptr().cast();
			let regular = inode(AT_FDCWD, at, 0).is_some_and(|node| node.mode & S_IFMT == S_IFREG);
			// SAFETY: `candidate` is NUL-terminated.
			if regular && unsafe { access(at, X_OK) } == 0 {
				// SAFETY: as the caller's.
				return unsafe { launching(trace, AT_FDCWD, at, 0, env) };
			}
		}
	}

	type Argv = *const *const c_char;
	type Spawned = *mut c_int;
	type Opaque = *const c_void;

	/// Defines the execs: each records its program before the real call replaces the process.
	macro_rules! execs {
		($($name:ident($($arg:ident: $ty:ty),*), $launch:expr;)*) => {$(
			#[unsafe(no_mangle)]
			pub unsafe extern "C" fn $name($($arg: $ty),*) -> c_int {
				if let Some(trace) = trace() {
					let err = errno();
					let launch: unsafe fn(c_int, $($ty),*) = $launch;
					// SAFETY: the caller's arguments, as the exec takes them.
					unsafe { launch(trace, $($arg),*) };
					set_errno(err);
				}
				let real = real!(fn $name: unsafe extern "C" fn($($ty),*) -> c_int);
				// SAFETY: the caller's arguments, as it passed them.
				unsafe { real($($arg),*) }
			}
		)*};
	}

	execs! {
		execve(path: Path, argv: Argv, env: Env), |trace, path, _, env| unsafe { launching(trace, AT_FDCWD, path, 0, env) };
		execv(path: Path, argv: Argv), |trace, path, _| unsafe { launching(trace, AT_FDCWD, path, 0, environ) };
		execvp(file: Path, argv: Argv), |trace, file, _| unsafe { searching(trace, file, environ) };
		execvpe(file: Path, argv: Argv, env: Env), |trace, file, _, env| unsafe { searching(trace, file, env) };
		execveat(dir: c_int, path: Path, argv: Argv, env: Env, flags: c_int), |trace, dir, path, _, env, flags| unsafe {
			launching(trace, dir, path, flags, env)
		};
		fexecve(fd: c_int, argv: Argv, env: Env), |trace, fd, _, env| unsafe {
			launching(trace, fd, c"".as_ptr(), AT_EMPTY_PATH, env)
		};
		posix_spawn(pid: Spawned, path: Path, actions: Opaque, attrs: Opaque, argv: Argv, env: Env), |trace, _, path, _, _, _, env| unsafe {
			launching(trace, AT_FDCWD, path, 0, env)
		};
		posix_spawnp(pid: Spawned, file: Path, actions: Opaque, attrs: Opaque, argv: Argv, env: Env), |trace, _, file, _, _, _, env| unsafe {
			searching(trace, file, env)
		};
	}

	// Directory listings: while tracing, each stream is read whole as it opens and served sorted
	// by name from a private copy, so the order the filesystem returns cannot reach a test.

	type Dir = *mut c_void;

	/// Where `struct dirent64` keeps `d_off`, `d_reclen`, and `d_name`; glibc's `struct dirent`
	/// is the same on 64-bit targets.
	const D_OFF: usize = 8;
	const D_RECLEN: usize = 16;
	const D_NAME: usize = 19;

	/// A stream's entries: their records, then the offset of each, sorted by name.
	#[derive(Clone, Copy)]
	struct Listing {
		dir: Dir,
		map: *mut u8,
		cap: usize,
		count: usize,
		/// Where the sorted offsets start in `map`.
		index: usize,
		next: usize,
	}

	impl Listing {
		const EMPTY: Self =
			Self { dir: core::ptr::null_mut(), map: core::ptr::null_mut(), cap: 0, count: 0, index: 0, next: 0 };

		fn reserve(&mut self, need: usize) {
			if need <= self.cap {
				return;
			}
			let cap = need.max(self.cap * 2).next_multiple_of(1 << 16);
			// SAFETY: a fresh private mapping, or this listing's own grown in place or moved.
			let map = unsafe {
				if self.map.is_null() {
					mmap(core::ptr::null_mut(), cap, PROT_READ_WRITE, MAP_PRIVATE_ANONYMOUS, -1, 0)
				} else {
					mremap(self.map.cast(), self.cap, cap, MREMAP_MAYMOVE)
				}
			};
			if map as isize == -1 {
				fatal(b"swole test: cannot map memory to sort a directory listing: pass --no-cache\n");
			}
			self.map = map.cast();
			self.cap = cap;
		}

		fn offsets(&mut self) -> &mut [u32] {
			if self.count == 0 {
				return &mut [];
			}
			// SAFETY: `index` is 8-aligned in a page-aligned mapping reserved for `count` offsets.
			unsafe { core::slice::from_raw_parts_mut(self.map.add(self.index).cast(), self.count) }
		}

		/// The entry at `next`, advancing past it, or null at the end.
		fn read(&mut self) -> *mut u8 {
			let next = self.next;
			let Some(&at) = self.offsets().get(next) else {
				return core::ptr::null_mut();
			};
			self.next = next + 1;
			// SAFETY: an offset of a record in the mapping.
			unsafe { self.map.add(at as usize) }
		}

		fn release(&self) {
			if !self.map.is_null() {
				// SAFETY: this listing's own mapping, which nothing reads once it is released.
				unsafe { munmap(self.map.cast(), self.cap) };
			}
		}
	}

	/// The length of the entry record at `entry`.
	///
	/// # Safety
	///
	/// `entry` is a `struct dirent64`.
	unsafe fn reclen(entry: *const u8) -> usize {
		// SAFETY: as the caller's.
		(unsafe { entry.add(D_RECLEN).cast::<u16>().read_unaligned() }) as usize
	}

	/// Reads the whole of the stream `dir` into a listing sorted by name.
	fn list(dir: Dir) -> Listing {
		let next = real!("readdir64": unsafe extern "C" fn(Dir) -> *const u8);
		let mut listing = Listing { dir, ..Listing::EMPTY };
		let mut used = 0;
		loop {
			set_errno(0);
			// SAFETY: the stream the real opendir returned.
			let entry = unsafe { next(dir) };
			if entry.is_null() {
				if errno() != 0 {
					fatal(b"swole test: cannot read a directory to sort its listing: pass --no-cache\n");
				}
				break;
			}
			// SAFETY: readdir64 returns an entry.
			let len = unsafe { reclen(entry) };
			let size = len.next_multiple_of(8);
			listing.reserve(used + size);
			// SAFETY: the entry's record, into room reserved for it.
			unsafe { core::ptr::copy_nonoverlapping(entry, listing.map.add(used), len) };
			used += size;
			listing.count += 1;
		}
		listing.index = used;
		listing.reserve(used + listing.count * 4);
		let map = listing.map;
		let mut at = 0;
		for offset in listing.offsets() {
			*offset = at as u32;
			// SAFETY: a record copied above.
			at += unsafe { reclen(map.add(at)) }.next_multiple_of(8);
		}
		// SAFETY: each offset is of a record whose name is NUL-terminated within it.
		let name = |at: u32| unsafe { CStr::from_ptr(map.add(at as usize + D_NAME).cast()) }.to_bytes();
		heapsort(listing.offsets(), |a, b| name(a) < name(b));
		for (position, &at) in listing.offsets().iter().enumerate() {
			// SAFETY: a record copied above. `d_off` is where the stream stands after the entry,
			// as `telldir` reports it.
			unsafe { map.add(at as usize + D_OFF).cast::<i64>().write_unaligned(position as i64 + 1) };
		}
		listing
	}

	/// Sorts `keys` by `less`: core's sorts can panic, which this library cannot link.
	fn heapsort(keys: &mut [u32], less: impl Fn(u32, u32) -> bool) {
		let at = |keys: &[u32], i: usize| keys.get(i).copied().unwrap_or(0);
		let swap = |keys: &mut [u32], a: usize, b: usize| {
			let (x, y) = (at(keys, a), at(keys, b));
			if let Some(key) = keys.get_mut(a) {
				*key = y;
			}
			if let Some(key) = keys.get_mut(b) {
				*key = x;
			}
		};
		let sift = |keys: &mut [u32], mut root: usize, end: usize| {
			loop {
				let mut child = 2 * root + 1;
				if child >= end {
					return;
				}
				if child + 1 < end && less(at(keys, child), at(keys, child + 1)) {
					child += 1;
				}
				if !less(at(keys, root), at(keys, child)) {
					return;
				}
				swap(keys, root, child);
				root = child;
			}
		};
		let count = keys.len();
		for root in (0..count / 2).rev() {
			sift(keys, root, count);
		}
		for end in (1..count).rev() {
			swap(keys, 0, end);
			sift(keys, 0, end);
		}
	}

	const SLOTS: usize = 1024;

	/// Each stream listed while tracing, its slots below `high` scanned for one.
	struct Table {
		slots: [Listing; SLOTS],
		high: usize,
	}

	impl Table {
		fn find(&mut self, dir: Dir) -> Option<&mut Listing> {
			self.slots.get_mut(..self.high)?.iter_mut().find(|listing| listing.dir == dir)
		}

		fn insert(&mut self, listing: Listing) {
			// A stream glibc closed itself, such as one of `scandir`'s, may come back at the
			// same address.
			if let Some(stale) = self.find(listing.dir) {
				stale.release();
				*stale = listing;
				return;
			}
			let free = self.slots.iter().take(self.high).position(|slot| slot.dir.is_null());
			let at = free.unwrap_or(self.high);
			let Some(slot) = self.slots.get_mut(at) else {
				fatal(b"swole test: too many directory streams open at once for the cache trace: pass --no-cache\n");
			};
			*slot = listing;
			self.high = self.high.max(at + 1);
		}

		fn take(&mut self, dir: Dir) -> Option<Listing> {
			let at = self.slots.iter().take(self.high).position(|slot| slot.dir == dir)?;
			let listing = core::mem::replace(self.slots.get_mut(at)?, Listing::EMPTY);
			while self.high > 0 && self.slots.get(self.high - 1).is_some_and(|slot| slot.dir.is_null()) {
				self.high -= 1;
			}
			Some(listing)
		}
	}

	struct Shared(UnsafeCell<Table>);

	// SAFETY: the table is reached only under LOCK.
	unsafe impl Sync for Shared {}

	static TABLE: Shared = Shared(UnsafeCell::new(Table { slots: [Listing::EMPTY; SLOTS], high: 0 }));
	static LOCK: AtomicBool = AtomicBool::new(false);

	fn locked<R>(f: impl FnOnce(&mut Table) -> R) -> R {
		while LOCK.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
			core::hint::spin_loop();
		}
		// SAFETY: the lock gives this thread the table alone.
		let out = f(unsafe { &mut *TABLE.0.get() });
		LOCK.store(false, Release);
		out
	}

	/// Frees the lock in a child `fork` made, whose only thread holds nothing, though the thread
	/// that held it in the parent may have.
	extern "C" fn forked() {
		LOCK.store(false, Release);
	}

	/// Runs `f` on the sorted listing of `dir`, or returns `None` for a stream this library did
	/// not list, which the real call serves.
	fn served<R>(dir: Dir, f: impl FnOnce(&mut Listing) -> R) -> Option<R> {
		if dir.is_null() || trace().is_none() {
			return None;
		}
		locked(|table| table.find(dir).map(f))
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn opendir(path: Path) -> Dir {
		let real = real!("opendir": unsafe extern "C" fn(Path) -> Dir);
		// SAFETY: the caller's argument, as it passed it.
		let dir = unsafe { real(path) };
		let err = errno();
		if let Some(trace) = trace() {
			let ok = !dir.is_null();
			// SAFETY: the call read the path unless it failed before looking it up.
			unsafe { note(trace, AT_FDCWD, path, 0, ok, if ok { Some(b'D') } else { seen(ok, err) }, false) };
			if ok {
				let listing = list(dir);
				locked(|table| table.insert(listing));
			}
			set_errno(err);
		}
		dir
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn fdopendir(fd: c_int) -> Dir {
		let real = real!("fdopendir": unsafe extern "C" fn(c_int) -> Dir);
		// SAFETY: the caller's argument, as it passed it.
		let dir = unsafe { real(fd) };
		let err = errno();
		if let Some(trace) = trace()
			&& !dir.is_null()
		{
			described(trace, b'D', fd);
			let listing = list(dir);
			locked(|table| table.insert(listing));
			set_errno(err);
		}
		dir
	}

	/// Defines `readdir` and `readdir64`, which share their record.
	macro_rules! readdir {
		($($name:ident;)*) => {$(
			#[unsafe(no_mangle)]
			pub unsafe extern "C" fn $name(dir: Dir) -> *mut u8 {
				served(dir, Listing::read).unwrap_or_else(|| {
					let real = real!(fn $name: unsafe extern "C" fn(Dir) -> *mut u8);
					// SAFETY: the caller's argument, as it passed it.
					unsafe { real(dir) }
				})
			}
		)*};
	}

	readdir! {
		readdir;
		readdir64;
	}

	/// Defines `readdir_r` and `readdir64_r`, which copy the entry to the caller's.
	macro_rules! readdir_r {
		($($name:ident;)*) => {$(
			#[unsafe(no_mangle)]
			pub unsafe extern "C" fn $name(dir: Dir, entry: *mut u8, result: *mut *mut u8) -> c_int {
				let Some(found) = served(dir, Listing::read) else {
					let real = real!(fn $name: unsafe extern "C" fn(Dir, *mut u8, *mut *mut u8) -> c_int);
					// SAFETY: the caller's arguments, as it passed them.
					return unsafe { real(dir, entry, result) };
				};
				// SAFETY: the caller hands a `struct dirent`, which holds any record, its name at
				// most 255 bytes, and a pointer to write.
				unsafe {
					if found.is_null() {
						*result = core::ptr::null_mut();
					} else {
						core::ptr::copy_nonoverlapping(found, entry, reclen(found));
						*result = entry;
					}
				}
				0
			}
		)*};
	}

	readdir_r! {
		readdir_r;
		readdir64_r;
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn rewinddir(dir: Dir) {
		if served(dir, |listing| listing.next = 0).is_none() {
			let real = real!("rewinddir": unsafe extern "C" fn(Dir));
			// SAFETY: the caller's argument, as it passed it.
			unsafe { real(dir) }
		}
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn telldir(dir: Dir) -> c_long {
		served(dir, |listing| listing.next as c_long).unwrap_or_else(|| {
			let real = real!("telldir": unsafe extern "C" fn(Dir) -> c_long);
			// SAFETY: the caller's argument, as it passed it.
			unsafe { real(dir) }
		})
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn seekdir(dir: Dir, at: c_long) {
		if served(dir, |listing| listing.next = (at.max(0) as usize).min(listing.count)).is_none() {
			let real = real!("seekdir": unsafe extern "C" fn(Dir, c_long));
			// SAFETY: the caller's arguments, as it passed them.
			unsafe { real(dir, at) }
		}
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn closedir(dir: Dir) -> c_int {
		if !dir.is_null()
			&& trace().is_some()
			&& let Some(listing) = locked(|table| table.take(dir))
		{
			listing.release();
		}
		let real = real!("closedir": unsafe extern "C" fn(Dir) -> c_int);
		// SAFETY: the caller's argument, as it passed it.
		unsafe { real(dir) }
	}
}
