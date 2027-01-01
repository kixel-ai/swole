//! The symbols of one ELF file by address, which both decoders name targets from.

use std::rc::Rc;

use crate::inspect::Names;
use crate::sampling::{SymbolIndex, symbol_index};

#[derive(Clone, Default)]
pub(in crate::inspect) struct Table {
	pub(in crate::inspect) entries: Rc<Vec<(u64, u64, Rc<str>)>>,
	index: SymbolIndex,
}

impl Table {
	pub(in crate::inspect) fn new(names: &Names) -> Self {
		let entries: Vec<_> = names
			.iter()
			.map(|(&start, &(size, ref name))| (start, size, name.clone()))
			.collect();
		let intervals: Vec<_> = entries.iter().map(|&(start, size, _)| (start, size)).collect();
		Self {
			entries: Rc::new(entries),
			index: symbol_index(&intervals),
		}
	}

	/// The symbol that holds `address`: where it starts, and its name.
	pub(super) fn lookup(&self, address: u64) -> Option<(u64, &Rc<str>)> {
		self.index
			.lookup(address)
			.and_then(|index| self.entries.get(index))
			.map(|&(start, _, ref name)| (start, name))
	}
}
