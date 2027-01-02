//! AArch64, which yaxpeax-arm prints, with its addresses resolved here. An address takes two
//! instructions, `adrp` for its page and a load, store or `add` for the rest, so naming one means
//! following the page's register between them.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::rc::Rc;

use swolesim::aarch64::{DecodedInstruction, InstructionKind as Kind, RegisterClass, decode_one};
use yaxpeax_arch::{Decoder as _, U8Reader};
use yaxpeax_arm::armv8::a64::InstDecoder;

use super::Table;
#[cfg(test)]
use crate::inspect::Names;
use crate::inspect::{Insn, Normal};

/// What an [`Elf`](super::super::Elf) this decodes holds.
pub(in crate::inspect) const ARCHITECTURE: (object::Architecture, &str) = (object::Architecture::Aarch64, "aarch64");

/// An instruction as a diff compares it: its word, without the address it refers to.
pub(in crate::inspect) type Code = u32;

/// Whether the loader fills a slot this relocates with the imported symbol's address.
pub(in crate::inspect) fn import_slot(relocation: object::elf::RelocationType) -> bool {
	matches!(
		relocation,
		object::elf::R_AARCH64_GLOB_DAT | object::elf::R_AARCH64_JUMP_SLOT
	)
}

const BTI_C: u32 = 0xd503_245f;

/// The instruction at `address`, or none SwoleSim decodes, which no count holds.
fn one(word: u32, address: u64) -> Option<DecodedInstruction> {
	decode_one(word, address, "").ok()
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
	bytes.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word))
}

/// Map PLT entry addresses to the GOT slot each jumps through: `adrp x16, page; ldr x17, [x16, #offset]`,
/// behind a `bti c` where the linker marks branch targets.
pub(in crate::inspect) fn plt_entries(bytes: &[u8], start: u64) -> Vec<(u64, u64)> {
	let words: Vec<u32> = words(bytes).collect();
	let mut entries = Vec::new();
	for (i, pair) in words.windows(2).enumerate() {
		let address = start + 4 * i as u64;
		if let Some(Kind::Adr { page: true, target }) = one(pair[0], address).map(|found| found.kind)
			&& pair[0] & 31 == 16
			&& pair[1] & 31 == 17
			&& let Some((16, offset)) = low(pair[1])
		{
			let marked = i > 0 && words[i - 1] == BTI_C;
			entries.push((address - 4 * u64::from(marked), target + offset));
		}
	}
	entries
}

#[cfg(test)]
pub(in crate::inspect) fn plt(bytes: &[u8], start: u64, names: &mut Names) {
	for (entry, slot) in plt_entries(bytes, start) {
		if let Some((_, name)) = names.get(&slot) {
			names.insert(entry, (0, Rc::from(format!("{name}@plt"))));
		}
	}
}

/// The base register and byte offset of an instruction that can finish an `adrp`'s address: an
/// `add` of an immediate, or a load, store or prefetch at an unsigned offset.
fn low(word: u32) -> Option<(usize, u64)> {
	let immediate = u64::from(word >> 10 & 0xfff);
	let scale = if word & 0xffc0_0000 == 0x9100_0000 {
		0
	} else if word & 0x3b00_0000 == 0x3900_0000 {
		// A vector access of size zero with the high `opc` bit is a 16-byte one.
		if word & 0x0480_0000 == 0x0480_0000 {
			4
		} else {
			word >> 30
		}
	} else {
		return None;
	};
	Some(((word >> 5 & 31) as usize, immediate << scale))
}

/// What an instruction refers to.
#[derive(Clone, Copy, Default)]
struct Reference {
	address: Option<u64>,
	/// The bits of its word that hold the address, or some of it.
	bits: u32,
}

/// The page each register holds where an `adrp` is known to have put it.
type Pages = [Option<u64>; 31];

/// Each instruction's word, decoded where SwoleSim can.
struct Function {
	range: Range<u64>,
	code: Vec<(u32, Option<DecodedInstruction>)>,
}

impl Function {
	/// Where a direct branch goes.
	fn branch(&self, i: usize) -> Option<u64> {
		match self.code[i].1.as_ref()?.kind {
			Kind::Branch { target, .. }
			| Kind::ConditionalBranch { target, .. }
			| Kind::CompareBranch { target, .. }
			| Kind::TestBranch { target, .. } => Some(target),
			_ => None,
		}
	}

	/// The instruction at `address`, by its index.
	fn at(&self, address: u64) -> Option<usize> {
		self.range
			.contains(&address)
			.then(|| ((address - self.range.start) / 4) as usize)
	}

	/// Whether control never runs on to the next instruction.
	fn ends(&self, i: usize) -> bool {
		self.code[i].1.as_ref().is_some_and(|found| {
			matches!(
				found.kind,
				Kind::Branch { link: false, .. }
					| Kind::IndirectBranch { link: false, .. }
					| Kind::Break { .. }
					| Kind::Undefined
			)
		})
	}

	/// What instruction `i` refers to, and what it leaves in `pages`.
	fn step(&self, i: usize, pages: &mut Pages) -> Reference {
		let (word, Some(found)) = &self.code[i] else {
			*pages = Pages::default();
			return Reference::default();
		};
		let word = *word;
		let reference = match found.kind {
			Kind::Branch { target, .. } => (Some(target), 0x03ff_ffff),
			Kind::ConditionalBranch { target, .. }
			| Kind::CompareBranch { target, .. }
			| Kind::LiteralLoad { target, .. } => (Some(target), 0x00ff_ffe0),
			Kind::TestBranch { target, .. } => (Some(target), 0x0007_ffe0),
			// The instruction that finishes the address names it.
			Kind::Adr { page: true, .. } => (None, 0x60ff_ffe0),
			Kind::Adr { page: false, target } => (Some(target), 0x60ff_ffe0),
			_ => match low(word) {
				Some((base, offset)) if let Some(page) = pages.get(base).copied().flatten() => {
					(Some(page + offset), 0x003f_fc00)
				}
				_ => (None, 0),
			},
		};
		match found.kind {
			// A call keeps x19 to x29 alone.
			Kind::Branch { link: true, .. } | Kind::IndirectBranch { link: true, .. } => {
				pages[..19].fill(None);
				pages[30] = None;
			}
			Kind::Svc { .. } => *pages = Pages::default(),
			_ => {
				for register in &found.uses {
					if register.write
						&& register.class == RegisterClass::General
						&& let Some(held) = pages.get_mut(register.number as usize)
					{
						*held = None;
					}
				}
			}
		}
		if let Kind::Adr { page: true, target } = found.kind
			&& let Some(held) = pages.get_mut((word & 31) as usize)
		{
			*held = Some(target);
		}
		Reference {
			address: reference.0,
			bits: reference.1,
		}
	}

	/// What each instruction refers to. A page reaches an instruction only when it does along every
	/// direct path there; where only a jump table or an unwinder goes, nothing does.
	fn references(&self) -> Vec<Reference> {
		let mut leaders: BTreeSet<usize> = (0..self.code.len())
			.filter_map(|i| self.branch(i))
			.filter_map(|target| self.at(target))
			.collect();
		leaders.extend((0..self.code.len()).filter(|&i| i == 0 || self.ends(i - 1)));
		let mut entry: BTreeMap<usize, Pages> = BTreeMap::new();
		let mut work = Vec::new();
		let mut references = vec![Reference::default(); self.code.len()];
		loop {
			let Some(start) = work
				.pop()
				.or_else(|| leaders.iter().copied().find(|leader| !entry.contains_key(leader)))
			else {
				return references;
			};
			let mut pages = *entry.entry(start).or_default();
			let mut reach = |to: usize, pages: &Pages| {
				let known = entry.entry(to).or_insert_with(|| {
					work.push(to);
					*pages
				});
				let both = std::array::from_fn(|i| known[i].filter(|_| known[i] == pages[i]));
				if *known != both {
					*known = both;
					work.push(to);
				}
			};
			for (i, reference) in references.iter_mut().enumerate().skip(start) {
				if i != start && leaders.contains(&i) {
					reach(i, &pages);
					break;
				}
				*reference = self.step(i, &mut pages);
				if let Some(to) = self.branch(i).and_then(|target| self.at(target)) {
					reach(to, &pages);
				}
				if self.ends(i) {
					break;
				}
			}
		}
	}
}

#[cfg(test)]
pub(in crate::inspect) fn decode(bytes: &[u8], start: u64, names: &Rc<Names>) -> Result<Vec<Insn>, String> {
	decode_with_table(bytes, start, &Rc::new(Table::new(names)))
}

pub(in crate::inspect) fn decode_with_table(bytes: &[u8], start: u64, table: &Rc<Table>) -> Result<Vec<Insn>, String> {
	let end = start
		.checked_add(bytes.len() as u64)
		.ok_or("function address overflow")?;
	if !start.is_multiple_of(4) || !bytes.len().is_multiple_of(4) {
		return Err(format!(
			"the aarch64 function at {start:#x} is {} bytes, not whole instructions",
			bytes.len()
		));
	}
	let function = Function {
		range: start..end,
		code: words(bytes)
			.zip((start..).step_by(4))
			.map(|(word, address)| (word, one(word, address)))
			.collect(),
	};
	let references = function.references();
	Ok(references
		.iter()
		.enumerate()
		.map(|(i, reference)| {
			let address = start + 4 * i as u64;
			let word = function.code[i].0;
			let branch_target = function.branch(i);
			// Local branches show their addresses and compare by where they land in the alignment.
			let named = reference
				.address
				.filter(|to| branch_target.is_none() || !function.range.contains(to))
				.and_then(|to| table.lookup(to).map(|(at, name)| (name, to - at)));
			Insn {
				address,
				text: text(word, address, reference.address, named.as_ref()),
				branch_target,
				normal: Normal {
					instruction: word & !reference.bits,
					symbol: named.map(|(name, offset)| (name, if branch_target.is_some() { 0 } else { offset })),
				},
			}
		})
		.collect())
}

/// How the listing spells the instruction `word` at `address`, which refers to `reference`.
fn text(word: u32, address: u64, reference: Option<u64>, named: Option<&(Rc<str>, u64)>) -> String {
	let place = |to: u64| match named {
		Some((name, 0)) => name.to_string(),
		Some((name, offset)) => format!("{name}+{offset:#x}"),
		None => format!("{to:#x}"),
	};
	// yaxpeax numbers these hints, which a listing of branch-protected code is full of.
	match word {
		0xd503_241f => return "bti".to_owned(),
		BTI_C => return "bti c".to_owned(),
		0xd503_249f => return "bti j".to_owned(),
		0xd503_24df => return "bti jc".to_owned(),
		_ => {}
	}
	// Each instruction is a word, so one this cannot name, such as a literal between two
	// functions' code, misreads none after it.
	let Ok(found) = InstDecoder::default().decode(&mut U8Reader::new(&word.to_le_bytes())) else {
		return format!(".inst {word:#010x}");
	};
	let text = found.to_string();
	// A PC-relative operand, always the last, prints as its distance, which `adrp` counts in pages.
	if let Some((before, distance)) = text.rsplit_once('$') {
		let page = word & 0x9f00_0000 == 0x9000_0000;
		let from = if page { address & !0xfff } else { address };
		let distance = match distance.split_at_checked(3) {
			Some(("+0x", hex)) => u64::from_str_radix(hex, 16).ok(),
			Some(("-0x", hex)) => u64::from_str_radix(hex, 16).ok().map(u64::wrapping_neg),
			_ => None,
		};
		if let Some(distance) = distance {
			return format!("{before}{}", place(from.wrapping_add(distance)));
		}
	}
	match reference {
		Some(to) => format!("{text} // {}", place(to)),
		None => text,
	}
}

#[cfg(test)]
mod test;
