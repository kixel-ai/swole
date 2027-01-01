//! Recognize leaf benchmarks reduced to a return, using the mappings live at that return.

#[cfg(target_arch = "x86_64")]
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic::*, OpKind, Register};
use serde::{Deserialize, Serialize};

use super::mem::Mem;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ReturnKind {
	Work,
	Empty,
	Constant,
}

#[cfg(target_arch = "x86_64")]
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
				| Vmovdqa | Vmovdqu | Vmovdqa32 | Vmovdqa64 | Vmovdqu8 | Vmovdqu16 | Vmovdqu32 | Vmovdqu64 => match i.op1_kind() {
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

#[cfg(target_arch = "x86_64")]
fn rip_relative(i: &Instruction) -> bool {
	i.memory_base() == Register::RIP && i.memory_index() == Register::None
}

#[cfg(target_arch = "x86_64")]
fn readonly(i: &Instruction, mem: &Mem) -> bool {
	// FS/GS add a thread-local base to the nominal RIP-relative address.
	if matches!(i.memory_segment(), Register::FS | Register::GS) {
		return false;
	}
	readonly_range(mem, i.ip_rel_memory_address(), i.memory_size().size() as u64)
}

fn readonly_range(mem: &Mem, mut at: u64, size: u64) -> bool {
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

#[cfg(target_arch = "x86_64")]
#[cfg(test)]
mod test;

#[cfg(target_arch = "aarch64")]
impl ReturnKind {
	pub fn classify(mem: &Mem, addr: u64, instrs: u32) -> Self {
		let Ok(bytes) = mem.read_guest(addr, u64::from(instrs) * 4) else {
			return Self::Work;
		};
		let Some((ret, body)) = bytes.as_chunks::<4>().0.split_last() else {
			return Self::Work;
		};
		if u32::from_le_bytes(*ret) != 0xd65f_03c0 {
			return Self::Work;
		}
		let mut kind = Self::Empty;
		use crate::aarch64::{InstructionKind as Op, MemoryAccess, decode_one};
		let mut known = 1u32 << 31; // XZR, not SP in memory operands.
		// Retain the actual address only for PC-relative materializations.
		let mut addresses = [None; 32];
		for (index, word) in body.iter().enumerate() {
			let w = u32::from_le_bytes(*word);
			let src = ((w >> 5) & 31) as usize;
			let dst = (w & 31) as usize;
			// A frame: STP x29, x30, [sp, #-N]!, MOV x29, sp, LDP x29, x30,
			// [sp], #N, and SUB or ADD sp, sp, #N.
			if w == 0x9100_03fd
				|| matches!(w & 0xffc0_7fff, 0xa980_7bfd | 0xa8c0_7bfd)
				|| w & 0xbf80_03ff == 0x9100_03ff
			{
				continue;
			}
			let Ok(i) = decode_one(w, addr + index as u64 * 4, "leaf") else {
				return Self::Work;
			};
			// NOP, and the BTI and pointer authentication hints the guest CPU ignores.
			if i.kind == Op::Nop {
				continue;
			}
			let mut address = None;
			let writes_gpr = match i.kind {
				Op::Adr { target, .. } => {
					address = Some(target);
					true
				}
				Op::LiteralLoad { target, vector, .. } if readonly_range(mem, target, i.memory_size.into()) => !vector,
				// LDR (unsigned offset), including scalar FP and Q registers.
				Op::IntegerLoadStore | Op::NeonLoadStore
					if w & 0x3b00_0000 == 0x3900_0000 && i.memory == MemoryAccess::Read && src != 31 =>
				{
					let size = u64::from(i.memory_size);
					let offset = u64::from((w >> 10) & 4095) * size;
					if !addresses[src].is_some_and(|base: u64| {
						base.checked_add(offset).is_some_and(|at| readonly_range(mem, at, size))
					}) {
						return Self::Work;
					}
					w & (1 << 26) == 0
				}
				// MOVZ/MOVN and MOVK applied to a known value.
				_ if w & 0x1f80_0000 == 0x1280_0000 && (w & 0x6000_0000 != 0x6000_0000 || known & (1 << dst) != 0) => {
					true
				}
				// ORR immediate from XZR/WZR and MOV register.
				_ if w & 0x7f80_03e0 == 0x3200_03e0 => true,
				_ if w & 0x7fe0_ffe0 == 0x2a00_03e0 && known & (1 << ((w >> 16) & 31)) != 0 => true,
				_ if w & 0x7f80_0000 == 0x1100_0000 && src != 31 && dst != 31 && known & (1 << src) != 0 => {
					let offset = u64::from((w >> 10) & 4095) << (12 * ((w >> 22) & 1));
					if w >> 31 != 0 {
						address = addresses[src].and_then(|base| base.checked_add(offset));
					}
					true
				}
				// FMOV scalar immediate, or a known W/X register to S/D.
				_ if w & 0xffa0_1fe0 == 0x1e20_1000 => false,
				_ if matches!(w & 0xffff_fc00, 0x1e27_0000 | 0x9e67_0000) && known & (1 << src) != 0 => false,
				// AdvSIMD modified immediate. Odd cmode below 12 is
				// ORR/BIC, which reads the old destination.
				_ if w & 0x9ff8_0c00 == 0x0f00_0400 && (w & 0x1000 == 0 || w & 0xc000 == 0xc000) => false,
				_ => return Self::Work,
			};
			if writes_gpr && dst != 31 {
				known |= 1 << dst;
				addresses[dst] = address;
			}
			kind = Self::Constant;
		}
		kind
	}
}
