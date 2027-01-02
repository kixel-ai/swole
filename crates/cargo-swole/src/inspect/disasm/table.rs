//! The symbols of one ELF file by address, which both decoders name targets from.
//!
//! Stores raw (mangled) names in a single contiguous string arena and demangles entries lazily on
//! first lookup, so binaries with hundreds of thousands of symbols incur zero upfront demangling.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

#[cfg(test)]
use crate::inspect::Names;
use crate::sampling::{SymbolIndex, SymbolInterval, symbol_index};

const KIND_SHIFT: u32 = 30;
const LEN_MASK: u32 = (1 << KIND_SHIFT) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(in crate::inspect) enum NameKind {
	Raw = 0,
	RawPlt = 1,
	Literal = 2,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::inspect) struct NameSpan {
	offset: u32,
	len_and_kind: u32,
}

impl NameSpan {
	pub(in crate::inspect) fn from_parts(offset: u32, len: u32, kind: NameKind) -> Option<Self> {
		(len <= LEN_MASK).then_some(Self {
			offset,
			len_and_kind: len | ((kind as u32) << KIND_SHIFT),
		})
	}

	#[cfg(test)]
	pub(in crate::inspect) fn push(strings: &mut String, name: &str, kind: NameKind) -> Option<Self> {
		let offset = u32::try_from(strings.len()).ok()?;
		let len = u32::try_from(name.len()).ok()?;
		let span = Self::from_parts(offset, len, kind)?;
		strings.push_str(name);
		Some(span)
	}

	fn range(self) -> Range<usize> {
		let start = self.offset as usize;
		let len = (self.len_and_kind & LEN_MASK) as usize;
		start..start + len
	}

	fn kind(self) -> NameKind {
		match self.len_and_kind >> KIND_SHIFT {
			0 => NameKind::Raw,
			1 => NameKind::RawPlt,
			_ => NameKind::Literal,
		}
	}
}

#[derive(Clone, Copy, Debug)]
pub(in crate::inspect) struct Entry {
	pub(in crate::inspect) start: u64,
	pub(in crate::inspect) size: u64,
	pub(in crate::inspect) name: NameSpan,
}

impl SymbolInterval for Entry {
	fn interval(&self) -> (u64, u64) {
		(self.start, self.size)
	}
}

#[derive(Clone, Default)]
pub(in crate::inspect) struct Table {
	strings: Rc<str>,
	entries: Rc<[Entry]>,
	index: SymbolIndex,
	demangled: Rc<RefCell<HashMap<usize, Rc<str>>>>,
}

impl Table {
	pub(in crate::inspect) fn from_raw(strings: Rc<str>, entries: Vec<Entry>) -> Self {
		let index = symbol_index(&entries);
		Self {
			strings,
			entries: Rc::from(entries),
			index,
			demangled: Rc::new(RefCell::new(HashMap::new())),
		}
	}

	#[cfg(test)]
	pub(in crate::inspect) fn new(names: &Names) -> Self {
		let mut strings = String::new();
		let mut entries = Vec::with_capacity(names.len());
		for (&start, &(size, ref name)) in names {
			if let Some(span) = NameSpan::push(&mut strings, name, NameKind::Literal) {
				entries.push(Entry {
					start,
					size,
					name: span,
				});
			}
		}
		Self::from_raw(Rc::from(strings), entries)
	}

	#[cfg(test)]
	pub(in crate::inspect) fn demangled_count(&self) -> usize {
		self.demangled.borrow().len()
	}

	#[cfg(test)]
	pub(in crate::inspect) fn entry_count(&self) -> usize {
		self.entries.len()
	}

	#[cfg(test)]
	pub(in crate::inspect) fn find_raw(&self, target: &str) -> Option<(u64, u64)> {
		self.entries
			.iter()
			.find(|entry| &self.strings[entry.name.range()] == target)
			.map(|entry| (entry.start, entry.size))
	}

	/// The symbol that holds `address`: where it starts, and its demangled name.
	pub(in crate::inspect) fn lookup(&self, address: u64) -> Option<(u64, Rc<str>)> {
		let idx = self.index.lookup(address)?;
		let entry = self.entries.get(idx)?;
		if let Some(name) = self.demangled.borrow().get(&idx) {
			return Some((entry.start, Rc::clone(name)));
		}
		let raw = &self.strings[entry.name.range()];
		let resolved: Rc<str> = match entry.name.kind() {
			NameKind::Literal => Rc::from(raw),
			NameKind::Raw => Rc::from(crate::sampling::demangle(raw)),
			NameKind::RawPlt => Rc::from(format!("{}@plt", crate::sampling::demangle(raw))),
		};
		self.demangled.borrow_mut().insert(idx, Rc::clone(&resolved));
		Some((entry.start, resolved))
	}
}
