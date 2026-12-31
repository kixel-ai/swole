// Both Linux preloads export the thread hooks. Only bench resolves them at startup.
// Keep these definitions at the crate root so real! is in scope in the test shim too.

use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};

/// `dlsym`'s handle for the next definition of a symbol after this library's.
const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;

// glibc's, which the process has loaded before this library's symbols bind: the library links
// nothing, so it carries no path of the host that built it.
unsafe extern "C" {
	fn abort() -> !;
	fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
	#[cfg(heap)]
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

#[cfg(any(heap, test_shim))]
unsafe extern "C" {
	fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
	fn __errno_location() -> *mut c_int;
}

#[cfg(any(heap, test_shim))]
fn set_errno(err: c_int) {
	// SAFETY: glibc's errno location is this thread's, always valid.
	unsafe { *__errno_location() = err }
}

/// Writes why the process cannot go on under this library to its standard error, then aborts it,
/// so the job fails rather than measure what would not repeat.
#[cfg(any(heap, test_shim))]
fn refuse(line: &[u8]) -> ! {
	let text = line.strip_suffix(b"\0").unwrap_or(line);
	// SAFETY: the bytes are as long as they say.
	unsafe { write(2, text.as_ptr().cast(), text.len()) };
	// SAFETY: abort takes nothing and never returns.
	unsafe { abort() }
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
/// # Safety
///
/// This forwards the C ABI arguments to glibc's `pthread_create` unchanged.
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
	let missing = core::ptr::dangling_mut::<c_void>();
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
/// # Safety
///
/// This forwards the C ABI arguments to glibc's `thrd_create` unchanged.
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
