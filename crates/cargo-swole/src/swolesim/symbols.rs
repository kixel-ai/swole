//! Lazy symbolication of executed blocks: each object's ELF symbols, read the first time one of
//! its blocks has a cost to report.

use std::collections::HashMap;

use object::{Object, ObjectSymbol, SymbolKind};

use super::mem::Mem;

struct Symbols {
	absolute: bool,
	/// (start, end, mangled name), sorted; names demangle only when a cost is reported.
	funcs: Vec<(u64, u64, &'static str)>,
}

#[derive(Default)]
pub struct Symbolizer {
	objects: HashMap<String, Option<Symbols>>,
	/// Each object's load base: the start of its mapping at file offset 0.
	pub bases: HashMap<String, u64>,
}

/// `path`'s bytes, mapped rather than read, so only the pages the symbol tables occupy fault in.
pub fn map(path: &str) -> Option<&'static [u8]> {
	use std::os::fd::AsRawFd;
	let file = std::fs::File::open(path).ok()?;
	let len = file.metadata().ok()?.len() as usize;
	// SAFETY: a private read-only mapping of a file nothing writes while it is counted; leaked,
	// as the DBT reads it until exit.
	unsafe {
		let p = libc::mmap(
			std::ptr::null_mut(),
			len,
			libc::PROT_READ,
			libc::MAP_PRIVATE,
			file.as_raw_fd(),
			0,
		);
		(p != libc::MAP_FAILED).then(|| std::slice::from_raw_parts(p as *const u8, len))
	}
}

fn read(path: &str) -> Option<Symbols> {
	let data = map(path)?;
	let file = object::File::parse(data).ok()?;
	let mut funcs: Vec<(u64, u64, &'static str)> = file
		.symbols()
		.chain(file.dynamic_symbols())
		.filter(|s| s.kind() == SymbolKind::Text && s.size() > 0)
		.filter_map(|s| {
			let name = s.name().ok()?;
			Some((s.address(), s.address() + s.size(), name))
		})
		.collect();
	funcs.sort();
	funcs.dedup_by_key(|f| f.0);
	Some(Symbols {
		absolute: file.kind() == object::ObjectKind::Executable,
		funcs,
	})
}

impl Symbolizer {
	pub fn note_map(&mut self, path: &str, start: u64, offset: u64) {
		if offset == 0 {
			self.bases.entry(path.to_owned()).or_insert(start);
		}
	}

	/// The object and function `addr` belongs to.
	pub fn lookup(&mut self, mem: &Mem, addr: u64) -> (String, String) {
		let Some((_, map)) = mem.find(addr) else {
			return ("???".into(), format!("{addr:#x}"));
		};
		let Some((path, _)) = &map.file else {
			return ("???".into(), format!("{addr:#x}"));
		};
		let short = path.rsplit('/').next().unwrap_or(path).to_owned();
		let Some(base) = self.bases.get(path).copied() else {
			return (short, format!("{addr:#x}"));
		};
		let syms = self.objects.entry(path.clone()).or_insert_with(|| read(path));
		let vaddr = if syms.as_ref().is_some_and(|syms| syms.absolute) {
			addr
		} else {
			addr - base
		};
		let name = syms.as_ref().and_then(|s| {
			let i = s.funcs.partition_point(|f| f.0 <= vaddr).checked_sub(1)?;
			let f = &s.funcs[i];
			(vaddr < f.1).then(|| format!("{:#}", rustc_demangle::demangle(f.2)))
		});
		(short, name.unwrap_or_else(|| format!("{vaddr:#x}")))
	}
}
