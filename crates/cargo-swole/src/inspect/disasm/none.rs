//! Hosts SwoleSim runs no guest on, where nothing is profiled and so nothing disassembled.

use std::rc::Rc;

use crate::inspect::{Insn, Names};

/// No executable is one of this host's to inspect.
pub(in crate::inspect) const ARCHITECTURE: (object::Architecture, &str) =
	(object::Architecture::Unknown, "inspectable");

#[derive(Clone, Default)]
pub(in crate::inspect) struct Table;

impl Table {
	pub(in crate::inspect) fn new(_: &Names) -> Self {
		Self
	}
}

pub(in crate::inspect) type Code = ();

pub(in crate::inspect) fn import_slot(_: object::elf::RelocationType) -> bool {
	false
}

pub(in crate::inspect) fn plt(_: &[u8], _: u64, _: &mut Names) {}

pub(in crate::inspect) fn decode_with_table(_: &[u8], _: u64, _: &Rc<Table>) -> Result<Vec<Insn>, String> {
	Err(crate::inspect::HOST.to_owned())
}
