//! The library swole preloads into every process a counted job runs, so a benchmark's
//! instruction count repeats: randomness comes from a fixed-seed stream, and time from a clock
//! that starts at the same instant in every process and advances only as the process reads it,
//! 1 µs a read, and as its timed waits expire, by their timeout.
//!
//! A real wait still takes real time: a deadline the process computed on this clock is moved
//! onto the host's before the kernel sees it, so a timed wait blocks as long as it asked to.
//! It interposes glibc's entry points, so a process that reaches the kernel another way, such as
//! Go's runtime or a raw `syscall` instruction, bypasses it; a static executable never loads it.
//!
//! Built by build.rs as a `no_std` cdylib for x86_64 Linux, the only target swole
//! fingerprints, whose calling convention passes `syscall`'s variadic arguments as it passes
//! six fixed ones.

#![no_std]
// Built with `--cfg threads`, it counts the threads the process starts and nothing else, for a
// process whose clock and randomness must stay the host's.
#![cfg_attr(threads, allow(dead_code, reason = "only the thread count is live"))]

use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};

const NS: u64 = 1_000_000_000;

/// How far each read moves the clock: forward, so a loop waiting for time to pass ends.
const TICK: u64 = 1_000;

/// Where the monotonic clocks start: a day, as a host's uptime, so code subtracting a span from
/// the first instant it reads does not underflow.
const MONOTONIC: u64 = 86_400 * NS;

/// Where the wall clock starts: 2026-01-01T00:00:00Z.
const REALTIME: u64 = 1_767_225_600 * NS;

/// TAI ran 37 seconds ahead of UTC on that date.
const TAI: u64 = REALTIME + 37 * NS;

/// The stream's seed; any constant does, but it must not be a constant stream, which hangs
/// code that draws until two values differ, such as QUIC's connection IDs.
const SEED: u64 = 0x7275_7374_3262_656e;

/// What a process logs to Valgrind once this library loads, which swole requires of every
/// process that measured a benchmark.
#[cfg(not(test_shim))]
const MARKER: &[u8] = b"swole preload: deterministic randomness and clock\n\0";

#[cfg(sim)]
mod mapped_libc;

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const CLOCK_PROCESS_CPUTIME_ID: c_int = 2;
const CLOCK_THREAD_CPUTIME_ID: c_int = 3;
const CLOCK_MONOTONIC_RAW: c_int = 4;
const CLOCK_REALTIME_COARSE: c_int = 5;
const CLOCK_MONOTONIC_COARSE: c_int = 6;
const CLOCK_BOOTTIME: c_int = 7;
const CLOCK_REALTIME_ALARM: c_int = 8;
const CLOCK_BOOTTIME_ALARM: c_int = 9;
const CLOCK_TAI: c_int = 11;
const TIMER_ABSTIME: c_int = 1;

#[cfg(target_arch = "aarch64")]
const SYS_CLOCK_GETTIME: c_long = 113;
#[cfg(target_arch = "x86_64")]
const SYS_CLOCK_GETTIME: c_long = 228;
#[cfg(target_arch = "aarch64")]
const SYS_FUTEX: c_long = 98;
#[cfg(target_arch = "x86_64")]
const SYS_FUTEX: c_long = 202;
#[cfg(target_arch = "aarch64")]
const SYS_GETRANDOM: c_long = 278;
#[cfg(target_arch = "x86_64")]
const SYS_GETRANDOM: c_long = 318;
const FUTEX_WAIT: c_long = 0;
const FUTEX_WAIT_BITSET: c_long = 9;
#[cfg(test_shim)]
const FUTEX_WAIT_REQUEUE_PI: c_long = 11;
const FUTEX_PRIVATE_FLAG: c_long = 128;
const FUTEX_CLOCK_REALTIME: c_long = 256;

const GRND_NONBLOCK: c_uint = 1;
const GRND_RANDOM: c_uint = 2;
const GRND_INSECURE: c_uint = 4;

const EINVAL: c_int = 22;
const EFAULT: c_int = 14;
const EIO: c_int = 5;
const ETIMEDOUT: c_int = 110;

/// `dlsym`'s handle for the next definition of a symbol after this library's.
const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
	sec: i64,
	nsec: i64,
}

/// A timer's setting, as `timerfd_settime` and `timer_settime` take it.
#[repr(C)]
pub struct Itimerspec {
	interval: Timespec,
	value: Timespec,
}

#[repr(C)]
pub struct Timeval {
	sec: i64,
	usec: i64,
}

impl Timespec {
	#[cfg(test_shim)]
	fn positive(&self) -> bool {
		self.sec >= 0 && (0..NS as i64).contains(&self.nsec) && (self.sec > 0 || self.nsec > 0)
	}

	fn from_ns(ns: u64) -> Self {
		Self {
			sec: (ns / NS) as i64,
			nsec: (ns % NS) as i64,
		}
	}

	/// Nanoseconds, or `None` for a time before the epoch or out of range, which the real
	/// call then refuses as the kernel would.
	fn ns(&self) -> Option<u64> {
		if self.sec < 0 || !(0..NS as i64).contains(&self.nsec) {
			return None;
		}
		(self.sec as u64).checked_mul(NS)?.checked_add(self.nsec as u64)
	}
}

// glibc's, which the process has loaded before this library's symbols bind: the library links
// nothing, so it carries no path of the host that built it.
unsafe extern "C" {
	fn abort() -> !;
	fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
	fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
	fn dlvsym(handle: *mut c_void, symbol: *const c_char, version: *const c_char) -> *mut c_void;
	fn __errno_location() -> *mut c_int;
	#[cfg(not(test_shim))]
	fn __register_atfork(
		prepare: Option<extern "C" fn()>,
		parent: Option<extern "C" fn()>,
		child: Option<extern "C" fn()>,
		dso: *mut c_void,
	) -> c_int;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	// SAFETY: abort takes nothing and never returns.
	unsafe { abort() }
}

/// The precompiled core can refer to this symbol even with panic=abort.
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() -> ! {
	// SAFETY: unwinding across these interposers is unsupported.
	unsafe { abort() }
}

/// The next definition of a function after this library's, found once.
macro_rules! real {
	($name:literal $(@ $version:literal)?: $ty:ty) => {
		real!(@load concat!($name, "\0"), [$($version)?], $ty)
	};
	// For a macro that holds the function's name as an identifier.
	(fn $name:ident: $ty:ty) => {
		real!(@load concat!(stringify!($name), "\0"), [], $ty)
	};
	(@load $name:expr, [$($version:literal)?], $ty:ty) => {{
		static FOUND: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
		let mut found = FOUND.load(Relaxed);
		if found.is_null() {
			let name = $name.as_ptr().cast();
			// SAFETY: the name is NUL-terminated, and RTLD_NEXT is a handle dlsym takes.
			found = unsafe { real!(@find name $(, $version)?) };
			if found.is_null() {
				// SAFETY: abort takes nothing and never returns.
				unsafe { abort() }
			}
			FOUND.store(found, Relaxed);
		}
		// SAFETY: glibc's function of this name has this type.
		unsafe { core::mem::transmute::<*mut c_void, $ty>(found) }
	}};
	(@find $name:ident) => { dlsym(RTLD_NEXT, $name) };
	// dlsym alone finds a symbol's oldest version, which for pthread_cond_* is the pre-NPTL one and
	// for timer_settime takes the old ABI's timer index.
	(@find $name:ident, $version:literal) => {
		{
			#[cfg(target_arch = "x86_64")]
			let version = concat!($version, "\0").as_ptr().cast();
			#[cfg(target_arch = "aarch64")]
			let version = c"GLIBC_2.17".as_ptr();
			dlvsym(RTLD_NEXT, $name, version)
		}
	};
}

fn set_errno(err: c_int) {
	// SAFETY: glibc's errno location is this thread's, always valid.
	unsafe { *__errno_location() = err }
}

fn errno() -> c_int {
	// SAFETY: as in set_errno.
	unsafe { *__errno_location() }
}

/// Logs `line`, NUL-terminated and without a `%`, to Valgrind's log through a client request, a
/// no-op on the CPU.
#[cfg(not(test_shim))]
fn log(line: &[u8]) {
	// VG_USERREQ__PRINTF_VALIST_BY_REF: the format holds no conversion, so the va_list it is
	// handed is never read.
	let va_list = [0u64; 3];
	let args: [u64; 6] = [0x1403, line.as_ptr() as u64, va_list.as_ptr() as u64, 0, 0, 0];
	// SAFETY: the rotations sum to 128, leaving rdi as it was, and `xchg rbx, rbx` changes
	// nothing; under Valgrind, the request reads `args` and writes rdx.
	unsafe {
		core::arch::asm!(
			"rol rdi, 3", "rol rdi, 13", "rol rdi, 61", "rol rdi, 51", "xchg rbx, rbx",
			in("rax") args.as_ptr(),
			inout("rdx") 0u64 => _,
			options(nostack),
		);
	}
}

/// Logs [`MARKER`].
#[cfg(not(test_shim))]
extern "C" fn loaded() {
	log(MARKER);
	#[cfg(sim)]
	loader::record();
}

#[cfg(sim)]
mod loader {
	use core::cell::UnsafeCell;
	use core::ffi::CStr;

	struct Line {
		buf: [u8; 8192],
		len: usize,
	}

	impl Line {
		fn write(&mut self, bytes: &[u8]) -> bool {
			bytes.iter().copied().all(|byte| {
				// The Valgrind client request treats this line as a printf format.
				(byte != b'%' || self.push(byte)) && self.push(byte)
			})
		}

		fn push(&mut self, byte: u8) -> bool {
			let Some(slot) = self.buf.get_mut(self.len) else {
				return false;
			};
			*slot = byte;
			self.len += 1;
			true
		}
	}

	struct Loader(UnsafeCell<Line>);
	// SAFETY: the constructor writes once before installing the fork handler.
	unsafe impl Sync for Loader {}
	static LOADER: Loader = Loader(UnsafeCell::new(Line { buf: [0; 8192], len: 0 }));

	pub fn init(paths: &CStr) {
		let core = paths
			.to_bytes()
			.split(|byte| matches!(byte, b':' | b' '))
			.next()
			.unwrap_or_default();
		// Valgrind prepends this path to the guest's LD_PRELOAD. Keep the spelling
		// that occupies the guest stack, including any symlinks.
		let Some(dir) = core.strip_suffix(b"/vgpreload_core-amd64-linux.so") else {
			return;
		};
		if !dir.starts_with(b"/") || dir.iter().any(|byte| matches!(byte, b'\n' | b'\r')) {
			return;
		}
		// SAFETY: only the constructor writes this before any fork can read it.
		let line = unsafe { &mut *LOADER.0.get() };
		if !(line.write(b"swole loader: ")
			&& super::mapped_libc::read(&mut |part| line.write(part)).is_ok()
			&& line.push(b'\t')
			&& line.write(dir)
			&& line.write(b"\n\0"))
		{
			line.len = 0;
		}
	}

	pub fn record() {
		// SAFETY: immutable after initialization, including in a forked child.
		let line = unsafe { &*LOADER.0.get() };
		if let Some(record) = line.buf.get(..line.len).filter(|record| !record.is_empty()) {
			super::log(record);
		}
	}
}

/// Logs why the process cannot go on under this library, to Valgrind's log and to its standard
/// error, which a native pass has alone, then aborts it, so the job fails rather than count what
/// would not repeat.
fn refuse(line: &[u8]) -> ! {
	log(line);
	let text = line.strip_suffix(b"\0").unwrap_or(line);
	// SAFETY: the bytes are as long as they say.
	unsafe { write(2, text.as_ptr().cast(), text.len()) };
	// SAFETY: abort takes nothing and never returns.
	unsafe { abort() }
}

/// Logs [`MARKER`] now and in every child a `fork` makes without an `exec`, which Valgrind logs
/// apart but which runs no constructor of its own.
#[cfg(not(test_shim))]
extern "C" fn init() {
	#[cfg(sim)]
	{
		let getenv = real!(fn getenv: unsafe extern "C" fn(*const c_char) -> *mut c_char);
		// SAFETY: the name is a C string and any result is readable during this constructor.
		let paths = unsafe { getenv(c"LD_PRELOAD".as_ptr()) };
		if !paths.is_null() {
			loader::init(unsafe { core::ffi::CStr::from_ptr(paths) });
		}
	}
	loaded();
	create();
	let _ = thrd_create_real();
	// SAFETY: glibc's own registration, which pthread_atfork wraps; this library is never
	// unloaded, so it names no DSO.
	unsafe { __register_atfork(None, None, Some(loaded), core::ptr::null_mut()) };
	#[cfg(not(threads))]
	{
		#[cfg(target_arch = "x86_64")]
		emulate::init();
		trace::init();
		trace::prime();
		// SAFETY: as above.
		unsafe { __register_atfork(None, None, Some(trace::forked), core::ptr::null_mut()) };
	}
}

#[used]
#[unsafe(link_section = ".init_array")]
#[cfg(not(test_shim))]
static INIT: extern "C" fn() = init;

#[cfg(test_shim)]
mod test_shim;
#[cfg(test_shim)]
use test_shim::log;

// Randomness: word n of the stream is SplitMix64's nth output from SEED, so threads drawing at
// once each take words of their own.

static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Writes the stream's next `len` bytes to `buf`.
///
/// # Safety
///
/// `buf` holds `len` writable bytes.
unsafe fn fill(buf: *mut u8, len: usize) {
	#[cfg(not(any(threads, test_shim)))]
	trace::native_input(b"randomness");
	let words = len.div_ceil(8) as u64;
	let first = DRAWN.fetch_add(words, Relaxed);
	for i in 0..words {
		let mut z = SEED.wrapping_add((first + i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		let bytes = (z ^ (z >> 31)).to_le_bytes();
		let at = i as usize * 8;
		let n = (len - at).min(8);
		// SAFETY: the caller hands `len` writable bytes at `buf`, and `at + n <= len`.
		unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.add(at), n) };
	}
}

/// glibc's `getrandom`, which std's `HashMap` seeds and the `getrandom` crate read.
#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getrandom(buf: *mut c_void, len: usize, flags: c_uint) -> isize {
	if flags & !(GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE) != 0
		|| flags & (GRND_RANDOM | GRND_INSECURE) == GRND_RANDOM | GRND_INSECURE
	{
		set_errno(EINVAL);
		return -1;
	}
	if buf.is_null() && len > 0 {
		set_errno(EFAULT);
		return -1;
	}
	// SAFETY: the caller hands `len` writable bytes.
	unsafe { fill(buf.cast(), len) };
	len as isize
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getentropy(buf: *mut c_void, len: usize) -> c_int {
	if len > 256 {
		set_errno(EIO);
		return -1;
	}
	// SAFETY: the caller hands `len` writable bytes.
	unsafe { fill(buf.cast(), len) };
	0
}

// Time: one count of nanoseconds since the process started, shared by every clock.

static ELAPSED: AtomicU64 = AtomicU64::new(0);

/// Where `clock` starts, or `None` for one this library leaves the host's, such as another
/// process's CPU clock.
fn base(clock: c_int) -> Option<u64> {
	match clock {
		CLOCK_REALTIME | CLOCK_REALTIME_COARSE | CLOCK_REALTIME_ALARM => Some(REALTIME),
		CLOCK_TAI => Some(TAI),
		CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE | CLOCK_BOOTTIME | CLOCK_BOOTTIME_ALARM => {
			Some(MONOTONIC)
		}
		CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => Some(0),
		_ => None,
	}
}

/// Reads the clock that starts at `base`, moving it forward a tick.
fn read(base: u64) -> u64 {
	#[cfg(not(any(threads, test_shim)))]
	trace::native_input(b"clock");
	#[cfg(test_shim)]
	let tick = test_shim::tick();
	#[cfg(not(test_shim))]
	let tick = TICK;
	base + ELAPSED.fetch_add(tick, Relaxed) + tick
}

/// How far ahead of this clock, starting at `base`, `deadline` is, without moving it.
fn ahead(base: u64, deadline: &Timespec) -> Option<u64> {
	Some(deadline.ns()?.saturating_sub(base + ELAPSED.load(Relaxed)))
}

/// Moves the clock to at least `deadline`, on the clock starting at `base`, once a wait for it
/// expired.
fn reach(base: u64, deadline: &Timespec) {
	if let Some(ns) = deadline.ns() {
		ELAPSED.fetch_max(ns.saturating_sub(base), Relaxed);
	}
}

/// Where the clock stands as a relative wait starts, for [`expired`].
fn start() -> u64 {
	ELAPSED.load(Relaxed)
}

/// Moves the clock to at least where a wait of `ns` from `start` ends, once it expired: to a
/// deadline, so two threads waiting at once move the clock by the longer wait, not the sum.
fn expired(start: u64, ns: u64) {
	ELAPSED.fetch_max(start.saturating_add(ns), Relaxed);
}

/// The host's reading of `clock` `ahead` from now, for a deadline the kernel compares with it.
fn host_deadline(clock: c_int, ahead: u64) -> Timespec {
	let get = real!("clock_gettime": unsafe extern "C" fn(c_int, *mut Timespec) -> c_int);
	let mut now = Timespec { sec: 0, nsec: 0 };
	// SAFETY: `now` is a timespec to write.
	if unsafe { get(clock, &mut now) } != 0 {
		// SAFETY: abort takes nothing and never returns.
		unsafe { abort() }
	}
	Timespec::from_ns(now.ns().unwrap_or(0).saturating_add(ahead))
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(clock: c_int, out: *mut Timespec) -> c_int {
	match base(clock) {
		Some(base) if !out.is_null() => {
			// SAFETY: the caller hands a timespec to write.
			unsafe { *out = Timespec::from_ns(read(base)) };
			0
		}
		Some(_) => {
			set_errno(EFAULT);
			-1
		}
		None => {
			let real = real!("clock_gettime": unsafe extern "C" fn(c_int, *mut Timespec) -> c_int);
			// SAFETY: the caller's arguments, as it passed them.
			unsafe { real(clock, out) }
		}
	}
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettimeofday(out: *mut Timeval, _zone: *mut c_void) -> c_int {
	if !out.is_null() {
		let ns = read(REALTIME);
		// SAFETY: the caller hands a timeval to write.
		unsafe {
			*out = Timeval {
				sec: (ns / NS) as i64,
				usec: (ns % NS / 1_000) as i64,
			}
		};
	}
	0
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn time(out: *mut i64) -> i64 {
	let sec = (read(REALTIME) / NS) as i64;
	if !out.is_null() {
		// SAFETY: the caller hands a time_t to write.
		unsafe { *out = sec };
	}
	sec
}

// Waits: each one that expires moves the clock by what it waited for.

/// Moves the clock when a wait of `timeout` milliseconds from `start` that returned `ready`
/// expired.
fn waited_ms(timeout: c_int, start: u64, ready: c_int) {
	if timeout > 0 && ready == 0 {
		expired(start, timeout as u64 * 1_000_000);
	}
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn epoll_wait(epfd: c_int, events: *mut c_void, max: c_int, timeout: c_int) -> c_int {
	let real = real!("epoll_wait": unsafe extern "C" fn(c_int, *mut c_void, c_int, c_int) -> c_int);
	#[cfg(test_shim)]
	test_shim::perturb();
	let start = start();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { real(epfd, events, max, timeout) };
	#[cfg(test_shim)]
	if timeout > 0 && ready == 0 {
		test_shim::denied(b"epoll_wait");
	}
	waited_ms(timeout, start, ready);
	ready
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn epoll_pwait(
	epfd: c_int,
	events: *mut c_void,
	max: c_int,
	timeout: c_int,
	mask: *const c_void,
) -> c_int {
	let real = real!("epoll_pwait": unsafe extern "C" fn(c_int, *mut c_void, c_int, c_int, *const c_void) -> c_int);
	#[cfg(test_shim)]
	test_shim::perturb();
	let start = start();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { real(epfd, events, max, timeout, mask) };
	#[cfg(test_shim)]
	if timeout > 0 && ready == 0 {
		test_shim::denied(b"epoll_pwait");
	}
	waited_ms(timeout, start, ready);
	ready
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poll(fds: *mut c_void, n: u64, timeout: c_int) -> c_int {
	let real = real!("poll": unsafe extern "C" fn(*mut c_void, u64, c_int) -> c_int);
	#[cfg(test_shim)]
	test_shim::perturb();
	let start = start();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { real(fds, n, timeout) };
	#[cfg(test_shim)]
	if timeout > 0 && ready == 0 {
		test_shim::denied(b"poll");
	}
	waited_ms(timeout, start, ready);
	ready
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanosleep(span: *const Timespec, rest: *mut Timespec) -> c_int {
	#[cfg(test_shim)]
	if unsafe { span.as_ref() }.is_some_and(Timespec::positive) {
		test_shim::denied(b"nanosleep");
	}
	let real = real!("nanosleep": unsafe extern "C" fn(*const Timespec, *mut Timespec) -> c_int);
	let start = start();
	// SAFETY: the caller's arguments, as it passed them.
	let slept = unsafe { real(span, rest) };
	if slept == 0 {
		// SAFETY: the kernel read it, so it is a timespec; read only now, so an unreadable one
		// fails the call with EFAULT as it would without this library.
		expired(start, unsafe { (*span).ns() }.unwrap_or(0));
	}
	slept
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_nanosleep(
	clock: c_int,
	flags: c_int,
	at: *const Timespec,
	rest: *mut Timespec,
) -> c_int {
	#[cfg(test_shim)]
	if unsafe { at.as_ref() }.is_some_and(|at| {
		if flags & TIMER_ABSTIME != 0 && let Some(base) = base(clock) {
			return ahead(base, at).is_some_and(|ns| ns > 0);
		}
		at.positive()
	}) {
		test_shim::denied(b"clock_nanosleep");
	}
	let real = real!("clock_nanosleep": unsafe extern "C" fn(c_int, c_int, *const Timespec, *mut Timespec) -> c_int);
	let Some(base) = base(clock).filter(|_| !at.is_null()) else {
		// SAFETY: the caller's arguments, as it passed them.
		return unsafe { real(clock, flags, at, rest) };
	};
	if flags & TIMER_ABSTIME == 0 {
		let start = start();
		// SAFETY: the caller's arguments, as it passed them.
		let slept = unsafe { real(clock, flags, at, rest) };
		if slept == 0 {
			// SAFETY: the kernel read it, so it is a timespec.
			expired(start, unsafe { (*at).ns() }.unwrap_or(0));
		}
		return slept;
	}
	// SAFETY: the caller hands a timespec to read.
	let at = unsafe { *at };
	let Some(ahead) = ahead(base, &at) else {
		// SAFETY: the caller's arguments, which the kernel refuses.
		return unsafe { real(clock, flags, &at, rest) };
	};
	// A span to sleep on the host's monotonic clock, which any clock's sleep can stand on.
	let span = Timespec::from_ns(ahead);
	// SAFETY: a timespec to read; an absolute sleep writes no remainder.
	let slept = unsafe { real(CLOCK_MONOTONIC, 0, &span, core::ptr::null_mut()) };
	if slept == 0 {
		reach(base, &at);
	}
	slept
}

/// An absolute deadline on `clock` moved onto the host's, with where `clock` starts here, or
/// `None` for a clock this library leaves the host's or a malformed deadline, which the real
/// call should take as it is.
fn deadline(clock: c_int, at: *const Timespec) -> Option<(u64, Timespec)> {
	let base = base(clock)?;
	if at.is_null() {
		return None;
	}
	// SAFETY: the caller hands a timespec to read.
	let ahead = ahead(base, unsafe { &*at })?;
	Some((base, host_deadline(clock, ahead)))
}

/// Perturbs contended and uncontended pthread locks in time-warp runs.
#[cfg(test_shim)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_lock(mutex: *mut c_void) -> c_int {
	test_shim::perturb();
	let lock = real!("pthread_mutex_lock": unsafe extern "C" fn(*mut c_void) -> c_int);
	// SAFETY: the caller's mutex goes directly to glibc.
	unsafe { lock(mutex) }
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_timedwait(cond: *mut c_void, mutex: *mut c_void, at: *const Timespec) -> c_int {
	#[cfg(test_shim)]
	test_shim::perturb();
	let real = real!("pthread_cond_timedwait" @ "GLIBC_2.3.2": unsafe extern "C" fn(*mut c_void, *mut c_void, *const Timespec) -> c_int);
	// A condition variable's clock is its attribute's, which the call does not say: tell them
	// apart by where this library starts each, decades apart.
	// SAFETY: when not null, the caller hands a timespec to read.
	let clock = match unsafe { at.as_ref() }.and_then(Timespec::ns) {
		Some(ns) if ns >= REALTIME / 2 => CLOCK_REALTIME,
		_ => CLOCK_MONOTONIC,
	};
	let Some((base, host)) = deadline(clock, at) else {
		// SAFETY: the caller's arguments, as it passed them.
		let woke = unsafe { real(cond, mutex, at) };
		#[cfg(test_shim)]
		if woke == ETIMEDOUT {
			test_shim::denied(b"pthread_cond_timedwait");
		}
		return woke;
	};
	// SAFETY: the caller's condition and mutex, with a deadline on the same clock.
	let woke = unsafe { real(cond, mutex, &host) };
	#[cfg(test_shim)]
	if woke == ETIMEDOUT {
		test_shim::denied(b"pthread_cond_timedwait");
	}
	if woke == ETIMEDOUT {
		// SAFETY: `at` was read above.
		reach(base, unsafe { &*at });
	}
	woke
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_clockwait(
	cond: *mut c_void,
	mutex: *mut c_void,
	clock: c_int,
	at: *const Timespec,
) -> c_int {
	#[cfg(test_shim)]
	test_shim::perturb();
	let real = real!("pthread_cond_clockwait": unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *const Timespec) -> c_int);
	let Some((base, host)) = deadline(clock, at) else {
		// SAFETY: the caller's arguments, as it passed them.
		let woke = unsafe { real(cond, mutex, clock, at) };
		#[cfg(test_shim)]
		if woke == ETIMEDOUT {
			test_shim::denied(b"pthread_cond_clockwait");
		}
		return woke;
	};
	// SAFETY: the caller's condition and mutex, with a deadline on the same clock.
	let woke = unsafe { real(cond, mutex, clock, &host) };
	#[cfg(test_shim)]
	if woke == ETIMEDOUT {
		test_shim::denied(b"pthread_cond_clockwait");
	}
	if woke == ETIMEDOUT {
		// SAFETY: `at` was read above.
		reach(base, unsafe { &*at });
	}
	woke
}

/// Runs `wait` with its absolute deadline `at`, on `clock`, moved onto the host's, and moves
/// this clock to `at` once `expired` says the wait timed out.
fn until<R>(clock: c_int, at: *const Timespec, wait: impl FnOnce(*const Timespec) -> R, expired: fn(&R) -> bool) -> R {
	let Some((base, host)) = deadline(clock, at) else {
		return wait(at);
	};
	let done = wait(&host);
	if expired(&done) {
		// SAFETY: `deadline` read `at`.
		reach(base, unsafe { &*at });
	}
	done
}

/// Whether a call that returns its error timed out.
fn returned_timeout(done: &c_int) -> bool {
	*done == ETIMEDOUT
}

/// Whether a call that sets `errno` timed out.
fn set_timeout<R: PartialEq + From<i8>>(done: &R) -> bool {
	*done == R::from(-1) && errno() == ETIMEDOUT
}

/// Defines glibc's waits whose deadline is absolute: `$clock` is the deadline's clock, a
/// parameter's or a fixed one's, and `$expired` how the call says it timed out.
#[cfg(not(threads))]
macro_rules! until {
	($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty, $clock:expr, $expired:expr;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($($arg: $ty,)* at: *const Timespec) -> $ret {
			let real = real!(fn $name: unsafe extern "C" fn($($ty,)* *const Timespec) -> $ret);
			// SAFETY: the caller's arguments, with the deadline on the same clock.
			until($clock, at, |at| {
				let done = unsafe { real($($arg,)* at) };
				#[cfg(test_shim)]
				if $expired(&done) {
					test_shim::denied(stringify!($name).as_bytes());
				}
				done
			}, $expired)
		}
	)*};
}

#[cfg(not(threads))]
until! {
	fn sem_timedwait(sem: *mut c_void) -> c_int, CLOCK_REALTIME, set_timeout;
	fn sem_clockwait(sem: *mut c_void, clock: c_int) -> c_int, clock, set_timeout;
	fn pthread_mutex_timedlock(mutex: *mut c_void) -> c_int, CLOCK_REALTIME, returned_timeout;
	fn pthread_mutex_clocklock(mutex: *mut c_void, clock: c_int) -> c_int, clock, returned_timeout;
	fn pthread_rwlock_timedrdlock(lock: *mut c_void) -> c_int, CLOCK_REALTIME, returned_timeout;
	fn pthread_rwlock_timedwrlock(lock: *mut c_void) -> c_int, CLOCK_REALTIME, returned_timeout;
	fn pthread_rwlock_clockrdlock(lock: *mut c_void, clock: c_int) -> c_int, clock, returned_timeout;
	fn pthread_rwlock_clockwrlock(lock: *mut c_void, clock: c_int) -> c_int, clock, returned_timeout;
	fn pthread_timedjoin_np(thread: u64, out: *mut *mut c_void) -> c_int, CLOCK_REALTIME, returned_timeout;
	fn pthread_clockjoin_np(thread: u64, out: *mut *mut c_void, clock: c_int) -> c_int, clock, returned_timeout;
	fn mq_timedsend(queue: c_int, msg: *const c_char, len: usize, priority: c_uint) -> c_int, CLOCK_REALTIME, set_timeout;
	fn mq_timedreceive(queue: c_int, msg: *mut c_char, len: usize, priority: *mut c_uint) -> isize, CLOCK_REALTIME, set_timeout;
}

/// Whether `new` arms a timer at an absolute deadline, which the kernel reads on the host's
/// clock; translating one would mean tracking each timer's clock, and no benchmark has needed it.
/// A malformed setting is not, so the real call refuses it with `EINVAL` as it would without
/// this library.
fn absolute(flags: c_int, new: *const Itimerspec) -> bool {
	// The kernel's own check, field by field: any seconds it takes, however many nanoseconds
	// they would make.
	let valid = |at: &Timespec| at.sec >= 0 && (0..NS as i64).contains(&at.nsec);
	// SAFETY: when not null, the caller hands a setting to read.
	flags & TIMER_ABSTIME != 0
		&& unsafe { new.as_ref() }
			.is_some_and(|new| valid(&new.interval) && valid(&new.value) && (new.value.sec != 0 || new.value.nsec != 0))
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timerfd_settime(
	fd: c_int,
	flags: c_int,
	new: *const Itimerspec,
	old: *mut Itimerspec,
) -> c_int {
	#[cfg(test_shim)]
	if unsafe { new.as_ref() }.is_some_and(|timer| timer.value.positive()) {
		test_shim::denied(b"timerfd_settime");
	}
	if absolute(flags, new) {
		refuse(
			b"swole preload: timerfd_settime with TFD_TIMER_ABSTIME is unsupported: arm the timer relative to now\n\0",
		);
	}
	let real =
		real!("timerfd_settime": unsafe extern "C" fn(c_int, c_int, *const Itimerspec, *mut Itimerspec) -> c_int);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real(fd, flags, new, old) }
}

#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timer_settime(
	timer: *mut c_void,
	flags: c_int,
	new: *const Itimerspec,
	old: *mut Itimerspec,
) -> c_int {
	#[cfg(test_shim)]
	if unsafe { new.as_ref() }.is_some_and(|timer| timer.value.positive()) {
		test_shim::denied(b"timer_settime");
	}
	if absolute(flags, new) {
		refuse(b"swole preload: timer_settime with TIMER_ABSTIME is unsupported: arm the timer relative to now\n\0");
	}
	let real = real!("timer_settime" @ "GLIBC_2.3.3": unsafe extern "C" fn(*mut c_void, c_int, *const Itimerspec, *mut Itimerspec) -> c_int);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real(timer, flags, new, old) }
}

type Syscall = unsafe extern "C" fn(c_long, ...) -> c_long;

/// glibc's `syscall`, through which the `getrandom` crate's 0.2 releases read randomness and
/// std waits on a futex. On x86_64 a variadic call passes its first six arguments as a call with
/// six fixed ones does, so this reads them all, as glibc's own does.
#[cfg(not(threads))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn syscall(
	n: c_long,
	a: c_long,
	b: c_long,
	c: c_long,
	d: c_long,
	e: c_long,
	f: c_long,
) -> c_long {
	let real = real!("syscall": Syscall);
	#[cfg(test_shim)]
	if n == SYS_FUTEX {
		test_shim::perturb();
	}
	match n {
		#[cfg(test_shim)]
		n if test_shim::intercepts(n) => unsafe { test_shim::syscall(real, n, a, b, c, d, e, f) },
		// SAFETY: the caller's arguments, as getrandom takes them.
		SYS_GETRANDOM => (unsafe { getrandom(a as *mut c_void, b as usize, c as c_uint) }) as c_long,
		// SAFETY: the caller's arguments, as clock_gettime takes them.
		SYS_CLOCK_GETTIME => (unsafe { clock_gettime(a as c_int, b as *mut Timespec) }) as c_long,
		SYS_FUTEX if d != 0 => {
			// SAFETY: the caller's arguments, as the futex call takes them.
			let result = unsafe { futex(real, a, b, c, d as *const Timespec, e, f) };
			#[cfg(test_shim)]
			if matches!(
				b & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME),
				FUTEX_WAIT | FUTEX_WAIT_BITSET | FUTEX_WAIT_REQUEUE_PI
			) && set_timeout(&result)
			{
				test_shim::denied(b"SYS_FUTEX");
			}
			result
		}
		// SAFETY: the caller's arguments, as it passed them.
		_ => unsafe { real(n, a, b, c, d, e, f) },
	}
}

/// A futex call with a timeout: a wait's deadline moves onto the host's clock, and a wait that
/// expires moves this one.
unsafe fn futex(
	real: Syscall,
	addr: c_long,
	op: c_long,
	val: c_long,
	at: *const Timespec,
	e: c_long,
	f: c_long,
) -> c_long {
	let cmd = op & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
	// SAFETY: the caller's arguments, as it passed them.
	let pass_through = || unsafe { real(SYS_FUTEX, addr, op, val, at as c_long, e, f) };
	// Both commands take an absolute deadline; pass the original operation to the kernel.
	#[cfg(test_shim)]
	let cmd = if cmd == FUTEX_WAIT_REQUEUE_PI {
		FUTEX_WAIT_BITSET
	} else {
		cmd
	};
	match cmd {
		FUTEX_WAIT => {
			let start = start();
			let woke = pass_through();
			if woke == -1 && errno() == ETIMEDOUT {
				// SAFETY: the kernel read the timeout, so it is a timespec; read only now, so an
				// unreadable one fails the call with EFAULT as it would without this library.
				expired(start, unsafe { (*at).ns() }.unwrap_or(0));
			}
			woke
		}
		FUTEX_WAIT_BITSET => {
			let (clock, base) = if op & FUTEX_CLOCK_REALTIME != 0 {
				(CLOCK_REALTIME, REALTIME)
			} else {
				(CLOCK_MONOTONIC, MONOTONIC)
			};
			// SAFETY: a wait's timeout is a timespec to read.
			let at = unsafe { &*at };
			let Some(ahead) = ahead(base, at) else {
				return pass_through();
			};
			let host = host_deadline(clock, ahead);
			// SAFETY: the caller's arguments, with the deadline on the host's clock.
			let woke = unsafe { real(SYS_FUTEX, addr, op, val, &host as *const Timespec as c_long, e, f) };
			if woke == -1 && errno() == ETIMEDOUT {
				reach(base, at);
			}
			woke
		}
		_ => pass_through(),
	}
}

// Threads: how many the process has started, which the harness reads around each case's call,
// so a thread the call starts and joins, gone by the call's end, still marks the case as one
// other threads ran beside.

static STARTED: AtomicU64 = AtomicU64::new(0);

/// How many threads `pthread_create` has started in this process.
#[unsafe(no_mangle)]
pub extern "C" fn swole_threads_started() -> u64 {
	STARTED.load(Relaxed)
}

/// glibc's `pthread_create`.
type Create =
	unsafe extern "C" fn(*mut u64, *const c_void, extern "C" fn(*mut c_void) -> *mut c_void, *mut c_void) -> c_int;

/// glibc's `pthread_create`, found once, as the library loads: a first lookup inside a count, by
/// the first thread a benchmark starts, would count `dlsym`'s own work.
fn create() -> Create {
	real!("pthread_create": Create)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_create(
	thread: *mut u64,
	attr: *const c_void,
	start: extern "C" fn(*mut c_void) -> *mut c_void,
	arg: *mut c_void,
) -> c_int {
	// SAFETY: the caller's arguments, passed on.
	let made = unsafe { create()(thread, attr, start, arg) };
	if made == 0 {
		STARTED.fetch_add(1, Relaxed);
	}
	made
}

/// glibc's C11 `thrd_create`, which calls internal `__pthread_create` directly and bypasses the
/// interposed `pthread_create`.
type ThrdCreate = unsafe extern "C" fn(*mut u64, extern "C" fn(*mut c_void) -> c_int, *mut c_void) -> c_int;

/// Finds `thrd_create` once at load time (returning `None` on a libc that lacks C11 threads).
fn thrd_create_real() -> Option<ThrdCreate> {
	static FOUND: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
	// Sentinel indicating lookup already ran and found no symbol.
	let missing = 1usize as *mut c_void;
	let mut found = FOUND.load(Relaxed);
	if found.is_null() {
		// SAFETY: the name is NUL-terminated, and RTLD_NEXT is a handle dlsym takes.
		let sym = unsafe { dlsym(RTLD_NEXT, c"thrd_create".as_ptr()) };
		found = if sym.is_null() { missing } else { sym };
		FOUND.store(found, Relaxed);
	}
	if found == missing {
		None
	} else {
		// SAFETY: glibc's `thrd_create` has this signature.
		Some(unsafe { core::mem::transmute::<*mut c_void, ThrdCreate>(found) })
	}
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn thrd_create(
	thr: *mut u64,
	func: extern "C" fn(*mut c_void) -> c_int,
	arg: *mut c_void,
) -> c_int {
	let Some(real) = thrd_create_real() else {
		// SAFETY: abort takes nothing and never returns.
		unsafe { abort() }
	};
	// SAFETY: the caller's arguments, passed on.
	let made = unsafe { real(thr, func, arg) };
	// C11 `thrd_success` is 0.
	if made == 0 {
		STARTED.fetch_add(1, Relaxed);
	}
	made
}

// What the process reads of its host, for every library that pins its clock and randomness.
#[cfg(not(any(threads, test_shim)))]
mod trace;

// The clock and randomness instructions swole patches out of an executable it runs under Valgrind.
#[cfg(all(target_arch = "x86_64", not(any(threads, test_shim))))]
mod emulate;

// Heap allocations: built with `--cfg heap`, the library also counts the allocations the process
// makes while the harness's meter has it count, for swole's allocation pass alone, so no other
// pass carries these hooks' instructions.
#[cfg(heap)]
mod allocs;

#[cfg(heap)]
mod heap {
	use core::cell::UnsafeCell;
	use core::ffi::{c_int, c_void};
	use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering::*};

	use super::allocs::{allocated, freed, resized, resizing};
	use super::{RTLD_NEXT, abort, dlsym, refuse};

	type Malloc = unsafe extern "C" fn(usize) -> *mut c_void;
	type Free = unsafe extern "C" fn(*mut c_void);
	type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
	type Realloc = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
	type PosixMemalign = unsafe extern "C" fn(*mut *mut c_void, usize, usize) -> c_int;
	/// `aligned_alloc` and `memalign`: an alignment, then a size.
	type Aligned = unsafe extern "C" fn(usize, usize) -> *mut c_void;

	/// The allocator's functions after this library's: glibc's, or another preload's.
	struct Real {
		malloc: Malloc,
		free: Free,
		calloc: Calloc,
		realloc: Realloc,
		posix_memalign: PosixMemalign,
		aligned_alloc: Aligned,
		memalign: Aligned,
		valloc: Malloc,
		pvalloc: Malloc,
	}

	/// Whether [`REAL`] is unfound, being found, or found.
	static STATE: AtomicU8 = AtomicU8::new(0);
	const UNFOUND: u8 = 0;
	const FINDING: u8 = 1;
	const FOUND: u8 = 2;

	struct Shared<T>(UnsafeCell<T>);

	// SAFETY: each user synchronizes its access: REAL is written once before STATE says FOUND, and
	// the arena's blocks are each bumped apart.
	unsafe impl<T> Sync for Shared<T> {}

	static REAL: Shared<Option<Real>> = Shared(UnsafeCell::new(None));

	/// Finds `name`, NUL-terminated, after this library, or aborts.
	fn find(name: &[u8]) -> *mut c_void {
		// SAFETY: the name is NUL-terminated, and RTLD_NEXT is a handle dlsym takes.
		let found = unsafe { dlsym(RTLD_NEXT, name.as_ptr().cast()) };
		if found.is_null() {
			refuse(b"swole preload: the allocator after this library lacks a function it interposes\n\0");
		}
		found
	}

	/// The allocator's functions, or `None` while they are being found: `dlsym` may allocate,
	/// which [`bootstrap`] then serves.
	fn real() -> Option<&'static Real> {
		if STATE.load(Acquire) != FOUND {
			if STATE.compare_exchange(UNFOUND, FINDING, Acquire, Acquire).is_err() {
				// Found already by another thread, or being found by this one, under `dlsym`.
				if STATE.load(Acquire) != FOUND {
					return None;
				}
			}
			macro_rules! find {
				($name:literal) => {
					// SAFETY: glibc's function of this name has this type.
					unsafe { core::mem::transmute(find(concat!($name, "\0").as_bytes())) }
				};
			}
			let real = Real {
				malloc: find!("malloc"),
				free: find!("free"),
				calloc: find!("calloc"),
				realloc: find!("realloc"),
				posix_memalign: find!("posix_memalign"),
				aligned_alloc: find!("aligned_alloc"),
				memalign: find!("memalign"),
				valloc: find!("valloc"),
				pvalloc: find!("pvalloc"),
			};
			// SAFETY: only this thread writes it, before STATE says FOUND.
			unsafe { *REAL.0.get() = Some(real) };
			STATE.store(FOUND, Release);
		}
		// SAFETY: written once, before STATE turned FOUND.
		unsafe { (*REAL.0.get()).as_ref() }
	}

	// What `dlsym` allocates while the allocator is being found: a bump arena never freed, each
	// block after a header holding its size, for a `realloc` that moves it out.

	const ARENA: usize = 64 * 1024;
	const HEADER: usize = 16;

	#[repr(align(16))]
	#[expect(dead_code, reason = "its bytes are reached through a pointer, never as a field")]
	struct Arena([u8; ARENA]);

	static BOOT: Shared<Arena> = Shared(UnsafeCell::new(Arena([0; ARENA])));
	static BOOTED: AtomicUsize = AtomicUsize::new(0);

	fn bootstrap(size: usize) -> *mut c_void {
		let need = HEADER + size.div_ceil(HEADER) * HEADER;
		let at = BOOTED.fetch_add(need, Relaxed);
		if at + need > ARENA {
			refuse(b"swole preload: the allocator's lookup allocated more than its bootstrap arena holds\n\0");
		}
		// SAFETY: `at..at + need` is this call's own range of the arena, which starts zeroed.
		unsafe {
			let block = BOOT.0.get().cast::<u8>().add(at);
			block.cast::<usize>().write(size);
			block.add(HEADER).cast()
		}
	}

	/// The size of a block of the arena, or `None` for a pointer elsewhere.
	fn booted(ptr: *mut c_void) -> Option<usize> {
		let start = BOOT.0.get() as usize;
		let at = ptr as usize;
		// SAFETY: a block of the arena follows its header.
		(start + HEADER..start + ARENA)
			.contains(&at)
			.then(|| unsafe { ptr.cast::<u8>().sub(HEADER).cast::<usize>().read() })
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
		let Some(real) = real() else {
			return bootstrap(size);
		};
		// SAFETY: the caller's argument, as it passed it.
		let ptr = unsafe { (real.malloc)(size) };
		allocated(ptr, size);
		ptr
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
		let Some(total) = n.checked_mul(size) else {
			// The real call refuses it as it would without this library.
			return match real() {
				// SAFETY: the caller's arguments, as it passed them.
				Some(real) => unsafe { (real.calloc)(n, size) },
				None => core::ptr::null_mut(),
			};
		};
		let Some(real) = real() else {
			// The arena starts zeroed and never reuses a block.
			return bootstrap(total);
		};
		// SAFETY: the caller's arguments, as it passed them.
		let ptr = unsafe { (real.calloc)(n, size) };
		allocated(ptr, total);
		ptr
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn free(ptr: *mut c_void) {
		if booted(ptr).is_some() {
			return;
		}
		let Some(real) = real() else {
			// A block from before the allocator was found, as the loader's own, which is leaked
			// rather than handed to an allocator that never made it.
			return;
		};
		freed(ptr);
		// SAFETY: the caller's argument, as it passed it.
		unsafe { (real.free)(ptr) }
	}

	/// A `realloc` counts as freeing the old block and allocating the new, as Rust's
	/// `GlobalAlloc::realloc` replaces one layout with another.
	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
		let Some(real) = real() else {
			let moved = bootstrap(size);
			if let Some(old) = booted(ptr) {
				// SAFETY: both are the arena's, `moved` new and at least `size` long.
				unsafe { core::ptr::copy_nonoverlapping(ptr.cast::<u8>(), moved.cast::<u8>(), old.min(size)) };
			}
			return moved;
		};
		if let Some(old) = booted(ptr) {
			// SAFETY: the caller's size, as it passed it.
			let moved = unsafe { malloc(size) };
			if !moved.is_null() {
				// SAFETY: `moved` holds `size` bytes, and the arena's block `old`.
				unsafe { core::ptr::copy_nonoverlapping(ptr.cast::<u8>(), moved.cast::<u8>(), old.min(size)) };
			}
			return moved;
		}
		// Out of the table first, since once the allocator frees it another thread may take its
		// address, but live until the call returns.
		let old = resizing(ptr);
		// SAFETY: the caller's arguments, as it passed them.
		let moved = unsafe { (real.realloc)(ptr, size) };
		// glibc frees a block resized to nothing, returning null; a failed resize leaves the block
		// as it was.
		resized(ptr, old, !moved.is_null() || size == 0, moved, size);
		moved
	}

	/// glibc's `reallocarray`, which calls its own `realloc` past this library's.
	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn reallocarray(ptr: *mut c_void, n: usize, size: usize) -> *mut c_void {
		let Some(total) = n.checked_mul(size) else {
			super::set_errno(12);
			return core::ptr::null_mut();
		};
		// SAFETY: the caller's block and the size it asked for.
		unsafe { realloc(ptr, total) }
	}

	#[unsafe(no_mangle)]
	pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> c_int {
		let Some(real) = real() else {
			// SAFETY: abort takes nothing and never returns: the lookup asks for no alignment.
			unsafe { abort() }
		};
		// SAFETY: the caller's arguments, as it passed them.
		let failed = unsafe { (real.posix_memalign)(out, align, size) };
		if failed == 0 {
			// SAFETY: the call succeeded, so it wrote the block's address to `out`.
			allocated(unsafe { *out }, size);
		}
		failed
	}

	/// Defines the allocating functions that take an alignment, or a page's, and a size.
	macro_rules! aligned {
		($($name:ident($($arg:ident: $ty:ty),*) => $size:ident;)*) => {$(
			#[unsafe(no_mangle)]
			pub unsafe extern "C" fn $name($($arg: $ty),*) -> *mut c_void {
				let Some(real) = real() else {
					// SAFETY: abort takes nothing and never returns: the lookup asks for no alignment.
					unsafe { abort() }
				};
				// SAFETY: the caller's arguments, as it passed them.
				let ptr = unsafe { (real.$name)($($arg),*) };
				allocated(ptr, $size);
				ptr
			}
		)*};
	}

	aligned! {
		aligned_alloc(align: usize, size: usize) => size;
		memalign(align: usize, size: usize) => size;
		valloc(size: usize) => size;
		pvalloc(size: usize) => size;
	}
}
