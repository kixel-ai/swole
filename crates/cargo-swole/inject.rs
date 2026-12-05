//! The library swole injects into a Windows benchmark process for `bench`'s allocation pass, before
//! the process runs: it counts heap allocations as `allocs.rs` does, and the threads the process
//! starts, which the harness reads around each call. It rewrites the `HeapAlloc`, `HeapReAlloc`,
//! and `HeapFree` entries of every module's import and delay-load tables, each loaded module's as
//! it loads and every later one's as the loader reports it, while this library's own imports reach
//! the originals.
//!
//! Built by build.rs as a `no_std` cdylib for x86_64 Windows, linked by the toolchain's lld with
//! `raw-dylib` imports, so it needs no MSVC linker or import library and builds from any host.

#![no_std]

use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};

mod allocs;

use allocs::{allocated, freed, resized, resizing};

type Handle = *mut c_void;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
	fn HeapAlloc(heap: Handle, flags: u32, size: usize) -> *mut c_void;
	fn HeapReAlloc(heap: Handle, flags: u32, ptr: *mut c_void, size: usize) -> *mut c_void;
	fn HeapFree(heap: Handle, flags: u32, ptr: *mut c_void) -> i32;
	fn VirtualProtect(at: *const c_void, len: usize, protect: u32, old: *mut u32) -> i32;
	fn GetStdHandle(which: u32) -> Handle;
	fn WriteFile(file: Handle, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
	fn GetCurrentProcess() -> Handle;
	fn TerminateProcess(process: Handle, code: u32) -> i32;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
	fn LdrRegisterDllNotification(
		flags: u32,
		notify: unsafe extern "system" fn(u32, *const Loaded, *mut c_void),
		context: *mut c_void,
		cookie: *mut *mut c_void,
	) -> i32;
	fn RtlDllShutdownInProgress() -> u8;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	refuse(b"swole heap: panicked\n\0")
}

/// Writes `line`, NUL-terminated, to stderr, then ends the process, so the pass fails rather than
/// report counts it could not keep.
fn refuse(line: &[u8]) -> ! {
	say(line);
	// SAFETY: the pseudo-handle names this process, which ends here.
	unsafe {
		TerminateProcess(GetCurrentProcess(), 3);
	}
	loop {
		core::hint::spin_loop();
	}
}

/// Writes `line`, NUL-terminated, to stderr.
fn say(line: &[u8]) {
	let mut written = 0;
	// SAFETY: `line` holds its bytes, less the NUL; STD_ERROR_HANDLE is -12.
	unsafe {
		WriteFile(
			GetStdHandle(-12i32 as u32),
			line.as_ptr(),
			line.len().saturating_sub(1) as u32,
			&mut written,
			core::ptr::null_mut(),
		);
	}
}

// The replacements, which forward each call to this library's own import of the original.

/// Whether the process is exiting, so the replacements forward each call alone: the exit ended
/// every other thread wherever it was, maybe holding the table's lock, before the exiting one
/// runs each module's teardown, which frees.
fn exiting() -> bool {
	// SAFETY: takes nothing, and reads only the loader's state.
	unsafe { RtlDllShutdownInProgress() != 0 }
}

unsafe extern "system" fn counted_alloc(heap: Handle, flags: u32, size: usize) -> *mut c_void {
	// SAFETY: the caller's arguments, as it passed them.
	let ptr = unsafe { HeapAlloc(heap, flags, size) };
	if !exiting() {
		allocated(ptr, size);
	}
	ptr
}

/// A `HeapReAlloc` counts as freeing the old block and allocating the new, as Rust's
/// `GlobalAlloc::realloc` replaces one layout with another.
unsafe extern "system" fn counted_realloc(heap: Handle, flags: u32, ptr: *mut c_void, size: usize) -> *mut c_void {
	if exiting() {
		// SAFETY: the caller's arguments, as it passed them.
		return unsafe { HeapReAlloc(heap, flags, ptr, size) };
	}
	// Out of the table first, since once the heap frees it another thread may take its address,
	// but live until the call returns.
	let old = resizing(ptr);
	// SAFETY: the caller's arguments, as it passed them.
	let moved = unsafe { HeapReAlloc(heap, flags, ptr, size) };
	// A failed resize leaves the block as it was.
	resized(ptr, old, !moved.is_null(), moved, size);
	moved
}

unsafe extern "system" fn counted_free(heap: Handle, flags: u32, ptr: *mut c_void) -> i32 {
	if !exiting() {
		freed(ptr);
	}
	// SAFETY: the caller's arguments, as it passed them.
	unsafe { HeapFree(heap, flags, ptr) }
}

// Threads: how many the process has started, which the harness reads around each case's call, so
// a thread the call starts and joins, gone by the call's end, still marks the case as one other
// threads ran beside. Counted as each new thread attaches to this library, which the thread that
// injected it, there before it loaded, never does.

static STARTED: AtomicU64 = AtomicU64::new(0);

/// How many threads the process has started since this library loaded.
#[unsafe(no_mangle)]
pub extern "C" fn swole_threads_started() -> u64 {
	STARTED.load(Relaxed)
}

/// The replacement of the import `name`, NUL-terminated, if this library replaces it.
fn replacement(name: *const u8) -> Option<*const c_void> {
	let replacements: [(&[u8], *const c_void); 3] = [
		(b"HeapAlloc\0", counted_alloc as *const c_void),
		(b"HeapReAlloc\0", counted_realloc as *const c_void),
		(b"HeapFree\0", counted_free as *const c_void),
	];
	replacements
		.into_iter()
		.find(|(wanted, _)| starts(name, wanted, false) == Some(true))
		.map(|(_, with)| with)
}

/// Whether the NUL-terminated `name` starts with `wanted`, ignoring ASCII case when `fold`:
/// `Some(true)` when it is all of `name`, as `wanted`'s own NUL says, `Some(false)` when `name`
/// goes on past a `wanted` without one, and `None` when it differs.
fn starts(name: *const u8, wanted: &[u8], fold: bool) -> Option<bool> {
	for (i, &want) in wanted.iter().enumerate() {
		// SAFETY: `name` is NUL-terminated, and the loop stops at its NUL, which only a NUL of
		// `wanted`'s matches.
		let have = unsafe { *name.add(i) };
		let have = if fold { have.to_ascii_lowercase() } else { have };
		if have != want {
			return None;
		}
		if have == 0 {
			return Some(true);
		}
	}
	Some(false)
}

/// Whether the module `dll`, NUL-terminated, is one whose heap functions are the system's: kernel32, KernelBase, or an API set of the core's, which resolve to them.
fn system(dll: *const u8) -> bool {
	starts(dll, b"kernel32.dll\0", true).is_some()
		|| starts(dll, b"kernelbase.dll\0", true).is_some()
		|| starts(dll, b"api-ms-win-core-", true).is_some()
}

fn read<T: Copy>(at: *const u8) -> T {
	// SAFETY: callers read within a mapped image's headers and tables.
	unsafe { at.cast::<T>().read_unaligned() }
}

/// Rewrites each import of the module at `base` that this library replaces: its import table's
/// and its delay-load table's, which a delay-loaded call resolves only for a slot still unbound,
/// so a rewritten one stays this library's.
///
/// # Safety
///
/// `base` is a mapped PE image.
unsafe fn patch(base: *const u8) {
	if read::<u16>(base) != 0x5a4d {
		return;
	}
	// SAFETY: within the image, past its DOS header.
	let nt = unsafe { base.add(read::<u32>(base.wrapping_add(0x3c)) as usize) };
	// The PE signature, and the optional header of a 64-bit image.
	if read::<u32>(nt) != 0x4550 || read::<u16>(nt.wrapping_add(24)) != 0x20b {
		return;
	}
	let directories = read::<u32>(nt.wrapping_add(24 + 108));
	// The data directories, each a table's address and size.
	let directory = |i: u32| (i < directories).then(|| read::<u32>(nt.wrapping_add(24 + 112 + 8 * i as usize)));
	// IMAGE_DIRECTORY_ENTRY_IMPORT's descriptors, 20 bytes each: the names' table, two stamps, the
	// module's name, and the addresses' table.
	if let Some(imports) = directory(1).filter(|&at| at != 0) {
		let mut descriptor = base.wrapping_add(imports as usize);
		loop {
			let name = read::<u32>(descriptor.wrapping_add(12));
			if name == 0 {
				break;
			}
			// SAFETY: each table is the image's own.
			unsafe {
				bind(
					base,
					name,
					read::<u32>(descriptor),
					read::<u32>(descriptor.wrapping_add(16)),
				)
			};
			descriptor = descriptor.wrapping_add(20);
		}
	}
	// IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT's descriptors, 32 bytes each: attributes, the module's
	// name, its handle, the addresses' table, the names' table, and three more.
	if let Some(delayed) = directory(13).filter(|&at| at != 0) {
		let mut descriptor = base.wrapping_add(delayed as usize);
		loop {
			let name = read::<u32>(descriptor.wrapping_add(4));
			if name == 0 {
				break;
			}
			// SAFETY: each table is the image's own.
			unsafe {
				bind(
					base,
					name,
					read::<u32>(descriptor.wrapping_add(16)),
					read::<u32>(descriptor.wrapping_add(12)),
				)
			};
			descriptor = descriptor.wrapping_add(32);
		}
	}
}

/// Rewrites the slots of the addresses' table at `addresses` whose names, in the table at
/// `names`, this library replaces, when the module named at `dll` is the system's. Each is an
/// address in the image at `base`; an import without a names' table has no names to match.
///
/// # Safety
///
/// Each address is a table of the image at `base`.
unsafe fn bind(base: *const u8, dll: u32, names: u32, addresses: u32) {
	if names == 0 || addresses == 0 || !system(base.wrapping_add(dll as usize)) {
		return;
	}
	let mut i = 0;
	loop {
		let entry = read::<u64>(base.wrapping_add(names as usize + 8 * i));
		if entry == 0 {
			return;
		}
		// An import by ordinal has no name.
		if entry >> 63 == 0 {
			// Past the hint, the name.
			let name = base.wrapping_add(entry as u32 as usize + 2);
			if let Some(with) = replacement(name) {
				let slot = base.wrapping_add(addresses as usize + 8 * i) as *mut *const c_void;
				let mut was = 0;
				// SAFETY: the slot is the image's own, writable while this library rewrites it;
				// PAGE_READWRITE.
				unsafe {
					if VirtualProtect(slot.cast(), 8, 0x04, &mut was) == 0 {
						refuse(b"swole heap: cannot rewrite a module's imports\n\0");
					}
					// A slot another thread may call through, which takes the whole pointer.
					AtomicPtr::from_ptr(slot.cast::<*mut c_void>()).store(with.cast_mut(), Relaxed);
					VirtualProtect(slot.cast(), 8, was, &mut was);
				}
			}
		}
		i += 1;
	}
}

/// What the loader reports of a module it loaded: LDR_DLL_NOTIFICATION_DATA's.
#[repr(C)]
struct Loaded {
	flags: u32,
	full_name: *const c_void,
	base_name: *const c_void,
	base: *const u8,
	size: u32,
}

/// A module the loader just loaded, LDR_DLL_NOTIFICATION_REASON_LOADED, which it reports once it
/// has bound the module's imports, so a slot rewritten here stays rewritten.
///
/// # Safety
///
/// The loader calls it, under its lock, with a loaded module.
unsafe extern "system" fn loaded(reason: u32, data: *const Loaded, _: *mut c_void) {
	if reason == 1 {
		// SAFETY: the loader's own record of a mapped image.
		unsafe { patch((*data).base) };
	}
}

/// This library's base, which it never rewrites.
static OWN: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());

/// Has the loader report each module it loads from now on, then rewrites every loaded module's
/// imports; and counts each thread that starts. DllMain's, under the loader's lock, so it
/// allocates nothing and loads no library.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: Handle, reason: u32, _: *mut c_void) -> i32 {
	match reason {
		// DLL_PROCESS_ATTACH.
		1 => {}
		// DLL_THREAD_ATTACH.
		2 => {
			STARTED.fetch_add(1, Relaxed);
			return 1;
		}
		_ => return 1,
	}
	OWN.store(module, Relaxed);
	let mut cookie = core::ptr::null_mut();
	// SAFETY: a callback that lives as long as this library, which is never unloaded once it
	// rewrote a module's imports; and so first, since a library that fails to load is unloaded.
	if unsafe { LdrRegisterDllNotification(0, loaded, core::ptr::null_mut(), &mut cookie) } < 0 {
		say(b"swole heap: cannot learn of the modules a process loads later\n\0");
		return 0;
	}
	// SAFETY: the loader's lock, which this entry runs under, keeps its list of modules still.
	unsafe { modules(|base| patch(base)) };
	1
}

/// Calls `f` with the base of each loaded module besides this library and those whose own calls
/// reach the originals this library forwards to, which rewriting would loop: ntdll, kernel32, and
/// KernelBase.
///
/// # Safety
///
/// The caller holds the loader's lock.
unsafe fn modules(mut f: impl FnMut(*const u8)) {
	let peb: *const u8;
	// SAFETY: x86_64 Windows keeps the TEB at gs, and its PEB at the TEB's 0x60.
	unsafe { core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly, preserves_flags)) };
	// PEB_LDR_DATA's InLoadOrderModuleList, whose links start each LDR_DATA_TABLE_ENTRY.
	let list = read::<*const u8>(peb.wrapping_add(0x18)).wrapping_add(0x10);
	let mut entry = read::<*const u8>(list);
	while entry != list {
		let base = read::<*const u8>(entry.wrapping_add(0x30));
		// BaseDllName, a UNICODE_STRING.
		let length = read::<u16>(entry.wrapping_add(0x58)) as usize / 2;
		let name = read::<*const u16>(entry.wrapping_add(0x60));
		let named = |wanted: &[u8]| {
			length == wanted.len()
				&& (0..length).all(|i| {
					// SAFETY: the name holds `length` characters.
					let c = unsafe { *name.add(i) };
					c < 0x80 && (c as u8).to_ascii_lowercase() == wanted[i]
				})
		};
		if base.cast_mut().cast() != OWN.load(Relaxed)
			&& !named(b"ntdll.dll")
			&& !named(b"kernel32.dll")
			&& !named(b"kernelbase.dll")
		{
			f(base);
		}
		entry = read::<*const u8>(entry);
	}
}
