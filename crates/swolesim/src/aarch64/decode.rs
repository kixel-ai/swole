use super::*;

fn sign_extend(value: u32, bits: u32) -> i64 {
	let sign = 1u32 << (bits - 1);
	((value ^ sign) as i64) - sign as i64
}
fn target(pc: u64, immediate: i64) -> u64 {
	pc.wrapping_add_signed(immediate)
}
fn gpr(word: u32, shift: u8, write: bool) -> RegisterUse {
	RegisterUse::general(((word >> shift) & 31) as u8, write, shift)
}
fn vector(word: u32, shift: u8, write: bool) -> RegisterUse {
	RegisterUse::vector(((word >> shift) & 31) as u8, write, shift)
}

fn is_sve_or_sme(word: u32) -> bool {
	(word & 0x1e00_0000) == 0x0400_0000 || (word & 0x9e00_0000) == 0x8000_0000
}
fn is_svc(word: u32) -> bool {
	(word & 0xffe0_001f) == 0xd400_0001
}
fn is_brk(word: u32) -> bool {
	(word & 0xffe0_001f) == 0xd420_0000
}
fn is_mrs(word: u32) -> bool {
	(word & 0xfff0_0000) == 0xd530_0000
}
fn is_msr(word: u32) -> bool {
	(word & 0xfff0_0000) == 0xd510_0000
}
fn is_clrex(word: u32) -> bool {
	(word & 0xffff_f0ff) == 0xd503_305f
}
fn is_structure(word: u32) -> bool {
	matches!(word & 0x3f00_0000, 0x0c00_0000 | 0x0d00_0000)
}
fn is_prefetch(word: u32) -> bool {
	(word & 0xffe0_0000) == 0xf880_0000
		|| (word & 0xffe0_4c00) == 0xf8a0_4800 // any extension and scale of the register offset
		|| (word & (1 << 26) == 0
			&& (word >> 30) & 3 == 3
			&& (word >> 22) & 3 == 2
			&& (word & 0x3b00_0000) == 0x3900_0000)
}
/// Name neighboring extension classes for diagnostics. Unknown opcodes
/// still have to pass the positive allow-list in linux::baseline.
fn unsupported_extension(word: u32) -> Option<&'static str> {
	let op = word & 0xffe0_fc00;
	if word & 0xffff_0000 == 0xdac1_0000 || op == 0x9ac0_3000 {
		Some("pointer authentication (PAC)")
	} else if word & 0xff20_0000 == 0xd920_0000
		|| word & 0xbfc0_0000 == 0x9180_0000
		|| matches!(op, 0x9ac0_1000 | 0x9ac0_1400)
	{
		Some("memory tagging (MTE)")
	} else if matches!(op, 0x4e80_a400 | 0x6e80_a400 | 0x4e80_ac00)
		|| word & 0xbfe0_fc00 == 0x0e80_9c00
		|| word & 0xbf40_f400 == 0x0f00_f000
	{
		Some("I8MM")
	} else if matches!(op, 0x6e40_ec00 | 0x2ec0_fc00 | 0x6ec0_fc00)
		|| word & 0xbfe0_fc00 == 0x2e40_fc00
		|| word & 0xbf40_f400 == 0x0f40_f000
		|| word & 0xbfff_fc00 == 0x0ea1_6800
		|| word & 0xffff_fc00 == 0x1e63_4000
	{
		Some("BF16")
	} else if word & 0xffe0_0000 == 0xce40_0000 || matches!(op, 0xce60_c000 | 0xce60_c400) {
		Some("SM3")
	} else if op == 0xce60_c800 || word & 0xffff_fc00 == 0xcec0_8400 {
		Some("SM4")
	} else {
		None
	}
}

fn is_unallocated(word: u32) -> bool {
	(word & 0xff00_0000) == 0xdc00_0000
        || (word & 0xff00_0000) == 0xe800_0000
        || (word & 0xff00_0000) == 0xec00_0000
        || (word & 0xff80_0000) == 0xfd80_0000
        || (word & 0xffc0_0000) == 0xb9c0_0000
        || (word & 0xffc0_0000) == 0xf9c0_0000
        || (word & 0xffff_fc00) == 0x91c0_0000
        // SIMD load/store encodings with size != 00 and opc >= 2 are
        // unallocated.  They must not fall through as ordinary NEON memory.
        || ((word & 0x3b00_0000) == 0x3900_0000
            && word & (1 << 26) != 0
            && ((word >> 30) & 3) != 0
            && ((word >> 22) & 3) >= 2)
}

fn is_barrier(word: u32) -> bool {
	let masked = word & 0xffff_f01f;
	masked == 0xd503_301f || masked == 0xd503_3f1f
}
fn is_hint(word: u32) -> bool {
	(word & 0xffff_f01f) == 0xd503_201f
		|| matches!(
			word,
			0xd503_233f | 0xd503_23bf | 0xd503_245f | 0xd503_249f | 0xd503_24df
		)
}
fn is_ordered(word: u32) -> Option<bool> {
	if word & 0x3f00_0000 != 0x0800_0000 {
		return None;
	}
	// The ordered single-register forms encode an unused status/source register as XZR.
	// Without this check ordinary exclusive encodings are misclassified as LDAR/STLR.
	if (word >> 16) & 31 != 31 {
		return None;
	}
	let bits = word & 0x00e0_fc00;
	if bits == 0x00c0_fc00 || bits == 0x0080_fc00 {
		Some(word & (1 << 22) != 0)
	} else {
		None
	}
}
/// LSE leaves both ordering bits free. CASP shares its class with LDXP/STXP
/// (bit 31 set) and encodes only the even first register of each pair.
fn lse(word: u32) -> Option<InstructionKind> {
	let (compare, pair) = if word & 0x3fa0_7c00 == 0x08a0_7c00 {
		(true, false) // CAS
	} else if word & 0xbfa1_7c01 == 0x0820_7c00 {
		(true, true) // CASP
	} else if word & 0x3f20_0c00 == 0x3820_0000 && (word >> 12) & 15 <= 8 {
		(false, false) // LDADD through LDUMIN and SWP, including Rt=ZR
	} else {
		return None;
	};
	Some(InstructionKind::LseAtomic { compare, pair })
}

fn lse_uses(word: u32, compare: bool, pair: bool) -> Vec<RegisterUse> {
	let mut uses = vec![gpr(word, 5, false)];
	let mut operand = |shift, write| {
		let first = gpr(word, shift, write);
		uses.push(first);
		if pair {
			uses.push(RegisterUse::general(first.number + 1, write, shift));
		}
	};
	operand(16, false);
	if compare {
		operand(16, true); // CAS returns the old value in Rs.
	}
	operand(0, !compare);
	uses
}

fn is_exclusive(word: u32) -> Option<(bool, bool, bool)> {
	if (word & 0x3f00_0000) != 0x0800_0000 || word & (1 << 23) != 0 {
		return None;
	}
	let pair = word & (1 << 21) != 0;
	if (pair && word >> 30 < 2) || (!pair && (word >> 10) & 31 != 31) {
		return None;
	}
	let load = word & (1 << 22) != 0;
	if load && ((word >> 16) & 31) != 31 {
		return None;
	}
	let acquire = word & (1 << 15) != 0;
	Some((load, load && acquire, !load && acquire))
}
fn is_pair(word: u32) -> bool {
	(word & 0x3a00_0000) == 0x2800_0000
}
fn is_memory(word: u32) -> bool {
	(word & 0x3b00_0000) == 0x3800_0000 || (word & 0x3b00_0000) == 0x3900_0000 || is_pair(word)
}

fn structure_width(word: u32) -> Option<u8> {
	let register_bytes = if word & (1 << 30) != 0 { 16u8 } else { 8 };
	if word & 0x3f00_0000 == 0x0c00_0000 {
		// LD/ST1--LD/ST4 multiple-structure forms.  The opcode values not
		// listed here are architecturally unallocated and must not be treated
		// as a wider access by the simulator.
		let registers = match (word >> 12) & 0xf {
			0 | 2 => 4,
			4 | 6 => 3,
			8 | 10 => 2,
			7 => 1,
			_ => return None,
		};
		return Some(register_bytes * registers);
	}

	// LD/ST1--LD/ST4 single-lane and replicate forms.  The three-bit
	// opcode selects the element width and whether the access contains one,
	// two, three, or four registers.  For lane forms, `size` contributes to
	// the lane index for byte and halfword elements and selects 32/64-bit
	// elements for the final pair of opcodes.
	let opcode = ((word >> 13) & 7) as u8;
	let size = ((word >> 10) & 3) as u8;
	let register_count = if opcode & 1 == 0 {
		if word & (1 << 21) != 0 { 2 } else { 1 }
	} else if word & (1 << 21) != 0 {
		4
	} else {
		3
	};
	let element_size = match opcode {
		0 | 1 => 1,
		2 | 3 if size & 1 == 0 => 2,
		4 | 5 => match size {
			0 => 4,
			1 => 8,
			_ => return None,
		},
		6 | 7 => 1u8 << size,
		_ => return None,
	};
	if opcode >= 6 && word & (1 << 12) != 0 {
		return None;
	}
	if opcode < 6 && element_size == 8 && word & (1 << 12) != 0 {
		// A D-element lane has only one bit of lane index.  S=1 is
		// unallocated for the non-Q D form, while B/H/S lanes use Q:S:size
		// directly and remain valid for either S value.
		return None;
	}
	Some(element_size * register_count)
}

fn memory_size(word: u32, kind: InstructionKind) -> u8 {
	match kind {
		InstructionKind::LiteralLoad { vector, signed, .. } => match ((word >> 30) & 3, vector, signed) {
			(0, true, _) => 4,
			(1, true, _) => 8,
			(2, true, _) => 16,
			(0, false, _) => 4,
			(1, false, _) => 8,
			(2, false, true) => 4, // LDRSW sign-extends a 32-bit memory operand.
			(3, false, _) => 8,    // PRFM is an eight-byte prefetch operand.
			_ => 0,
		},
		InstructionKind::LseAtomic { pair, .. } => (if pair { 8 } else { 1 }) << (word >> 30),
		InstructionKind::Exclusive { .. } | InstructionKind::OrderedLoadStore { .. } => {
			let scalar = 1u8 << ((word >> 30) & 3);
			if matches!(kind, InstructionKind::Exclusive { .. }) && word & (1 << 21) != 0 {
				scalar * 2
			} else {
				scalar
			}
		}
		InstructionKind::IntegerLoadStore => {
			if is_pair(word) {
				if word & (1 << 31) != 0 { 16 } else { 8 }
			} else {
				1u8 << ((word >> 30) & 3)
			}
		}
		InstructionKind::NeonLoadStore => {
			if is_structure(word) {
				return structure_width(word).unwrap_or(0);
			}
			if is_pair(word) {
				if word >> 30 == 3 {
					return 0;
				}
				let element = 4u8 << ((word >> 30) & 3);
				return element * 2;
			}
			match ((word >> 30) & 3, (word >> 22) & 3) {
				(0, 0 | 1) => 1,
				(1, 0 | 1) => 2,
				(2, 0 | 1) => 4,
				(3, 0 | 1) => 8,
				(0, 2 | 3) => 16,
				_ => 0,
			}
		}
		_ => 0,
	}
}

fn memory_access(word: u32, kind: InstructionKind) -> MemoryAccess {
	match kind {
		InstructionKind::LiteralLoad { .. }
		| InstructionKind::OrderedLoadStore { load: true }
		| InstructionKind::Exclusive { load: true, .. } => MemoryAccess::Read,
		// As for x86 LOCK, a read-modify-write counts once, even on a CAS mismatch.
		InstructionKind::LseAtomic { .. }
		| InstructionKind::Exclusive { load: false, .. }
		| InstructionKind::OrderedLoadStore { load: false } => MemoryAccess::Write,
		InstructionKind::IntegerLoadStore => {
			let load = if is_pair(word) {
				word & (1 << 22) != 0
			} else {
				// `opc=01` is LDR and `opc=10` is LDRSW/LDRSB/LDRSH.
				// PRFM (`opc=11`) is classified separately as a prefetch.
				((word >> 22) & 3) != 0
			};
			if load { MemoryAccess::Read } else { MemoryAccess::Write }
		}
		InstructionKind::NeonLoadStore => {
			if word & (1 << 22) != 0 {
				MemoryAccess::Read
			} else {
				MemoryAccess::Write
			}
		}
		_ => MemoryAccess::None,
	}
}

fn memory_uses(word: u32, vector_kind: bool) -> Vec<RegisterUse> {
	let pair = is_pair(word);
	let load = if pair || vector_kind {
		word & (1 << 22) != 0
	} else {
		((word >> 22) & 3) != 0
	};
	let value = |shift, write| {
		if vector_kind {
			vector(word, shift, write)
		} else {
			gpr(word, shift, write)
		}
	};
	let mut uses = vec![value(0, load)];
	if pair {
		uses.push(value(10, load));
	}
	let writeback = if is_structure(word) || pair {
		word & (1 << 23) != 0
	} else {
		word & (1 << 24) == 0 && matches!((word >> 10) & 3, 1 | 3)
	};
	uses.push(gpr(word, 5, false));
	if writeback {
		uses.push(gpr(word, 5, true));
	}
	let register_offset = !pair
		&& !is_structure(word)
		&& word & (1 << 24) == 0
		&& word & (1 << 21) != 0
		&& word & (1 << 11) != 0
		&& word & (1 << 10) == 0;
	// A structure's post-index is a register, but for 31, which means its size.
	let register_post_index = is_structure(word) && writeback && (word >> 16) & 31 != 31;
	if register_offset || register_post_index {
		uses.push(gpr(word, 16, false));
	}
	uses
}

fn alu_uses(word: u32) -> Vec<RegisterUse> {
	let move_wide = (word & 0x1f80_0000) == 0x1280_0000;
	let logical_imm = (word & 0x1f80_0000) == 0x1200_0000;
	let bitfield = (word & 0x1f80_0000) == 0x1300_0000;
	let add_sub_imm = (word & 0x1f00_0000) == 0x1100_0000;
	let unary = (word & 0x7fe0_fc00) == 0x1ac0_0000 || (word & 0x7fe0_fc00) == 0x5ac0_0000;
	let conditional_compare = (word & 0x1fe0_0000) == 0x1a40_0000;
	let movk = move_wide && (word >> 29) & 3 == 3;
	if conditional_compare {
		let mut uses = vec![gpr(word, 5, false)];
		if word & (1 << 11) == 0 {
			uses.push(gpr(word, 16, false));
		}
		uses
	} else if move_wide {
		let mut uses = vec![gpr(word, 0, true)];
		if movk {
			uses.push(gpr(word, 0, false));
		}
		uses
	} else if bitfield {
		// BFM/BFI/BFXIL have only Rd and Rn as GPR operands.  The fields at
		// bits 10 and 16 are immediates, so treating them as registers corrupts
		// x28 remapping and free-register selection.
		vec![gpr(word, 0, true), gpr(word, 5, false)]
	} else if logical_imm || add_sub_imm || unary {
		vec![gpr(word, 0, true), gpr(word, 5, false)]
	} else {
		let mut result = vec![gpr(word, 0, true), gpr(word, 5, false), gpr(word, 16, false)];
		if (word & 0x1f00_0000) == 0x1b00_0000 {
			result.push(gpr(word, 10, false));
		}
		result
	}
}
fn fp_neon_uses(word: u32, scalar: bool) -> Vec<RegisterUse> {
	// Keep the opcode halfword while dropping only the register fields at
	// bits 4:0 and 9:5.  The conversion and move families differ in bits
	// 20:16, so a mask that clears those bits would merge distinct forms.
	let opcode = word & 0xffe0_fc00;
	if scalar && let Some(direction) = scalar_fp_conversion(word) {
		return match direction {
			ScalarFpDirection::IntToFp => vec![vector(word, 0, true), gpr(word, 5, false)],
			ScalarFpDirection::FpToInt | ScalarFpDirection::FpToGpr => {
				vec![gpr(word, 0, true), vector(word, 5, false)]
			}
			ScalarFpDirection::GprToFp => vec![vector(word, 0, true), gpr(word, 5, false)],
		};
	}
	// UMOV and SMOV use a zeroed 20:16 field.  Clearing it in the match mask
	// is important because that field carries the lane selector, not a vector
	// register number.
	if matches!(opcode, 0x0e00_3c00 | 0x4e00_3c00 | 0x0e00_2c00 | 0x4e00_2c00) {
		return vec![gpr(word, 0, true), vector(word, 5, false)];
	}
	// INS and DUP forms with a general-register operand.
	if matches!(opcode, 0x0e00_0c00 | 0x4e00_1c00 | 0x4e00_0c00) {
		return vec![vector(word, 0, true), gpr(word, 5, false)];
	}

	if let Some((_, op)) = simd(word) {
		let mut uses = vec![vector(word, 0, true)];
		for &shift in op.shifts {
			let mut source = vector(word, shift, false);
			if shift == 16 && op.halfword_lane {
				source.number &= 15;
			}
			uses.push(source);
		}
		return uses;
	}

	let mut uses = vec![vector(word, 0, true), vector(word, 5, false), vector(word, 16, false)];
	if word & (1 << 21) != 0 {
		uses.push(vector(word, 10, false));
	}
	let _ = scalar;
	uses
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScalarFpDirection {
	IntToFp,
	FpToInt,
	FpToGpr,
	GprToFp,
}

/// Decode the scalar FP/integer conversion and move fields.  The conversion
/// family shares one encoding with several scalar FP operations, so fixed
/// fields and the architectural `sf`, `ftype`, `rmode`, and `opcode` values
/// are checked explicitly rather than relying on a list of a few aliases.
fn scalar_fp_conversion(word: u32) -> Option<ScalarFpDirection> {
	if word & 0xff80_0000 != 0x1e00_0000 && word & 0xff80_0000 != 0x9e00_0000 {
		return None;
	}
	let sf = word >> 31 & 1;
	let ftype = word >> 22 & 3;
	let rmode = word >> 19 & 3;
	let bit21 = word >> 21 & 1;
	let opcode = word >> 16 & 7;
	let scale = word >> 10 & 0x3f;
	let fixed_scale_valid = sf == 1 || scale >= 32;
	// ftype=2 is reserved except for the top half of a 128-bit vector, which
	// uses the FMOV GPR form with sf=1, rmode=01, and opcode 6/7.
	if ftype == 2 {
		if sf == 1 && bit21 == 1 && rmode == 1 && scale == 0 {
			return Some(match opcode {
				6 => ScalarFpDirection::FpToGpr,
				7 => ScalarFpDirection::GprToFp,
				_ => return None,
			});
		}
		return None;
	}
	if !matches!(ftype, 0 | 1 | 3) {
		return None;
	}
	match opcode {
		2 | 3 if rmode == 0 && ((bit21 == 1 && scale == 0) || (bit21 == 0 && fixed_scale_valid)) => {
			Some(ScalarFpDirection::IntToFp)
		}
		0 | 1 if (bit21 == 1 && scale == 0) || (bit21 == 0 && fixed_scale_valid && rmode == 3) => {
			Some(ScalarFpDirection::FpToInt)
		}
		4 | 5 if bit21 == 1 && rmode == 0 && scale == 0 => Some(ScalarFpDirection::FpToInt),
		6 if bit21 == 1
			&& rmode == 0
			&& scale == 0
			&& ((sf == 0 && ftype == 0)
				|| (sf == 0 && ftype == 3)
				|| (sf == 1 && ftype == 1)
				|| (sf == 1 && ftype == 3)) =>
		{
			Some(ScalarFpDirection::FpToGpr)
		}
		7 if bit21 == 1
			&& rmode == 0
			&& scale == 0
			&& ((sf == 0 && ftype == 0)
				|| (sf == 0 && ftype == 3)
				|| (sf == 1 && ftype == 1)
				|| (sf == 1 && ftype == 3)) =>
		{
			Some(ScalarFpDirection::GprToFp)
		}
		_ => None,
	}
}

fn uses_for(word: u32, kind: InstructionKind) -> Vec<RegisterUse> {
	match kind {
		InstructionKind::Branch { .. }
		| InstructionKind::ConditionalBranch { .. }
		| InstructionKind::Svc { .. }
		| InstructionKind::Undefined
		| InstructionKind::Break { .. }
		| InstructionKind::Barrier
		| InstructionKind::Clrex
		| InstructionKind::Prefetch
		| InstructionKind::Nop => Vec::new(),
		InstructionKind::CompareBranch { register, .. } | InstructionKind::TestBranch { register, .. } => {
			vec![RegisterUse::general(register, false, 0)]
		}
		InstructionKind::IndirectBranch { register, .. } => vec![RegisterUse::general(register, false, 5)],
		InstructionKind::Adr { .. } => vec![gpr(word, 0, true)],
		InstructionKind::LiteralLoad { vector: is_vector, .. } => vec![if is_vector {
			vector(word, 0, true)
		} else {
			gpr(word, 0, true)
		}],
		InstructionKind::IntegerLoadStore => memory_uses(word, false),
		InstructionKind::NeonLoadStore => memory_uses(word, true),
		InstructionKind::LseAtomic { compare, pair } => lse_uses(word, compare, pair),
		InstructionKind::OrderedLoadStore { load } => vec![gpr(word, 0, load), gpr(word, 5, false)],
		InstructionKind::Exclusive { load, .. } => {
			let pair = word & (1 << 21) != 0;
			if load {
				let mut u = vec![gpr(word, 0, true), gpr(word, 5, false)];
				if pair {
					u.push(gpr(word, 10, true));
				}
				u
			} else {
				let mut u = vec![gpr(word, 16, true), gpr(word, 0, false), gpr(word, 5, false)];
				if pair {
					u.push(gpr(word, 10, false));
				}
				u
			}
		}
		InstructionKind::Alu => alu_uses(word),
		InstructionKind::FpNeon { scalar } => fp_neon_uses(word, scalar),
		InstructionKind::System { write, .. } => vec![gpr(word, 0, !write)],
		InstructionKind::ClientRequest => vec![RegisterUse::general(4, false, 0), RegisterUse::general(3, true, 0)],
	}
}

fn is_fp_neon(word: u32) -> bool {
	(word & 0x1e00_0000) == 0x1e00_0000 || (word & 0x0e00_0000) == 0x0e00_0000
}
fn is_alu(word: u32) -> bool {
	(word & 0x1f00_0000) == 0x1100_0000
		|| (word & 0x1f00_0000) == 0x0b00_0000
		|| (word & 0x1f00_0000) == 0x0a00_0000
		|| (word & 0x1f80_0000) == 0x1280_0000
		|| (word & 0x1f80_0000) == 0x1300_0000
		|| (word & 0x1f80_0000) == 0x1380_0000
		|| (word & 0x1f00_0000) == 0x1b00_0000
		|| (word & 0x1fe0_0000) == 0x1a80_0000
		|| (word & 0x1f00_0000) == 0x1200_0000
		|| (word & 0x1f00_0000) == 0x1a00_0000
		|| (word & 0x7fe0_0000) == 0x5ac0_0000
}

fn classify(word: u32, pc: u64, function: &str) -> Result<DecodedInstruction, DecodeError> {
	if let Some(feature) = unsupported_extension(word) {
		return Err(DecodeError::new(
			function,
			pc,
			format!("unsupported {feature} encoding {word:#010x}"),
		));
	}
	if is_unallocated(word) {
		return Err(DecodeError::new(
			function,
			pc,
			format!("unallocated encoding {word:#010x}"),
		));
	}
	if is_structure(word) && structure_width(word).is_none() {
		return Err(DecodeError::new(
			function,
			pc,
			format!("unallocated structure load/store encoding {word:#010x}"),
		));
	}
	if is_sve_or_sme(word) {
		return Err(DecodeError::new(function, pc, "SVE/SME vector state is unsupported"));
	}
	let kind = if word & 0x7c00_0000 == 0x1400_0000 {
		InstructionKind::Branch {
			link: word & 0x8000_0000 != 0,
			target: target(pc, sign_extend(word & 0x03ff_ffff, 26) << 2),
		}
	} else if word & 0xff00_0010 == 0x5400_0000 {
		InstructionKind::ConditionalBranch {
			condition: (word & 0xf) as u8,
			target: target(pc, sign_extend((word >> 5) & 0x7ffff, 19) << 2),
		}
	} else if word & 0x7e00_0000 == 0x3400_0000 {
		InstructionKind::CompareBranch {
			nonzero: word & (1 << 24) != 0,
			register: (word & 31) as u8,
			width: if word & (1 << 31) != 0 { 64 } else { 32 },
			target: target(pc, sign_extend((word >> 5) & 0x7ffff, 19) << 2),
		}
	} else if word & 0x7e00_0000 == 0x3600_0000 {
		InstructionKind::TestBranch {
			nonzero: word & (1 << 24) != 0,
			register: (word & 31) as u8,
			bit: (((word >> 31) & 1) << 5 | ((word >> 19) & 0x1f)) as u8,
			width: if word & (1 << 31) != 0 { 64 } else { 32 },
			target: target(pc, sign_extend((word >> 5) & 0x3fff, 14) << 2),
		}
	} else if word & 0xffff_fc1f == 0xd61f_0000 {
		InstructionKind::IndirectBranch {
			link: false,
			return_: false,
			register: ((word >> 5) & 31) as u8,
		}
	} else if word & 0xffff_fc1f == 0xd63f_0000 {
		InstructionKind::IndirectBranch {
			link: true,
			return_: false,
			register: ((word >> 5) & 31) as u8,
		}
	} else if word & 0xffff_fc1f == 0xd65f_0000 {
		InstructionKind::IndirectBranch {
			link: false,
			return_: true,
			register: ((word >> 5) & 31) as u8,
		}
	} else if word & 0x9f00_0000 == 0x1000_0000 || word & 0x9f00_0000 == 0x9000_0000 {
		let page = word & 0x8000_0000 != 0;
		let imm = sign_extend(((word >> 29) & 3) | (((word >> 5) & 0x7ffff) << 2), 21);
		let base = if page { pc & !0xfff } else { pc };
		InstructionKind::Adr {
			page,
			target: base.wrapping_add_signed(if page { imm << 12 } else { imm }),
		}
	} else if word & 0x3b00_0000 == 0x1800_0000 {
		if word & 0xc000_0000 == 0xc000_0000 && word & (1 << 26) == 0 {
			return Err(DecodeError::new(function, pc, "literal prefetch is unsupported"));
		}
		InstructionKind::LiteralLoad {
			vector: word & (1 << 26) != 0,
			signed: word & (1 << 31) != 0 && word & (1 << 30) == 0,
			target: target(pc, sign_extend((word >> 5) & 0x7ffff, 19) << 2),
		}
	} else if is_clrex(word) {
		InstructionKind::Clrex
	} else if let Some(load) = is_ordered(word) {
		InstructionKind::OrderedLoadStore { load }
	} else if let Some(kind) = lse(word) {
		kind
	} else if word & 0x3f20_0c00 == 0x3820_0000 {
		return Err(DecodeError::new(
			function,
			pc,
			"unsupported LDAPR (RCpc), LS64 or reserved atomic encoding",
		));
	} else if let Some((load, acquire, release)) = is_exclusive(word) {
		InstructionKind::Exclusive { load, acquire, release }
	} else if is_svc(word) {
		InstructionKind::Svc {
			immediate: ((word >> 5) & 0xffff) as u16,
		}
	} else if word <= 0xffff {
		InstructionKind::Undefined // UDF #imm16 is architecturally guaranteed to trap.
	} else if is_brk(word) {
		InstructionKind::Break {
			immediate: ((word >> 5) & 0xffff) as u16,
		}
	} else if word & !31 == 0xd50b_7420 {
		InstructionKind::System {
			write: true,
			register: SystemRegister::DcZva,
		}
	} else if is_mrs(word) || is_msr(word) {
		let register = SystemRegister::from_encoding(((word >> 5) & 0xffff) as u16);
		if matches!(register, SystemRegister::Other(_)) {
			return Err(DecodeError::new(function, pc, "unsupported system register"));
		}
		if is_msr(word)
			&& matches!(
				register,
				SystemRegister::CtrEl0
					| SystemRegister::CntvctEl0
					| SystemRegister::Rndr
					| SystemRegister::Rndrrs
					| SystemRegister::DczidEl0
					| SystemRegister::CntfrqEl0
					| SystemRegister::TpidrroEl0
			) {
			return Err(DecodeError::new(function, pc, "MSR writes a read-only system register"));
		}
		InstructionKind::System {
			write: is_msr(word),
			register,
		}
	} else if is_prefetch(word) {
		InstructionKind::Prefetch
	} else if is_barrier(word) {
		let op2 = (word >> 5) & 7;
		if op2 == 0 || op2 == 1 || op2 == 3 {
			return Err(DecodeError::new(function, pc, "unallocated barrier"));
		}
		InstructionKind::Barrier
	} else if is_hint(word) {
		// NOP, YIELD, PAC/AUT/XPAC, CHKFEAT and BTI are hints on the pinned baseline.
		// Never run host wait or event instructions on behalf of a guest.
		if !matches!(
			(word >> 5) & 127,
			0 | 1 | 7 | 8 | 10 | 12 | 14 | 24..=32 | 34 | 36 | 38 | 40
		) {
			return Err(DecodeError::new(function, pc, "unsupported AArch64 hint"));
		}
		InstructionKind::Nop
	} else if is_memory(word) || is_structure(word) {
		if is_structure(word) || word & (1 << 26) != 0 {
			InstructionKind::NeonLoadStore
		} else {
			InstructionKind::IntegerLoadStore
		}
	} else if is_fp_neon(word) {
		if word & 0xff80_0000 == 0x1e00_0000 || word & 0xff80_0000 == 0x9e00_0000 {
			// Conversion and scalar move encodings have bits 15:10 clear.  A
			// matching but unallocated field combination is refused instead of
			// falling through to generic SIMD register inference.
			if word & 0xfc00 == 0 && scalar_fp_conversion(word).is_none() {
				return Err(DecodeError::new(
					function,
					pc,
					"unallocated scalar FP conversion or move",
				));
			}
		}
		InstructionKind::FpNeon {
			scalar: word & 0x1e00_0000 == 0x1e00_0000,
		}
	} else if is_alu(word) {
		InstructionKind::Alu
	} else {
		return Err(DecodeError::new(function, pc, format!("unknown encoding {word:#010x}")));
	};
	let memory = memory_access(word, kind);
	let memory_size = memory_size(word, kind);
	if memory != MemoryAccess::None && memory_size == 0 {
		return Err(DecodeError::new(function, pc, "unallocated memory operand size"));
	}
	Ok(DecodedInstruction {
		pc,
		word,
		kind,
		uses: uses_for(word, kind),
		memory,
		memory_size,
		instruction_count: 1,
	})
}

pub fn decode_one(word: u32, pc: u64, function: &str) -> Result<DecodedInstruction, DecodeError> {
	classify(word, pc, function)
}

pub(super) const CLIENT_ROTATES: [u32; 4] = [0x93cc_0d8c, 0x93cc_358c, 0x93cc_cd8c, 0x93cc_f58c];
const CLIENT_ORR: u32 = 0xaa0a_014a;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientRequest {
	pub argument_register: u8,
	pub result_register: u8,
}
pub fn decode_client_request(words: &[u32]) -> Option<ClientRequest> {
	(words.len() >= 5 && words[..4] == CLIENT_ROTATES && words[4] == CLIENT_ORR).then_some(ClientRequest {
		argument_register: 4,
		result_register: 3,
	})
}

pub fn decode_function(bytes: &[u8], pc: u64, function: &str) -> Result<Vec<DecodedInstruction>, DecodeError> {
	if bytes.is_empty() || bytes.len() > MAX_FUNCTION_BYTES || !bytes.len().is_multiple_of(4) || !pc.is_multiple_of(4) {
		return Err(DecodeError::new(
			function,
			pc,
			"function is not a non-empty 4-byte-aligned range",
		));
	}
	let words: Vec<u32> = bytes
		.as_chunks::<4>()
		.0
		.iter()
		.map(|b| u32::from_le_bytes(*b))
		.collect();
	let mut out = Vec::with_capacity(words.len());
	let mut index = 0;
	while index < words.len() {
		let at = pc + index as u64 * WORD_SIZE;
		if decode_client_request(&words[index..]).is_some() {
			let kind = InstructionKind::ClientRequest;
			out.push(DecodedInstruction {
				pc: at,
				word: words[index],
				kind,
				uses: uses_for(words[index], kind),
				memory: MemoryAccess::None,
				memory_size: 0,
				instruction_count: 5,
			});
			index += 5;
		} else {
			out.push(classify(words[index], at, function)?);
			index += 1;
		}
	}
	for instruction in &out {
		let target = match instruction.kind {
			InstructionKind::Branch { target, .. }
			| InstructionKind::ConditionalBranch { target, .. }
			| InstructionKind::CompareBranch { target, .. }
			| InstructionKind::TestBranch { target, .. } => Some(target),
			_ => None,
		};
		if let Some(target) = target
			&& out.iter().any(|item| {
				item.instruction_count > 1
					&& target > item.pc
					&& target < item.pc + u64::from(item.instruction_count) * WORD_SIZE
			}) {
			return Err(DecodeError::new(
				function,
				instruction.pc,
				"branch targets the interior of a folded ClientRequest",
			));
		}
	}
	Ok(out)
}
