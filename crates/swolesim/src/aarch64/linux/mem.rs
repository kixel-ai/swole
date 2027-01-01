//! Each guest address is backed by a private mapping at that address. Only the
//! owner can change the map table, protections or bytes behind safe accessors.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use super::elf::{check_page_size, host_page_size};
use super::{ANON, ANON_END, BRK, ENV, FILES, FILES_END, PAGE};

const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const ENOMEM: i64 = -(libc::ENOMEM as i64);
const EINVAL: i64 = -(libc::EINVAL as i64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Map {
	pub start: u64,
	pub end: u64,
	pub prot: i32,
	pub file: Option<(String, u64)>,
}

pub struct GuestMemory {
	maps: BTreeMap<u64, Map>,
	brk: u64,
}

impl Default for GuestMemory {
	fn default() -> Self {
		Self {
			maps: BTreeMap::new(),
			brk: BRK,
		}
	}
}

impl Drop for GuestMemory {
	fn drop(&mut self) {
		for map in self.maps.values() {
			unmap(map.start, map.end).expect("release owned guest mapping");
		}
	}
}

pub(super) fn up(x: u64) -> Option<u64> {
	x.checked_next_multiple_of(PAGE)
}

impl GuestMemory {
	pub fn maps(&self) -> &BTreeMap<u64, Map> {
		&self.maps
	}

	/// Publish fresh mappings only after the whole operation succeeds. The
	/// kernel enforces disjointness with both the caller and unrelated VMAs.
	pub(super) fn stage<T>(&mut self, build: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
		let mut fresh = Self::default();
		let result = build(&mut fresh)?;
		self.maps.append(&mut fresh.maps);
		Ok(result)
	}

	fn find(&self, at: u64) -> Option<&Map> {
		let (_, map) = self.maps.range(..=at).next_back()?;
		(at < map.end).then_some(map)
	}

	pub fn access(&self, start: u64, len: u64, prot: i32) -> bool {
		let Some(end) = start.checked_add(len) else {
			return false;
		};
		let mut at = start;
		while at < end {
			let Some(map) = self.find(at) else { return false };
			if map.prot & prot != prot {
				return false;
			}
			at = map.end;
		}
		true
	}

	// Never construct a Rust slice spanning distinct mmap allocations.
	fn readable(&self, at: u64, limit: u64) -> Option<&[u8]> {
		let map = self.find(at)?;
		if map.prot & libc::PROT_READ == 0 {
			return None;
		}
		let len = (map.end - at).min(limit);
		// SAFETY: this chunk is in one readable VMA, borrowed for the slice's lifetime.
		Some(unsafe { std::slice::from_raw_parts(at as *const u8, len as usize) })
	}

	pub fn string(&self, mut at: u64, mut limit: u64) -> Option<Vec<u8>> {
		let mut result = Vec::new();
		while limit != 0 {
			let bytes = self.readable(at, limit)?;
			if let Some(n) = bytes.iter().position(|&b| b == 0) {
				result.extend_from_slice(&bytes[..n]);
				return Some(result);
			}
			result.extend_from_slice(bytes);
			at += bytes.len() as u64;
			limit -= bytes.len() as u64;
		}
		None
	}

	pub(super) fn read<const N: usize>(&self, mut at: u64) -> Option<[u8; N]> {
		let mut result = [0; N];
		let mut rest = &mut result[..];
		while !rest.is_empty() {
			let bytes = self.readable(at, rest.len() as u64)?;
			rest[..bytes.len()].copy_from_slice(bytes);
			rest = &mut rest[bytes.len()..];
			at += bytes.len() as u64;
		}
		Some(result)
	}

	pub(super) fn write(&mut self, mut at: u64, mut bytes: &[u8]) -> Result<(), i64> {
		if !self.access(at, bytes.len() as u64, libc::PROT_WRITE) {
			return Err(-(libc::EFAULT as i64));
		}
		while !bytes.is_empty() {
			let len = (self.find(at).unwrap().end - at).min(bytes.len() as u64) as usize;
			// SAFETY: the checked mapping is exclusively borrowed, and this chunk stays inside it.
			unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, len) };
			at += len as u64;
			bytes = &bytes[len..];
		}
		Ok(())
	}

	fn gap(&self, lo: u64, hi: u64, len: u64) -> Option<u64> {
		let mut at = self.find(lo).map_or(lo, |map| map.end);
		for (&start, map) in self.maps.range(lo..hi) {
			if at.checked_add(len)? <= start {
				return Some(at);
			}
			at = map.end;
		}
		(at.checked_add(len)? <= hi).then_some(at)
	}

	fn split(&mut self, at: u64) {
		let Some(map) = self.find(at).filter(|m| m.start != at) else {
			return;
		};
		let mut right = map.clone();
		if let Some((_, off)) = &mut right.file {
			*off += at - right.start;
		}
		self.maps.get_mut(&right.start).unwrap().end = at;
		right.start = at;
		self.maps.insert(at, right);
	}

	fn forget(&mut self, start: u64, end: u64) {
		self.split(start);
		self.split(end);
		self.maps.retain(|&key, _| !(start..end).contains(&key));
	}

	pub(super) fn map(&mut self, start: u64, len: u64, prot: i32) -> Result<(), String> {
		self.map_fixed(start, len, prot, false)
			.map_err(|err| format!("cannot map AArch64 guest memory at {start:#x}: {err}"))
	}

	/// Copy just the initialized part of a PT_LOAD. Anonymous zero fill
	/// supplies the BSS tail, including the remainder of the last file page.
	pub(super) fn map_file_copy(
		&mut self,
		start: u64,
		prot: i32,
		path: &str,
		file: &File,
		source: Range<u64>,
	) -> Result<(), String> {
		let count = source.end - source.start;
		let len = up(count).ok_or("ELF file range overflows")?;
		self.map(start, len, RW)?;
		// SAFETY: this entire writable mapping is fresh and count <= len.
		let bytes = unsafe { std::slice::from_raw_parts_mut(start as *mut u8, count as usize) };
		file.read_exact_at(bytes, source.start)
			.map_err(|e| format!("cannot read {path}: {e}"))?;
		self.maps.get_mut(&start).unwrap().file = Some((path.to_owned(), source.start));
		self.mprotect(start, len, prot)
			.map_err(|e| format!("cannot protect {path}: {e}"))
	}

	fn map_fixed(&mut self, start: u64, len: u64, prot: i32, replace: bool) -> io::Result<()> {
		let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
		let end = start.checked_add(len).ok_or_else(invalid)?;
		if start == 0
			|| len == 0
			|| !start.is_multiple_of(PAGE)
			|| !len.is_multiple_of(PAGE)
			|| prot & !(RW | libc::PROT_EXEC) != 0
			|| usize::try_from(end).is_err()
			|| host_page_size().and_then(check_page_size).is_err()
		{
			return Err(invalid());
		}
		let replace = replace
			&& self
				.maps
				.range(..end)
				.next_back()
				.is_some_and(|(_, map)| map.end > start);
		let mut holes = Self::default();
		let fixed = if replace {
			// Reserve the gaps before replacing any old page. A host mapping
			// in a gap must fail the request without clobbering either owner.
			let mut at = start;
			for map in self.maps.range(..end).map(|(_, map)| map).filter(|m| m.end > start) {
				if at < map.start {
					holes.map_fixed(at, map.start - at, libc::PROT_NONE, false)?;
				}
				at = map.end;
			}
			if at < end {
				holes.map_fixed(at, end - at, libc::PROT_NONE, false)?;
			}
			libc::MAP_FIXED
		} else {
			libc::MAP_FIXED_NOREPLACE
		};
		// SAFETY: only replace a fully owned range under exclusive borrow.
		// Guest text is data to the translator and never host executable.
		let got = unsafe {
			libc::mmap(
				start as *mut _,
				len as usize,
				prot & !libc::PROT_EXEC,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | fixed,
				-1,
				0,
			)
		};
		if got == libc::MAP_FAILED {
			return Err(io::Error::last_os_error());
		}
		if got as u64 != start {
			// Older kernels can ignore MAP_FIXED_NOREPLACE.
			unmap(got as u64, got as u64 + len).expect("release misplaced guest mapping");
			return Err(io::Error::from_raw_os_error(libc::EEXIST));
		}
		if replace {
			holes.maps.clear();
			self.forget(start, end);
		}
		self.maps.insert(
			start,
			Map {
				start,
				end,
				prot,
				file: None,
			},
		);
		Ok(())
	}

	/// Private anonymous pages only. A fixed request must stay in a guest arena.
	pub fn mmap(&mut self, hint: u64, len: u64, prot: i32, flags: u64) -> Result<u64, i64> {
		let required = (libc::MAP_ANONYMOUS | libc::MAP_PRIVATE) as u64;
		let placement = (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) as u64;
		if len == 0 || flags & !placement != required {
			return Err(EINVAL);
		}
		let len = up(len).ok_or(ENOMEM)?;
		let fixed = flags & placement != 0;
		let replace = fixed && flags & libc::MAP_FIXED_NOREPLACE as u64 == 0;
		let start = if fixed {
			if !hint.is_multiple_of(PAGE) {
				return Err(EINVAL);
			}
			let end = hint.checked_add(len).ok_or(ENOMEM)?;
			if !(hint >= ANON && end <= ANON_END || hint >= FILES && end <= FILES_END) {
				return Err(ENOMEM);
			}
			hint
		} else {
			let hint = hint & !(PAGE - 1);
			if (ANON..ANON_END).contains(&hint) && self.gap(hint, ANON_END, len) == Some(hint) {
				hint
			} else {
				self.gap(ANON, ANON_END, len).ok_or(ENOMEM)?
			}
		};
		self.map_fixed(start, len, prot, replace)
			.map_err(|err| -i64::from(err.raw_os_error().unwrap_or(libc::ENOMEM)))?;
		Ok(start)
	}

	pub fn mprotect(&mut self, start: u64, len: u64, prot: i32) -> Result<(), i64> {
		if !start.is_multiple_of(PAGE) || prot & !(RW | libc::PROT_EXEC) != 0 {
			return Err(EINVAL);
		}
		if len == 0 {
			return Ok(());
		}
		let len = up(len).ok_or(ENOMEM)?;
		if !self.access(start, len, 0) {
			return Err(ENOMEM);
		}
		let end = start + len;
		self.split(start);
		self.split(end);
		for map in self.maps.range_mut(start..end).map(|(_, map)| map) {
			protect_fixed(map.start, map.end - map.start, prot)?;
			map.prot = prot;
		}
		Ok(())
	}

	pub fn brk(&mut self, requested: u64) -> u64 {
		if !(BRK..=ENV).contains(&requested) {
			return self.brk;
		}
		let old = up(self.brk).expect("previously accepted brk");
		let end = up(requested).expect("bounded by ENV");
		if end > old && self.map(old, end - old, RW).is_err() {
			return self.brk;
		}
		if end < old {
			if !self.access(end, old - end, 0) || unmap(end, old).is_err() {
				return self.brk;
			}
			self.forget(end, old);
		}
		self.brk = requested;
		requested
	}
}

fn protect_fixed(start: u64, len: u64, prot: i32) -> Result<(), i64> {
	// SAFETY: the caller holds the exclusive borrow of this complete guest mapping.
	if unsafe { libc::mprotect(start as *mut _, len as usize, prot & !libc::PROT_EXEC) } != 0 {
		return Err(-i64::from(
			io::Error::last_os_error().raw_os_error().unwrap_or(libc::ENOMEM),
		));
	}
	Ok(())
}

fn unmap(start: u64, end: u64) -> io::Result<()> {
	// SAFETY: callers relinquish only page-aligned ranges they exclusively own.
	if unsafe { libc::munmap(start as *mut _, (end - start) as usize) } != 0 {
		return Err(io::Error::last_os_error());
	}
	Ok(())
}
