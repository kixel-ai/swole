//! Linux perf counters swole opened on this process before it ran the benchmark target, which
//! the harness starts and stops around its counted sample and reads with `read()`. swole opens
//! them, with whatever privileges it holds, such as `CAP_PERFMON`, so a benchmark target needs
//! none of its own.
//!
//! The counters count user space alone, so the system calls that start and stop them add only
//! the few instructions either side of each, which a sample of many calls makes negligible. A
//! threaded benchmark's counters are inherited by every thread the process starts, each thread's
//! count summed by `read()`.

use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// The counters swole opened, in the order it opened them, which is the order of their
/// descriptors: each takes the lowest free one.
pub struct Counters {
	fds: Vec<OwnedFd>,
	/// Whether every thread of the process inherits the counters, rather than only the calling
	/// thread counting.
	every_thread: bool,
}

impl Counters {
	/// The `count` counters swole left open on this process, each counting only the thread that
	/// runs the benchmark, or with `every_thread`, every thread the process starts too. Fails
	/// unless there are exactly that many.
	pub fn inherited(count: usize, every_thread: bool) -> Result<Self, String> {
		let entries = std::fs::read_dir("/proc/self/fd").map_err(|e| format!("cannot list /proc/self/fd: {e}"))?;
		let mut found = Vec::new();
		for entry in entries {
			let entry = entry.map_err(|e| format!("cannot list /proc/self/fd: {e}"))?;
			// The listing's own descriptor is gone by the time it is read.
			let Ok(link) = std::fs::read_link(entry.path()) else {
				continue;
			};
			if link.as_os_str() != "anon_inode:[perf_event]" {
				continue;
			}
			let fd: i32 = entry
				.file_name()
				.to_str()
				.and_then(|name| name.parse().ok())
				.ok_or("/proc/self/fd lists a descriptor by no number")?;
			found.push(fd);
		}
		found.sort_unstable();
		if found.len() != count {
			return Err(format!(
				"swole opened {count} perf counters on this process, but it holds {}",
				found.len()
			));
		}
		// SAFETY: each is an open perf event descriptor nothing else in the process owns:
		// swole opened it before the process started, for the harness alone.
		let fds = found
			.into_iter()
			.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
			.collect();
		Ok(Self { fds, every_thread })
	}

	/// Whether the counters count every thread of the process.
	pub fn every_thread(&self) -> bool {
		self.every_thread
	}

	/// Each counter's value, refusing one that did not count the whole time it was enabled, every
	/// thread's summed when they inherit it.
	pub fn read(&self) -> Result<Vec<u64>, String> {
		self.fds.iter().map(read).collect()
	}
}

/// Fails unless the process loaded the first library `LD_PRELOAD` names, where swole puts
/// its own, which a static executable never does, so a count never follows the host's
/// randomness and clock unannounced.
pub fn preloaded() -> Result<(), String> {
	let Some(preloads) = std::env::var_os("LD_PRELOAD") else {
		return Ok(());
	};
	let preloads = preloads.to_string_lossy().into_owned();
	let Some(library) = preloads.split([':', ' ']).find(|library| !library.is_empty()) else {
		return Ok(());
	};
	let name =
		std::ffi::CString::new(library).map_err(|_| format!("LD_PRELOAD names {library:?}, which holds a NUL"))?;
	// Finds a library already loaded, by a bare name as the loader searched for it, or by a path
	// or a link to it as the same file, and loads none.
	// SAFETY: `name` is a C string; `RTLD_NOLOAD` only looks the library up.
	let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOLOAD | RTLD_LAZY) };
	if handle.is_null() {
		return Err(format!(
			"LD_PRELOAD names {library}, which this process never loaded: the loader found no such library, or a static \
			 executable or a glibc before 2.34 ignores it"
		));
	}
	// SAFETY: the handle `dlopen` returned, whose reference it took, released once.
	unsafe { dlclose(handle) };
	Ok(())
}

/// How many threads the process has now.
pub fn threads() -> Result<usize, String> {
	let tasks = std::fs::read_dir("/proc/self/task").map_err(|e| format!("cannot list /proc/self/task: {e}"))?;
	Ok(tasks.count())
}

/// The mapped libc identity of this benchmark process, read directly from its in-memory ELF
/// `NT_GNU_BUILD_ID` note (e.g. `glibc 2.44 (build-id 133180439d...)` or `build-id ...`), or
/// `static` when `getpid` is statically linked into the benchmark executable itself. Fails if the
/// mapped libc image cannot be identified reliably.
pub fn libc() -> Result<String, String> {
	use std::ffi::{CStr, c_char, c_int, c_void};
	use std::fmt::Write as _;

	#[cfg(target_pointer_width = "64")]
	#[repr(C)]
	struct Phdr {
		p_type: u32,
		p_flags: u32,
		p_offset: u64,
		p_vaddr: u64,
		p_paddr: u64,
		p_filesz: u64,
		p_memsz: u64,
		p_align: u64,
	}
	#[cfg(target_pointer_width = "32")]
	#[repr(C)]
	struct Phdr {
		p_type: u32,
		p_offset: u32,
		p_vaddr: u32,
		p_paddr: u32,
		p_filesz: u32,
		p_memsz: u32,
		p_flags: u32,
		p_align: u32,
	}
	#[repr(C)]
	struct DlPhdrInfo {
		dlpi_addr: usize,
		dlpi_name: *const c_char,
		dlpi_phdr: *const Phdr,
		dlpi_phnum: u16,
	}
	unsafe extern "C" {
		#[cfg(target_env = "gnu")]
		fn gnu_get_libc_version() -> *const c_char;
		#[cfg(not(target_env = "gnu"))]
		fn getpid() -> i32;
		fn dl_iterate_phdr(
			callback: unsafe extern "C" fn(*mut DlPhdrInfo, usize, *mut c_void) -> c_int,
			data: *mut c_void,
		) -> c_int;
	}

	const PT_LOAD: u32 = 1;
	const PT_NOTE: u32 = 4;
	const NT_GNU_BUILD_ID: u32 = 3;

	fn align_up(value: usize, align: usize) -> Option<usize> {
		let mask = align.checked_sub(1)?;
		value.checked_add(mask).map(|v| v & !mask)
	}

	struct State {
		target: usize,
		own: usize,
		result: Option<Result<String, &'static str>>,
	}

	unsafe extern "C" fn visit(info: *mut DlPhdrInfo, _size: usize, data: *mut c_void) -> c_int {
		// SAFETY: `dl_iterate_phdr` passes valid `info` and our `State` pointer.
		let info = unsafe { &*info };
		// SAFETY: dl_iterate_phdr synchronously returns our unique pointer to the live stack State.
		let state = unsafe { &mut *(data as *mut State) };
		if info.dlpi_phdr.is_null() || info.dlpi_phnum == 0 {
			return 0;
		}
		// SAFETY: `dlpi_phdr` points to `dlpi_phnum` ELF program headers.
		let phdrs = unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
		let contains = |addr: usize| {
			phdrs.iter().any(|p| {
				if p.p_type != PT_LOAD || p.p_memsz == 0 {
					return false;
				}
				let start = info.dlpi_addr.wrapping_add(p.p_vaddr as usize);
				let end = start.saturating_add(p.p_memsz as usize);
				addr >= start && addr < end
			})
		};
		if !contains(state.target) {
			return 0;
		}
		if contains(state.own) {
			state.result = Some(Ok("static".to_owned()));
			return 1;
		}
		for p in phdrs {
			if p.p_type != PT_NOTE || p.p_memsz < 12 {
				continue;
			}
			let note_vaddr = p.p_vaddr as usize;
			let note_len = p.p_memsz as usize;
			let Some(note_end_vaddr) = note_vaddr.checked_add(note_len) else {
				continue;
			};
			let mapped = phdrs.iter().any(|load| {
				load.p_type == PT_LOAD
					&& note_vaddr >= load.p_vaddr as usize
					&& note_end_vaddr <= (load.p_vaddr as usize).saturating_add(load.p_memsz as usize)
			});
			if !mapped {
				continue;
			}
			let note_ptr = info.dlpi_addr.wrapping_add(note_vaddr) as *const u8;
			if note_ptr.is_null() {
				continue;
			}
			// SAFETY: the `PT_NOTE` segment lies within a mapped `PT_LOAD` segment of this loaded image.
			let bytes = unsafe { std::slice::from_raw_parts(note_ptr, note_len) };
			let align = if p.p_align == 8 { 8usize } else { 4usize };
			let mut offset = 0usize;
			while let Some(header) = bytes.get(offset..).and_then(|tail| tail.first_chunk::<12>()) {
				let namesz = u32::from_ne_bytes(header[0..4].try_into().expect("4 bytes")) as usize;
				let descsz = u32::from_ne_bytes(header[4..8].try_into().expect("4 bytes")) as usize;
				let ntype = u32::from_ne_bytes(header[8..12].try_into().expect("4 bytes"));
				let Some(name_start) = offset.checked_add(12) else {
					break;
				};
				let Some(name_end) = name_start.checked_add(namesz) else {
					break;
				};
				let Some(desc_start) = align_up(name_end, align) else {
					break;
				};
				let Some(desc_end) = desc_start.checked_add(descsz) else {
					break;
				};
				if desc_end > bytes.len() {
					break;
				}
				if ntype == NT_GNU_BUILD_ID && &bytes[name_start..name_end] == b"GNU\0" && descsz > 0 {
					let mut hex = String::with_capacity(descsz * 2);
					for &byte in &bytes[desc_start..desc_end] {
						let _ = write!(hex, "{byte:02x}");
					}
					state.result = Some(Ok(format!("build-id {hex}")));
					return 1;
				}
				let Some(next) = align_up(desc_end, align) else {
					break;
				};
				if next <= offset {
					break;
				}
				offset = next;
			}
		}
		state.result = Some(Err("mapped libc image has no GNU build ID"));
		1
	}

	#[cfg(target_env = "gnu")]
	let target = gnu_get_libc_version as *const () as usize;
	#[cfg(not(target_env = "gnu"))]
	let target = getpid as *const () as usize;
	let mut state = State {
		target,
		own: libc as *const () as usize,
		result: None,
	};
	// SAFETY: `visit` reads only valid program headers and writes into `state`.
	unsafe {
		dl_iterate_phdr(visit, (&mut state as *mut State).cast());
	}
	let id = match state.result {
		Some(Ok(id)) => id,
		Some(Err(why)) => return Err(format!("cannot identify mapped libc: {why}")),
		None => return Err("cannot identify mapped libc: getpid not found in any loaded image".to_owned()),
	};
	if id == "static" {
		return Ok(id);
	}
	// Looked up dynamically so non-glibc builds still link.
	if let Some(ver_sym) = crate::heap::find(c"gnu_get_libc_version") {
		// SAFETY: glibc defines `gnu_get_libc_version() -> *const c_char`.
		let ver_fn: unsafe extern "C" fn() -> *const c_char = unsafe { std::mem::transmute(ver_sym) };
		// SAFETY: the dynamically resolved symbol has the declared C ABI and return type.
		let ptr = unsafe { ver_fn() };
		if !ptr.is_null() {
			// SAFETY: `gnu_get_libc_version` returns a static NUL-terminated string.
			let ver = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
			if !ver.is_empty() && !ver.chars().any(char::is_whitespace) {
				return Ok(format!("glibc {ver} ({id})"));
			}
		}
	}
	Ok(id)
}

const RTLD_LAZY: i32 = 1;
const RTLD_NOLOAD: i32 = 4;
const PR_TASK_PERF_EVENTS_DISABLE: i32 = 31;
const PR_TASK_PERF_EVENTS_ENABLE: i32 = 32;

unsafe extern "C" {
	#[link_name = "prctl"]
	fn sys_prctl(option: i32, ...) -> i32;
	fn dlopen(name: *const std::ffi::c_char, flags: i32) -> *mut std::ffi::c_void;
	fn dlclose(handle: *mut std::ffi::c_void) -> i32;
}

/// Starts or stops every perf event swole opened on the process, as a counted or profiled sample's
/// timed parts do: the calling thread owns them, as swole opened them before `exec`, and each copy
/// a thread inherited.
#[inline(always)]
pub fn toggle(on: bool) {
	let option = if on {
		PR_TASK_PERF_EVENTS_ENABLE
	} else {
		PR_TASK_PERF_EVENTS_DISABLE
	};
	// SAFETY: these options take no argument.
	let done = unsafe { sys_prctl(option) };
	assert_eq!(done, 0, "a thread starts and stops the perf events it owns");
}

/// A counter's value, refusing one that did not count the whole time it was enabled.
fn read(fd: &OwnedFd) -> Result<u64, String> {
	let mut bytes = [0u8; 24];
	// SAFETY: `fd` stays open past this File, which borrows it without closing it.
	let mut file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd.as_raw_fd()) });
	file.read_exact(&mut bytes)
		.map_err(|e| format!("cannot read a perf counter: {e}"))?;
	let [count, enabled, running] =
		std::array::from_fn(|i| u64::from_ne_bytes(bytes[i * 8..i * 8 + 8].try_into().expect("8 bytes")));
	if enabled == 0 {
		return Err("a perf counter was never enabled (enabled == 0)".to_owned());
	}
	// A counter the kernel shared among more events than the PMU holds counted part of the
	// time, and one on a CPU of another PMU counted none of it: neither is scaled up.
	if enabled != running {
		return Err(format!(
			"a perf counter ran {running} ns of the {enabled} ns it was enabled, so it missed events: another user of \
			 this host's counters multiplexed it, or a thread left the CPUs of the PMU it counts"
		));
	}
	Ok(count)
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Write;

	/// A descriptor that reads as a counter's `[count, enabled, running]`, or `bytes` short of them.
	fn counter(bytes: &[u8]) -> OwnedFd {
		let (reader, mut writer) = std::io::pipe().unwrap();
		writer.write_all(bytes).unwrap();
		reader.into()
	}

	fn record(count: u64, enabled: u64, running: u64) -> Vec<u8> {
		[count, enabled, running]
			.into_iter()
			.flat_map(u64::to_ne_bytes)
			.collect()
	}

	#[test]
	fn a_counter_that_counted_the_whole_time_is_read() {
		assert_eq!(read(&counter(&record(1234, 500, 500))), Ok(1234));
	}

	#[test]
	fn a_multiplexed_counter_fails_the_run_instead_of_scaling() {
		// Ran part of the time it was enabled, as one shared among more events than the PMU holds.
		let err = read(&counter(&record(1234, 500, 499))).unwrap_err();
		assert!(
			err.contains("multiplexed") && err.contains("499 ns of the 500 ns"),
			"{err}"
		);
		// On a CPU of another PMU, so it ran none of it.
		assert!(read(&counter(&record(0, 500, 0))).is_err());
	}

	#[test]
	fn a_counter_that_was_never_enabled_fails_the_run() {
		let err = read(&counter(&record(0, 0, 0))).unwrap_err();
		assert!(err.contains("never enabled") && err.contains("enabled == 0"), "{err}");
	}

	#[test]
	fn a_short_read_fails() {
		assert!(read(&counter(&record(1, 2, 2)[..16])).is_err());
	}

	#[test]
	fn reading_twice_keeps_the_descriptor_open() {
		let mut both = record(100, 500, 500);
		both.extend(record(250, 800, 800));
		let fd = counter(&both);
		assert_eq!(read(&fd), Ok(100));
		assert_eq!(read(&fd), Ok(250));
	}
}
