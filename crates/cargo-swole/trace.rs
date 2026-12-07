//! What a counted process reads of its host: each environment variable it looks up and each path
//! it opens, stats, lists, or resolves, recorded as the call returns and written out as the
//! process exits, to the directory `SWOLE_INPUTS` names, as `inputs.<pid>`. A read made while
//! the harness has a call measured is marked so, since its cost moves the count with the host.
//!
//! It records and judges nothing: swole decides which reads are the harness's own, which the
//! environment's hash takes, and which fail the run, so that policy can change without this
//! library's hash, and every series with it. A readable open's stamp is still taken here, since
//! only its live descriptor can say what kind of file setup reached and whether it had a name.
//!
//! Only glibc's entry points are seen: code that walks `environ` itself, or reaches a file through
//! glibc's own internal calls (`getaddrinfo`'s read of `/etc/hosts`, `realpath`'s lookups) or a raw
//! `syscall` (`vfork`, `clone`, `execve` included), escapes it.

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_uint, c_void};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering::*};

// What `real!` reaches by name.
use super::{RTLD_NEXT, Syscall, abort, dlsym, dlvsym, errno, set_errno};

#[path = "stat.rs"]
mod stat;

unsafe extern "C" {
	fn getpid() -> c_int;
	fn backtrace(buffer: *mut *mut c_void, size: c_int) -> c_int;
	fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
	fn getauxval(kind: usize) -> usize;
	fn fstatfs(fd: c_int, stat: *mut [i64; 15]) -> c_int;
}

#[repr(C)]
struct DlInfo {
	file: *const c_char,
	base: *mut c_void,
	symbol: *const c_char,
	address: *mut c_void,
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
	let resolved = fd_path(fd, path);
	let mut stat = StatBuf::default();
	let mut fs = [0; 15];
	// The original x86-64 glibc entry point, which also works before fstat@GLIBC_2.33, reached
	// past this library's own `__fxstat` so the check records nothing.
	let fstat = real_fxstat();
	// SAFETY: both buffers match the x86-64 Linux ABI and the caller holds fd open.
	let stamp: &[u8] = if resolved.is_none() || unsafe { fstat(1, fd, (&raw mut stat).cast()) } != 0 {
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

/// The variable `sim` sets on a process it pinned to one CPU, which then fails unless Rust's
/// `available_parallelism` would count one CPU, and reads its cgroup membership as empty.
const ONE_CPU: &[u8] = b"SWOLE_ONE_CPU\0";

/// The bytes of the `cpu_set_t` Rust's `available_parallelism` asks `sched_getaffinity` for.
const CPU_SET: usize = 128;

const AT_FDCWD: c_int = -100;
const AT_EMPTY_PATH: c_int = 0x1000;
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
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
	Fstat,
	Fstatat,
	FstatatCwd,
	Statx,
	StatxCwd,
	Readlink,
	Readlinkat,
	Access,
	Faccessat,
	FaccessatFd,
	Realpath,
	Fork,
	Spawn,
	System,
	Popen,
	Socket,
	Getcwd,
	Host,
}

/// The name each [`Call`] goes by in the trace.
const NAMES: [&[u8]; 29] = [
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
	b"fstat",
	b"fstatat",
	b"fstatat_cwd",
	b"statx",
	b"statx_cwd",
	b"readlink",
	b"readlinkat",
	b"access",
	b"faccessat",
	b"faccessat_fd",
	b"realpath",
	b"fork",
	b"posix_spawn",
	b"system",
	b"popen",
	b"socket",
	b"getcwd",
	b"host",
];

/// Whether the harness has a call measured, as it says through [`swole_measuring`].
static MEASURING: AtomicBool = AtomicBool::new(false);

/// Whether [`ONE_CPU`] was set as the library loaded.
static ONE: AtomicBool = AtomicBool::new(false);

#[repr(u8)]
enum Tracing {
	Startup,
	Disabled,
	Inputs,
	NativeList,
}

// Other libraries can call the interposers before this preload's constructor runs.
static TRACING: AtomicU8 = AtomicU8::new(Tracing::Startup as u8);

fn lists_natively() -> bool {
	let getenv = real_getenv();
	// SAFETY: both names are NUL-terminated.
	unsafe { !getenv(c"SWOLE_LIST".as_ptr()).is_null() && getenv(ONE_CPU.as_ptr().cast()).is_null() }
}

pub fn native_input(name: &[u8]) {
	let tracing = TRACING.load(Relaxed);
	// A witness that observed a pinned input cannot attest the authoritative native listing.
	if tracing == Tracing::NativeList as u8 || tracing == Tracing::Startup as u8 && lists_natively() {
		record(Call::Host, 0, 0, &[name], &[]);
	}
}

/// Whether the harness has a call measured now.
pub fn measuring() -> bool {
	MEASURING.load(Relaxed)
}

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
const TRACE_ARENA: usize = 1 << 22;

/// The cache sidecar's bytes. Its records carry no readable open's stamp, so they need no more room.
const CACHE_ARENA: usize = 1 << 20;

/// How many distinct records fit, a power of two, three quarters of which are ever filled.
const SLOTS: usize = 1 << 14;

/// Each distinct read, once: an arena of records and an open-addressed table of where each
/// starts, so a read repeated in a loop takes no more room. Its own static pages, since the
/// allocator may be the one the allocation pass counts.
struct Recorder<const ARENA: usize> {
	arena: [u8; ARENA],
	used: usize,
	/// Each record's offset in the arena, plus one; zero for an empty slot.
	slots: [u32; SLOTS],
	len: usize,
	/// Whether a record did not fit.
	full: bool,
}

static RECORDER: Shared<Recorder<TRACE_ARENA>> = Shared(UnsafeCell::new(Recorder::EMPTY));
// Cache evidence has its own budget so exhausting it only affects reuse.
static CACHE: Shared<Recorder<CACHE_ARENA>> = Shared(UnsafeCell::new(Recorder::EMPTY));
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
// exceptions. Every index is checked.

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

impl<const ARENA: usize> Recorder<ARENA> {
	const EMPTY: Self = Self {
		arena: [0; ARENA],
		used: 0,
		slots: [0; SLOTS],
		len: 0,
		full: false,
	};

	/// The record at `at`, less its length.
	fn at(&self, at: usize) -> Option<&[u8]> {
		let used = self.arena.get(..self.used)?;
		let len = u32::from_le_bytes(le(used, at)?) as usize;
		used.get(at + 4..at + 4 + len)
	}

	/// The offset for `parts`, inserting the joined record if it is new and fits.
	fn add(&mut self, parts: &[&[u8]]) -> Option<u32> {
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
				return None;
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
				return Some(at - 1);
			}
			slot = (slot + 1) & (SLOTS - 1);
		}
		// Checked once the record is known to be new, so a repeat never fills the recorder.
		if self.len + 1 > SLOTS / 4 * 3 {
			self.full = true;
			return None;
		}
		let at = self.used;
		let Some(room) = self.arena.get_mut(at..at + 4 + len) else {
			self.full = true;
			return None;
		};
		let (head, mut rest) = room.split_at_mut_checked(4)?;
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
		Some(at as u32)
	}
}

/// Runs `f` on the recorders, under their shared lock.
fn locked<R>(f: impl FnOnce(&mut Recorder<TRACE_ARENA>, &mut Recorder<CACHE_ARENA>) -> R) -> R {
	while LOCK.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
		core::hint::spin_loop();
	}
	// SAFETY: the lock gives this thread the recorders alone.
	let out = unsafe { f(&mut *RECORDER.0.get(), &mut *CACHE.0.get()) };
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
fn record(call: Call, result: i32, flags: c_int, subject: &[&[u8]], detail: &[&[u8]]) {
	record_in(MEASURING.load(Relaxed), call, result, flags, subject, detail, None);
}

enum Evidence<'a> {
	Descriptor(c_int, &'a [u8]),
	Stat(&'a [u8]),
}

/// As [`record`], for a call made while the harness has a call measured, or not.
fn record_in(
	measured: bool,
	call: Call,
	result: i32,
	flags: c_int,
	subject: &[&[u8]],
	detail: &[&[u8]],
	evidence: Option<Evidence<'_>>,
) {
	if TRACING.load(Relaxed) == Tracing::Disabled as u8 {
		return;
	}
	let header = [measured as u8, call as u8];
	let result = result.to_le_bytes();
	let flags = flags.to_le_bytes();
	let mut parts: [&[u8]; 13] = [&header, &result, &flags, b"", b"", b"", b"", b"\0", b"", b"", b"", b"", b""];
	for (part, piece) in parts[3..7].iter_mut().zip(subject) {
		*part = piece;
	}
	for (part, piece) in parts[8..].iter_mut().zip(detail) {
		*part = piece;
	}
	// Resolve the live descriptor before taking the recorder lock.
	let identity = match evidence {
		Some(Evidence::Descriptor(fd, path)) if path.first() == Some(&b'/') && !path.ends_with(b" (deleted)") => {
			descriptor_identity(fd)
		}
		_ => None,
	};
	locked(|recorder, cache| {
		if let Some(at) = recorder.add(&parts)
			&& !cache.full
		{
			let at = at.to_le_bytes();
			match evidence {
				Some(Evidence::Descriptor(_, path)) => {
					if let Some([inode, device, mount]) = identity {
						cache.add(&[&at, b"d", &inode, &device, &mount, path]);
					} else {
						// A later verifiable observation cannot stand in for this one.
						cache.add(&[&at, b"d"]);
					}
				}
				Some(Evidence::Stat(bytes)) => {
					cache.add(&[&at, b"s", bytes]);
				}
				None => {}
			}
		}
	});
}

/// The live descriptor's inode, device, and unique mount ID, from one statx call.
fn descriptor_identity(fd: c_int) -> Option<[[u8; 8]; 3]> {
	const SYS_STATX: core::ffi::c_long = 332;
	const IDENTITY_MASK: c_uint = 0x100 | 0x4000; // STATX_INO | STATX_MNT_ID_UNIQUE
	#[repr(C, align(8))]
	struct Statx([u8; 256]);
	let mut stat = Statx([0; 256]);
	let syscall = real!("syscall": Syscall);
	// SAFETY: the x86_64 statx ABI takes an empty C string and a writable 256-byte statx.
	let rc = unsafe { syscall(SYS_STATX, fd, c"".as_ptr(), AT_EMPTY_PATH, IDENTITY_MASK, &mut stat) };
	if rc == 0 && u32::from_le_bytes(le(&stat.0, 0)?) & IDENTITY_MASK == IDENTITY_MASK {
		// stx_ino, stx_dev_major + stx_dev_minor, and stx_mnt_id.
		Some([le(&stat.0, 32)?, le(&stat.0, 136)?, le(&stat.0, 144)?])
	} else {
		None
	}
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
	if fd < 0 || len <= 0 || len as usize == buf.len() {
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

/// The kernel spells this process's procfs descriptor targets with its PID.
fn own_proc(path: &[u8], suffix: &[u8]) -> bool {
	let Some(tail) = path.strip_prefix(b"/proc/") else { return false; };
	let mut digits = [0; 10];
	// SAFETY: getpid takes no arguments.
	let pid = decimal(unsafe { getpid() } as u32, &mut digits);
	tail.strip_prefix(pid) == Some(suffix)
}

/// Callers of a possible std quota probe, as offsets from the executable's entry point.
/// The runner can recognize the probe even though the syscall itself also reads metadata.
fn quota_stack<'a>(path: &[u8], call: Call, flags: c_int, stack: &'a mut [u8; QUOTA_FRAMES * 16]) -> Option<&'a [u8]> {
	let open = matches!(call, Call::Open | Call::Openat);
	let fd_stat = flags & AT_EMPTY_PATH != 0 && matches!(call, Call::Fstat | Call::Fstatat | Call::Statx);
	let quota = (open || fd_stat) && path == b"/proc/self/cgroup"
		|| path.starts_with(b"/sys/fs/cgroup/")
			&& ((open || fd_stat) && path.ends_with(b"/cpu.max")
				|| matches!(call, Call::Stat | Call::Statx) && path.ends_with(b"/cgroup.controllers"));
	if MEASURING.load(Relaxed) || !quota {
		return None;
	}
	setup_stack(stack)
}

fn setup_stack(stack: &mut [u8; QUOTA_FRAMES * 16]) -> Option<&[u8]> {
	// SAFETY: the constructor sets the trace directory before any other thread runs.
	if unsafe { (*OUT.0.get())[0] } == 0 {
		return None;
	}
	stack_offsets(stack, false)
}

/// Records the innermost executable frames for a descriptor stat. Rust's statx helper
/// returns metadata to several callers, so its caller is needed too.
fn stat_caller(stack: &mut [u8; QUOTA_FRAMES * 16]) -> Option<&[u8]> {
	stack_offsets(stack, true)
}

fn stack_offsets(stack: &mut [u8; QUOTA_FRAMES * 16], immediate: bool) -> Option<&[u8]> {
	let mut callers = [core::ptr::null_mut(); QUOTA_FRAMES];
	// SAFETY: AT_ENTRY is an auxiliary vector key, and callers has room for the requested frames.
	let (entry, count) = unsafe {
		(
			getauxval(AT_ENTRY),
			backtrace(callers.as_mut_ptr(), callers.len() as c_int),
		)
	};
	if entry == 0 || count <= 0 {
		return None;
	}
	let mut callers = callers.get(..count as usize)?;
	if immediate {
		let module = |address: *const c_void| {
			let mut info = DlInfo {
				file: core::ptr::null(),
				base: core::ptr::null_mut(),
				symbol: core::ptr::null(),
				address: core::ptr::null_mut(),
			};
			// SAFETY: dladdr accepts a code address and writes DlInfo on success.
			(unsafe { dladdr(address, &raw mut info) } != 0).then_some(info.base)
		};
		let own = module(stat_caller as *const c_void)?;
		let executable = module(entry as *const c_void)?;
		let mut guest = None;
		for (index, &caller) in callers.iter().enumerate() {
			let object = module(caller.cast_const().wrapping_sub(1))?;
			if object == own {
				continue;
			}
			if object != executable {
				return None;
			}
			let second = callers.get(index + 1).and_then(|caller| module(caller.cast_const().wrapping_sub(1)));
			let frames = if second == Some(executable) { 2 } else { 1 };
			guest = callers.get(index..index + frames);
			break;
		}
		callers = guest?;
	}
	let stack = stack.get_mut(..callers.len() * 16)?;
	for (frame, &caller) in stack.chunks_exact_mut(16).zip(callers) {
		// A return address is just past its call instruction.
		let offset = (caller as u64).wrapping_sub(1).wrapping_sub(entry as u64);
		for (digit, shift) in frame.iter_mut().zip((0..16).rev()) {
			*digit = hex((offset >> (shift * 4)) as u8 & 15);
		}
	}
	Some(stack)
}

enum Extra<'a> {
	Open(c_int),
	Stat(&'a [u8]),
}

/// Records `call`'s read of `path`, relative to `dir` when not absolute: the process's working
/// directory for [`AT_FDCWD`], or the path open as `dir` for an empty-path or relative lookup.
///
/// # Safety
///
/// `path` is a NUL-terminated string, or null.
unsafe fn read_at(
	call: Call,
	dir: c_int,
	path: *const c_char,
	result: i32,
	flags: c_int,
	detail: &[&[u8]],
	extra: Option<Extra<'_>>,
) {
	let empty_path =
		matches!(call, Call::Faccessat | Call::Fstat | Call::Fstatat | Call::Statx) && flags & AT_EMPTY_PATH != 0;
	if TRACING.load(Relaxed) == Tracing::Disabled as u8 {
		return;
	}
	let path = if path.is_null() {
		if !empty_path {
			return;
		}
		b""
	} else {
		// SAFETY: when not null, the caller hands a C string.
		unsafe { bytes(path) }
	};
	let measured = MEASURING.load(Relaxed);
	let mut opened_path = [0u8; PATH_MAX];
	let evidence = match extra {
		Some(Extra::Open(fd)) => Some(Evidence::Descriptor(fd, fd_path(fd, &mut opened_path).unwrap_or_default())),
		Some(Extra::Stat(bytes)) => Some(Evidence::Stat(bytes)),
		None => None,
	};
	let by_fd = empty_path && path.is_empty();
	// Linux ignores AT_EMPTY_PATH on a nonempty stat path. Keep it only when it selected an fd.
	let flags = if !path.is_empty() && matches!(call, Call::Fstatat | Call::Statx) {
		flags & !AT_EMPTY_PATH
	} else {
		flags
	};
	let mut buf = [0u8; PATH_MAX];
	let record_named = |call, flags, name, descriptor| {
		let mut stack = [0; QUOTA_FRAMES * 16];
		if let Some(stack) = quota_stack(name, call, flags, &mut stack) {
			let query = detail.first().copied().unwrap_or_default();
			record_in(measured, call, result, flags, &[name], &[query, stack], descriptor);
		} else if !measured && matches!(call, Call::Opendir) && name == b"/proc/self/task"
			&& let Some(stack) = setup_stack(&mut stack)
		{
			record_in(false, call, result, flags, &[name], &[stack], descriptor);
		} else if !measured
			&& result == 0
			&& by_fd
			&& matches!(call, Call::Fstat | Call::Fstatat | Call::Statx)
			&& let Some(caller) = stat_caller(&mut stack)
		{
			let query = detail.first().copied().unwrap_or_default();
			record_in(measured, call, result, flags, &[name], &[query, caller], descriptor);
		} else {
			record_in(measured, call, result, flags, &[name], detail, descriptor);
		}
	};
	if !by_fd && (path.is_empty() || path.first() == Some(&b'/')) {
		return record_named(call, flags, path, evidence);
	}
	let base: &[u8] = if dir == AT_FDCWD && !matches!(call, Call::Fstat) {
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
	if by_fd {
		let name = if base.first() == Some(&b'/') { base } else { b"?" };
		let call = match call {
			Call::Faccessat => Call::FaccessatFd,
			Call::Fstatat if dir == AT_FDCWD => Call::FstatatCwd,
			Call::Statx if dir == AT_FDCWD => Call::StatxCwd,
			_ => call,
		};
		// The descriptor already names the final object, which can itself be a symlink.
		let flags = if matches!(call, Call::Fstat | Call::Fstatat | Call::Statx) {
			flags | AT_SYMLINK_NOFOLLOW
		} else {
			flags
		};
		let descriptor =
			(result == 0 && matches!(call, Call::Fstat | Call::Fstatat | Call::Statx)).then_some(Evidence::Descriptor(dir, name));
		// For this process's procfs descriptor, readlink spells `self` as the numeric PID.
		let name = if matches!(call, Call::Fstat | Call::Fstatat | Call::Statx)
			&& own_proc(name, b"/cgroup") {
			b"/proc/self/cgroup"
		} else {
			name
		};
		record_named(call, flags, name, descriptor);
	} else {
		record_in(measured, call, result, flags, &[base, b"/", path], detail, evidence);
	}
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
type Fileno = unsafe extern "C" fn(*mut c_void) -> c_int;
type Opendir = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type Fdopendir = unsafe extern "C" fn(c_int) -> *mut c_void;
type Readdir = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type Dirfd = unsafe extern "C" fn(*mut c_void) -> c_int;
type Getdents = unsafe extern "C" fn(c_int, *mut c_void, usize) -> isize;
type Stat = unsafe extern "C" fn(*const c_char, *mut c_void) -> c_int;
type Fstat = unsafe extern "C" fn(c_int, *mut c_void) -> c_int;
type Fstatat = unsafe extern "C" fn(c_int, *const c_char, *mut c_void, c_int) -> c_int;
type Xstat = unsafe extern "C" fn(c_int, *const c_char, *mut c_void) -> c_int;
type Fxstat = unsafe extern "C" fn(c_int, c_int, *mut c_void) -> c_int;
type Fxstatat = unsafe extern "C" fn(c_int, c_int, *const c_char, *mut c_void, c_int) -> c_int;
type Statx = unsafe extern "C" fn(c_int, *const c_char, c_int, c_uint, *mut c_void) -> c_int;
type Readlink = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> isize;
type Readlinkat = unsafe extern "C" fn(c_int, *const c_char, *mut c_char, usize) -> isize;
type Access = unsafe extern "C" fn(*const c_char, c_int) -> c_int;
type Faccessat = unsafe extern "C" fn(c_int, *const c_char, c_int, c_int) -> c_int;
type Realpath = unsafe extern "C" fn(*const c_char, *mut c_char) -> *mut c_char;
type Getcwd = unsafe extern "C" fn(*mut c_char, usize) -> *mut c_char;
type Write = unsafe extern "C" fn(c_int, *const c_void, usize) -> isize;
type Affinity = unsafe extern "C" fn(c_int, usize, *mut u64) -> c_int;
type SetAffinity = unsafe extern "C" fn(c_int, usize, *const u8) -> c_int;
type SetThreadAffinity = unsafe extern "C" fn(usize, usize, *const u8) -> c_int;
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
	real_fileno = "fileno": Fileno;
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
	real_fstat = "fstat" @ "GLIBC_2.33": Fstat;
	real_fstat64 = "fstat64" @ "GLIBC_2.33": Fstat;
	real_fstatat = "fstatat" @ "GLIBC_2.33": Fstatat;
	real_fstatat64 = "fstatat64" @ "GLIBC_2.33": Fstatat;
	real_xstat = "__xstat": Xstat;
	real_xstat64 = "__xstat64": Xstat;
	real_lxstat = "__lxstat": Xstat;
	real_lxstat64 = "__lxstat64": Xstat;
	real_fxstat = "__fxstat": Fxstat;
	real_fxstat64 = "__fxstat64": Fxstat;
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
	real_sched_getaffinity = "sched_getaffinity": Affinity;
	real_sched_setaffinity = "sched_setaffinity": SetAffinity;
	real_pthread_setaffinity_np = "pthread_setaffinity_np": SetThreadAffinity;
	real_close = "close": Close;
	real_fork = "fork": Fork;
	real_posix_spawn = "posix_spawn": PosixSpawn;
	real_posix_spawnp = "posix_spawnp": PosixSpawn;
	real_system = "system": System;
	real_popen = "popen": Popen;
	real_socket = "socket": Socket;
}

/// Copies `SWOLE_INPUTS` aside as the library loads, before the process can change its
/// environment, and fails a process [`ONE_CPU`] names unless it may run on one CPU alone.
pub fn init() {
	let getenv = real_getenv();
	// SAFETY: the name is NUL-terminated.
	if !unsafe { getenv(ONE_CPU.as_ptr().cast()) }.is_null() {
		ONE.store(true, Relaxed);
		// As Rust asks: when the kernel's mask is wider than this, the call fails, and Rust counts
		// every online CPU instead.
		let mut set = [0u64; CPU_SET / 8];
		// SAFETY: the mask is as large as it says.
		let found = unsafe { real_sched_getaffinity()(0, CPU_SET, set.as_mut_ptr()) };
		if found != 0 {
			super::refuse(
				b"swole preload: sched_getaffinity fails for the 1024-CPU mask Rust's available_parallelism reads, \
				  so it would count every online CPU: the kernel has more possible CPUs than sim supports\n\0",
			);
		}
		if set.iter().map(|word| word.count_ones()).sum::<u32>() != 1 {
			super::refuse(
				b"swole preload: available_parallelism would count more than the one CPU sim pins every count to\n\0",
			);
		}
	}
	// SAFETY: the name is NUL-terminated.
	let dir = unsafe { getenv(DIR.as_ptr().cast()) };
	if dir.is_null() {
		TRACING.store(Tracing::Disabled as u8, Relaxed);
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
	let tracing = if lists_natively() { Tracing::NativeList } else { Tracing::Inputs };
	TRACING.store(tracing as u8, Relaxed);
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
	let detail: &[u8] = if set { &hash } else { b"" };
	record(call, set as i32, 0, &[name], &[detail]);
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

/// Defines path calls and records what each found, including a new descriptor's name.
macro_rules! by_path {
	($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $real:ident, $call:ident, $dir:expr, $path:ident, $flags:expr, $detail:expr, $failed:expr $(, $fd:expr)?;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($($arg: $ty),*) -> $ret {
			// SAFETY: the caller hands a C string or null.
			if let Some(empty) = unsafe { served(Call::$call, $path) } {
				let $path = empty;
				// SAFETY: the caller's arguments, but the path, as it passed them.
				return unsafe { $real()($($arg),*) };
			}
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($($arg),*) };
			let saved = errno();
			let failed: fn(&$ret) -> bool = $failed;
			let failed = failed(&out);
			// SAFETY: the caller hands a C string or null.
			let detail: &[u8] = $detail;
			let fd = by_path!(@fd out, failed $(, $fd)?);
			let mut resolved = [0; PATH_MAX];
			let mut identity = [0; 112];
			// A measured read already fails an exact count, and capturing it would add to a sampled
			// one and give each rewrite of a file it rereads a record of its own.
			let observation = fd
				.filter(|_| !MEASURING.load(Relaxed) && readable(Call::$call, $flags, detail))
				.map(|fd| opened(fd, &mut resolved, &mut identity));
			let [a, b, c, d] = observation.unwrap_or_default();
			// SAFETY: the caller hands a C string or null.
			unsafe { read_at(Call::$call, $dir, $path, result(failed, saved), $flags, &[detail, a, b, c, d],
				fd.map(Extra::Open)) };
			set_errno(saved);
			out
		}
	)*};
	(@fd $out:ident, $failed:ident, $fd:expr) => { (!$failed).then(|| ($fd)($out)) };
	(@fd $out:ident, $failed:ident) => { None };
}

/// What a process [`ONE_CPU`] names opens in place of its cgroup membership: an empty file, so
/// Rust's quota probe allocates the same and walks no cgroup whatever scope the host launched it
/// in, and finds no quota beside the one CPU it may use. Not a read of the host, so unrecorded.
///
/// # Safety
///
/// `path` is a NUL-terminated string or null.
unsafe fn served(call: Call, path: *const c_char) -> Option<*const c_char> {
	if !ONE.load(Relaxed) || path.is_null() || !matches!(call, Call::Open | Call::Openat | Call::Fopen) {
		return None;
	}
	// SAFETY: the caller hands a C string.
	let path = unsafe { bytes(path) };
	matches!(path, b"/proc/self/cgroup" | b"/proc/thread-self/cgroup").then_some(c"/dev/null".as_ptr())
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

/// Whether `call` opened a file setup can read: `flags` for an `open`, or `mode` for an `fopen`.
fn readable(call: Call, flags: c_int, mode: &[u8]) -> bool {
	match call {
		// O_PATH reads nothing, and O_TMPFILE (which includes O_DIRECTORY) makes an unnamed file.
		Call::Open | Call::Openat => flags & 0o10000000 == 0 && flags & 0o20200000 != 0o20200000 && flags & 3 != O_WRONLY,
		Call::Fopen => mode.first() == Some(&b'r') || mode.iter().take_while(|&&byte| byte != b',').any(|&byte| byte == b'+'),
		_ => false,
	}
}

/// The descriptor of a stream that fopen opened.
fn file_fd(file: *mut c_void) -> c_int {
	// SAFETY: by_path passes the stream only once fopen succeeded.
	unsafe { real_fileno()(file) }
}

by_path! {
	open(path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_open, Open, AT_FDCWD, path, flags, b"", negative, |fd| fd;
	open64(path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_open64, Open, AT_FDCWD, path, flags, b"", negative, |fd| fd;
	__open_2(path: *const c_char, flags: c_int) -> c_int = real_open_2, Open, AT_FDCWD, path, flags, b"", negative, |fd| fd;
	__open64_2(path: *const c_char, flags: c_int) -> c_int = real_open64_2, Open, AT_FDCWD, path, flags, b"", negative, |fd| fd;
	openat(dir: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_openat, Openat, dir, path, flags, b"", negative, |fd| fd;
	openat64(dir: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int = real_openat64, Openat, dir, path, flags, b"", negative, |fd| fd;
	__openat_2(dir: c_int, path: *const c_char, flags: c_int) -> c_int = real_openat_2, Openat, dir, path, flags, b"", negative, |fd| fd;
	__openat64_2(dir: c_int, path: *const c_char, flags: c_int) -> c_int = real_openat64_2, Openat, dir, path, flags, b"", negative, |fd| fd;
	// SAFETY: fopen's mode is a C string.
	fopen(path: *const c_char, mode: *const c_char) -> *mut c_void = real_fopen, Fopen, AT_FDCWD, path, 0, unsafe { string(mode) }, null, file_fd;
	// SAFETY: as fopen's.
	fopen64(path: *const c_char, mode: *const c_char) -> *mut c_void = real_fopen64, Fopen, AT_FDCWD, path, 0, unsafe { string(mode) }, null, file_fd;
	opendir(path: *const c_char) -> *mut c_void = real_opendir, Opendir, AT_FDCWD, path, 0, b"", null, stream_fd;
	access(path: *const c_char, mode: c_int) -> c_int = real_access, Access, AT_FDCWD, path, 0, &mode.to_le_bytes(), negative;
	faccessat(dir: c_int, path: *const c_char, mode: c_int, flags: c_int) -> c_int = real_faccessat, Faccessat, dir, path, flags, &mode.to_le_bytes(), negative;
	realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char = real_realpath, Realpath, AT_FDCWD, path, 0, b"", null_char;
	canonicalize_file_name(path: *const c_char) -> *mut c_void = real_canonicalize, Realpath, AT_FDCWD, path, 0, b"", null;
}

/// A benchmark can use the absolute launch path as data. Internal path resolution uses
/// the real function directly and records only the path that the original call observed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char {
	// SAFETY: libc receives the caller's original arguments, including a possible null buffer.
	let out = unsafe { real_getcwd()(buf, size) };
	let saved = errno();
	let path = if out.is_null() {
		b"?".as_slice()
	} else {
		// SAFETY: on success libc returns a NUL-terminated string.
		unsafe { bytes(out) }
	};
	record(Call::Getcwd, result(out.is_null(), saved), 0, &[path], &[]);
	set_errno(saved);
	out
}

/// Defines the stats on a descriptor or on a path relative to one.
macro_rules! stat_at {
	($($name:ident($($arg:ident: $ty:ty),*) = $real:ident, $call:ident, $dir:expr, $path:expr, $flags:expr, $buf:ident;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($($arg: $ty),*) -> c_int {
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($($arg),*) };
			let saved = errno();
			// SAFETY: successful legacy stats initialize the fields of the caller's stat buffer.
			let stat = (out == 0).then(|| unsafe { stat::legacy($buf) });
			let extra = stat.as_ref().map(|bytes| Extra::Stat(bytes));
			// SAFETY: the path is the caller's C string, or null for descriptor stats.
			unsafe { read_at(Call::$call, $dir, $path, result(out < 0, saved), $flags, &[], extra) };
			set_errno(saved);
			out
		}
	)*};
}

stat_at! {
	stat(path: *const c_char, buf: *mut c_void) = real_stat, Stat, AT_FDCWD, path, 0, buf;
	stat64(path: *const c_char, buf: *mut c_void) = real_stat64, Stat, AT_FDCWD, path, 0, buf;
	lstat(path: *const c_char, buf: *mut c_void) = real_lstat, Lstat, AT_FDCWD, path, 0, buf;
	lstat64(path: *const c_char, buf: *mut c_void) = real_lstat64, Lstat, AT_FDCWD, path, 0, buf;
	__xstat(ver: c_int, path: *const c_char, buf: *mut c_void) = real_xstat, Stat, AT_FDCWD, path, 0, buf;
	__xstat64(ver: c_int, path: *const c_char, buf: *mut c_void) = real_xstat64, Stat, AT_FDCWD, path, 0, buf;
	__lxstat(ver: c_int, path: *const c_char, buf: *mut c_void) = real_lxstat, Lstat, AT_FDCWD, path, 0, buf;
	__lxstat64(ver: c_int, path: *const c_char, buf: *mut c_void) = real_lxstat64, Lstat, AT_FDCWD, path, 0, buf;
	fstat(fd: c_int, buf: *mut c_void) = real_fstat, Fstat, fd, core::ptr::null(), AT_EMPTY_PATH, buf;
	fstat64(fd: c_int, buf: *mut c_void) = real_fstat64, Fstat, fd, core::ptr::null(), AT_EMPTY_PATH, buf;
	__fxstat(ver: c_int, fd: c_int, buf: *mut c_void) = real_fxstat, Fstat, fd, core::ptr::null(), AT_EMPTY_PATH, buf;
	__fxstat64(ver: c_int, fd: c_int, buf: *mut c_void) = real_fxstat64, Fstat, fd, core::ptr::null(), AT_EMPTY_PATH, buf;
	fstatat(dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fstatat, Fstatat, dir, path, flags, buf;
	fstatat64(dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fstatat64, Fstatat, dir, path, flags, buf;
	__fxstatat(ver: c_int, dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fxstatat, Fstatat, dir, path, flags, buf;
	__fxstatat64(ver: c_int, dir: c_int, path: *const c_char, buf: *mut c_void, flags: c_int) = real_fxstatat64, Fstatat, dir, path, flags, buf;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn statx(dir: c_int, path: *const c_char, flags: c_int, mask: c_uint, buf: *mut c_void) -> c_int {
	// SAFETY: the caller's arguments, as it passed them.
	let out = unsafe { real_statx()(dir, path, flags, mask, buf) };
	let saved = errno();
	let snapshot = if out == 0 {
		// SAFETY: on success, the caller's buffer holds the initialized statx fields.
		unsafe { stat::extended(buf, mask) }
	} else {
		None
	};
	let extra = (out == 0).then(|| Extra::Stat(snapshot.as_ref().map_or(&[], |bytes| bytes.as_slice())));
	// SAFETY: the path is the caller's C string, or null for the empty-path form.
	unsafe { read_at(Call::Statx, dir, path, result(out < 0, saved), flags, &[&mask.to_le_bytes()], extra) };
	set_errno(saved);
	out
}

// Other processes and connections: what a child prints or a peer sends is no file this trace
// holds, and a child that loads no preload (a static binary, a cleared environment) leaves no
// trace of its own, so the parent records that it started one. The subject is `/`, since the
// call has no path; swole refuses to keep a result that depended on one.

/// Records that a process or a connection was started. Never as a measured read: it takes no
/// input in, so only swole's reuse refuses it, and a benchmark that makes a socket still counts.
fn started(call: Call) {
	record_in(false, call, 0, 0, &[b"/"], &[], None);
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

/// Fails a process [`ONE_CPU`] names that asks for more than one CPU, since `available_parallelism`
/// would then count them while the fingerprint still says one.
fn widens(size: usize, mask: *const u8) {
	if !ONE.load(Relaxed) || mask.is_null() {
		return;
	}
	// SAFETY: the caller's mask is as large as it says.
	let set = unsafe { core::slice::from_raw_parts(mask, size) };
	if set.iter().map(|byte| byte.count_ones()).sum::<u32>() > 1 {
		super::refuse(b"swole preload: the benchmark asks for more than the one CPU sim pins every count to\n\0");
	}
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_getaffinity(pid: c_int, size: usize, mask: *mut u8) -> c_int {
	native_input(b"CPU affinity");
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_sched_getaffinity()(pid, size, mask.cast()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_setaffinity(pid: c_int, size: usize, mask: *const u8) -> c_int {
	widens(size, mask);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_sched_setaffinity()(pid, size, mask) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_setaffinity_np(thread: usize, size: usize, mask: *const u8) -> c_int {
	widens(size, mask);
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { real_pthread_setaffinity_np()(thread, size, mask) }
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
			&[target(buf, len)],
			None,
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
	unsafe {
		read_at(
			Call::Readlinkat,
			dir,
			path,
			result(len < 0, saved),
			0,
			&[target(buf, len)],
			None,
		)
	};
	set_errno(saved);
	len
}

/// Records a read of the directory open as `fd`, which a listing makes of no path.
fn listed(call: Call, fd: c_int, err: i32) {
	let mut buf = [0u8; PATH_MAX];
	let path = fd_path(fd, &mut buf).unwrap_or(b"?");
	let descriptor = (err == 0 && matches!(call, Call::Fdopendir)).then_some(Evidence::Descriptor(fd, path));
	let path = if own_proc(path, b"/task") { b"/proc/self/task" } else { path };
	let measured = MEASURING.load(Relaxed);
	let mut stack = [0; QUOTA_FRAMES * 16];
	if !measured && matches!(call, Call::Readdir) && path == b"/proc/self/task"
		&& let Some(stack) = setup_stack(&mut stack)
	{
		record_in(false, call, err, 0, &[path], &[stack], descriptor);
	} else {
		record_in(measured, call, err, 0, &[path], &[], descriptor);
	}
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

/// Defines the reads of an open directory's entries, which expose real inode and offset data.
macro_rules! listing {
	($($name:ident($arg:ident: $ty:ty) -> $ret:ty = $real:ident, $fd:expr, $call:ident, $($extra:ident: $extra_ty:ty),*;)*) => {$(
		#[unsafe(no_mangle)]
		pub unsafe extern "C" fn $name($arg: $ty $(, $extra: $extra_ty)*) -> $ret {
			// SAFETY: the caller's arguments, as it passed them.
			let out = unsafe { $real()($arg $(, $extra)*) };
			if cfg!(sim) || MEASURING.load(Relaxed) {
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

impl Out {
	fn open(dir: &[u8], name: &[u8]) -> Self {
		let mut path = [0u8; PATH_MAX];
		copy(&mut path, dir);
		let mut file = Self {
			fd: -1,
			buf: [0; 4096],
			len: 0,
			failed: false,
		};
		file.put(name);
		// SAFETY: getpid takes nothing.
		file.number(unsafe { getpid() });
		// init left room for the name and its NUL.
		copy(
			path.get_mut(dir.len()..).unwrap_or_default(),
			file.buf.get(..file.len).unwrap_or_default(),
		);
		file.len = 0;
		// SAFETY: `path` is NUL-terminated, within PATH_MAX by init's check.
		file.fd = unsafe { real_open()(path.as_ptr().cast(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0o600) };
		file.failed = file.fd < 0;
		file
	}

	/// Writes the common fields of a trace line without its newline.
	fn record(&mut self, record: &[u8]) {
		let (Some([phase, call]), Some(result), Some(flags)) =
			(le::<2>(record, 0), le::<4>(record, 2), le::<4>(record, 6))
		else {
			return;
		};
		let call = call as usize;
		let rest = record.get(10..).unwrap_or_default();
		let split = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
		let (subject, detail) = rest.split_at_checked(split).unwrap_or((rest, b""));
		let detail = detail.get(1..).unwrap_or_default();
		self.put(if phase != 0 { b"measured " } else { b"setup " });
		self.put(NAMES.get(call).copied().unwrap_or(b"?"));
		self.put(b" ");
		self.number(i32::from_le_bytes(result));
		self.put(b" ");
		self.number(i32::from_le_bytes(flags));
		self.put(b" ");
		self.escaped(subject);
		if call <= Call::SecureGetenv as usize {
			if let Some(hash) = le::<8>(detail, 0) {
				self.put(b" ");
				self.hex(u64::from_le_bytes(hash));
			}
		} else if [
			Call::Access as usize,
			Call::Faccessat as usize,
			Call::FaccessatFd as usize,
			Call::Statx as usize,
			Call::StatxCwd as usize,
		]
		.contains(&call)
		{
			if let Some((number, stack)) = detail.split_first_chunk::<4>() {
				self.put(b" ");
				self.number(i32::from_le_bytes(*number));
				if !stack.is_empty() {
					self.put(b" ");
					self.escaped(stack);
				}
			}
		} else if !detail.is_empty() && [Call::Open as usize, Call::Openat as usize, Call::Fopen as usize].contains(&call) {
			for field in detail.split(|&byte| byte == 0) {
				self.put(b" ");
				self.escaped(field);
			}
		} else if !detail.is_empty() {
			self.put(b" ");
			self.escaped(detail);
		}
	}

	fn hex(&mut self, n: u64) {
		for shift in (0..16).rev() {
			self.put(&[hex((n >> (shift * 4)) as u8 & 15)]);
		}
	}

	fn finish(&mut self, full: bool) {
		self.put(if full { b"full\n" } else { b"end\n" });
		self.flush();
		if self.fd >= 0 {
			// SAFETY: the descriptor this writer opened.
			unsafe { real_close()(self.fd) };
		}
	}
}

/// Writes `inputs.<pid>` as phase, call, result, flags, subject, and optional detail per line.
/// A possible CPU quota probe includes its caller addresses, after the mask for statx.
/// Setup's other readable opens append, after `fopen`'s mode or an empty field, the resolved path
/// and either the identity (device, inode, size, mtime and ctime in fixed-width hex), `path` (no
/// regular file), `unlinked` (a regular file with no name left), `pseudo`, or `unknown`.
/// A `window` line says the harness measured a call. A partial trace ends in `full`, which
/// fails a measurement. The bounded `cache.<pid>` sidecar attaches descriptor or stat evidence
/// to trace lines. It can be incomplete without affecting the count.
extern "C" fn flush() {
	// SAFETY: written only by the constructor.
	let out = unsafe { &*OUT.0.get() };
	let dir_len = out.iter().position(|&b| b == 0).unwrap_or(0);
	let Some(dir) = out.get(..dir_len).filter(|dir| !dir.is_empty()) else {
		return;
	};
	let saved = errno();
	locked(|recorder, cache| {
		let mut file = Out::open(dir, b"/inputs.");
		let mut at = 0;
		while let Some(record) = recorder.at(at) {
			at += 4 + record.len();
			file.record(record);
			file.put(b"\n");
		}
		if MEASURED.load(Relaxed) {
			file.put(b"window\n");
		}
		file.finish(recorder.full);

		if cache.used == 0 && !cache.full {
			return;
		}
		let mut file = Out::open(dir, b"/cache.");
		let mut at = 0;
		while let Some(observation) = cache.at(at) {
			at += 4 + observation.len();
			let Some(offset) = le::<4>(observation, 0) else { break };
			let Some(record) = recorder.at(u32::from_le_bytes(offset) as usize) else {
				break;
			};
			file.record(record);
			file.put(b"\t");
			match observation.get(4..) {
				Some([b'd', descriptor @ ..]) => {
					file.put(b"d");
					if let Some(path) = descriptor.get(24..) {
						for at in [0, 8, 16] {
							file.put(b" ");
							file.hex(u64::from_le_bytes(le(descriptor, at).unwrap_or_default()));
						}
						file.put(b" ");
						file.escaped(path);
					}
				}
				Some([b's', snapshot @ ..]) => {
					file.put(b"s ");
					file.escaped(snapshot);
				}
				_ => {}
			}
			file.put(b"\n");
		}
		file.finish(cache.full);
	});
	set_errno(saved);
}

#[used]
#[unsafe(link_section = ".fini_array")]
static FINI: extern "C" fn() = flush;
