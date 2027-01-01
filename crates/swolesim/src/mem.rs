//! The guest's address space: every mapping at an address the DBT chose deterministically.

use std::collections::{BTreeMap, BTreeSet};

use super::state::*;

#[derive(Clone)]
pub struct Map {
	pub end: u64,
	pub prot: i32,
	/// Mapping attributes that are independent of page permissions.
	pub flags: VmaFlags,
	/// The file and the offset of `start` in it, for file mappings.
	pub file: Option<(String, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmaFlags(u8);

impl VmaFlags {
	pub const DONTFORK: Self = Self(1 << 0);
	pub const SHARED: Self = Self(1 << 1);

	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}

	pub const fn insert(self, other: Self) -> Self {
		Self(self.0 | other.0)
	}

	pub const fn remove(self, other: Self) -> Self {
		Self(self.0 & !other.0)
	}
}

#[derive(Default)]
pub struct Mem {
	pub maps: BTreeMap<u64, Map>,
	pub brk_start: u64,
	pub brk: u64,
	/// Executable regions dropped since the dispatcher last flushed translations.
	pub dropped_code: Vec<std::ops::Range<u64>>,
	/// File mappings the guest unmapped or replaced since the dispatcher last evicted their hooks.
	/// Unlike `dropped_code`, a change of protection or contents leaves nothing here.
	pub unmapped: Vec<std::ops::Range<u64>>,
	/// Pages the guest may write and execute, with live translations: read-only on the host, so a
	/// guest write traps and drops the translations instead of running them stale.
	pub code_pages: BTreeSet<u64>,
}

pub const PAGE: u64 = 4096;

pub fn try_up(x: u64) -> Option<u64> {
	x.checked_add(PAGE - 1).map(|x| x & !(PAGE - 1))
}

pub fn down(x: u64) -> u64 {
	x & !(PAGE - 1)
}

impl Mem {
	/// Whether the entire range belongs to the guest, including its inaccessible pages.
	pub fn covers(&self, start: u64, end: u64) -> bool {
		self.covers_prot(start, end, 0)
	}

	/// Whether the entire non-empty range is mapped with all of `prot` permissions.
	pub fn covers_prot(&self, start: u64, end: u64, prot: i32) -> bool {
		if start >= end {
			return false;
		}
		let mut at = start;
		while at < end {
			let Some((_, map)) = self.find(at) else { return false };
			if map.prot & prot != prot {
				return false;
			}
			at = map.end;
		}
		true
	}

	/// Syscalls accept empty buffers without accessing their pointers.
	pub fn access(&self, start: u64, len: u64, prot: i32) -> Result<(), i64> {
		if len == 0
			|| start
				.checked_add(len)
				.is_some_and(|end| self.covers_prot(start, end, prot))
		{
			Ok(())
		} else {
			Err(-(libc::EFAULT as i64))
		}
	}

	/// The writable prefix of a guest output buffer. This is used by Linux syscalls whose
	/// result may stop at an inaccessible page after returning the bytes before it.
	pub fn writable_prefix(&self, start: u64, len: u64) -> u64 {
		if len == 0 {
			return 0;
		}
		let Some(end) = start.checked_add(len) else { return 0 };
		let mut at = start;
		while at < end {
			let Some((_, map)) = self.find(at) else { break };
			if map.prot & libc::PROT_WRITE == 0 {
				break;
			}
			at = map.end.min(end);
		}
		at - start
	}

	/// Returns a checked readable guest byte slice.
	pub fn read_guest(&self, start: u64, len: u64) -> Result<&[u8], i64> {
		self.access(start, len, libc::PROT_READ)?;
		if len == 0 {
			return Ok(&[]);
		}
		// SAFETY: `access` checked every byte and the range cannot wrap.
		Ok(unsafe { std::slice::from_raw_parts(start as *const u8, len as usize) })
	}

	/// Returns a checked writable guest byte slice. Callers that may write translated code should
	/// use `Dbt::write_guest`, which drops the affected translations first.
	pub fn write_guest(&mut self, start: u64, len: u64) -> Result<&mut [u8], i64> {
		self.access(start, len, libc::PROT_WRITE)?;
		if len == 0 {
			return Ok(&mut []);
		}
		// SAFETY: `access` checked every byte and the range cannot wrap.
		Ok(unsafe { std::slice::from_raw_parts_mut(start as *mut u8, len as usize) })
	}

	pub fn copy_from_guest(&self, start: u64, dst: &mut [u8]) -> Result<(), i64> {
		let src = self.read_guest(start, dst.len() as u64)?;
		dst.copy_from_slice(src);
		Ok(())
	}

	pub fn copy_to_guest(&mut self, start: u64, src: &[u8]) -> Result<(), i64> {
		let dst = self.write_guest(start, src.len() as u64)?;
		dst.copy_from_slice(src);
		Ok(())
	}

	/// Scan only readable guest memory. Stop at the first NUL, including one in an
	/// adjacent mapping, or report the caller's length error at its limit.
	pub fn string(&self, start: u64, limit: u64, too_long: i32) -> Result<&std::ffi::CStr, i64> {
		let mut at = start;
		let mut consumed = 0;
		while consumed < limit {
			let (_, map) = self
				.find(at)
				.filter(|(_, m)| m.prot & libc::PROT_READ != 0)
				.ok_or(-(libc::EFAULT as i64))?;
			let len = (map.end - at).min(limit - consumed);
			// SAFETY: this chunk is readable, and the guest cannot change it during dispatch.
			let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, len as usize) };
			if let Some(n) = bytes.iter().position(|&b| b == 0) {
				// SAFETY: the entire contiguous range through the first NUL was checked above.
				let bytes = unsafe { std::slice::from_raw_parts(start as *const u8, consumed as usize + n + 1) };
				// SAFETY: the slice ends at the first NUL found by the scan.
				return Ok(unsafe { std::ffi::CStr::from_bytes_with_nul_unchecked(bytes) });
			}
			// len is bounded by both the remaining limit and the mapping end.
			consumed += len;
			at += len;
		}
		Err(-i64::from(too_long))
	}

	/// Records [start, end) with `prot`, splitting whatever it overlaps, and drops the
	/// translations of the code it covers, which is translated afresh after each change of `prot`.
	pub fn insert(&mut self, start: u64, end: u64, prot: i32, file: Option<(String, u64)>) {
		self.insert_flags(start, end, prot, VmaFlags::default(), file);
	}

	pub fn insert_flags(
		&mut self,
		start: u64,
		end: u64,
		prot: i32,
		flags: VmaFlags,
		file: Option<(String, u64)>,
	) {
		self.remove(start, end);
		self.maps.insert(start, Map { end, prot, flags, file });
	}

	pub fn remove(&mut self, start: u64, end: u64) {
		for (s, m) in self.maps.range(..end) {
			if m.end > start && m.file.is_some() {
				self.unmapped.push((*s).max(start)..m.end.min(end));
			}
		}
		self.carve(start, end);
	}

	/// Takes [start, end) out of the maps, splitting whatever it overlaps.
	fn carve(&mut self, start: u64, end: u64) {
		let overlapping: Vec<u64> = self
			.maps
			.range(..end)
			.filter(|(s, m)| m.end > start && **s < end)
			.map(|(s, _)| *s)
			.collect();
		for s in overlapping {
			let m = self.maps.remove(&s).unwrap();
			if m.prot & libc::PROT_EXEC != 0 {
				self.dropped_code.push(s.max(start)..m.end.min(end));
			}
			if s < start {
				self.maps.insert(
					s,
					Map {
						end: start,
						..m.clone()
					},
				);
			}
			if m.end > end {
				let file = m.file.clone().map(|(p, off)| (p, off + (end - s)));
				self.maps.insert(
					end,
					Map {
						end: m.end,
						prot: m.prot,
						flags: m.flags,
						file,
					},
				);
			}
		}
	}

	/// Notes the executable parts of [start, end) as dropped, after their contents changed.
	pub fn discard(&mut self, start: u64, end: u64) {
		for (s, m) in self.maps.range(..end) {
			if m.end > start && m.prot & libc::PROT_EXEC != 0 {
				self.dropped_code.push((*s).max(start)..m.end.min(end));
			}
		}
	}

	pub fn protect(&mut self, start: u64, end: u64, prot: i32) {
		let parts: Vec<(u64, Map)> = self
			.maps
			.range(..end)
			.filter(|(s, m)| m.end > start && **s < end)
			.map(|(s, m)| (*s, m.clone()))
			.collect();
		for (s, m) in parts {
			let (a, b) = (s.max(start), m.end.min(end));
			let file = m.file.clone().map(|(p, off)| (p, off + (a - s)));
			self.carve(a, b);
			self.maps.insert(a, Map { end: b, prot, flags: m.flags, file });
		}
	}

	pub fn update_flags(&mut self, start: u64, end: u64, add: VmaFlags, remove: VmaFlags) {
		let parts: Vec<(u64, Map)> = self
			.maps
			.range(..end)
			.filter(|(s, m)| m.end > start && **s < end)
			.map(|(s, m)| (*s, m.clone()))
			.collect();
		for (s, m) in parts {
			let (a, b) = (s.max(start), m.end.min(end));
			let file = m.file.clone().map(|(p, off)| (p, off + (a - s)));
			self.carve(a, b);
			let flags = m.flags.insert(add).remove(remove);
			self.maps.insert(a, Map { end: b, prot: m.prot, flags, file });
		}
	}

	/// Whether [start, end) overlaps a write-protected code page.
	pub fn protects(&self, start: u64, end: u64) -> bool {
		start < end && self.code_pages.range(down(start)..end).next().is_some()
	}

	/// Write-protects each page of [start, end) the guest may write, after translating code there.
	pub fn protect_code(&mut self, start: u64, end: u64) {
		let mut page = down(start);
		while page < end {
			let prot = self.find(page).map(|(_, map)| map.prot);
			if let Some(prot) = prot
				&& prot & libc::PROT_WRITE != 0
				&& self.code_pages.insert(page)
			{
				host_protect(page, prot & !(libc::PROT_WRITE | libc::PROT_EXEC));
			}
			page += PAGE;
		}
	}

	/// Makes every write-protected code page writable again, once no translation of it is live.
	pub fn unprotect_code(&mut self) {
		for page in std::mem::take(&mut self.code_pages) {
			// A page unmapped or remapped since keeps the protection that call gave it.
			if let Some((_, map)) = self.find(page)
				&& map.prot & libc::PROT_WRITE != 0
			{
				host_protect(page, map.prot & !libc::PROT_EXEC);
			}
		}
	}

	pub fn find(&self, addr: u64) -> Option<(u64, &Map)> {
		self.maps
			.range(..=addr)
			.next_back()
			.filter(|(_, m)| m.end > addr)
			.map(|(s, m)| (*s, m))
	}

	/// The mapped pieces of [start, end), in address order. Holes are omitted so
	/// Linux operations such as `munmap` can apply to each owned VMA safely.
	pub fn ranges(&self, start: u64, end: u64) -> Vec<std::ops::Range<u64>> {
		self.maps
			.range(..end)
			.filter_map(|(s, map)| (map.end > start && *s < end).then_some((*s).max(start)..map.end.min(end)))
			.collect()
	}

	/// Whether forked children would diverge from a fresh process: pages they would share with
	/// each other and could write, or pages a fork drops. A shared file mapping the guest cannot
	/// write never can, since its descriptor was read-only.
	pub fn fork_isolated(&self) -> bool {
		self.maps.values().all(|map| {
			let shared = map.flags.contains(VmaFlags::SHARED) && (map.file.is_none() || map.prot & libc::PROT_WRITE != 0);
			!shared && !map.flags.contains(VmaFlags::DONTFORK)
		})
	}

	pub fn dontfork_ranges(&self) -> Vec<std::ops::Range<u64>> {
		self.maps
			.iter()
			.filter_map(|(start, map)| map.flags.contains(VmaFlags::DONTFORK).then_some(*start..map.end))
			.collect()
	}

	/// The lowest free gap of `len` bytes in [lo, hi): first fit, so the same requests always land
	/// at the same addresses.
	pub fn gap(&self, lo: u64, hi: u64, len: u64) -> Option<u64> {
		// A mapping starting below lo may extend into it.
		let mut at = match self.maps.range(..lo).next_back() {
			Some((_, m)) => lo.max(m.end),
			None => lo,
		};
		for (s, m) in self.maps.range(lo..hi) {
			if *s >= at.checked_add(len)? {
				return Some(at);
			}
			at = at.max(m.end);
		}
		(at.checked_add(len)? <= hi).then_some(at)
	}

	/// What the guest reads as its own maps: its own mappings alone, with file paths reduced to
	/// filenames so the view is stable across hosts.
	pub fn proc_maps(&self) -> String {
		let mut out = String::new();
		for (s, m) in &self.maps {
			let p = |bit, c| if m.prot & bit != 0 { c } else { '-' };
			let (path, off) = match &m.file {
				// Staged guest objects can live under different checkout and cache directories.
				Some((p, off)) => (p.rsplit('/').next().unwrap_or(p), *off),
				None if *s >= STACK_TOP - STACK_SIZE && m.end <= STACK_TOP => ("[stack]", 0),
				None if *s == self.brk_start => ("[heap]", 0),
				None => ("", 0),
			};
			out += &format!(
				"{:x}-{:x} {}{}{}p {:08x} 00:00 0 {}\n",
				s,
				m.end,
				p(libc::PROT_READ, 'r'),
				p(libc::PROT_WRITE, 'w'),
				p(libc::PROT_EXEC, 'x'),
				off,
				path
			);
		}
		out
	}
}

/// Sets the host protection of one guest page, which the guest's own mapping covers.
fn host_protect(page: u64, prot: i32) {
	// SAFETY: the page is the guest's, whose host protection only the translator chooses.
	let ret = unsafe { libc::mprotect(page as *mut _, PAGE as usize, prot) };
	assert_eq!(
		ret,
		0,
		"cannot protect guest code page {page:#x}: {}",
		std::io::Error::last_os_error()
	);
}

/// mmap that must land exactly at `addr`.
pub fn map_new(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: u64) -> Result<(), i64> {
	// SAFETY: the mapping cannot replace anything already present in the translator.
	let got = unsafe {
		libc::mmap(
			addr as *mut _,
			len as usize,
			prot & !libc::PROT_EXEC,
			flags | libc::MAP_FIXED_NOREPLACE,
			fd,
			off as i64,
		)
	};
	if got == libc::MAP_FAILED {
		return Err(-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64));
	}
	assert_eq!(got as u64, addr);
	Ok(())
}

/// Replace both views of the parent's shared cache without reading any more bytes
/// from it. The parent may already be patching links to new translations.
#[cfg(target_arch = "x86_64")]
pub fn unshare_code(write: u64) -> Result<(), String> {
	snapshot(write, [0; 2])
}

/// Copies the used portions of the parent cache into a private cache mapping. The zygote's
/// children inherit the guest address space through `fork`, but each child must be free to link
/// new blocks and flush self-modifying code without changing a sibling.
#[cfg(target_arch = "x86_64")]
pub fn snapshot(write: u64, used: [usize; 2]) -> Result<(), String> {
	use std::os::fd::AsRawFd;
	use std::os::unix::fs::FileExt;
	let file = code_file()?;
	for (index, len) in used.into_iter().enumerate() {
		let offset = index as u64 * (CODE_SIZE / 2);
		// SAFETY: each cursor lies within its cache half, which is mapped writable for the child.
		let bytes = unsafe { std::slice::from_raw_parts((write + offset) as *const u8, len) };
		file.write_all_at(bytes, offset).map_err(|e| e.to_string())?;
	}
	for (at, prot) in [
		(write, libc::PROT_READ | libc::PROT_WRITE),
		(CODE, libc::PROT_READ | libc::PROT_EXEC),
	] {
		// SAFETY: replaces the single-threaded child's own views of its code cache.
		let got = unsafe {
			libc::mmap(
				at as *mut _,
				CODE_SIZE as usize,
				prot,
				libc::MAP_SHARED | libc::MAP_FIXED,
				file.as_raw_fd(),
				0,
			)
		};
		if got as u64 != at {
			return Err(format!(
				"cannot map the translator code cache: {}",
				std::io::Error::last_os_error()
			));
		}
	}
	Ok(())
}

#[cfg(target_arch = "x86_64")]
fn code_file() -> Result<std::fs::File, String> {
	use std::os::fd::FromRawFd;
	// SAFETY: the name is NUL-terminated and the descriptor is owned by this process.
	let fd = unsafe { libc::memfd_create(c"swolesim-code".as_ptr(), libc::MFD_CLOEXEC) };
	if fd < 0 {
		return Err(format!(
			"cannot create the translator code cache: {}",
			std::io::Error::last_os_error()
		));
	}
	// SAFETY: memfd_create returned a fresh descriptor.
	let file = unsafe { std::fs::File::from_raw_fd(fd) };
	file.set_len(CODE_SIZE)
		.map_err(|e| format!("cannot size the translator code cache: {e}"))?;
	Ok(file)
}

/// Two views of the same code cache. Only the view at CODE can execute.
#[cfg(target_arch = "x86_64")]
pub fn code() -> Result<memmap2::MmapMut, String> {
	use std::os::fd::AsRawFd;
	let error = |what| {
		format!(
			"cannot {what} the translator code cache: {}",
			std::io::Error::last_os_error()
		)
	};
	let file = code_file()?;
	// SAFETY: the child holds the file, and only writes the cache through this mapping.
	let write = unsafe { memmap2::MmapMut::map_mut(&file) }
		.map_err(|e| format!("cannot map the translator code cache writable: {e}"))?;
	// SAFETY: the RX view aliases the file and cannot overwrite any mapped memory.
	let rx = unsafe {
		libc::mmap(
			CODE as *mut _,
			CODE_SIZE as usize,
			libc::PROT_READ | libc::PROT_EXEC,
			libc::MAP_SHARED | libc::MAP_FIXED_NOREPLACE,
			file.as_raw_fd(),
			0,
		)
	};
	if rx as u64 != CODE {
		return Err(error("map executable"));
	}
	Ok(write)
}

#[cfg(test)]
mod test;
