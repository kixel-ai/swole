//! What a counted process reads of its host: each environment variable it looks up and each path
//! it opens, stats, lists, or resolves, recorded as the call returns and written out as the
//! process exits, to the directory `SWOLE_INPUTS` names, as `inputs.<pid>`. A read made while
//! the harness has a call measured is marked so, since its cost moves the count with the host.
//!
//! It records and judges nothing: swole decides which reads are the harness's own, which the
//! environment's hash takes, and which fail the run, so that policy can change without this
//! library's hash, and every series with it.
//!
//! Only glibc's entry points are seen: code that walks `environ` itself, or reaches a file through
//! glibc's own internal calls (`getaddrinfo`'s read of `/etc/hosts`, `realpath`'s lookups) or a raw
//! `syscall` (`vfork`, `clone`, `execve` included), escapes it.

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_uint, c_void};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering::*};

// What `real!` reaches by name.
use super::{RTLD_NEXT, abort, dlsym, dlvsym, errno, set_errno};

unsafe extern "C" {
	fn getpid() -> c_int;
	fn fileno(stream: *mut c_void) -> c_int;
	fn backtrace(buffer: *mut *mut c_void, size: c_int) -> c_int;
	fn getauxval(kind: usize) -> usize;
	// The original x86-64 glibc entry point also works before fstat@GLIBC_2.33.
	fn __fxstat(version: c_int, fd: c_int, stat: *mut StatBuf) -> c_int;
	fn fstatfs(fd: c_int, stat: *mut [i64; 15]) -> c_int;
}

/// Linux x86-64's struct stat, the only ABI on which this preload is built.
#[repr(C)]
#[derive(Default)]
struct StatBuf {
	dev: u64,
	ino: u64,
	nlink: u64,
	mode: u32,
	uid: u32,
	gid: u32,
	pad: u32,
	rdev: u64,
	size: u64,
	blksize: i64,
	blocks: i64,
	atime: [i64; 2],
	mtime: [i64; 2],
	ctime: [i64; 2],
	reserved: [i64; 3],
}

/// Appended to a readable open, while its descriptor still names the file setup saw.
fn opened<'a>(fd: c_int, path: &'a mut [u8; PATH_MAX], identity: &'a mut [u8; 112]) -> [&'a [u8]; 4] {
	let resolved = fd_path(fd, path).filter(|p| p.len() < PATH_MAX);
	let mut stat = StatBuf::default();
	let mut fs = [0; 15];
	// SAFETY: both buffers match the x86-64 Linux ABI and the caller holds fd open.
	let stamp: &[u8] = if resolved.is_none() || unsafe { __fxstat(1, fd, &mut stat) } != 0 {
		b"unknown"
	} else if stat.mode & 0o170000 != 0o100000 {
		// No regular file another run could open by name.
		b"path"
	} else if stat.nlink == 0 {
		// Setup's own unnamed file, or a fixture unlinked since the open found it.
		b"unlinked"
	} else if unsafe { fstatfs(fd, &mut fs) } != 0 {
		b"unknown"
	} else if matches!(fs[0], 0x9fa0 | 0x62656572) {
		// procfs and sysfs, including bind mounts. The runner also checks resolved prefixes.
		b"pseudo"
	} else {
		let words = [
			stat.dev,
			stat.ino,
			stat.size,
			stat.mtime[0] as u64,
			stat.mtime[1] as u64,
			stat.ctime[0] as u64,
			stat.ctime[1] as u64,
		];
		for (dst, word) in identity.chunks_exact_mut(16).zip(words) {
			for (i, byte) in dst.iter_mut().rev().enumerate() {
				*byte = hex(((word >> (i * 4)) & 15) as u8);
			}
		}
		identity
	};
	[b"\0", resolved.unwrap_or(b"?"), b"\0", stamp]
}

/// The variable naming where the trace goes, which swole sets on each job it counts.
const DIR: &[u8] = b"SWOLE_INPUTS\0";

const AT_FDCWD: c_int = -100;
const AT_EMPTY_PATH: c_int = 0x1000;
const O_WRONLY: c_int = 1;
const O_CREAT: c_int = 0o100;
const O_TRUNC: c_int = 0o1000;
const O_CLOEXEC: c_int = 0o2000000;
const PATH_MAX: usize = 4096;
const AT_ENTRY: usize = 9;
const QUOTA_FRAMES: usize = 16;

/// Each call this library records, by its position in [`NAMES`].
#[derive(Clone, Copy)]
#[repr(u8)]
enum Call {
	Getenv,
	SecureGetenv,
	Open,
	Openat,
	Fopen,
	Opendir,
	Fdopendir,
	Readdir,
	Getdents,
	Stat,
	Lstat,
	Fstatat,
	Statx,
	Readlink,
	Readlinkat,
	Access,
	Faccessat,
	Realpath,
	Fork,
	Spawn,
	System,
	Popen,
	Socket,
}

/// The name each [`Call`] goes by in the trace.
const NAMES: [&[u8]; 23] = [
	b"getenv",
	b"secure_getenv",
	b"open",
	b"openat",
	b"fopen",
	b"opendir",
	b"fdopendir",
	b"readdir",
	b"getdents64",
	b"stat",
	b"lstat",
	b"fstatat",
	b"statx",
	b"readlink",
	b"readlinkat",
	b"access",
	b"faccessat",
	b"realpath",
	b"fork",
	b"posix_spawn",
	b"system",
	b"popen",
	b"socket",
];

/// Whether the harness has a call measured, as it says through [`swole_measuring`].
static MEASURING: AtomicBool = AtomicBool::new(false);

/// Whether the harness ever had a call measured, which CodSpeed's crates never say.
static MEASURED: AtomicBool = AtomicBool::new(false);

/// Marks the reads that follow as made inside a measured call, or no longer; the harness calls it
/// around each call it counts, outside the count.
#[unsafe(no_mangle)]
pub extern "C" fn swole_measuring(on: bool) {
	MEASURING.store(on, Relaxed);
	if on {
		MEASURED.store(true, Relaxed);
	}
}

struct Shared<T>(UnsafeCell<T>);

// SAFETY: RECORDER is reached only under LOCK, and OUT is written once, by the constructor, before
// any other thread runs.
unsafe impl<T> Sync for Shared<T> {}

/// The bytes every distinct record takes, a length and then the record: room for each slot's
/// readable open, with its resolved path and identity, at typical path lengths.
const ARENA: usize = 1 << 22;

/// How many distinct records fit, a power of two, three quarters of which are ever filled.
const SLOTS: usize = 1 << 14;

/// Each distinct read, once: an arena of records and an open-addressed table of where each
/// starts, so a read repeated in a loop takes no more room. Its own static pages, since the
/// allocator may be the one the allocation pass counts.
struct Recorder {
	arena: [u8; ARENA],
	used: usize,
	/// Each record's offset in the arena, plus one; zero for an empty slot.
	slots: [u32; SLOTS],
	len: usize,
	/// Whether a record did not fit, which fails the run, since the trace is then partial.
	full: bool,
}

static RECORDER: Shared<Recorder> = Shared(UnsafeCell::new(Recorder {
	arena: [0; ARENA],
	used: 0,
	slots: [0; SLOTS],
	len: 0,
	full: false,
}));
static LOCK: AtomicBool = AtomicBool::new(false);

/// The directory `SWOLE_INPUTS` named as the library loaded, NUL-terminated, or empty.
static OUT: Shared<[u8; PATH_MAX]> = Shared(UnsafeCell::new([0; PATH_MAX]));

fn fnv(hash: &mut u64, bytes: &[u8]) {
	for &byte in bytes {
		*hash ^= byte as u64;
		*hash = hash.wrapping_mul(0x100_0000_01b3);
	}
}

const FNV: u64 = 0xcbf2_9ce4_8422_2325;

// Nothing here may panic: a panic's formatting pulls in code of core's that needs
// `rust_eh_personality`, which this library, linking no std, lacks. Every index is checked.

/// Copies what of `src` fits into `dst`.
fn copy(dst: &mut [u8], src: &[u8]) {
	for (dst, src) in dst.iter_mut().zip(src) {
		*dst = *src;
	}
}

/// The little-endian number in the `N` bytes of `bytes` at `at`.
fn le<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
	bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

impl Recorder {
	/// The record at `at`, less its length.
	fn at(&self, at: usize) -> Option<&[u8]> {
		let len = u32::from_le_bytes(le(&self.arena, at)?) as usize;
		self.arena.get(at + 4..at + 4 + len)
	}

	/// Adds the record `parts` make, joined, unless an equal one is there.
	fn add(&mut self, parts: &[&[u8]]) {
		let mut hash = FNV;
		let mut len = 0;
		for part in parts {
			fnv(&mut hash, part);
			len += part.len();
		}
		let mut slot = hash as usize & (SLOTS - 1);
		loop {
			let Some(&at) = self.slots.get(slot) else {
				self.full = true;
				return;
			};
			if at == 0 {
				break;
			}
			let record = self.at(at as usize - 1).unwrap_or_default();
			if record.len() == len && {
				let mut rest = record;
				parts.iter().all(|part| match rest.split_at_checked(part.len()) {
					Some((head, tail)) => {
						rest = tail;
						head == *part
					}
					None => false,
				})
			} {
				return;
			}
			slot = (slot + 1) & (SLOTS - 1);
		}
		// Checked once the record is known to be new, so a repeat never fills the recorder.
		if self.len + 1 > SLOTS / 4 * 3 {
			self.full = true;
			return;
		}
		let at = self.used;
		let Some(room) = self.arena.get_mut(at..at + 4 + len) else {
			self.full = true;
			return;
		};
		let Some((head, mut rest)) = room.split_at_mut_checked(4) else {
			return;
		};
		copy(head, &(len as u32).to_le_bytes());
		for part in parts {
			copy(rest, part);
			rest = rest.get_mut(part.len()..).unwrap_or_default();
		}
		self.used = at + 4 + len;
		if let Some(slot) = self.slots.get_mut(slot) {
			*slot = at as u32 + 1;
		}
		self.len += 1;
	}
}

/// Runs `f` on the recorder, under its lock.
fn locked<R>(f: impl FnOnce(&mut Recorder) -> R) -> R {
	while LOCK.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
		core::hint::spin_loop();
	}
	// SAFETY: the lock gives this thread the recorder alone.
	let out = f(unsafe { &mut *RECORDER.0.get() });
	LOCK.store(false, Release);
	out
}

/// Frees the lock in a child `fork` made, whose only thread holds nothing, though the thread that
/// held it in the parent may have.
pub extern "C" fn forked() {
	LOCK.store(false, Release);
}

/// The bytes of the C string at `s`, less its NUL.
///
/// # Safety
///
/// `s` is a NUL-terminated string.
unsafe fn bytes<'a>(s: *const c_char) -> &'a [u8] {
	let mut len = 0;
	// SAFETY: the string runs to its NUL.
	while unsafe { *s.add(len) } != 0 {
		len += 1;
	}
	// SAFETY: `len` bytes precede the NUL.
	unsafe { core::slice::from_raw_parts(s.cast(), len) }
}

/// Records the read `call` made of `subject`, with `flags`, the call's own, and what it found:
/// `result`, and `detail`, such as a value's hash or a link's target.
fn record(call: Call, result: i32, flags: c_int, subject: &[&[u8]], detail: &[u8]) {
	record_in(MEASURING.load(Relaxed), call, result, flags, subject, detail, &[]);
}

/// As [`record`], for a call made while the harness has a call measured, or not.
fn record_in(measured: bool, call: Call, result: i32, flags: c_int, subject: &[&[u8]], detail: &[u8], extra: &[&[u8]]) {
	let header = [measured as u8, call as u8];
	let result = result.to_le_bytes();
	let flags = flags.to_le_bytes();
	let mut parts: [&[u8]; 13] = [
		&header, &result, &flags, b"", b"", b"", b"", b"\0", detail, b"", b"", b"", b"",
	];
	for (dst, src) in parts.iter_mut().skip(9).zip(extra) {
		*dst = src;
	}
	for (part, piece) in parts.iter_mut().skip(3).take(4).zip(subject) {
		*part = piece;
	}
	locked(|recorder| recorder.add(&parts));
}

/// The path of the descriptor `fd`, into `buf`, or `None` when the kernel names none.
fn fd_path(fd: c_int, buf: &mut [u8; PATH_MAX]) -> Option<&[u8]> {
	let mut link = *b"/proc/self/fd/\0\0\0\0\0\0\0\0\0\0\0\0";
	let mut digits = [0u8; 10];
	let digits = decimal(fd as u32, &mut digits);
	copy(link.get_mut(14..).unwrap_or_default(), digits);
	let read = real_readlink();
	// SAFETY: `link` is NUL-terminated, and `buf` holds PATH_MAX writable bytes.
	let len = unsafe { read(link.as_ptr().cast(), buf.as_mut_ptr().cast(), PATH_MAX) };
	if fd < 0 || len <= 0 {
		return None;
	}
	buf.get(..len as usize)
}

/// `n`'s decimal digits, written to the end of `digits`.
fn decimal(mut n: u32, digits: &mut [u8; 10]) -> &[u8] {
	let mut i = digits.len();
	while let Some(digit) = i.checked_sub(1).and_then(|at| digits.get_mut(at)) {
		*digit = b'0' + (n % 10) as u8;
		i -= 1;
		n /= 10;
		if n == 0 {
			break;
		}
	}
	digits.get(i..).unwrap_or_default()
}

/// Callers of a possible std quota probe, as offsets from the executable's entry point.
/// The runner can recognize the probe even though the syscall itself also reads metadata.
fn quota_stack<'a>(path: &[u8], call: Call, stack: &'a mut [u8; QUOTA_FRAMES * 16]) -> Option<&'a [u8]> {
	let open = matches!(call, Call::Open | Call::Openat);
	let quota = open && path == b"/proc/self/cgroup"
		|| path.starts_with(b"/sys/fs/cgroup/")
			&& (open && path.ends_with(b"/cpu.max")
				|| matches!(call, Call::Stat | Call::Statx) && path.ends_with(b"/cgroup.controllers"));
	if MEASURING.load(Relaxed) || !quota {
		return None;
	}
	// SAFETY: the constructor sets the trace directory before any other thread runs.
	if unsafe { (*OUT.0.get())[0] } == 0 {
		return None;
	}
	let mut callers = [core::ptr::null_mut(); QUOTA_FRAMES];
	// SAFETY: AT_ENTRY is an auxiliary vector key, and callers has room for the requested frames.
	let (entry, count) = unsafe { (getauxval(AT_ENTRY), backtrace(callers.as_mut_ptr(), callers.len() as c_int)) };
	if entry == 0 || count <= 0 {
		return None;
	}
	let stack = stack.get_mut(..count as usize * 16)?;
	for (frame, caller) in stack.chunks_exact_mut(16).zip(callers) {
		// A return address is just past its call instruction.
		let offset = (caller as u64).wrapping_sub(1).wrapping_sub(entry as u64);
		for (digit, shift) in frame.iter_mut().zip((0..16).rev()) {
			*digit = hex((offset >> (shift * 4)) as u8 & 15);
		}
	}
	Some(stack)
}

/// Records `call`'s read of `path`, relative to `dir` when not absolute: the process's working
/// directory for [`AT_FDCWD`], or the directory open as `dir`, so every recorded path is absolute.
///
/// # Safety
///
/// `path` is a NUL-terminated string, or null.
unsafe fn read_at(call: Call, dir: c_int, path: *const c_char, result: i32, flags: c_int, detail: &[u8]) {
	// SAFETY: forwarded from the caller.
	unsafe { read_open(call, dir, path, result, flags, detail, &[]) };
}

unsafe fn read_open(
	call: Call,
	dir: c_int,
	path: *const c_char,
	result: i32,
	flags: c_int,
	detail: &[u8],
	extra: &[&[u8]],
) {
	let record = |subject: &[&[u8]], detail: &[u8]| {
		record_in(MEASURING.load(Relaxed), call, result, flags, subject, detail, extra)
	};
	if path.is_null() {
		return;
	}
	// SAFETY: the caller hands a C string.
	let path = unsafe { bytes(path) };
	let mut buf = [0u8; PATH_MAX];
	if path.first() == Some(&b'/') {
		let mut stack = [0; QUOTA_FRAMES * 16];
		let detail = quota_stack(path, call, &mut stack).unwrap_or(detail);
		return record(&[path], detail);
	}
	let base: &[u8] = if dir == AT_FDCWD {
		let getcwd = real_getcwd();
		// SAFETY: `buf` holds PATH_MAX writable bytes.
		if unsafe { getcwd(buf.as_mut_ptr().cast(), PATH_MAX) }.is_null() {
			b"?"
		} else {
			// SAFETY: getcwd wrote a C string.
			unsafe { bytes(buf.as_ptr().cast()) }
		}
	} else {
		fd_path(dir, &mut buf).unwrap_or(b"?")
	};
	record(&[base, b"/", path], detail)
}

/// What a read's call found: the error it failed with, `errno` as it returned, or 0.
fn result(failed: bool, errno: c_int) -> i32 {
	if failed { errno } else { 0 }
}

/// The next definition of a function after this library's, found once, as `real!` finds them,
/// under a name of its own, so [`prime`] can find each as the library loads.
macro_rules! reals {
	($($fn:ident = $name:literal $(@ $version:literal)?: $ty:ty;)*) => {$(
		fn $fn() -> $ty {
			real!($name $(@ $version)?: $ty)
		}
	)*
		/// Finds every function this module forwards to that libc defines, as the library loads, so
		/// a first lookup never lands in a measured call. One an older libc lacks, such as `stat`
		/// before glibc 2.33, no program it runs can call, so its interposer never runs.
		pub fn prime() {
			$({
				let name: *const c_char = concat!($name, "\0").as_ptr().cast();
				// SAFETY: the name is NUL-terminated, and RTLD_NEXT is a handle dlsym takes.
				if !unsafe { real!(@find name $(, $version)?) }.is_null() {
					let _ = $fn();
				}
			})*
		}
	};
}

type Getenv = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type Open = unsafe extern "C" fn(*const c_char, c_int, c_uint) -> c_int;
type Open2 = unsafe extern "C" fn(*const c_char, c_int) -> c_int;
type Openat = unsafe extern "C" fn(c_int, *const c_char, c_int, c_uint) -> c_int;
type Openat2 = unsafe extern "C" fn(c_int, *const c_char, c_int) -> c_int;
type Fopen = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void;
type Opendir = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type Fdopendir = unsafe extern "C" fn(c_int) -> *mut c_void;
type Readdir = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type Dirfd = unsafe extern "C" fn(*mut c_void) -> c_int;
type Getdents = unsafe extern "C" fn(c_int, *mut c_void, usize) -> isize;
type Stat = unsafe extern "C" fn(*const c_char, *mut c_void) -> c_int;
type Fstatat = unsafe extern "C" fn(c_int, *const c_char, *mut c_void, c_int) -> c_int;
type Xstat = unsafe extern "C" fn(c_int, *const c_char, *mut c_void) -> c_int;
type Fxstatat = unsafe extern "C" fn(c_int, c_int, *const c_char, *mut c_void, c_int) -> c_int;
type Statx = unsafe extern "C" fn(c_int, *const c_char, c_int, c_uint, *mut c_void) -> c_int;
type Readlink = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> isize;
type Readlinkat = unsafe extern "C" fn(c_int, *const c_char, *mut c_char, usize) -> isize;
type Access = unsafe extern "C" fn(*const c_char, c_int) -> c_int;
type Faccessat = unsafe extern "C" fn(c_int, *const c_char, c_int, c_int) -> c_int;
type Realpath = unsafe extern "C" fn(*const c_char, *mut c_char) -> *mut c_char;
type Getcwd = unsafe extern "C" fn(*mut c_char, usize) -> *mut c_char;
type Write = unsafe extern "C" fn(c_int, *const c_void, usize) -> isize;
type Close = unsafe extern "C" fn(c_int) -> c_int;
type Fork = unsafe extern "C" fn() -> c_int;
type PosixSpawn = unsafe extern "C" fn(
	*mut c_int,
	*const c_char,
	*const c_void,
	*const c_void,
	*const *mut c_char,
	*const *mut c_char,
) -> c_int;
type System = unsafe extern "C" fn(*const c_char) -> c_int;
type Popen = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void;
type Socket = unsafe extern "C" fn(c_int, c_int, c_int) -> c_int;

reals! {
	real_getenv = "getenv": Getenv;
	real_secure_getenv = "secure_getenv": Getenv;
	real_open = "open": Open;
	real_open64 = "open64": Open;
	real_open_2 = "__open_2": Open2;
	real_open64_2 = "__open64_2": Open2;
	real_openat = "openat": Openat;
	real_openat64 = "openat64": Openat;
	real_openat_2 = "__openat_2": Openat2;
	real_openat64_2 = "__openat64_2": Openat2;
	real_fopen = "fopen": Fopen;
	real_fopen64 = "fopen64": Fopen;
	real_opendir = "opendir": Opendir;
	real_fdopendir = "fdopendir": Fdopendir;
	real_readdir = "readdir": Readdir;
	real_readdir64 = "readdir64": Readdir;
	real_dirfd = "dirfd": Dirfd;
	real_getdents64 = "getdents64": Getdents;
	real_stat = "stat" @ "GLIBC_2.33": Stat;
	real_stat64 = "stat64" @ "GLIBC_2.33": Stat;
	real_lstat = "lstat" @ "GLIBC_2.33": Stat;
	real_lstat64 = "lstat64" @ "GLIBC_2.33": Stat;
	real_fstatat = "fstatat" @ "GLIBC_2.33": Fstatat;
	real_fstatat64 = "fstatat64" @ "GLIBC_2.33": Fstatat;
	real_xstat = "__xstat": Xstat;
	real_xstat64 = "__xstat64": Xstat;
	real_lxstat = "__lxstat": Xstat;
	real_lxstat64 = "__lxstat64": Xstat;
	real_fxstatat = "__fxstatat": Fxstatat;
	real_fxstatat64 = "__fxstatat64": Fxstatat;
	real_statx = "statx": Statx;
	real_readlink = "readlink": Readlink;
	real_readlinkat = "readlinkat": Readlinkat;
	real_access = "access": Access;
	real_faccessat = "faccessat": Faccessat;
	real_realpath = "realpath" @ "GLIBC_2.3": Realpath;
	real_canonicalize = "canonicalize_file_name": Opendir;
	real_getcwd = "getcwd": Getcwd;
	real_write = "write": Write;
	real_close = "close": Close;
	real_fork = "fork": Fork;
	real_posix_spawn = "posix_spawn": PosixSpawn;
	real_posix_spawnp = "posix_spawnp": PosixSpawn;
	real_system = "system": System;
	real_popen = "popen": Popen;
	real_socket = "socket": Socket;
}

/// Copies `SWOLE_INPUTS` aside as the library loads, before the process can change its
/// environment.
pub fn init() {
	let getenv = real_getenv();
	// SAFETY: the name is NUL-terminated.
	let dir = unsafe { getenv(DIR.as_ptr().cast()) };
	if dir.is_null() {
		return;
	}
	// SAFETY: getenv returns a C string.
	let dir = unsafe { bytes(dir) };
	// SAFETY: only the constructor writes it, before any other thread runs.
	let out = unsafe { &mut *OUT.0.get() };
	// Room for the file's name and the NUL after it.
	if dir.len() + 32 > PATH_MAX {
		super::refuse(b"swole preload: SWOLE_INPUTS names a directory too long to write in\n\0");
	}
	copy(out, dir);
	// glibc loads its unwinder on the first backtrace. Do that before the heap meter opens
	// a setup window, so it doesn't charge the loader's allocation to the benchmark.
	#[cfg(heap)]
	{
		let mut frame = core::ptr::null_mut();
		// SAFETY: backtrace has room for one frame.
		unsafe { backtrace(&mut frame, 1) };
	}
}

// Environment lookups: a variable's name, and whether it was set, with its value's hash, taken at
// once, since the caller may free its name or rewrite the value after.

/// Records a lookup of `name` that returned `value`.
///
/// # Safety
///
/// `name` is a C string or null, and `value` one or null.
unsafe fn looked_up(call: Call, name: *const c_char, value: *const c_char) {
	if name.is_null() {
		return;
	}
	let mut hash = FNV;
	let set = !value.is_null();
	if set {
		// SAFETY: getenv returns a C string.
		fnv(&mut hash, unsafe { bytes(value) });
	}
	let hash = hash.to_le_bytes();
	// SAFETY: the caller hands a C string.
	let name = unsafe { bytes(name) };
	record(call, set as i32, 0, &[name], if set { &hash } else { b"" });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const c_char) -> *mut c_char {
	// SAFETY: the caller's argument, as it passed it.
	let value = unsafe { real_getenv()(name) };
	// SAFETY: as getenv takes them.
	unsafe { looked_up(Call::Getenv, name, value) };
	value
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_getenv(name: *const c_char) -> *mut c_char {
	// SAFETY: the caller's argument, as it passed it.
	let value = unsafe { real_secure_getenv()(name) };
	// SAFETY: as getenv takes them.
	unsafe { looked_up(Call::SecureGetenv, name, value) };
	value
}

// Filesystem reads: each path, made absolute, with the error the call failed with, or 0.

/// Defines functions that take a path, forward it, and record the read with how it went.
macro_rules! by_path {
	($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $real:ident, $call:ident, $dir:expr, $path:ident, $flags:expr, $detail:expr, $failed:expr $(, $fd:expr)?;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($($arg: $ty),*) -> $ret {
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($($arg),*) };
			let saved = errno();
			let failed: fn(&$ret) -> bool = $failed;
			// SAFETY: the caller hands a C string or null.
			let detail: &[u8] = $detail;
			let extra: &[&[u8]] = &[];
			$(
				let mut resolved = [0; PATH_MAX];
				let mut identity = [0; 112];
				let capture: fn($ret, c_int, &[u8]) -> Option<c_int> = $fd;
				// A measured read already fails an exact count, and capturing it would add to a sampled
				// one and give each rewrite of a file it rereads a record of its own.
				let observation = if !failed(&out) && !MEASURING.load(Relaxed) { capture(out, $flags, detail) } else { None }
					.map(|fd| opened(fd, &mut resolved, &mut identity));
				let extra = observation.as_ref().map_or(extra, |parts| parts.as_slice());
			)?
			// SAFETY: the caller hands a C string or null.
			unsafe { read_open(Call::$call, $dir, $path, result(failed(&out), saved), $flags, detail, extra) };
			set_errno(saved);
			out
		}
	)*};
}

/// The bytes of the C string at `s`, or none for null.
///
/// # Safety
///
/// `s` is a NUL-terminated string or null.
unsafe fn string<'a>(s: *const c_char) -> &'a [u8] {
	// SAFETY: the caller hands a C string when not null.
	if s.is_null() { b"" } else { unsafe { bytes(s) } }
}

fn negative(out: &c_int) -> bool {
	*out < 0
}

fn null(out: &*mut c_void) -> bool {
	out.is_null()
}

fn null_char(out: &*mut c_char) -> bool {
	out.is_null()
}

fn readable(fd: c_int, flags: c_int, _: &[u8]) -> Option<c_int> {
	// O_PATH reads nothing, and O_TMPFILE (which includes O_DIRECTORY) makes an unnamed file.
	(flags & 0o10000000 == 0 && flags & 0o20200000 != 0o20200000 && flags & 3 != O_WRONLY).then_some(fd)
}

fn readable_stream(stream: *mut c_void, _: c_int, mode: &[u8]) -> Option<c_int> {
	let update = mode.iter().take_while(|&&byte| byte != b',').any(|&byte| byte == b'+');
	// SAFETY: called only for a stream just returned by a successful fopen.
	(mode.first() == Some(&b'r') || update).then(|| unsafe { fileno(stream) })
}

by_path! {
	open(path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_open, Open, AT_FDCWD, path, flags, b"", negative, readable;
	open64(path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_open64, Open, AT_FDCWD, path, flags, b"", negative, readable;
	__open_2(path: *const c_char, flags: c_int) -> c_int = real_open_2, Open, AT_FDCWD, path, flags, b"", negative, readable;
	__open64_2(path: *const c_char, flags: c_int) -> c_int = real_open64_2, Open, AT_FDCWD, path, flags, b"", negative, readable;
	openat(dir: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_openat, Openat, dir, path, flags, b"", negative, readable;
	openat64(dir: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_openat64, Openat, dir, path, flags, b"", negative, readable;
	__openat_2(dir: c_int, path: *const c_char, flags: c_int) -> c_int = real_openat_2, Openat, dir, path, flags, b"", negative, readable;
	__openat64_2(dir: c_int, path: *const c_char, flags: c_int) -> c_int = real_openat64_2, Openat, dir, path, flags, b"", negative, readable;
	// SAFETY: fopen's mode is a C string.
	fopen(path: *const c_char, mode: *const c_char) -> *mut c_void = real_fopen, Fopen, AT_FDCWD, path, 0, unsafe { string(mode) }, null, readable_stream;
	// SAFETY: as fopen's.
	fopen64(path: *const c_char, mode: *const c_char) -> *mut c_void = real_fopen64, Fopen, AT_FDCWD, path, 0, unsafe { string(mode) }, null, readable_stream;
	opendir(path: *const c_char) -> *mut c_void = real_opendir, Opendir, AT_FDCWD, path, 0, b"", null;
	stat(path: *const c_char, buf: *mut c_void) -> c_int = real_stat, Stat, AT_FDCWD, path, 0, b"", negative;
	stat64(path: *const c_char, buf: *mut c_void) -> c_int = real_stat64, Stat, AT_FDCWD, path, 0, b"", negative;
	lstat(path: *const c_char, buf: *mut c_void) -> c_int = real_lstat, Lstat, AT_FDCWD, path, 0, b"", negative;
	lstat64(path: *const c_char, buf: *mut c_void) -> c_int = real_lstat64, Lstat, AT_FDCWD, path, 0, b"", negative;
	__xstat(ver: c_int, path: *const c_char, buf: *mut c_void) -> c_int = real_xstat, Stat, AT_FDCWD, path, 0, b"", negative;
	__xstat64(ver: c_int, path: *const c_char, buf: *mut c_void) -> c_int = real_xstat64, Stat, AT_FDCWD, path, 0, b"", negative;
	__lxstat(ver: c_int, path: *const c_char, buf: *mut c_void) -> c_int = real_lxstat, Lstat, AT_FDCWD, path, 0, b"", negative;
	__lxstat64(ver: c_int, path: *const c_char, buf: *mut c_void) -> c_int = real_lxstat64, Lstat, AT_FDCWD, path, 0, b"", negative;
	access(path: *const c_char, mode: c_int) -> c_int = real_access, Access, AT_FDCWD, path, mode, b"", negative;
	faccessat(dir: c_int, path: *const c_char, mode: c_int, flags: c_int) -> c_int = real_faccessat, Faccessat, dir, path, flags, b"", negative;
	realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char = real_realpath, Realpath, AT_FDCWD, path, 0, b"", null_char;
	canonicalize_file_name(path: *const c_char) -> *mut c_void = real_canonicalize, Realpath, AT_FDCWD, path, 0, b"", null;
}

/// Defines the stats relative to a directory, which with `AT_EMPTY_PATH` and an empty path stat
/// an open descriptor instead, as `fstat` does, a read of no path.
macro_rules! stat_at {
	($($name:ident($($arg:ident: $ty:ty),*) = $real:ident, $call:ident, $dir:ident, $path:ident, $flags:ident;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($($arg: $ty),*) -> c_int {
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($($arg),*) };
			// SAFETY: when not null, the caller hands a C string.
			if $path.is_null() || ($flags & AT_EMPTY_PATH != 0 && unsafe { *$path } == 0) {
				return out;
			}
			let saved = errno();
			// SAFETY: as above.
			unsafe { read_at(Call::$call, $dir, $path, result(out < 0, saved), $flags, b"") };
			set_errno(saved);
			out
		}
	)*};
}

stat_at! {
	fstatat(dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fstatat, Fstatat, dir, path, flags;
	fstatat64(dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fstatat64, Fstatat, dir, path, flags;
	__fxstatat(ver: c_int, dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fxstatat, Fstatat, dir, path, flags;
	__fxstatat64(ver: c_int, dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fxstatat64, Fstatat, dir, path, flags;
	statx(dir: c_int, path: *const c_char, flags: c_int, mask: c_uint, buf: *mut c_void) = real_statx, Statx, dir, path, flags;
}

// Other processes and connections: what a child prints or a peer sends is no file this trace
// holds, and a child that loads no preload (a static binary, a cleared environment) leaves no
// trace of its own, so the parent records that it started one. The subject is `/`, since the
// call has no path; swole refuses to keep a result that depended on one.

/// Records that a process or a connection was started. Never as a measured read: it takes no
/// input in, so only swole's reuse refuses it, and a benchmark that makes a socket still counts.
fn started(call: Call) {
	record_in(false, call, 0, 0, &[b"/"], b"", &[]);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fork() -> c_int {
	started(Call::Fork);
	// SAFETY: fork takes nothing.
	unsafe { real_fork()() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawn(
	pid: *mut c_int,
	path: *const c_char,
	actions: *const c_void,
	attrs: *const c_void,
	argv: *const *mut c_char,
	envp: *const *mut c_char,
) -> c_int {
	started(Call::Spawn);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_posix_spawn()(pid, path, actions, attrs, argv, envp) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_spawnp(
	pid: *mut c_int,
	file: *const c_char,
	actions: *const c_void,
	attrs: *const c_void,
	argv: *const *mut c_char,
	envp: *const *mut c_char,
) -> c_int {
	started(Call::Spawn);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_posix_spawnp()(pid, file, actions, attrs, argv, envp) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn system(command: *const c_char) -> c_int {
	started(Call::System);
	// SAFETY: the caller's argument, as it passed it.
	unsafe { real_system()(command) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn popen(command: *const c_char, mode: *const c_char) -> *mut c_void {
	started(Call::Popen);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_popen()(command, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int {
	started(Call::Socket);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_socket()(domain, kind, protocol) }
}

/// A link's target, as `readlink` wrote `len` bytes of it to `buf`, or nothing when it failed.
fn target<'a>(buf: *const c_char, len: isize) -> &'a [u8] {
	if len <= 0 {
		return b"";
	}
	// SAFETY: readlink wrote `len` bytes to `buf`.
	unsafe { core::slice::from_raw_parts(buf.cast(), len as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readlink(path: *const c_char, buf: *mut c_char, size: usize) -> isize {
	// SAFETY: the caller's arguments, as it passed them.
	let len = unsafe { real_readlink()(path, buf, size) };
	let saved = errno();
	// SAFETY: the caller hands a C string or null.
	unsafe {
		read_at(
			Call::Readlink,
			AT_FDCWD,
			path,
			result(len < 0, saved),
			0,
			target(buf, len),
		)
	};
	set_errno(saved);
	len
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readlinkat(dir: c_int, path: *const c_char, buf: *mut c_char, size: usize) -> isize {
	// SAFETY: the caller's arguments, as it passed them.
	let len = unsafe { real_readlinkat()(dir, path, buf, size) };
	let saved = errno();
	// SAFETY: the caller hands a C string or null.
	unsafe { read_at(Call::Readlinkat, dir, path, result(len < 0, saved), 0, target(buf, len)) };
	set_errno(saved);
	len
}

/// Records a read of the directory open as `fd`, which a listing makes of no path.
fn listed(call: Call, fd: c_int, err: i32) {
	let mut buf = [0u8; PATH_MAX];
	let path = fd_path(fd, &mut buf).unwrap_or(b"?");
	record(call, err, 0, &[path], b"");
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fdopendir(fd: c_int) -> *mut c_void {
	// SAFETY: the caller's argument, as it passed it.
	let dir = unsafe { real_fdopendir()(fd) };
	let saved = errno();
	listed(Call::Fdopendir, fd, result(dir.is_null(), saved));
	set_errno(saved);
	dir
}

/// Defines the reads of an open directory's entries. Its opening recorded the directory, so only
/// a listing a measured call makes is recorded, as a read that call made of the host.
macro_rules! listing {
	($($name:ident($arg:ident: $ty:ty) -> $ret:ty = $real:ident, $fd:expr, $call:ident, $($extra:ident: $extra_ty:ty),*;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($arg: $ty $(, $extra: $extra_ty)*) -> $ret {
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($arg $(, $extra)*) };
			if MEASURING.load(Relaxed) {
				let saved = errno();
				let fd: fn($ty) -> c_int = $fd;
				listed(Call::$call, fd($arg), 0);
				set_errno(saved);
			}
			out
		}
	)*};
}

/// The descriptor of an open directory stream.
fn stream_fd(dir: *mut c_void) -> c_int {
	if dir.is_null() {
		return -1;
	}
	// SAFETY: the caller's directory stream, which readdir took.
	unsafe { real_dirfd()(dir) }
}

listing! {
	readdir(dir: *mut c_void) -> *mut c_void = real_readdir, stream_fd, Readdir,;
	readdir64(dir: *mut c_void) -> *mut c_void = real_readdir64, stream_fd, Readdir,;
	getdents64(fd: c_int) -> isize = real_getdents64, |fd| fd, Getdents, buf: *mut c_void, len: usize;
}

// The trace, written as the process exits.

/// Writes bytes to a file through a buffer, dropping the rest once a write fails.
struct Out {
	fd: c_int,
	buf: [u8; 4096],
	len: usize,
	failed: bool,
}

impl Out {
	fn flush(&mut self) {
		let write = real_write();
		let mut at = 0;
		while let Some(rest) = self
			.buf
			.get(at..self.len)
			.filter(|rest| !rest.is_empty() && !self.failed)
		{
			// SAFETY: `rest` is written.
			let n = unsafe { write(self.fd, rest.as_ptr().cast(), rest.len()) };
			if n <= 0 {
				self.failed = true;
			} else {
				at += n as usize;
			}
		}
		self.len = 0;
	}

	fn put(&mut self, bytes: &[u8]) {
		for &byte in bytes {
			if self.len >= self.buf.len() {
				self.flush();
			}
			if let Some(at) = self.buf.get_mut(self.len) {
				*at = byte;
				self.len += 1;
			}
		}
	}

	/// `bytes` with each but printable ASCII, a space, and a backslash as `\xNN`, so a field holds
	/// no space or line break.
	fn escaped(&mut self, bytes: &[u8]) {
		for &byte in bytes {
			if (0x21..0x7f).contains(&byte) && byte != b'\\' {
				self.put(&[byte]);
			} else {
				self.put(&[b'\\', b'x', hex(byte >> 4), hex(byte & 15)]);
			}
		}
	}

	fn number(&mut self, n: i32) {
		if n < 0 {
			self.put(b"-");
		}
		let mut digits = [0u8; 10];
		self.put(decimal(n.unsigned_abs(), &mut digits));
	}
}

fn hex(nibble: u8) -> u8 {
	b"0123456789abcdef".get(nibble as usize).copied().unwrap_or(b'?')
}

/// Writes the trace to `inputs.<pid>` in the directory `SWOLE_INPUTS` named, a line a record:
///
/// ```text
/// setup getenv 1 0 NAME <value's FNV-1a, 16 hex digits>
/// setup getenv 0 0 NAME
/// measured stat 2 0 /absolute/path
/// setup open 0 524288 /absolute/path
/// setup fopen 0 0 /absolute/path r /resolved/path <file identity>
/// setup readlink 0 0 /absolute/link target
/// end
/// ```
///
/// Each line is the phase, the call, what it returned (whether a variable was set, or the error a
/// path's call failed with, or 0), the call's flags or mode (`open`'s `O_*`, `fstatat`'s
/// `AT_*`, `access`'s), the subject, and any detail. A possible CPU quota probe includes its
/// callers as 16 hex digits per frame. Setup's readable opens append the resolved path and
/// either the identity (device, inode, size, mtime and ctime in fixed-width hex), path (no
/// regular file), unlinked (a regular file with no name left), pseudo, or unknown.
/// A `window` line says the harness measured a call.
/// A trace that did not fit ends `full` instead of `end`.
extern "C" fn flush() {
	// SAFETY: written only by the constructor.
	let out = unsafe { &*OUT.0.get() };
	let dir_len = out.iter().position(|&b| b == 0).unwrap_or(0);
	if dir_len == 0 {
		return;
	}
	let mut path = [0u8; PATH_MAX];
	copy(&mut path, out);
	let mut file = Out {
		fd: -1,
		buf: [0; 4096],
		len: 0,
		failed: false,
	};
	file.put(b"/inputs.");
	// SAFETY: getpid takes nothing.
	file.number(unsafe { getpid() });
	// init left room for the name and its NUL.
	copy(
		path.get_mut(dir_len..).unwrap_or_default(),
		file.buf.get(..file.len).unwrap_or_default(),
	);
	file.len = 0;
	let saved = errno();
	// SAFETY: `path` is NUL-terminated, within PATH_MAX by init's check.
	file.fd = unsafe { real_open()(path.as_ptr().cast(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0o600) };
	if file.fd < 0 {
		set_errno(saved);
		return;
	}
	locked(|recorder| {
		let mut at = 0;
		while at < recorder.used {
			let Some(record) = recorder.at(at) else { break };
			at += 4 + record.len();
			let (Some([phase, call]), Some(result), Some(flags)) =
				(le::<2>(record, 0), le::<4>(record, 2), le::<4>(record, 6))
			else {
				break;
			};
			let result = i32::from_le_bytes(result);
			let call = call as usize;
			let rest = record.get(10..).unwrap_or_default();
			let split = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
			let (subject, detail) = rest.split_at_checked(split).unwrap_or((rest, b""));
			let detail = detail.get(1..).unwrap_or_default();
			file.put(if phase != 0 { b"measured " } else { b"setup " });
			file.put(NAMES.get(call).copied().unwrap_or(b"?"));
			file.put(b" ");
			file.number(result);
			file.put(b" ");
			file.number(i32::from_le_bytes(flags));
			file.put(b" ");
			file.escaped(subject);
			if call <= Call::SecureGetenv as usize {
				if let Some(hash) = le::<8>(detail, 0) {
					file.put(b" ");
					let hash = u64::from_le_bytes(hash);
					for shift in (0..16).rev() {
						file.put(&[hex((hash >> (shift * 4)) as u8 & 15)]);
					}
				}
			} else if !detail.is_empty()
				&& matches!(call, n if n == Call::Open as usize || n == Call::Openat as usize || n == Call::Fopen as usize)
			{
				for field in detail.split(|&byte| byte == 0) {
					file.put(b" ");
					file.escaped(field);
				}
			} else if !detail.is_empty() {
				file.put(b" ");
				file.escaped(detail);
			}
			file.put(b"\n");
		}
		if MEASURED.load(Relaxed) {
			file.put(b"window\n");
		}
		file.put(if recorder.full { b"full\n" } else { b"end\n" });
	});
	file.flush();
	// SAFETY: the descriptor this function opened.
	unsafe { real_close()(file.fd) };
	set_errno(saved);
}

#[used]
#[unsafe(link_section = ".fini_array")]
static FINI: extern "C" fn() = flush;
