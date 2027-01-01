use std::fmt;

pub struct CodeCache {
	_mapping: memmap2::MmapMut,
	base: *mut u8,
	capacity: usize,
	mapped_len: usize,
	cursor: usize,
}
#[cfg(unix)]
fn host_page_size() -> Result<usize, String> {
	// SAFETY: sysconf reads an immutable host property and has no pointer arguments.
	let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
	if size <= 0 {
		Err(format!(
			"cannot determine host page size: {}",
			std::io::Error::last_os_error()
		))
	} else {
		Ok(size as usize)
	}
}
#[cfg(not(unix))]
fn host_page_size() -> Result<usize, String> {
	Err("AArch64 code caches require a Unix page-size API".to_owned())
}
impl fmt::Debug for CodeCache {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("CodeCache")
			.field("base", &self.base)
			.field("capacity", &self.capacity)
			.field("cursor", &self.cursor)
			.finish()
	}
}
impl CodeCache {
	pub fn new(capacity: usize) -> Result<Self, String> {
		if capacity == 0 {
			return Err("AArch64 code cache cannot be empty".to_owned());
		}
		let mapped_len = capacity.next_multiple_of(host_page_size()?);
		let mapping = memmap2::MmapOptions::new()
			.len(mapped_len)
			.map_anon()
			.map_err(|error| format!("cannot allocate AArch64 code cache: {error}"))?;
		let base = mapping.as_ptr() as *mut u8;
		Ok(Self {
			_mapping: mapping,
			base,
			capacity,
			mapped_len,
			cursor: 0,
		})
	}
	pub fn base(&self) -> u64 {
		self.base as u64
	}
	#[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
	pub(crate) fn clear(&mut self) {
		self.cursor = 0;
	}
	pub fn cursor(&self) -> usize {
		self.cursor
	}
	pub fn fits(&self, bytes: usize) -> bool {
		bytes <= self.capacity - self.cursor
	}
	pub fn write(&mut self, bytes: &[u8]) -> Result<*const u8, String> {
		if !bytes.len().is_multiple_of(4) || !self.cursor.is_multiple_of(4) {
			return Err("AArch64 code-cache writes must be 4-byte aligned".to_owned());
		}
		if !self.fits(bytes.len()) {
			return Err("AArch64 code cache is full".to_owned());
		}
		let start = self.cursor;
		set_cache_protection(self.base, self.mapped_len, CacheProtection::Write)?;
		// SAFETY: bounds were checked against the private writable mapping and the source slice is valid.
		unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.base.add(start), bytes.len()) };
		// SAFETY: start remains within the mapping after the bounds check above.
		let emitted = unsafe { self.base.add(start) };
		flush_icache(emitted, bytes.len());
		// A failed RX transition leaves the old cursor available for a clean retry and never
		// exposes a partially committed translation.
		set_cache_protection(self.base, self.mapped_len, CacheProtection::Execute)?;
		self.cursor += bytes.len();
		Ok(emitted)
	}
}
#[derive(Clone, Copy)]
enum CacheProtection {
	Write,
	Execute,
}
#[cfg(unix)]
fn set_cache_protection(base: *mut u8, length: usize, protection: CacheProtection) -> Result<(), String> {
	let flags = match protection {
		CacheProtection::Write => libc::PROT_READ | libc::PROT_WRITE,
		CacheProtection::Execute => libc::PROT_READ | libc::PROT_EXEC,
	};
	// SAFETY: base..base+length is the private page-aligned mapping owned by this cache.
	let result = unsafe { libc::mprotect(base.cast(), length, flags) };
	if result == 0 {
		Ok(())
	} else {
		Err(format!(
			"cannot change AArch64 code-cache permissions: {}",
			std::io::Error::last_os_error()
		))
	}
}
#[cfg(not(unix))]
fn set_cache_protection(_: *mut u8, _: usize, _: CacheProtection) -> Result<(), String> {
	Err("AArch64 code caches require a Unix W^X permission API".to_owned())
}

pub fn flush_icache(address: *const u8, length: usize) {
	if length == 0 {
		return;
	}
	#[cfg(target_arch = "aarch64")]
	{
		let (dline, iline) = cache_line_sizes();
		let start = address as usize;
		let end = start.saturating_add(length);
		let dstart = start & !(dline - 1);
		for cursor in (dstart..end).step_by(dline) {
			// SAFETY: the address is in the just-written private mapping.
			unsafe {
				std::arch::asm!("dc cvau, {0}", in(reg) cursor, options(nostack, preserves_flags));
			}
		}
		// SAFETY: barriers order data writes before instruction invalidation.
		unsafe {
			std::arch::asm!("dsb ish", options(nostack, preserves_flags));
		}
		let istart = start & !(iline - 1);
		for cursor in (istart..end).step_by(iline) {
			// SAFETY: the address is in the just-written private mapping.
			unsafe {
				std::arch::asm!("ic ivau, {0}", in(reg) cursor, options(nostack, preserves_flags));
			}
		}
		// SAFETY: make all invalidations visible before generated code executes.
		unsafe {
			std::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
		}
	}
	#[cfg(not(target_arch = "aarch64"))]
	{
		let _ = (address, length);
	}
}
#[cfg(target_arch = "aarch64")]
fn cache_line_sizes() -> (usize, usize) {
	let ctr: u64;
	// SAFETY: CTR_EL0 is readable at EL0 on Linux AArch64.
	unsafe {
		std::arch::asm!("mrs {0}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags));
	}
	(4usize << ((ctr >> 16) & 0xf), 4usize << (ctr & 0xf))
}
