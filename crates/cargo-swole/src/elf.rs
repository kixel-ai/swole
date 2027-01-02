//! Safe single-open buffered ELF file reads with truncation and in-place modification checks.
//!
//! Avoids memory-mapping mutable binaries on disk (where truncation raises `SIGBUS` and in-place
//! overwrites return torn pages). Reads only the 256 KiB chunks actually touched, verifies the
//! open descriptor's identity (`fstat`) before and after reads, and implements `gimli::Reader` so
//! `addr2line::Context` shares the exact same file handle without re-opening or copying debug
//! sections up front.

use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use addr2line::gimli::{self, Endianity as _, Reader as _, ReaderOffsetId, RunTimeEndian};
use object::read::{ReadCache, ReadCacheOps};
use object::{Object as _, ObjectSection as _};

/// Chunk size for demand-paged file reads: large enough to amortize `pread` calls over DWARF
/// sections while keeping RSS proportional to the pages actually touched.
const CHUNK: u64 = 256 * 1024;

/// What distinguishes an unmodified file from one truncated or overwritten in place.
/// `ctime` is left out because hard-linking an executable updates it without changing its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
	#[cfg(unix)]
	dev: u64,
	#[cfg(unix)]
	ino: u64,
	len: u64,
	#[cfg(unix)]
	mtime: i64,
	#[cfg(unix)]
	mtime_nsec: i64,
	#[cfg(not(unix))]
	modified: Option<std::time::SystemTime>,
}

impl FileIdentity {
	fn of(file: &File) -> std::io::Result<Self> {
		let meta = file.metadata()?;
		#[cfg(unix)]
		{
			use std::os::unix::fs::MetadataExt as _;
			Ok(Self {
				dev: meta.dev(),
				ino: meta.ino(),
				len: meta.len(),
				mtime: meta.mtime(),
				mtime_nsec: meta.mtime_nsec(),
			})
		}
		#[cfg(not(unix))]
		{
			Ok(Self {
				len: meta.len(),
				modified: meta.modified().ok(),
			})
		}
	}
}

/// One open ELF file, read on demand in [`CHUNK`]-byte pages and checked against truncation or
/// in-place rebuilds.
pub(crate) struct PagedFile {
	path: PathBuf,
	file: File,
	len: u64,
	identity: FileIdentity,
	pages: RefCell<Vec<Option<Rc<[u8]>>>>,
	error: RefCell<Option<String>>,
}

impl PagedFile {
	pub(crate) fn open(path: &Path) -> Result<Rc<Self>, String> {
		let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let identity = FileIdentity::of(&file).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
		let len = identity.len;
		let page_count = usize::try_from(len.div_ceil(CHUNK))
			.map_err(|_| format!("{} is too large to index ({len} bytes)", path.display()))?;
		Ok(Rc::new(Self {
			path: path.to_owned(),
			file,
			len,
			identity,
			pages: RefCell::new(vec![None; page_count]),
			error: RefCell::new(None),
		}))
	}

	pub(crate) fn path(&self) -> &Path {
		&self.path
	}

	pub(crate) fn len(&self) -> u64 {
		self.len
	}

	fn latch(&self, message: String) -> String {
		let mut slot = self.error.borrow_mut();
		slot.get_or_insert(message).clone()
	}

	/// Checks that no earlier read failed and that the open inode has neither shrunk nor been
	/// modified in place since [`Self::open`].
	pub(crate) fn verify(&self) -> Result<(), String> {
		if let Some(err) = self.error.borrow().as_ref() {
			return Err(err.clone());
		}
		let current = FileIdentity::of(&self.file)
			.map_err(|e| self.latch(format!("cannot stat {}: {e}", self.path.display())))?;
		if current != self.identity {
			return Err(self.latch(format!(
				"{} changed or was truncated while being read",
				self.path.display()
			)));
		}
		Ok(())
	}

	fn read_at_once(&self, offset: u64, dst: &mut [u8]) -> std::io::Result<usize> {
		#[cfg(unix)]
		{
			use std::os::unix::fs::FileExt as _;
			self.file.read_at(dst, offset)
		}
		#[cfg(windows)]
		{
			use std::os::windows::fs::FileExt as _;
			self.file.seek_read(dst, offset)
		}
	}

	pub(crate) fn read_exact_at(&self, offset: u64, dst: &mut [u8]) -> Result<(), String> {
		let Some(end) = offset.checked_add(dst.len() as u64) else {
			return Err(format!("read offset overflow in {}", self.path.display()));
		};
		if end > self.len {
			return Err(format!(
				"read of {} bytes at {offset:#x} exceeds {} ({} bytes)",
				dst.len(),
				self.path.display(),
				self.len
			));
		}
		let mut filled = 0;
		while filled < dst.len() {
			match self.read_at_once(offset + filled as u64, &mut dst[filled..]) {
				Ok(0) => {
					return Err(self.latch(format!("{} was truncated while being read", self.path.display())));
				}
				Ok(n) => filled += n,
				Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
				Err(err) => {
					return Err(self.latch(format!("cannot read {}: {err}", self.path.display())));
				}
			}
		}
		Ok(())
	}

	/// Reads `size` bytes at `offset` directly from the open descriptor, verifying identity before
	/// and after so concurrent truncation or in-place overwrites always fail loudly.
	pub(crate) fn read_verified(&self, offset: u64, size: usize) -> Result<Vec<u8>, String> {
		self.verify()?;
		let mut buf = vec![0u8; size];
		self.read_exact_at(offset, &mut buf)?;
		self.verify()?;
		Ok(buf)
	}

	fn read_partial_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, String> {
		if offset >= self.len || dst.is_empty() {
			return Ok(0);
		}
		let cap = (self.len - offset).min(dst.len() as u64) as usize;
		loop {
			match self.read_at_once(offset, &mut dst[..cap]) {
				Ok(0) => {
					return Err(self.latch(format!("{} was truncated while being read", self.path.display())));
				}
				Ok(n) => return Ok(n),
				Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
				Err(err) => {
					return Err(self.latch(format!("cannot read {}: {err}", self.path.display())));
				}
			}
		}
	}

	fn page(&self, index: usize) -> Result<Rc<[u8]>, String> {
		if let Some(Some(page)) = self.pages.borrow().get(index) {
			return Ok(Rc::clone(page));
		}
		let offset = (index as u64) * CHUNK;
		if offset >= self.len {
			return Err(format!("page {index} out of bounds for {}", self.path.display()));
		}
		let size = (self.len - offset).min(CHUNK) as usize;
		let mut buf = vec![0u8; size];
		self.read_exact_at(offset, &mut buf)?;
		let page: Rc<[u8]> = Rc::from(buf);
		self.pages.borrow_mut()[index] = Some(Rc::clone(&page));
		Ok(page)
	}

	/// Creates a temporary [`ReadCache`] over this file for `object::File::parse`.
	pub(crate) fn read_cache(self: &Rc<Self>) -> ReadCache<CheckedFile> {
		ReadCache::new(CheckedFile {
			file: Rc::clone(self),
			pos: 0,
		})
	}

	/// Returns true when the file begins with the 4-byte ELF magic.
	pub(crate) fn is_elf(&self) -> Result<bool, String> {
		if self.len < 4 {
			return Ok(false);
		}
		let mut magic = [0u8; 4];
		self.read_exact_at(0, &mut magic)?;
		Ok(&magic == b"\x7fELF")
	}
}

/// [`ReadCacheOps`] adapter backed by positional reads on a [`PagedFile`].
pub(crate) struct CheckedFile {
	file: Rc<PagedFile>,
	pos: u64,
}

impl ReadCacheOps for CheckedFile {
	fn len(&mut self) -> Result<u64, ()> {
		Ok(self.file.len())
	}

	fn seek(&mut self, pos: u64) -> Result<u64, ()> {
		self.pos = pos;
		Ok(pos)
	}

	fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
		let n = self.file.read_partial_at(self.pos, buf).map_err(|_| ())?;
		self.pos += n as u64;
		Ok(n)
	}

	fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), ()> {
		self.file.read_exact_at(self.pos, buf).map_err(|_| ())?;
		self.pos += buf.len() as u64;
		Ok(())
	}
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
	#[cfg(unix)]
	{
		memchr::memchr(needle, haystack)
	}
	#[cfg(not(unix))]
	{
		haystack.iter().position(|&b| b == needle)
	}
}

/// A `gimli::Reader` backed either by demand-paged chunks of a [`PagedFile`] or an owned buffer
/// (for empty or compressed DWARF sections).
#[derive(Clone)]
pub(crate) struct PagedSection {
	file: Option<Rc<PagedFile>>,
	file_base: u64,
	id_base: u64,
	pos: u64,
	end: u64,
	chunk: Rc<[u8]>,
	chunk_file_start: u64,
	endian: RunTimeEndian,
}

impl fmt::Debug for PagedSection {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("PagedSection")
			.field("id_base", &self.id_base)
			.field("pos", &self.pos)
			.field("end", &self.end)
			.finish()
	}
}

impl PagedSection {
	fn empty(endian: RunTimeEndian, id_base: u64) -> Self {
		Self {
			file: None,
			file_base: 0,
			id_base,
			pos: 0,
			end: 0,
			chunk: Rc::from(&[][..]),
			chunk_file_start: 0,
			endian,
		}
	}

	fn owned(bytes: Rc<[u8]>, endian: RunTimeEndian, id_base: u64) -> Self {
		let end = bytes.len() as u64;
		Self {
			file: None,
			file_base: 0,
			id_base,
			pos: 0,
			end,
			chunk: bytes,
			chunk_file_start: 0,
			endian,
		}
	}

	fn paged(file: Rc<PagedFile>, file_base: u64, len: u64, endian: RunTimeEndian, id_base: u64) -> Self {
		Self {
			file: Some(file),
			file_base,
			id_base,
			pos: 0,
			end: len,
			chunk: Rc::from(&[][..]),
			chunk_file_start: u64::MAX,
			endian,
		}
	}

	#[inline]
	fn current_slice(&self, at: u64) -> Option<&[u8]> {
		let file_off = self.file_base + at;
		let rel = usize::try_from(file_off.checked_sub(self.chunk_file_start)?).ok()?;
		if rel < self.chunk.len() {
			let avail = (self.chunk.len() - rel).min((self.end - at) as usize);
			Some(&self.chunk[rel..rel + avail])
		} else {
			None
		}
	}

	fn load_page_for(&mut self, at: u64) -> gimli::Result<()> {
		let Some(file) = &self.file else {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		};
		let file_off = self.file_base + at;
		let page_idx = usize::try_from(file_off / CHUNK).map_err(|_| gimli::Error::UnexpectedEof(self.offset_id()))?;
		let page = file
			.page(page_idx)
			.map_err(|_| gimli::Error::UnexpectedEof(self.offset_id()))?;
		self.chunk = page;
		self.chunk_file_start = (page_idx as u64) * CHUNK;
		Ok(())
	}
}

impl gimli::Reader for PagedSection {
	type Endian = RunTimeEndian;
	type Offset = u64;

	#[inline]
	fn endian(&self) -> Self::Endian {
		self.endian
	}

	#[inline]
	fn len(&self) -> Self::Offset {
		self.end - self.pos
	}

	#[inline]
	fn empty(&mut self) {
		self.pos = self.end;
	}

	#[inline]
	fn truncate(&mut self, len: Self::Offset) -> gimli::Result<()> {
		if len > self.len() {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		self.end = self.pos + len;
		Ok(())
	}

	#[inline]
	fn offset_from(&self, base: &Self) -> Self::Offset {
		debug_assert_eq!(self.id_base, base.id_base);
		self.pos - base.pos
	}

	#[inline]
	fn offset_id(&self) -> ReaderOffsetId {
		ReaderOffsetId(self.id_base + self.pos)
	}

	#[inline]
	fn lookup_offset_id(&self, id: ReaderOffsetId) -> Option<Self::Offset> {
		let start = self.id_base + self.pos;
		let off = id.0.checked_sub(start)?;
		(off <= self.len()).then_some(off)
	}

	fn find(&self, byte: u8) -> gimli::Result<Self::Offset> {
		let mut cur = self.pos;
		if let Some(slice) = self.current_slice(cur) {
			if let Some(idx) = find_byte(slice, byte) {
				return Ok(idx as u64);
			}
			cur += slice.len() as u64;
		}
		let Some(file) = &self.file else {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		};
		while cur < self.end {
			let file_off = self.file_base + cur;
			let page_idx =
				usize::try_from(file_off / CHUNK).map_err(|_| gimli::Error::UnexpectedEof(self.offset_id()))?;
			let page = file
				.page(page_idx)
				.map_err(|_| gimli::Error::UnexpectedEof(self.offset_id()))?;
			let rel = (file_off - (page_idx as u64) * CHUNK) as usize;
			if rel >= page.len() {
				return Err(gimli::Error::UnexpectedEof(self.offset_id()));
			}
			let avail = (page.len() - rel).min((self.end - cur) as usize);
			let slice = &page[rel..rel + avail];
			if let Some(idx) = find_byte(slice, byte) {
				return Ok((cur - self.pos) + idx as u64);
			}
			cur += avail as u64;
		}
		Err(gimli::Error::UnexpectedEof(self.offset_id()))
	}

	#[inline]
	fn skip(&mut self, len: Self::Offset) -> gimli::Result<()> {
		if len > self.len() {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		self.pos += len;
		Ok(())
	}

	#[inline]
	fn split(&mut self, len: Self::Offset) -> gimli::Result<Self> {
		if len > self.len() {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		let mut prefix = self.clone();
		prefix.end = self.pos + len;
		self.pos += len;
		Ok(prefix)
	}

	fn to_slice(&self) -> gimli::Result<Cow<'_, [u8]>> {
		let len = usize::try_from(self.len()).map_err(|_| gimli::Error::UnexpectedEof(self.offset_id()))?;
		if len == 0 {
			return Ok(Cow::Borrowed(&[]));
		}
		if let Some(slice) = self.current_slice(self.pos)
			&& slice.len() >= len
		{
			return Ok(Cow::Borrowed(&slice[..len]));
		}
		let mut cursor = self.clone();
		let mut buf = vec![0u8; len];
		cursor.read_slice(&mut buf)?;
		Ok(Cow::Owned(buf))
	}

	fn to_string(&self) -> gimli::Result<Cow<'_, str>> {
		match self.to_slice()? {
			Cow::Borrowed(bytes) => std::str::from_utf8(bytes)
				.map(Cow::Borrowed)
				.map_err(|_| gimli::Error::BadUtf8),
			Cow::Owned(bytes) => String::from_utf8(bytes)
				.map(Cow::Owned)
				.map_err(|_| gimli::Error::BadUtf8),
		}
	}

	fn to_string_lossy(&self) -> gimli::Result<Cow<'_, str>> {
		match self.to_slice()? {
			Cow::Borrowed(bytes) => Ok(String::from_utf8_lossy(bytes)),
			Cow::Owned(bytes) => Ok(Cow::Owned(String::from_utf8_lossy(&bytes).into_owned())),
		}
	}

	#[inline]
	fn read_u8(&mut self) -> gimli::Result<u8> {
		if self.pos >= self.end {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		if let Some(slice) = self.current_slice(self.pos) {
			let byte = slice[0];
			self.pos += 1;
			return Ok(byte);
		}
		self.load_page_for(self.pos)?;
		let slice = self
			.current_slice(self.pos)
			.ok_or_else(|| gimli::Error::UnexpectedEof(self.offset_id()))?;
		let byte = slice[0];
		self.pos += 1;
		Ok(byte)
	}

	#[inline]
	fn read_u32(&mut self) -> gimli::Result<u32> {
		if self.len() < 4 {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		if let Some(slice) = self.current_slice(self.pos)
			&& slice.len() >= 4
		{
			let val = self.endian.read_u32(&slice[..4]);
			self.pos += 4;
			return Ok(val);
		}
		let mut buf = [0u8; 4];
		self.read_slice(&mut buf)?;
		Ok(self.endian.read_u32(&buf))
	}

	#[inline]
	fn read_u64(&mut self) -> gimli::Result<u64> {
		if self.len() < 8 {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		if let Some(slice) = self.current_slice(self.pos)
			&& slice.len() >= 8
		{
			let val = self.endian.read_u64(&slice[..8]);
			self.pos += 8;
			return Ok(val);
		}
		let mut buf = [0u8; 8];
		self.read_slice(&mut buf)?;
		Ok(self.endian.read_u64(&buf))
	}

	fn read_slice(&mut self, buf: &mut [u8]) -> gimli::Result<()> {
		if (buf.len() as u64) > self.len() {
			return Err(gimli::Error::UnexpectedEof(self.offset_id()));
		}
		if let Some(slice) = self.current_slice(self.pos)
			&& slice.len() >= buf.len()
		{
			buf.copy_from_slice(&slice[..buf.len()]);
			self.pos += buf.len() as u64;
			return Ok(());
		}
		let mut written = 0;
		while written < buf.len() {
			if self.current_slice(self.pos).is_none() {
				self.load_page_for(self.pos)?;
			}
			let slice = self
				.current_slice(self.pos)
				.ok_or_else(|| gimli::Error::UnexpectedEof(self.offset_id()))?;
			let take = slice.len().min(buf.len() - written);
			buf[written..written + take].copy_from_slice(&slice[..take]);
			self.pos += take as u64;
			written += take;
		}
		Ok(())
	}
}

/// Builds an [`addr2line::Context`] over a parsed `object::File` and its backing [`PagedFile`],
/// reading uncompressed DWARF sections lazily on demand and decompressing compressed sections as
/// needed. Returns `Ok(None)` when the file is intact (`file.verify()` passes) and only its DWARF
/// sections cannot be parsed, so a single library with malformed debug info degrades to symbols
/// instead of aborting the whole report; truncation or in-place modification always returns `Err`.
pub(crate) fn dwarf_context<'data, R: object::ReadRef<'data>>(
	object: &object::File<'data, R>,
	file: &Rc<PagedFile>,
) -> Result<Option<addr2line::Context<PagedSection>>, String> {
	let endian = if object.is_little_endian() {
		RunTimeEndian::Little
	} else {
		RunTimeEndian::Big
	};
	let mut section_num = 1u64;
	let mut unreadable_dwarf = false;
	let mut dwarf = gimli::Dwarf::load(|id| -> Result<PagedSection, String> {
		let id_base = section_num << 40;
		section_num += 1;
		let Some(section) = object.section_by_name(id.name()) else {
			return Ok(PagedSection::empty(endian, id_base));
		};
		match section.compressed_file_range() {
			Ok(range) if range.format == object::CompressionFormat::None => {
				let end = range.offset.checked_add(range.compressed_size).ok_or_else(|| {
					format!(
						"DWARF section {} range overflow in {}",
						id.name(),
						file.path().display()
					)
				})?;
				if end > file.len() {
					return Err(format!(
						"DWARF section {} exceeds {} ({} bytes)",
						id.name(),
						file.path().display(),
						file.len()
					));
				}
				Ok(PagedSection::paged(
					Rc::clone(file),
					range.offset,
					range.compressed_size,
					endian,
					id_base,
				))
			}
			Ok(range) => {
				let end = range.offset.checked_add(range.compressed_size).ok_or_else(|| {
					format!(
						"DWARF section {} range overflow in {}",
						id.name(),
						file.path().display()
					)
				})?;
				if end > file.len() {
					return Err(format!(
						"DWARF section {} exceeds {} ({} bytes)",
						id.name(),
						file.path().display(),
						file.len()
					));
				}
				match section.uncompressed_data() {
					Ok(data) => Ok(PagedSection::owned(Rc::from(data.into_owned()), endian, id_base)),
					Err(_) => {
						file.verify()?;
						unreadable_dwarf = true;
						Ok(PagedSection::empty(endian, id_base))
					}
				}
			}
			Err(_) => {
				file.verify()?;
				unreadable_dwarf = true;
				Ok(PagedSection::empty(endian, id_base))
			}
		}
	})?;
	file.verify()?;
	if unreadable_dwarf {
		return Ok(None);
	}
	dwarf.populate_abbreviations_cache(gimli::AbbreviationsCacheStrategy::Duplicates);
	match addr2line::Context::from_dwarf(dwarf) {
		Ok(ctx) => {
			file.verify()?;
			Ok(Some(ctx))
		}
		Err(_) => {
			file.verify()?;
			Ok(None)
		}
	}
}

/// A loaded split DWARF `.dwo` file together with its open [`PagedFile`] handle so callers can
/// verify that the `.dwo` was not truncated or overwritten during frame resolution.
pub(crate) type LoadedDwo = (Rc<PagedFile>, std::sync::Arc<gimli::Dwarf<PagedSection>>);

/// Loads a split DWARF `.dwo` file backed by a [`PagedFile`].
/// Returns `Ok(None)` when the `.dwo` is absent or does not match `dwo_id`, and `Err` when the
/// `.dwo` is truncated or modified while being read.
pub(crate) fn load_dwo(
	path: &Path,
	dwo_id: gimli::DwoId,
	parent: &std::sync::Arc<gimli::Dwarf<PagedSection>>,
) -> Result<Option<LoadedDwo>, String> {
	let Ok(file) = PagedFile::open(path) else {
		return Ok(None);
	};
	let cache = file.read_cache();
	let object = match object::File::parse(&cache) {
		Ok(object) => object,
		Err(_) => {
			file.verify()?;
			return Ok(None);
		}
	};
	let endian = if object.is_little_endian() {
		RunTimeEndian::Little
	} else {
		RunTimeEndian::Big
	};
	let mut section_num = 1u64 << 16;
	let Ok(mut dwo_dwarf) = gimli::Dwarf::load(|id| -> Result<PagedSection, ()> {
		let id_base = section_num << 40;
		section_num += 1;
		let Some(section) = id.dwo_name().and_then(|name| object.section_by_name(name)) else {
			return Ok(PagedSection::empty(endian, id_base));
		};
		match section.compressed_file_range() {
			Ok(range)
				if range.format == object::CompressionFormat::None
					&& range
						.offset
						.checked_add(range.compressed_size)
						.is_some_and(|end| end <= file.len()) =>
			{
				Ok(PagedSection::paged(
					Rc::clone(&file),
					range.offset,
					range.compressed_size,
					endian,
					id_base,
				))
			}
			_ => {
				let data = section.uncompressed_data().map_err(|_| ())?;
				Ok(PagedSection::owned(Rc::from(data.into_owned()), endian, id_base))
			}
		}
	}) else {
		file.verify()?;
		return Ok(None);
	};
	let header = match dwo_dwarf.units().next() {
		Ok(Some(header)) => header,
		Ok(None) | Err(_) => {
			file.verify()?;
			return Ok(None);
		}
	};
	let unit = match dwo_dwarf.unit(header) {
		Ok(unit) => unit,
		Err(_) => {
			file.verify()?;
			return Ok(None);
		}
	};
	if unit.dwo_id != Some(dwo_id) {
		file.verify()?;
		return Ok(None);
	}
	dwo_dwarf.make_dwo(parent);
	file.verify()?;
	#[allow(
		clippy::arc_with_non_send_sync,
		reason = "addr2line::LookupContinuation requires Arc even for single-threaded readers"
	)]
	Ok(Some((file, std::sync::Arc::new(dwo_dwarf))))
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, SystemTime};

	use super::*;

	#[test]
	fn truncation_and_inplace_overwrite_fail_loudly_while_rename_stays_consistent() {
		let dir = crate::cargo::Scratch::create().unwrap();
		let path = dir.0.join("binary");
		let original: Vec<u8> = (0..(CHUNK as usize + 4096)).map(|i| (i % 251) as u8).collect();
		std::fs::write(&path, &original).unwrap();

		// 1. Truncate in place while open: fails loudly without SIGBUS.
		let paged = PagedFile::open(&path).unwrap();
		assert_eq!(paged.read_verified(0, 16).unwrap(), &original[..16]);
		std::fs::OpenOptions::new()
			.write(true)
			.open(&path)
			.unwrap()
			.set_len(64)
			.unwrap();
		let err = paged.read_verified(CHUNK, 64).unwrap_err();
		assert!(err.contains("truncated") || err.contains("changed"), "{err}");

		// 2. Overwrite same inode in place (preserving exact byte length) with distinct mtime:
		// fails loudly unconditionally, even on filesystems with coarse timestamp resolution.
		std::fs::write(&path, &original).unwrap();
		let paged = PagedFile::open(&path).unwrap();
		let mut overwritten = original.clone();
		overwritten[0] ^= 0xff;
		{
			use std::io::Write as _;
			let mut handle = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
			handle.write_all(&overwritten).unwrap();
			handle
				.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
				.unwrap();
			handle.sync_all().ok();
		}
		let err = paged.read_verified(0, 16).unwrap_err();
		assert!(err.contains("changed") || err.contains("truncated"), "{err}");

		// 3. Atomic unlink+rename replacement: existing open descriptor keeps reading original inode.
		#[cfg(unix)]
		{
			std::fs::write(&path, &original).unwrap();
			let paged = PagedFile::open(&path).unwrap();
			let replacement = dir.0.join("replacement");
			std::fs::write(&replacement, b"short").unwrap();
			std::fs::rename(&replacement, &path).unwrap();
			assert_eq!(
				paged.read_verified(CHUNK, 64).unwrap(),
				&original[CHUNK as usize..CHUNK as usize + 64]
			);
		}
	}

	#[test]
	fn paged_section_handles_chunk_boundaries_and_truncation() {
		use gimli::Reader as _;

		let dir = crate::cargo::Scratch::create().unwrap();
		let path = dir.0.join("dwarf_section");
		let mut data: Vec<u8> = (0..(2 * CHUNK as usize + 8192))
			.map(|i| ((i % 250) + 1) as u8)
			.collect();
		// Plant a 0x00 sentinel 200 bytes past the first CHUNK boundary for `find(0)`.
		let sentinel = CHUNK as usize + 200;
		data[sentinel] = 0;
		std::fs::write(&path, &data).unwrap();

		let paged = PagedFile::open(&path).unwrap();
		let sec_start = CHUNK - 19;
		let sec_len = CHUNK + 4096;
		let mut section = PagedSection::paged(Rc::clone(&paged), sec_start, sec_len, RunTimeEndian::Little, 1 << 40);
		let origin = section.clone();

		// Cross-boundary `read_slice` and `offset_from`.
		let mut cross = [0u8; 64];
		section.read_slice(&mut cross).unwrap();
		assert_eq!(&cross, &data[sec_start as usize..sec_start as usize + 64]);
		assert_eq!(section.offset_from(&origin), 64);

		// Cross-boundary scalar reads.
		let mut at_boundary = origin.clone();
		at_boundary.skip(15).unwrap(); // 4 bytes before CHUNK
		let word = at_boundary.read_u64().unwrap();
		let expected_word = u64::from_le_bytes(data[(CHUNK - 4) as usize..(CHUNK + 4) as usize].try_into().unwrap());
		assert_eq!(word, expected_word);

		// `find(0)` crosses from chunk 0 into chunk 1.
		let mut finder = origin.clone();
		let expected_offset = (sentinel - sec_start as usize) as u64;
		assert_eq!(finder.find(0).unwrap(), expected_offset);
		let null_term = finder.read_null_terminated_slice().unwrap();
		assert_eq!(
			null_term.to_slice().unwrap().as_ref(),
			&data[sec_start as usize..sentinel]
		);
		assert_eq!(finder.offset_from(&origin), expected_offset + 1);

		// `split` across the boundary returns exact slice and advances reader.
		let mut splitter = origin.clone();
		let head = splitter.split(128).unwrap();
		assert_eq!(
			head.to_slice().unwrap().as_ref(),
			&data[sec_start as usize..sec_start as usize + 128]
		);
		assert_eq!(splitter.len(), sec_len - 128);

		// Truncating the file beneath a paged section fails loudly on an uncached chunk (chunk 2)
		// without needing a prior `verify()` call, and latches failure for subsequent `verify()`.
		let mut tail = origin.clone();
		tail.skip(CHUNK + 2048).unwrap();
		std::fs::OpenOptions::new()
			.write(true)
			.open(&path)
			.unwrap()
			.set_len(64)
			.unwrap();
		let mut after = [0u8; 16];
		assert!(tail.read_slice(&mut after).is_err());
		assert!(paged.verify().is_err());
	}
}
