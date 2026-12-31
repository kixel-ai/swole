//! Decode one ELF function. The listing and the diff share symbol lookup, but only the listing
//! depends on how the assembler spells an instruction.

use std::fmt::Write as _;
use std::ops::Range;
use std::rc::Rc;

use iced_x86::{
	Code, Decoder, DecoderOptions, Formatter, GasFormatter, Instruction, OpKind, SymbolResolver, SymbolResult,
};

use super::{Insn, Names, Normal};
use crate::sampling::{SymbolIndex, symbol_index};

/// Name PLT entries by the slot each jumps through. Before the jump, a CET stub can have
/// endbr64 and mold can load the relocation index into r11d.
pub(super) fn plt(bytes: &[u8], start: u64, names: &mut Names) {
	let mut entry = None;
	for instruction in Decoder::with_ip(64, bytes, start, DecoderOptions::NONE) {
		if matches!(instruction.code(), Code::Endbr64 | Code::Mov_r32_imm32) {
			entry.get_or_insert(instruction.ip());
			continue;
		}
		if instruction.is_jmp_near_indirect()
			&& instruction.is_ip_rel_memory_operand()
			&& let Some((_, name)) = names.get(&instruction.ip_rel_memory_address())
		{
			names.insert(entry.unwrap_or(instruction.ip()), (0, Rc::from(format!("{name}@plt"))));
		}
		entry = None;
	}
}

#[derive(Clone, Default)]
pub(super) struct Table {
	entries: Rc<Vec<(u64, u64, Rc<str>)>>,
	index: SymbolIndex,
}

impl Table {
	pub(super) fn new(names: &Rc<Names>) -> Self {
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
}

#[derive(Clone)]
struct Symbols {
	table: Rc<Table>,
	function: Range<u64>,
}

fn branch(instruction: &Instruction) -> Option<u64> {
	(instruction.op0_kind() == OpKind::NearBranch64).then(|| instruction.near_branch_target())
}

impl Symbols {
	/// Local branches show their addresses and compare by where they land in the alignment.
	fn resolve(&self, instruction: &Instruction) -> Option<(u64, &Rc<str>)> {
		let address = if instruction.is_ip_rel_memory_operand() {
			instruction.ip_rel_memory_address()
		} else {
			branch(instruction).filter(|target| !self.function.contains(target))?
		};
		self.table
			.index
			.lookup(address)
			.and_then(|index| self.table.entries.get(index))
			.map(|&(start, _, ref name)| (start, name))
	}

	/// iced compares instructions independently of IP and length. Also ignore relocation and
	/// short vs near branch encoding, keeping the referenced symbol and all other operands.
	fn normal(&self, mut instruction: Instruction) -> Normal {
		let symbol = self.resolve(&instruction).map(|(start, name)| {
			let offset = if instruction.is_ip_rel_memory_operand() {
				instruction.ip_rel_memory_address().saturating_sub(start)
			} else {
				0
			};
			(name.clone(), offset)
		});
		if branch(&instruction).is_some() {
			instruction.set_near_branch64(0);
			instruction.as_near_branch();
		} else if instruction.is_ip_rel_memory_operand() {
			instruction.set_memory_displacement64(0);
		}
		Normal { instruction, symbol }
	}
}

impl SymbolResolver for Symbols {
	fn symbol(
		&mut self,
		instruction: &Instruction,
		_: u32,
		operand: Option<u32>,
		_: u64,
		_: u32,
	) -> Option<SymbolResult<'_>> {
		// The formatter asks about immediates too, even on a RIP-relative memory instruction.
		match instruction.op_kind(operand?) {
			OpKind::Memory | OpKind::NearBranch64 => {
				let (address, name) = self.resolve(instruction)?;
				Some(SymbolResult::with_str(address, name))
			}
			_ => None,
		}
	}
}

#[cfg(test)]
pub(super) fn decode(bytes: &[u8], start: u64, names: &Rc<Names>) -> Result<Vec<Insn>, String> {
	decode_with_table(bytes, start, &Rc::new(Table::new(names)))
}

pub(super) fn decode_with_table(bytes: &[u8], start: u64, table: &Rc<Table>) -> Result<Vec<Insn>, String> {
	let end = start
		.checked_add(bytes.len() as u64)
		.ok_or("function address overflow")?;
	let symbols = Symbols {
		table: table.clone(),
		function: start..end,
	};
	let mut formatter = GasFormatter::with_options(Some(Box::new(symbols.clone())), None);
	formatter.options_mut().set_branch_leading_zeros(false);
	formatter.options_mut().set_uppercase_hex(false);
	formatter.options_mut().set_rip_relative_addresses(true);
	let mut insns = Vec::new();
	for instruction in Decoder::with_ip(64, bytes, start, DecoderOptions::NONE) {
		let address = instruction.ip();
		if instruction.is_invalid() {
			return Err(format!(
				"cannot decode x86_64 instruction at {address:#x} in function at {start:#x}"
			));
		}
		let mut text = String::new();
		formatter.format(&instruction, &mut text);
		let normal = symbols.normal(instruction);
		if instruction.is_ip_rel_memory_operand() && normal.symbol.is_none() {
			let _ = write!(text, " # {:#x}", instruction.ip_rel_memory_address());
		}
		insns.push(Insn {
			address,
			text,
			branch_target: branch(&instruction),
			normal,
		});
	}
	Ok(insns)
}

#[cfg(test)]
mod test;
