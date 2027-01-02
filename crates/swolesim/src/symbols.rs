//! Lazy symbolication of executed blocks: each object's ELF symbols, read the first time one of
//! its blocks is translated for counting, and its line tables, read only for `swole inspect`.

use std::collections::HashMap;

use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol, SymbolKind};

use super::mem::Mem;

/// What Callgrind names the file of code with no line.
const UNKNOWN: &str = "???";

struct Symbols {
	/// (start, end, mangled name), sorted; names demangle once per translated block.
	funcs: Vec<(u64, u64, Box<str>)>,
	/// The PLT stubs' ranges, which Callgrind skips: a call through one is a call of its target.
	plt: Vec<(u64, u64)>,
}

impl Symbols {
	fn function(&self, vaddr: u64) -> Option<(String, bool)> {
		let i = self.funcs.partition_point(|f| f.0 <= vaddr).checked_sub(1)?;
		let (start, end, name) = &self.funcs[i];
		(vaddr < *end).then(|| (format!("{:#}", rustc_demangle::demangle(name)), vaddr == *start))
	}
}

pub use super::Place;

/// The bytes one `PT_LOAD` segment takes from its file, and the address it links them at.
struct Segment {
	file: std::ops::Range<u64>,
	vaddr: u64,
}

/// What tells a file from another later at its path: its device, inode, length, and mtime. Its
/// ctime also moves when a build merely links it elsewhere.
type Identity = (u64, u64, u64, i64, i64);

fn identity(meta: &std::fs::Metadata) -> Identity {
	use std::os::unix::fs::MetadataExt as _;
	(meta.dev(), meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec())
}

struct Image {
	identity: Identity,
	data: memmap2::Mmap,
	segments: Vec<Segment>,
}

impl Image {
	fn open(path: &str) -> Option<Self> {
		let file = std::fs::File::open(path).ok()?;
		let identity = identity(&file.metadata().ok()?);
		// SAFETY: as with the loader, executable images stay unchanged while counted.
		let data = unsafe { memmap2::Mmap::map(&file) }.ok()?;
		if !data.starts_with(b"\x7fELF") {
			return None;
		}
		let segments = object::File::parse(&data[..])
			.ok()?
			.segments()
			.filter_map(|segment| {
				let (start, len) = segment.file_range();
				Some(Segment {
					file: start..start.checked_add(len)?,
					vaddr: segment.address(),
				})
			})
			.collect();
		Some(Self {
			identity,
			data,
			segments,
		})
	}

	/// The address the file links the byte at `offset` at.
	fn vaddr(&self, offset: u64) -> Option<u64> {
		let segment = self.segments.iter().find(|segment| segment.file.contains(&offset))?;
		segment.vaddr.checked_add(offset - segment.file.start)
	}
}

/// One live mapping of an ELF image. Where the guest mapped a byte of the file decides its
/// address, so symbols and hooks agree for `ET_EXEC` and `ET_DYN`, with no load base to go stale.
pub struct Mapping<'a> {
	pub file: object::File<'a>,
	segments: &'a [Segment],
	at: std::ops::Range<u64>,
	offset: u64,
}

impl Mapping<'_> {
	/// Where this mapping holds the byte the file links at `vaddr`, if it does.
	pub fn address(&self, vaddr: u64) -> Option<u64> {
		let segment = self.segments.iter().find(|segment| {
			vaddr
				.checked_sub(segment.vaddr)
				.is_some_and(|within| within < segment.file.end - segment.file.start)
		})?;
		let offset = segment.file.start + (vaddr - segment.vaddr);
		let address = self.at.start.checked_add(offset.checked_sub(self.offset)?)?;
		self.at.contains(&address).then_some(address)
	}
}

#[derive(Default)]
pub struct Symbolizer {
	images: HashMap<String, Image>,
	objects: HashMap<String, Option<Symbols>>,
	/// Every function a place named, as (object, demangled name), by id.
	functions: Vec<(String, String)>,
	ids: HashMap<(String, String), u32>,
	lines: HashMap<String, Option<addr2line::Loader>>,
}

fn read(data: &[u8]) -> Option<Symbols> {
	let file = object::File::parse(data).ok()?;
	// Of the aliases at one address, the name Valgrind prefers: a global one, then the fewest
	// leading underscores, then the shortest, so glibc's `malloc` over `__GI___libc_malloc`.
	let mut named: Vec<(u64, bool, usize, usize, &str, u64)> = file
		.symbols()
		.chain(file.dynamic_symbols())
		.filter(|s| s.kind() == SymbolKind::Text && s.size() > 0)
		.filter_map(|s| {
			let name = s.name().ok().filter(|name| !name.is_empty())?;
			let underscores = name.len() - name.trim_start_matches('_').len();
			Some((s.address(), !s.is_global(), underscores, name.len(), name, s.size()))
		})
		.collect();
	named.sort();
	named.dedup_by_key(|f| f.0);
	let funcs = named
		.into_iter()
		.filter_map(|(address, .., name, size)| Some((address, address.checked_add(size)?, name.into())))
		.collect();
	let plt = file
		.sections()
		.filter(|s| matches!(s.name(), Ok(".plt" | ".plt.sec" | ".plt.got" | ".iplt")))
		.filter_map(|s| Some((s.address(), s.address().checked_add(s.size())?)))
		.collect();
	Some(Symbols { funcs, plt })
}

impl Symbolizer {
	/// Whether another file took the place of the image read from `path`.
	pub fn replaced(&self, path: &str) -> bool {
		self.images
			.get(path)
			.is_some_and(|image| std::fs::metadata(path).is_ok_and(|meta| identity(&meta) != image.identity))
	}

	/// Drops everything read from `path`.
	pub fn forget(&mut self, path: &str) {
		self.images.remove(path);
		self.objects.remove(path);
		self.lines.remove(path);
	}

	/// The ELF image behind the mapping of `path` at `at`, from `offset` in the file, shared
	/// between both hooks and lazy symbolication. Do not retain the mapping of a data file.
	pub fn note_map(&mut self, path: &str, at: std::ops::Range<u64>, offset: u64) -> Option<Mapping<'_>> {
		let image = match self.images.entry(path.to_owned()) {
			std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
			std::collections::hash_map::Entry::Vacant(entry) => entry.insert(Image::open(path)?),
		};
		Some(Mapping {
			file: object::File::parse(&image.data[..]).ok()?,
			segments: &image.segments,
			at,
			offset,
		})
	}

	/// The object file mapped at `addr` and the address that file links it at.
	fn linked<'a>(&self, mem: &'a Mem, addr: u64) -> Option<(&'a str, Option<u64>)> {
		let (start, map) = mem.find(addr)?;
		let (path, offset) = map.file.as_ref()?;
		let vaddr = self
			.images
			.get(path)
			.and_then(|image| image.vaddr(offset + (addr - start)));
		Some((path, vaddr))
	}

	/// As [`Self::linked`], with the object's symbols read.
	fn object<'a>(&mut self, mem: &'a Mem, addr: u64) -> Option<(&'a str, Option<u64>)> {
		let (path, vaddr) = self.linked(mem, addr)?;
		if vaddr.is_some() && !self.objects.contains_key(path) {
			let symbols = self.images.get(path).and_then(|image| read(&image.data));
			self.objects.insert(path.to_owned(), symbols);
		}
		Some((path, vaddr))
	}

	/// The function the block at `addr` belongs to.
	pub fn place(&mut self, mem: &Mem, addr: u64) -> Place {
		let (object, name, entry, skip) = match self.object(mem, addr) {
			None => ("???".to_owned(), format!("{addr:#x}"), false, false),
			Some((path, None)) => (crate::frame::object(path), format!("{addr:#x}"), false, false),
			Some((path, Some(vaddr))) => {
				let syms = self.objects[path].as_ref();
				let skip = syms.is_some_and(|s| s.plt.iter().any(|&(start, end)| (start..end).contains(&vaddr)));
				let (name, entry) = syms
					.and_then(|s| s.function(vaddr))
					.unwrap_or_else(|| (format!("{vaddr:#x}"), false));
				(crate::frame::object(path), name, entry, skip)
			}
		};
		let next = self.functions.len() as u32;
		let function = *self.ids.entry((object.clone(), name.clone())).or_insert(next);
		if function == next {
			self.functions.push((object, name));
		}
		Place { function, entry, skip }
	}

	/// The (object, name) of a function [`Symbolizer::place`] named.
	pub fn name(&self, function: u32) -> &(String, String) {
		&self.functions[function as usize]
	}

	/// A refusal can come from a hook, setup, or an instruction never translated. Read the
	/// image on demand if the counting pass hasn't already loaded this symbol table.
	pub fn resolve(&self, mem: &Mem, pc: u64) -> Option<String> {
		let (path, vaddr) = self.linked(mem, pc)?;
		let fresh;
		let symbols = match self.objects.get(path) {
			Some(symbols) => symbols.as_ref()?,
			None => {
				fresh = read(&self.images.get(path)?.data)?;
				&fresh
			}
		};
		Some(symbols.function(vaddr?)?.0)
	}

	/// The instruction at `addr`: its address as its file lays it out, and the source file and
	/// line its innermost inlined frame names, line 0 when it names none, or [`UNKNOWN`] and 0.
	pub fn line(&mut self, mem: &Mem, addr: u64) -> (u64, String, u64) {
		let Some((path, Some(vaddr))) = self.object(mem, addr) else {
			return (addr, UNKNOWN.to_owned(), 0);
		};
		let loader = self
			.lines
			.entry(path.to_owned())
			.or_insert_with(|| addr2line::Loader::new(path).ok());
		let location = loader
			.as_ref()
			.and_then(|loader| loader.find_location(vaddr).ok().flatten())
			.and_then(|location| Some((location.file?.to_owned(), location.line.map_or(0, u64::from))));
		let (file, line) = location.unwrap_or_else(|| (UNKNOWN.to_owned(), 0));
		(vaddr, file, line)
	}
}

#[cfg(test)]
mod test;
