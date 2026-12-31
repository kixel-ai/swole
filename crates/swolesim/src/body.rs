//! Recognize leaf benchmarks reduced to a return, using the mappings live at that return.

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic::*, OpKind, Register};
use serde::{Deserialize, Serialize};

use super::mem::Mem;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ReturnKind {
	Work,
	Empty,
	Constant,
}

impl ReturnKind {
	/// Only called for a single executed block. Decode up to the readable boundary so a
	/// return at the last byte of a mapping needs no readable padding after it.
	pub fn classify(mem: &Mem, addr: u64, instrs: u32) -> Self {
		let mut end = addr;
		let limit = 15 * u64::from(instrs); // x86 instructions are at most 15 bytes.
		while end - addr < limit {
			let Some((_, map)) = mem.find(end).filter(|(_, m)| m.prot & libc::PROT_READ != 0) else {
				break;
			};
			end = map.end;
		}
		if end == addr {
			return Self::Work;
		}
		// SAFETY: the guest is stopped and every mapping in this prefix is readable.
		let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, (end - addr).min(limit) as usize) };
		let mut decoder = Decoder::with_ip(64, bytes, addr, DecoderOptions::NONE);
		let mut kind = Self::Empty;
		let mut known = [false; 256]; // Indexed by iced's byte-sized Register, keeping aliases distinct.
		for n in 0..instrs {
			let i = decoder.decode();
			if i.is_invalid() {
				return Self::Work;
			}
			if n + 1 == instrs {
				return if i.mnemonic() == Ret { kind } else { Self::Work };
			}
			let dst = i.op0_register();
			match i.mnemonic() {
				Endbr64 | Nop | Leave => continue,
				Push | Pop if dst == Register::RBP => continue,
				Mov if dst == Register::RBP && i.op1_register() == Register::RSP => continue,
				Sub | Add if dst == Register::RSP && i.try_immediate(1).is_ok() => continue,
				_ => {}
			}
			if !(dst.is_gpr() || dst.is_xmm() || dst.is_ymm() || dst.is_zmm())
				|| matches!(dst.full_register(), Register::RSP | Register::RBP)
				|| i.has_op_mask()
			{
				return Self::Work;
			}
			let constant = match i.mnemonic() {
				Xor | Sub | Pxor | Xorps | Xorpd | Vpxor | Vpxord | Vpxorq | Vxorps | Vxorpd => {
					(1..i.op_count()).all(|op| i.op_register(op) == dst)
				}
				Mov if i.try_immediate(1).is_ok() => true,
				Lea => rip_relative(&i),
				Mov | Movzx | Movsx | Movsxd | Movss | Movsd | Movaps | Movapd | Movups | Movupd | Movq | Movd
				| Movdqa | Movdqu | Vmovss | Vmovsd | Vmovq | Vmovd | Vmovaps | Vmovapd | Vmovups | Vmovupd
				| Vmovdqa | Vmovdqu | Vmovdqa32 | Vmovdqa64 | Vmovdqu8 | Vmovdqu16
				| Vmovdqu32 | Vmovdqu64 => match i.op1_kind() {
					OpKind::Memory => rip_relative(&i) && readonly(&i, mem),
					// Legacy scalar register moves preserve the destination's upper lanes.
					OpKind::Register if !matches!(i.mnemonic(), Movzx | Movsx | Movsxd) => {
						(!matches!(i.mnemonic(), Movss | Movsd) || known[dst as usize])
							&& (1..i.op_count()).all(|op| known[i.op_register(op) as usize])
					}
					_ => false,
				},
				_ => false,
			};
			if !constant {
				return Self::Work;
			}
			kind = Self::Constant;
			known[dst as usize] = true;
			// A 32-bit write clears the upper half. Smaller writes do not.
			if dst.is_gpr32() {
				known[dst.full_register() as usize] = true;
			}
		}
		Self::Work
	}
}

fn rip_relative(i: &Instruction) -> bool {
	i.memory_base() == Register::RIP && i.memory_index() == Register::None
}

fn readonly(i: &Instruction, mem: &Mem) -> bool {
	// FS/GS add a thread-local base to the nominal RIP-relative address.
	if matches!(i.memory_segment(), Register::FS | Register::GS) {
		return false;
	}
	let mut at = i.ip_rel_memory_address();
	let size = i.memory_size().size() as u64;
	let Some(end) = at.checked_add(size) else { return false };
	while at < end {
		let Some((_, map)) = mem.find(at) else { return false };
		if map.prot & (libc::PROT_READ | libc::PROT_WRITE) != libc::PROT_READ {
			return false;
		}
		at = map.end;
	}
	size != 0
}

#[cfg(test)]
mod test;
