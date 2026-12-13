//! The pinned clock and randomness of the libraries `swole test` inserts, preload.rs's on Linux
//! and test_interpose.rs's on macOS, each of which declares it as a module and supplies `refuse`:
//! randomness comes from a fixed-seed SplitMix64 stream, and time from a clock that starts at the
//! same instant in every process and advances only as the process reads it. A time-warp run seeds
//! the clock's steps, and yields at a seeded share of the points threads meet.

use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use super::refuse;

// libc's on both hosts, which the library declaring this module links.
unsafe extern "C" {
	fn getenv(name: *const c_char) -> *const c_char;
	fn unsetenv(name: *const c_char) -> c_int;
	fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
	fn close(fd: c_int) -> c_int;
	fn sched_yield() -> c_int;
}

pub const NS: u64 = 1_000_000_000;

/// How far each read moves the clock: forward, so a loop waiting for time to pass ends.
pub const TICK: u64 = 1_000;

/// Where the monotonic clocks start: a day, as a host's uptime, so code subtracting a span from
/// the first instant it reads does not underflow.
pub const MONOTONIC: u64 = 86_400 * NS;

/// Where the wall clock starts: 2026-01-01T00:00:00Z.
pub const REALTIME: u64 = 1_767_225_600 * NS;

/// The stream's seed; any constant does, but it must not be a constant stream, which hangs
/// code that draws until two values differ, such as QUIC's connection IDs.
const SEED: u64 = 0x7275_7374_3262_656e;

/// Keeps the scheduler's draws from repeating the clock's under one seed.
const PERTURB_SALT: u64 = 0xd1b5_4a32_d192_ed03;

/// SplitMix64's step between outputs.
const GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
	pub sec: i64,
	pub nsec: i64,
}

impl Timespec {
	pub fn from_ns(ns: u64) -> Self {
		Self {
			sec: (ns / NS) as i64,
			nsec: (ns % NS) as i64,
		}
	}

	/// Nanoseconds, or `None` for a malformed time, which the real call refuses as it would without
	/// this library, or one too far out to count, which it takes as it is.
	pub fn ns(&self) -> Option<u64> {
		if self.sec < 0 || !(0..NS as i64).contains(&self.nsec) {
			return None;
		}
		(self.sec as u64).checked_mul(NS)?.checked_add(self.nsec as u64)
	}

	/// Whether a well-formed span is above zero, however far out: a sleep of `Duration::MAX`
	/// overflows [`Self::ns`] but still waits on real time.
	pub fn positive(&self) -> bool {
		self.sec >= 0 && (0..NS as i64).contains(&self.nsec) && (self.sec > 0 || self.nsec > 0)
	}
}

/// SplitMix64's output for the state `z`.
fn mix(mut z: u64) -> u64 {
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

// Randomness: word n of the stream is SplitMix64's nth output from SEED, so threads drawing at
// once each take words of their own.

static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Writes the stream's next `len` bytes to `buf`.
///
/// # Safety
///
/// `buf` holds `len` writable bytes.
pub unsafe fn fill(buf: *mut u8, len: usize) {
	let words = len.div_ceil(8) as u64;
	let first = DRAWN.fetch_add(words, Relaxed);
	for i in 0..words {
		let bytes = mix(SEED.wrapping_add((first + i + 1).wrapping_mul(GAMMA))).to_le_bytes();
		let at = i as usize * 8;
		let n = (len - at).min(8);
		// SAFETY: the caller hands `len` writable bytes at `buf`, and `at + n <= len`.
		unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.add(at), n) };
	}
}

// Time: one count of nanoseconds since the process started, shared by every clock.

static ELAPSED: AtomicU64 = AtomicU64::new(0);

/// Reads the clock that starts at `base`, moving it forward a tick, or a seeded step in a
/// time-warp run.
pub fn read(base: u64) -> u64 {
	let tick = if WARP.load(Relaxed) {
		1 + draw(&TICK_STEP) % (2 * TICK)
	} else {
		TICK
	};
	base + ELAPSED.fetch_add(tick, Relaxed) + tick
}

/// How far ahead of this clock, starting at `base`, `deadline` is, without moving it.
pub fn ahead(base: u64, deadline: &Timespec) -> Option<u64> {
	Some(deadline.ns()?.saturating_sub(base + ELAPSED.load(Relaxed)))
}

// Time warp: the clock's and the scheduler's draws advance separate counters, so how often
// threads contend on a lock never changes the steps the clock takes.

static WARP: AtomicBool = AtomicBool::new(false);
static TICK_STEP: AtomicU64 = AtomicU64::new(0);
static PERTURB_STEP: AtomicU64 = AtomicU64::new(0);

fn draw(step: &AtomicU64) -> u64 {
	mix(step.fetch_add(GAMMA, Relaxed))
}

/// Yields, in a time-warp run, at a quarter of the points threads meet, so each seed tries
/// another interleaving.
pub fn perturb() {
	if WARP.load(Relaxed) && draw(&PERTURB_STEP) & 3 == 0 {
		// SAFETY: takes nothing.
		unsafe { sched_yield() };
	}
}

// Start-up: the runner's witness, the stream's seed, and the time warp's.

pub fn decimal(bytes: &[u8]) -> Option<u64> {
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

/// The environment's `name`, read while the loader still runs the library's constructor.
fn var(name: &core::ffi::CStr) -> Option<&'static [u8]> {
	// SAFETY: the name is a C string, and the environment is stable during initialization.
	let value = unsafe { getenv(name.as_ptr()) };
	// SAFETY: as above; the initial environment's strings are never freed.
	(!value.is_null()).then(|| unsafe { core::ffi::CStr::from_ptr(value) }.to_bytes())
}

fn seed(name: &core::ffi::CStr) -> Option<u64> {
	var(name).map(|bytes| decimal(bytes).unwrap_or_else(|| refuse(b"swole test: invalid preload seed\n")))
}

/// Confirms to the runner that the library loaded, and seeds the stream and the time warp, as the
/// library's constructor runs.
pub fn init() {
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
