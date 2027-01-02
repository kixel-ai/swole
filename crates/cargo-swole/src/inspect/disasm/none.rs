//! Hosts SwoleSim runs no guest on, where nothing is profiled and so nothing disassembled.

use std::rc::Rc;

use crate::inspect::Insn;

/// No executable is one of this host's to inspect.
pub(in crate::inspect) const ARCHITECTURE: (object::Architecture, &str) =
	(object::Architecture::Unknown, "inspectable");

#[derive(Clone, Copy)]
pub(in crate::inspect) enum NameKind {
	Raw,
	RawPlt,
}

#[derive(Clone, Copy)]
pub(in crate::inspect) struct NameSpan;

impl NameSpan {
	pub(in crate::inspect) fn from_parts(_: u32, _: u32, _: NameKind) -> Option<Self> {
		Some(Self)
	}
}

#[derive(Clone, Copy)]
#[allow(dead_code, reason = "stub fields matching disasm::table::Entry on non-sim targets")]
pub(in crate::inspect) struct Entry {
	pub(in crate::inspect) start: u64,
	pub(in crate::inspect) size: u64,
	pub(in crate::inspect) name: NameSpan,
}

#[derive(Clone, Default)]
pub(in crate::inspect) struct Table;

impl Table {
	pub(in crate::inspect) fn from_raw(_: Rc<str>, _: Vec<Entry>) -> Self {
		Self
	}
}

pub(in crate::inspect) type Code = ();

pub(in crate::inspect) fn import_slot(_: object::elf::RelocationType) -> bool {
	false
}

pub(in crate::inspect) fn plt_entries(_: &[u8], _: u64) -> Vec<(u64, u64)> {
	Vec::new()
}

pub(in crate::inspect) fn decode_with_table(_: &[u8], _: u64, _: &Rc<Table>) -> Result<Vec<Insn>, String> {
	Err(crate::inspect::HOST.to_owned())
}
