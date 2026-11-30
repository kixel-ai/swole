//! Reads the mapped ELF build ID without allocating or reopening the library.

#[cfg(target_env = "gnu")]
use core::ffi::CStr;
use core::ffi::{c_char, c_int, c_void};

/// Writes the identity of the libc mapped into this process.
pub fn read(out: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), &'static str> {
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

	struct State<'a> {
		target: usize,
		own: usize,
		out: &'a mut dyn FnMut(&[u8]) -> bool,
		result: Option<Result<(), &'static str>>,
	}

	unsafe extern "C" fn visit(info: *mut DlPhdrInfo, _size: usize, data: *mut c_void) -> c_int {
		// SAFETY: `dl_iterate_phdr` passes valid `info` and our `State` pointer.
		let info = unsafe { &*info };
		let state = unsafe { &mut *data.cast::<State<'_>>() };
		if info.dlpi_phdr.is_null() || info.dlpi_phnum == 0 {
			return 0;
		}
		// SAFETY: `dlpi_phdr` points to `dlpi_phnum` ELF program headers.
		let phdrs = unsafe { core::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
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
			state.result = Some((state.out)(b"static").then_some(()).ok_or("cannot write libc identity"));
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
			let bytes = unsafe { core::slice::from_raw_parts(note_ptr, note_len) };
			let align = if p.p_align == 8 { 8usize } else { 4usize };
			let mut offset = 0usize;
			while let Some([namesz, descsz, ntype]) = bytes
				.get(offset..)
				.and_then(|tail| tail.first_chunk::<12>())
				.map(|header| header.as_chunks::<4>().0)
			{
				let namesz = u32::from_ne_bytes(*namesz) as usize;
				let descsz = u32::from_ne_bytes(*descsz) as usize;
				let ntype = u32::from_ne_bytes(*ntype);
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
				let Some(id) = bytes.get(desc_start..desc_end) else {
					break;
				};
				if ntype == NT_GNU_BUILD_ID && bytes.get(name_start..name_end) == Some(b"GNU\0") && !id.is_empty() {
					state.result = Some(
						write_id(state.out, id)
							.then_some(())
							.ok_or("cannot write libc identity"),
					);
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

	// On glibc, use its own version symbol, since a program may provide its own getpid.
	#[cfg(target_env = "gnu")]
	let target = gnu_get_libc_version as *const () as usize;
	#[cfg(not(target_env = "gnu"))]
	let target = getpid as *const () as usize;
	let mut state = State {
		target,
		own: read as *const () as usize,
		out,
		result: None,
	};
	// SAFETY: `visit` reads only valid program headers and writes into `state`.
	unsafe {
		dl_iterate_phdr(visit, (&mut state as *mut State<'_>).cast());
	}
	state.result.unwrap_or(Err("libc symbol not found in any loaded image"))
}

#[cfg(target_env = "gnu")]
unsafe extern "C" {
	fn gnu_get_libc_version() -> *const c_char;
}

fn write_id(out: &mut dyn FnMut(&[u8]) -> bool, id: &[u8]) -> bool {
	#[cfg(target_env = "gnu")]
	let version = {
		// SAFETY: glibc returns a static, NUL-terminated string.
		let bytes = unsafe { CStr::from_ptr(gnu_get_libc_version()) }.to_bytes();
		(!bytes.is_empty() && bytes.iter().all(|byte| byte.is_ascii_graphic())).then_some(bytes)
	};
	#[cfg(not(target_env = "gnu"))]
	let version: Option<&[u8]> = None;
	if let Some(version) = version
		&& !(out(b"glibc ") && out(version) && out(b" ("))
	{
		return false;
	}
	const HEX: &[u8; 16] = b"0123456789abcdef";
	out(b"build-id ")
		&& id
			.iter()
			.all(|&byte| out(&[HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]))
		&& (version.is_none() || out(b")"))
}
