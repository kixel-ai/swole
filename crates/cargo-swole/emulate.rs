//! The instructions that read the CPU's clock and randomness without the kernel, `rdtsc`, `rdtscp`,
//! `rdrand`, and `rdseed`, which Valgrind runs on the host, so they would move a count from run to
//! run. swole writes the executable it runs under Valgrind with `ud2` over each, at the sites
//! `SWOLE_PATCHES` lists, and this handler of the `SIGILL` each raises answers from a fixed-seed
//! clock and stream instead, while the process sets up. A site the measured call reaches fails the
//! run, since the handler's own instructions would enter its count.
//!
//! The process's own `SIGILL` handler, which `sigaction` and `signal` record rather than install,
//! still gets each `SIGILL` no site raised.

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*};

// What `real!` reaches by name.
use super::{RTLD_NEXT, abort, dlsym, refuse};

unsafe extern "C" {
	fn getauxval(kind: usize) -> usize;
	fn raise(sig: c_int) -> c_int;
}

const SIGILL: c_int = 4;
const SA_SIGINFO: c_ulong = 4;
const SA_RESETHAND: c_ulong = 0x8000_0000;
const SA_RESTART: c_ulong = 0x1000_0000;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const SIG_ERR: usize = usize::MAX;
const AT_PHDR: usize = 3;
const AT_PHNUM: usize = 5;
const PT_LOAD: u32 = 1;
const PT_PHDR: u32 = 6;
const PF_X: u32 = 1;

/// The most sites the table holds, as swole caps them.
const MAX: usize = 4096;

/// Where the emulated time-stamp counter starts, and what its steps mix with.
const TSC: u64 = 1 << 40;
const SEED: u64 = super::SEED ^ 0x7264_7473_635f_7264;

/// glibc's `struct sigaction` on x86_64.
#[repr(C)]
pub struct Sigaction {
	handler: usize,
	mask: [u64; 16],
	flags: c_ulong,
	restorer: usize,
}

#[repr(C)]
struct Phdr {
	kind: u32,
	flags: u32,
	offset: u64,
	vaddr: u64,
	paddr: u64,
	filesz: u64,
	memsz: u64,
	align: u64,
}

#[derive(Clone, Copy)]
struct Site {
	vaddr: u64,
	kind: u8,
	len: u8,
	/// The general register `rdrand` and `rdseed` write, as the instruction encodes it.
	register: u8,
	width: u8,
}

struct Table {
	sites: [Site; MAX],
	len: usize,
	/// Where the executable loaded, which each site's address is offset by.
	base: u64,
}

struct Shared<T>(UnsafeCell<T>);

// SAFETY: TABLE is written once, by the constructor, before any other thread runs, and APP's mask
// and restorer are read and written only by `sigaction`, as the process's own calls race.
unsafe impl<T> Sync for Shared<T> {}

static TABLE: Shared<Table> = Shared(UnsafeCell::new(Table {
	sites: [Site {
		vaddr: 0,
		kind: 0,
		len: 0,
		register: 0,
		width: 0,
	}; MAX],
	len: 0,
	base: 0,
}));

/// Whether this process runs a patched executable, so its `SIGILL` handler is this library's.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The process's own `SIGILL` disposition, which its `sigaction` and `signal` calls set.
static APP_HANDLER: AtomicUsize = AtomicUsize::new(SIG_DFL);
static APP_FLAGS: AtomicU64 = AtomicU64::new(0);
static APP_REST: Shared<([u64; 16], usize)> = Shared(UnsafeCell::new(([0; 16], 0)));

static CLOCK: AtomicU64 = AtomicU64::new(TSC);
static DRAWN: AtomicU64 = AtomicU64::new(0);

type SigactionFn = unsafe extern "C" fn(c_int, *const Sigaction, *mut Sigaction) -> c_int;

fn real_sigaction() -> SigactionFn {
	real!("sigaction": SigactionFn)
}

fn mix(mut z: u64) -> u64 {
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// Reads `SWOLE_PATCHES`, and when the executable is the one it lists, takes over `SIGILL`.
pub fn init() {
	let getenv = real!(fn getenv: unsafe extern "C" fn(*const c_char) -> *mut c_char);
	// SAFETY: the name is a C string, and any value one, readable in this constructor.
	let value = unsafe { getenv(c"SWOLE_PATCHES".as_ptr()) };
	if value.is_null() {
		return;
	}
	// SAFETY: as above.
	let value = unsafe { core::ffi::CStr::from_ptr(value) }.to_bytes();
	// SAFETY: only this constructor writes the table, before any other thread runs.
	let table = unsafe { &mut *TABLE.0.get() };
	if !parse(value, table) {
		refuse(b"swole: SWOLE_PATCHES is malformed\n\0");
	}
	let Some((base, code)) = executable() else {
		refuse(b"swole: cannot find where the patched executable loaded\n\0");
	};
	table.base = base;
	// A process the patched one runs inherits the list but not the patches.
	let mut patched = 0;
	for site in &table.sites[..table.len] {
		let start = base.wrapping_add(site.vaddr);
		let end = start.wrapping_add(site.len as u64);
		if !code(start, end) {
			return;
		}
		// SAFETY: the site lies in a mapped executable segment.
		let bytes = unsafe { core::slice::from_raw_parts(start as *const u8, site.len as usize) };
		if bytes == replacement(site, &mut [0; 15]) {
			patched += 1;
		}
	}
	match patched {
		0 => return,
		n if n == table.len => {}
		_ => refuse(b"swole: the executable holds only some of the patches SWOLE_PATCHES lists\n\0"),
	}
	let ours = Sigaction {
		handler: handle as extern "C" fn(c_int, *mut c_void, *mut c_void) as usize,
		mask: [0; 16],
		flags: SA_SIGINFO,
		restorer: 0,
	};
	let mut old = Sigaction {
		handler: 0,
		mask: [0; 16],
		flags: 0,
		restorer: 0,
	};
	// SAFETY: both point to live structs of the type glibc takes.
	if unsafe { real_sigaction()(SIGILL, &ours, &mut old) } != 0 {
		refuse(b"swole: cannot handle SIGILL for the patched instructions\n\0");
	}
	APP_HANDLER.store(old.handler, Relaxed);
	APP_FLAGS.store(old.flags, Relaxed);
	// SAFETY: no other thread runs yet.
	unsafe { *APP_REST.0.get() = (old.mask, old.restorer) };
	ACTIVE.store(true, Release);
}

/// Parses `<vaddr>:<kind>:<len>:<register>:<width>`, in hex, comma-separated, sorted by address.
fn parse(value: &[u8], table: &mut Table) -> bool {
	fn hex(field: &[u8]) -> Option<u64> {
		if field.is_empty() || field.len() > 16 {
			return None;
		}
		field
			.iter()
			.try_fold(0u64, |n, &byte| Some(n << 4 | (byte as char).to_digit(16)? as u64))
	}
	let mut last = None;
	for entry in value.split(|&byte| byte == b',') {
		let mut fields = entry.split(|&byte| byte == b':').map(hex);
		let (Some(Some(vaddr)), Some(Some(kind)), Some(Some(len)), Some(Some(register)), Some(Some(width)), None) = (
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
			fields.next(),
		) else {
			return false;
		};
		let valid = match kind {
			0 => len == 2 && width == 0,
			1 => len == 3 && width == 0,
			2 | 3 => (3..=15).contains(&len) && register < 16 && matches!(width, 2 | 4 | 8),
			_ => false,
		};
		if !valid || table.len == MAX || last.is_some_and(|last| vaddr <= last) {
			return false;
		}
		last = Some(vaddr);
		table.sites[table.len] = Site {
			vaddr,
			kind: kind as u8,
			len: len as u8,
			register: register as u8,
			width: width as u8,
		};
		table.len += 1;
	}
	table.len > 0
}

/// The bytes swole writes over `site`, as `Site::replacement` in its patch module writes them.
fn replacement<'a>(site: &Site, buf: &'a mut [u8; 15]) -> &'a [u8] {
	let bytes = &mut buf[..site.len as usize];
	bytes.fill(0x90);
	bytes[..2].copy_from_slice(&[0x0f, 0x0b]);
	if site.kind >= 2 {
		bytes[2] = 0xf9;
	}
	bytes
}

/// Where the executable loaded, from its program headers, and whether a range lies in one of its
/// executable segments.
fn executable() -> Option<(u64, impl Fn(u64, u64) -> bool)> {
	// SAFETY: getauxval reads the auxiliary vector the kernel handed the process.
	let (phdr, count) = unsafe { (getauxval(AT_PHDR), getauxval(AT_PHNUM)) };
	if phdr == 0 || count == 0 {
		return None;
	}
	// SAFETY: the kernel maps the executable's program headers where the vector says.
	let phdrs: &'static [Phdr] = unsafe { core::slice::from_raw_parts(phdr as *const Phdr, count) };
	let base = (phdr as u64).wrapping_sub(phdrs.iter().find(|p| p.kind == PT_PHDR)?.vaddr);
	let code = move |start: u64, end: u64| {
		phdrs.iter().any(|p| {
			let from = base.wrapping_add(p.vaddr);
			p.kind == PT_LOAD && p.flags & PF_X != 0 && from <= start && start < end && end <= from + p.filesz
		})
	};
	Some((base, code))
}

/// The general registers of a signal's context, in the kernel's `gregs` order.
fn gregs(context: *mut c_void) -> *mut [u64; 23] {
	// x86_64's ucontext_t: flags, link, and a 24-byte stack_t precede the registers.
	context.cast::<u8>().wrapping_add(40).cast()
}

const RIP: usize = 16;
const RAX: usize = 13;
const RCX: usize = 14;
const RDX: usize = 12;

/// Each encoded register number's index in `gregs`.
const ENCODED: [usize; 16] = [13, 14, 12, 11, 15, 10, 9, 8, 0, 1, 2, 3, 4, 5, 6, 7];

extern "C" fn handle(sig: c_int, info: *mut c_void, context: *mut c_void) {
	// SAFETY: the kernel hands an SA_SIGINFO handler its context.
	let regs = unsafe { &mut *gregs(context) };
	// SAFETY: the table is immutable once active.
	let table = unsafe { &*TABLE.0.get() };
	let rip = regs[RIP];
	let vaddr = rip.wrapping_sub(table.base);
	let found = table.sites[..table.len].binary_search_by_key(&vaddr, |site| site.vaddr);
	let Ok(index) = found else {
		forward(sig, info, context);
		return;
	};
	let site = table.sites[index];
	if super::trace::measuring() {
		measured(&site, vaddr);
	}
	match site.kind {
		0 | 1 => {
			let tsc = tick();
			regs[RAX] = tsc & 0xffff_ffff;
			regs[RDX] = tsc >> 32;
			if site.kind == 1 {
				// IA32_TSC_AUX: processor 0.
				regs[RCX] = 0;
			}
			regs[RIP] = rip + site.len as u64;
		}
		_ => {
			let value = mix(SEED.wrapping_add((DRAWN.fetch_add(1, Relaxed) + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)));
			let reg = &mut regs[ENCODED[site.register as usize]];
			*reg = match site.width {
				8 => value,
				4 => value & 0xffff_ffff,
				_ => *reg & !0xffff | value & 0xffff,
			};
			// Past `ud2`, onto the `stc` that reports success, since Valgrind restores the flags
			// as they were when the signal arrived, whatever the handler writes.
			regs[RIP] = rip + 2;
		}
	}
}

/// The next reading of the emulated time-stamp counter, which steps 1 to 4096 ticks, by a mix of
/// where it is, so a source that tests its deltas for variety sees some.
fn tick() -> u64 {
	let step = |tsc: u64| tsc + 1 + (mix(tsc ^ SEED) & 0xfff);
	match CLOCK.fetch_update(Relaxed, Relaxed, |tsc| Some(step(tsc))) {
		Ok(tsc) | Err(tsc) => step(tsc),
	}
}

/// Fails a run whose measured call reached a site.
fn measured(site: &Site, vaddr: u64) -> ! {
	let name: &[u8] = match site.kind {
		0 => b"rdtsc",
		1 => b"rdtscp",
		2 => b"rdrand",
		_ => b"rdseed",
	};
	let mut line = [0u8; 192];
	let mut at = 0;
	let mut put = |bytes: &[u8]| {
		line[at..at + bytes.len()].copy_from_slice(bytes);
		at += bytes.len();
	};
	put(b"swole: ");
	put(name);
	put(b" at 0x");
	let digits = (64 - vaddr.leading_zeros()).div_ceil(4).max(1);
	for shift in (0..digits).rev() {
		put(&[b"0123456789abcdef"[(vaddr >> (shift * 4) & 0xf) as usize]]);
	}
	put(b" ran inside a measured call, which reads the host's clock or randomness, so no count would repeat\n\0");
	refuse(&line[..at])
}

/// Hands a `SIGILL` no site raised to the process's own disposition.
fn forward(sig: c_int, info: *mut c_void, context: *mut c_void) {
	let handler = APP_HANDLER.load(Relaxed);
	let flags = APP_FLAGS.load(Relaxed);
	if handler == SIG_DFL || handler == SIG_IGN {
		// SAFETY: info is the kernel's siginfo_t, whose si_code follows two ints.
		let sent = unsafe { *info.cast::<c_int>().add(2) } <= 0;
		if handler == SIG_IGN && sent {
			return;
		}
		let default = Sigaction {
			handler: SIG_DFL,
			mask: [0; 16],
			flags: 0,
			restorer: 0,
		};
		// SAFETY: a live struct of the type glibc takes.
		unsafe { real_sigaction()(SIGILL, &default, core::ptr::null_mut()) };
		// A faulting instruction faults again on return, now into the default action; a sent
		// signal is sent again, delivered once this handler returns and unblocks it.
		if sent {
			// SAFETY: raise takes any signal.
			unsafe { raise(SIGILL) };
		}
		return;
	}
	if flags & SA_RESETHAND != 0 {
		APP_HANDLER.store(SIG_DFL, Relaxed);
	}
	if flags & SA_SIGINFO != 0 {
		// SAFETY: the process installed this as a three-argument handler.
		let handler: extern "C" fn(c_int, *mut c_void, *mut c_void) = unsafe { core::mem::transmute(handler) };
		handler(sig, info, context);
	} else {
		// SAFETY: the process installed this as a one-argument handler.
		let handler: extern "C" fn(c_int) = unsafe { core::mem::transmute(handler) };
		handler(sig);
	}
}

/// glibc's `sigaction`: `SIGILL` records the process's disposition while this library handles it.
///
/// # Safety
///
/// As glibc's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sigaction(sig: c_int, act: *const Sigaction, old: *mut Sigaction) -> c_int {
	if sig != SIGILL || !ACTIVE.load(Acquire) {
		// SAFETY: as the caller passed them.
		return unsafe { real_sigaction()(sig, act, old) };
	}
	// SAFETY: APP_REST is touched only here and by init, before any thread runs.
	let rest = unsafe { &mut *APP_REST.0.get() };
	if !old.is_null() {
		// SAFETY: the caller hands a writable struct.
		unsafe {
			*old = Sigaction {
				handler: APP_HANDLER.load(Relaxed),
				mask: rest.0,
				flags: APP_FLAGS.load(Relaxed),
				restorer: rest.1,
			}
		};
	}
	if !act.is_null() {
		// SAFETY: the caller hands a readable struct.
		let act = unsafe { &*act };
		*rest = (act.mask, act.restorer);
		APP_FLAGS.store(act.flags, Relaxed);
		APP_HANDLER.store(act.handler, Relaxed);
	}
	0
}

/// glibc's `signal`, which reaches its `sigaction` without the dynamic linker.
///
/// # Safety
///
/// As glibc's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn signal(sig: c_int, handler: usize) -> usize {
	if sig != SIGILL || !ACTIVE.load(Acquire) {
		let real = real!("signal": unsafe extern "C" fn(c_int, usize) -> usize);
		// SAFETY: as the caller passed them.
		return unsafe { real(sig, handler) };
	}
	if handler == SIG_ERR {
		super::set_errno(super::EINVAL);
		return SIG_ERR;
	}
	// glibc's `signal` has BSD semantics: restart, and the handler stays installed.
	let act = Sigaction {
		handler,
		mask: [0; 16],
		flags: SA_RESTART,
		restorer: 0,
	};
	let mut old = Sigaction {
		handler: 0,
		mask: [0; 16],
		flags: 0,
		restorer: 0,
	};
	// SAFETY: both point to live structs.
	unsafe { sigaction(sig, &act, &mut old) };
	old.handler
}
