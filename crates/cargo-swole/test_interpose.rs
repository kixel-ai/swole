//! The library `swole test` inserts into a native macOS test process with
//! `DYLD_INSERT_LIBRARIES`, as `test-preload.so` is preloaded on Linux: randomness comes from a
//! SplitMix64 stream, time from a virtual clock that starts at the same instant in every process
//! and advances only as the process reads it, and a sleep, or a timed wait that expires, aborts
//! the process, naming the call, since its outcome would follow the host's clock.
//!
//! It interposes libSystem through dyld's `__interpose` section, as interpose.rs does for
//! `bench`'s allocation pass, which redirects every other image's calls, while this library's own
//! calls reach the originals. `mach_absolute_time` and `mach_continuous_time` stay the host's:
//! libdispatch derives the kernel deadlines of its own timed waits from them, which a virtual
//! reading would move; std's `Instant` reads `clock_gettime`. A `dispatch_walltime` deadline is
//! built from the virtual wall clock, which lies behind the host's, so a wait on one expires at
//! once and aborts.
//!
//! The clock and the stream repeat preload.rs's, whose bytes enter `sim`'s fingerprint and so
//! cannot share code with this one.

#![no_std]

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const NS: u64 = 1_000_000_000;

/// How far each read moves the clock: forward, so a loop waiting for time to pass ends.
const TICK: u64 = 1_000;

/// Where the monotonic clocks start: a day, as a host's uptime, so code subtracting a span from
/// the first instant it reads does not underflow.
const MONOTONIC: u64 = 86_400 * NS;

/// Where the wall clock starts: 2026-01-01T00:00:00Z.
const REALTIME: u64 = 1_767_225_600 * NS;

/// The stream's seed, preload.rs's.
const SEED: u64 = 0x7275_7374_3262_656e;

/// Keeps the scheduler's draws from repeating the clock's under one seed.
const PERTURB_SALT: u64 = 0xd1b5_4a32_d192_ed03;

// <time.h>'s clocks on Darwin.
const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC_RAW: c_int = 4;
const CLOCK_MONOTONIC_RAW_APPROX: c_int = 5;
const CLOCK_MONOTONIC: c_int = 6;
const CLOCK_UPTIME_RAW: c_int = 8;
const CLOCK_UPTIME_RAW_APPROX: c_int = 9;
const CLOCK_PROCESS_CPUTIME_ID: c_int = 12;
const CLOCK_THREAD_CPUTIME_ID: c_int = 16;

const EIO: c_int = 5;
const EFAULT: c_int = 14;
const ETIMEDOUT: c_int = 60;

/// `kevent64`'s flag to return at once, whatever the timeout.
const KEVENT_FLAG_IMMEDIATE: c_uint = 1;

/// libdispatch's timeouts that never wait and that never expire.
const DISPATCH_TIME_NOW: u64 = 0;
const DISPATCH_TIME_FOREVER: u64 = !0;

/// CommonCrypto's status for a null buffer.
const CC_PARAM_ERROR: i32 = -4300;

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
	sec: i64,
	nsec: i64,
}

impl Timespec {
	fn from_ns(ns: u64) -> Self {
		Self {
			sec: (ns / NS) as i64,
			nsec: (ns % NS) as i64,
		}
	}

	/// Nanoseconds, or `None` for a time before the epoch or out of range, which the real call
	/// then refuses as it would without this library.
	fn ns(&self) -> Option<u64> {
		if self.sec < 0 || !(0..NS as i64).contains(&self.nsec) {
			return None;
		}
		(self.sec as u64).checked_mul(NS)?.checked_add(self.nsec as u64)
	}

	fn positive(&self) -> bool {
		self.ns().is_some_and(|ns| ns > 0)
	}
}

/// Darwin's `struct timeval`, whose microseconds are 32 bits.
#[repr(C)]
struct Timeval {
	sec: i64,
	usec: i32,
}

// libSystem's, which a `no_std` library links by name.
#[link(name = "System")]
unsafe extern "C" {
	fn abort() -> !;
	fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
	fn close(fd: c_int) -> c_int;
	fn getenv(name: *const c_char) -> *const c_char;
	fn unsetenv(name: *const c_char) -> c_int;
	fn sched_yield() -> c_int;
	fn __error() -> *mut c_int;

	// What this library interposes.
	fn getentropy(buf: *mut c_void, len: usize) -> c_int;
	fn arc4random() -> u32;
	fn arc4random_buf(buf: *mut c_void, len: usize);
	fn arc4random_uniform(bound: u32) -> u32;
	fn CCRandomGenerateBytes(bytes: *mut c_void, count: usize) -> i32;
	fn clock_gettime(clock: c_int, out: *mut Timespec) -> c_int;
	fn clock_gettime_nsec_np(clock: c_int) -> u64;
	fn gettimeofday(out: *mut Timeval, zone: *mut c_void) -> c_int;
	fn time(out: *mut i64) -> i64;
	fn nanosleep(span: *const Timespec, rest: *mut Timespec) -> c_int;
	fn poll(fds: *mut c_void, n: c_uint, timeout: c_int) -> c_int;
	fn kevent(
		kq: c_int,
		changes: *const c_void,
		nchanges: c_int,
		events: *mut c_void,
		nevents: c_int,
		timeout: *const Timespec,
	) -> c_int;
	fn kevent64(
		kq: c_int,
		changes: *const c_void,
		nchanges: c_int,
		events: *mut c_void,
		nevents: c_int,
		flags: c_uint,
		timeout: *const Timespec,
	) -> c_int;
	fn pthread_mutex_lock(mutex: *mut c_void) -> c_int;
	fn pthread_cond_timedwait(cond: *mut c_void, mutex: *mut c_void, at: *const Timespec) -> c_int;
	fn pthread_cond_timedwait_relative_np(cond: *mut c_void, mutex: *mut c_void, span: *const Timespec) -> c_int;
	fn dispatch_semaphore_wait(semaphore: *mut c_void, timeout: u64) -> isize;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	// SAFETY: abort takes nothing and never returns.
	unsafe { abort() }
}

fn log(line: &[u8]) {
	// SAFETY: stderr reads exactly these bytes.
	unsafe { write(2, line.as_ptr().cast(), line.len()) };
}

/// Writes `line` to stderr, then aborts the process, so the test fails rather than pass on what
/// it could not keep.
fn refuse(line: &[u8]) -> ! {
	log(line);
	// SAFETY: abort takes nothing and never returns.
	unsafe { abort() }
}

fn denied(call: &[u8]) -> ! {
	log(b"swole test: ");
	log(call);
	refuse(b" waited on real time: pause the test clock or pass --real-time\n");
}

fn set_errno(err: c_int) {
	// SAFETY: libSystem's errno location is this thread's, always valid.
	unsafe { *__error() = err }
}

// Start-up: the runner's witness, the stream's seed, and the time warp's.

static WARP: AtomicBool = AtomicBool::new(false);
/// The clock's and the scheduler's draws advance separate counters, so how often threads contend
/// on a lock never changes the steps the clock takes.
static TICK_STEP: AtomicU64 = AtomicU64::new(0);
static PERTURB_STEP: AtomicU64 = AtomicU64::new(0);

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

fn var(name: &core::ffi::CStr) -> Option<&'static [u8]> {
	// SAFETY: the name is a C string, and the environment is stable during initialization.
	let value = unsafe { getenv(name.as_ptr()) };
	// SAFETY: as above; the initial environment's strings are never freed.
	(!value.is_null()).then(|| unsafe { core::ffi::CStr::from_ptr(value) }.to_bytes())
}

fn seed(name: &core::ffi::CStr) -> Option<u64> {
	var(name).map(|bytes| decimal(bytes).unwrap_or_else(|| refuse(b"swole test: invalid preload seed\n")))
}

extern "C" fn init() {
	// Only the initial exec inherits the witness. Child execs inherit the library, while the
	// descriptor number can then belong to something else.
	if let Some(witness) = var(c"SWOLE_TEST_LOADED_FD") {
		let Some(fd) = decimal(witness).and_then(|n| c_int::try_from(n).ok()) else {
			refuse(b"swole test: invalid preload witness\n");
		};
		// SAFETY: the runner passed this descriptor, open for writing, to this process alone.
		unsafe {
			if unsetenv(c"SWOLE_TEST_LOADED_FD".as_ptr()) != 0
				|| write(fd, b"1".as_ptr().cast(), 1) != 1
				|| close(fd) != 0
			{
				refuse(b"swole test: cannot confirm preload loaded\n");
			}
		}
	}
	if let Some(seed) = seed(c"SWOLE_TEST_SEED") {
		DRAWN.store(seed, Relaxed);
	}
	if let Some(seed) = seed(c"SWOLE_TEST_WARP") {
		TICK_STEP.store(seed, Relaxed);
		PERTURB_STEP.store(seed ^ PERTURB_SALT, Relaxed);
		WARP.store(true, Relaxed);
	}
}

#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static INIT: extern "C" fn() = init;

fn draw(step: &AtomicU64) -> u64 {
	let mut z = step.fetch_add(0x9e37_79b9_7f4a_7c15, Relaxed);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// Yields, in a time-warp run, at a quarter of the points threads meet, so each seed tries
/// another interleaving.
fn perturb() {
	if WARP.load(Relaxed) && draw(&PERTURB_STEP) & 3 == 0 {
		// SAFETY: takes nothing.
		unsafe { sched_yield() };
	}
}

// Randomness: word n of the stream is SplitMix64's nth output from SEED, so threads drawing at
// once each take words of their own.

static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Writes the stream's next `len` bytes to `buf`.
///
/// # Safety
///
/// `buf` holds `len` writable bytes.
unsafe fn fill(buf: *mut u8, len: usize) {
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

fn word() -> u32 {
	let mut word = [0u8; 4];
	// SAFETY: four writable bytes.
	unsafe { fill(word.as_mut_ptr(), word.len()) };
	u32::from_le_bytes(word)
}

unsafe extern "C" fn fixed_getentropy(buf: *mut c_void, len: usize) -> c_int {
	if len > 256 {
		set_errno(EIO);
		return -1;
	}
	if buf.is_null() && len > 0 {
		set_errno(EFAULT);
		return -1;
	}
	// SAFETY: the caller hands `len` writable bytes.
	unsafe { fill(buf.cast(), len) };
	0
}

unsafe extern "C" fn fixed_arc4random_buf(buf: *mut c_void, len: usize) {
	// SAFETY: the caller hands `len` writable bytes.
	unsafe { fill(buf.cast(), len) }
}

extern "C" fn fixed_arc4random() -> u32 {
	word()
}

/// A uniform draw below `bound`, rejecting the words that would bias it, as libSystem's does.
extern "C" fn fixed_arc4random_uniform(bound: u32) -> u32 {
	if bound < 2 {
		return 0;
	}
	let floor = bound.wrapping_neg() % bound;
	loop {
		let word = word();
		if word >= floor {
			return word % bound;
		}
	}
}

/// What std's `HashMap` seeds from.
unsafe extern "C" fn fixed_cc_random(bytes: *mut c_void, count: usize) -> i32 {
	if bytes.is_null() && count > 0 {
		return CC_PARAM_ERROR;
	}
	// SAFETY: the caller hands `count` writable bytes.
	unsafe { fill(bytes.cast(), count) };
	0
}

// Time: one count of nanoseconds since the process started, shared by every clock.

static ELAPSED: AtomicU64 = AtomicU64::new(0);

/// Where `clock` starts, or `None` for one this library leaves the host's.
fn base(clock: c_int) -> Option<u64> {
	match clock {
		CLOCK_REALTIME => Some(REALTIME),
		CLOCK_MONOTONIC
		| CLOCK_MONOTONIC_RAW
		| CLOCK_MONOTONIC_RAW_APPROX
		| CLOCK_UPTIME_RAW
		| CLOCK_UPTIME_RAW_APPROX => Some(MONOTONIC),
		CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID => Some(0),
		_ => None,
	}
}

/// Reads the clock that starts at `base`, moving it forward a tick, or a seeded step in a
/// time-warp run.
fn read(base: u64) -> u64 {
	let tick = if WARP.load(Relaxed) {
		1 + draw(&TICK_STEP) % (2 * TICK)
	} else {
		TICK
	};
	base + ELAPSED.fetch_add(tick, Relaxed) + tick
}

unsafe extern "C" fn fixed_clock_gettime(clock: c_int, out: *mut Timespec) -> c_int {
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
		// SAFETY: the caller's arguments, as it passed them.
		None => unsafe { clock_gettime(clock, out) },
	}
}

unsafe extern "C" fn fixed_clock_gettime_nsec_np(clock: c_int) -> u64 {
	match base(clock) {
		Some(base) => read(base),
		// SAFETY: the caller's argument, as it passed it.
		None => unsafe { clock_gettime_nsec_np(clock) },
	}
}

unsafe extern "C" fn fixed_gettimeofday(out: *mut Timeval, zone: *mut c_void) -> c_int {
	if !zone.is_null() {
		// SAFETY: the caller hands a struct timezone, two ints, to write: UTC, no DST.
		unsafe { *zone.cast::<[c_int; 2]>() = [0, 0] };
	}
	if !out.is_null() {
		let ns = read(REALTIME);
		// SAFETY: the caller hands a timeval to write.
		unsafe {
			*out = Timeval {
				sec: (ns / NS) as i64,
				usec: (ns % NS / 1_000) as i32,
			}
		};
	}
	0
}

unsafe extern "C" fn fixed_time(out: *mut i64) -> i64 {
	let sec = (read(REALTIME) / NS) as i64;
	if !out.is_null() {
		// SAFETY: the caller hands a time_t to write.
		unsafe { *out = sec };
	}
	sec
}

// Waits: a sleep aborts at once, and a timed wait aborts once it expires, so a wait that a
// ready event or another thread ends in time passes.

unsafe extern "C" fn strict_nanosleep(span: *const Timespec, rest: *mut Timespec) -> c_int {
	// SAFETY: when not null, the caller hands a timespec to read.
	if unsafe { span.as_ref() }.is_some_and(Timespec::positive) {
		denied(b"nanosleep");
	}
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { nanosleep(span, rest) }
}

unsafe extern "C" fn strict_poll(fds: *mut c_void, n: c_uint, timeout: c_int) -> c_int {
	perturb();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { poll(fds, n, timeout) };
	if timeout > 0 && ready == 0 {
		denied(b"poll");
	}
	ready
}

/// Whether a `kevent` call that returned `ready` waited out `timeout`: one that only registers
/// changes, with no room for events, returns at once whatever its timeout.
///
/// # Safety
///
/// `timeout` is a timespec or null.
unsafe fn kevent_expired(nevents: c_int, timeout: *const Timespec, ready: c_int) -> bool {
	// SAFETY: as the caller's.
	ready == 0 && nevents > 0 && unsafe { timeout.as_ref() }.is_some_and(Timespec::positive)
}

unsafe extern "C" fn strict_kevent(
	kq: c_int,
	changes: *const c_void,
	nchanges: c_int,
	events: *mut c_void,
	nevents: c_int,
	timeout: *const Timespec,
) -> c_int {
	perturb();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { kevent(kq, changes, nchanges, events, nevents, timeout) };
	// SAFETY: the kernel read the timeout, so it is a timespec or null.
	if unsafe { kevent_expired(nevents, timeout, ready) } {
		denied(b"kevent");
	}
	ready
}

unsafe extern "C" fn strict_kevent64(
	kq: c_int,
	changes: *const c_void,
	nchanges: c_int,
	events: *mut c_void,
	nevents: c_int,
	flags: c_uint,
	timeout: *const Timespec,
) -> c_int {
	perturb();
	// SAFETY: the caller's arguments, as it passed them.
	let ready = unsafe { kevent64(kq, changes, nchanges, events, nevents, flags, timeout) };
	// SAFETY: the kernel read the timeout, so it is a timespec or null.
	if flags & KEVENT_FLAG_IMMEDIATE == 0 && unsafe { kevent_expired(nevents, timeout, ready) } {
		denied(b"kevent64");
	}
	ready
}

unsafe extern "C" fn perturbed_mutex_lock(mutex: *mut c_void) -> c_int {
	perturb();
	// SAFETY: the caller's mutex goes directly to libSystem.
	unsafe { pthread_mutex_lock(mutex) }
}

/// A condition variable's deadline is on the wall clock, which this library starts in the past,
/// so the wait runs for what remains of it on this clock, relative to now, as the host measures.
unsafe extern "C" fn strict_cond_timedwait(cond: *mut c_void, mutex: *mut c_void, at: *const Timespec) -> c_int {
	perturb();
	// SAFETY: when not null, the caller hands a timespec to read.
	let woke = match unsafe { at.as_ref() }.and_then(Timespec::ns) {
		Some(deadline) => {
			let span = Timespec::from_ns(deadline.saturating_sub(REALTIME + ELAPSED.load(Relaxed)));
			// SAFETY: the caller's condition and mutex, with the wait's remaining span.
			unsafe { pthread_cond_timedwait_relative_np(cond, mutex, &span) }
		}
		// SAFETY: the caller's arguments, which the real call refuses or finds already past.
		None => unsafe { pthread_cond_timedwait(cond, mutex, at) },
	};
	if woke == ETIMEDOUT {
		denied(b"pthread_cond_timedwait");
	}
	woke
}

/// What std's `Condvar::wait_timeout` calls.
unsafe extern "C" fn strict_cond_timedwait_relative(
	cond: *mut c_void,
	mutex: *mut c_void,
	span: *const Timespec,
) -> c_int {
	perturb();
	// SAFETY: the caller's arguments, as it passed them.
	let woke = unsafe { pthread_cond_timedwait_relative_np(cond, mutex, span) };
	if woke == ETIMEDOUT {
		denied(b"pthread_cond_timedwait_relative_np");
	}
	woke
}

/// What std's `thread::park_timeout`, and so `mpsc`'s `recv_timeout`, waits on.
unsafe extern "C" fn strict_semaphore_wait(semaphore: *mut c_void, timeout: u64) -> isize {
	perturb();
	// SAFETY: the caller's arguments, as it passed them.
	let woke = unsafe { dispatch_semaphore_wait(semaphore, timeout) };
	if woke != 0 && timeout != DISPATCH_TIME_NOW && timeout != DISPATCH_TIME_FOREVER {
		denied(b"dispatch_semaphore_wait");
	}
	woke
}

/// One of dyld's interpositions: calls any other image makes to `original` reach `replacement`.
#[repr(C)]
struct Interpose {
	replacement: *const c_void,
	original: *const c_void,
}

#[expect(dead_code, reason = "dyld reads it, from its link section")]
struct Interposes([Interpose; 17]);

// SAFETY: only dyld reads it, before the process runs.
unsafe impl Sync for Interposes {}

macro_rules! interposes {
	($($replacement:ident => $original:ident,)*) => {
		Interposes([$(Interpose {
			replacement: $replacement as *const c_void,
			original: $original as *const c_void,
		},)*])
	};
}

#[used]
#[unsafe(link_section = "__DATA,__interpose")]
static INTERPOSE: Interposes = interposes! {
	fixed_getentropy => getentropy,
	fixed_arc4random => arc4random,
	fixed_arc4random_buf => arc4random_buf,
	fixed_arc4random_uniform => arc4random_uniform,
	fixed_cc_random => CCRandomGenerateBytes,
	fixed_clock_gettime => clock_gettime,
	fixed_clock_gettime_nsec_np => clock_gettime_nsec_np,
	fixed_gettimeofday => gettimeofday,
	fixed_time => time,
	strict_nanosleep => nanosleep,
	strict_poll => poll,
	strict_kevent => kevent,
	strict_kevent64 => kevent64,
	perturbed_mutex_lock => pthread_mutex_lock,
	strict_cond_timedwait => pthread_cond_timedwait,
	strict_cond_timedwait_relative => pthread_cond_timedwait_relative_np,
	strict_semaphore_wait => dispatch_semaphore_wait,
};
