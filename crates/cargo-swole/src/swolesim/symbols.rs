//! Lazy symbolication of executed blocks: each object's ELF symbols, read the first time one of
//! its blocks is translated for counting, and its line tables, read only for `swole inspect`.

use std::collections::HashMap;

use object::{Object, ObjectSection, ObjectSymbol, SymbolKind};

use super::mem::Mem;

/// What Callgrind names the file of code with no line.
const UNKNOWN: &str = "???";

struct Symbols {
	absolute: bool,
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

/// Where a translated block lies: its function, as [`Symbolizer::function`] names it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Place {
	pub function: u32,
	/// Whether the block starts its function, so a jump to it is a tail call.
	pub entry: bool,
	/// Whether the block is a PLT stub, which belongs to no function of its own.
	pub skip: bool,
}

#[derive(Default)]
pub struct Symbolizer {
	images: HashMap<String, memmap2::Mmap>,
	objects: HashMap<String, Option<Symbols>>,
	/// Each object's load base: the start of its mapping at file offset 0.
	pub bases: HashMap<String, u64>,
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
			let name = s.name().ok()?;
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
	Some(Symbols {
		absolute: file.kind() == object::ObjectKind::Executable,
		funcs,
		plt,
	})
}

impl Symbolizer {
	/// Share one read-only image between both hooks and lazy symbolication. Do not
	/// retain the mapping of a data file just because the guest mapped its first page.
	pub fn note_map(&mut self, path: &str, start: u64, offset: u64) -> Option<object::File<'_>> {
		if offset != 0 {
			return None;
		}
		self.bases.entry(path.to_owned()).or_insert(start);
		let data = match self.images.entry(path.to_owned()) {
			std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
			std::collections::hash_map::Entry::Vacant(entry) => {
				let file = std::fs::File::open(path).ok()?;
				// SAFETY: as with the loader, executable images stay unchanged while counted.
				let data = unsafe { memmap2::Mmap::map(&file) }.ok()?;
				if !data.starts_with(b"\x7fELF") {
					return None;
				}
				entry.insert(data)
			}
		};
		object::File::parse(&data[..]).ok()
	}

	/// The object file `addr` belongs to and its address as that file lays it out.
	fn object<'a>(&mut self, mem: &'a Mem, addr: u64) -> Option<(&'a str, Option<u64>)> {
		let (_, map) = mem.find(addr)?;
		let (path, _) = map.file.as_ref()?;
		let Some(base) = self.bases.get(path).copied() else {
			return Some((path, None));
		};
		let syms = self
			.objects
			.entry(path.clone())
			.or_insert_with(|| read(self.images.get(path)?));
		let absolute = syms.as_ref().is_some_and(|syms| syms.absolute);
		Some((path, if absolute { Some(addr) } else { addr.checked_sub(base) }))
	}

	/// The function the block at `addr` belongs to.
	pub fn place(&mut self, mem: &Mem, addr: u64) -> Place {
		let (object, name, entry, skip) = match self.object(mem, addr) {
			None => ("???".to_owned(), format!("{addr:#x}"), false, false),
			Some((path, None)) => (crate::callgrind::object(path), format!("{addr:#x}"), false, false),
			Some((path, Some(vaddr))) => {
				let syms = self.objects[path].as_ref();
				let skip = syms.is_some_and(|s| s.plt.iter().any(|&(start, end)| (start..end).contains(&vaddr)));
				let (name, entry) = syms
					.and_then(|s| s.function(vaddr))
					.unwrap_or_else(|| (format!("{vaddr:#x}"), false));
				(crate::callgrind::object(path), name, entry, skip)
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
		let (path, _) = mem.find(pc)?.1.file.as_ref()?;
		let fresh;
		let symbols = match self.objects.get(path) {
			Some(symbols) => symbols.as_ref()?,
			None => {
				fresh = read(self.images.get(path)?)?;
				&fresh
			}
		};
		let addr = if symbols.absolute {
			pc
		} else {
			pc.checked_sub(*self.bases.get(path)?)?
		};
		Some(symbols.function(addr)?.0)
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
