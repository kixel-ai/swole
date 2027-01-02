//! The instructions of the guest CPU: Armv8.0-A with FP and Advanced SIMD, and the optional
//! extensions its `AT_HWCAP` names, as [`super::auxv`] advertises. SwoleSim runs the host's copy of
//! an instruction, so one the guest CPU lacks would run on a host that has it and trap on a host that
//! does not, and both would share a fingerprint.
//!
//! This lists what the guest has, by the Arm ARM's encoding classes, so an extension it has never
//! heard of is refused too.

use crate::aarch64::{
	DecodedInstruction, InstructionKind as Kind,
	simd::{Feature, simd},
};

/// Why the guest CPU has no such instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
	/// SwoleSim supports the feature it needs, which this host, and so the guest, lacks.
	Missing(&'static str),
	/// No guest CPU has it, whatever the host's does.
	Unsupported,
}

impl std::fmt::Display for Refusal {
	fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
		let Self::Missing(name) = self else {
			return f.write_str("is outside the Armv8.0-A baseline and extensions SwoleSim supports");
		};
		write!(f, "needs the CPU feature {name}, which this host's AT_HWCAP lacks")
	}
}

/// Whether the guest CPU whose `AT_HWCAP` is `hwcap` has `instruction`, or SwoleSim answers it
/// without the host's CPU.
pub fn check(instruction: &DecodedInstruction, hwcap: u64) -> Result<(), Refusal> {
	let word = instruction.word;
	let extension = match instruction.kind {
		Kind::LseAtomic { .. } => Some((libc::HWCAP_ATOMICS, "atomics")),
		// CRC32 and CRC32C, opcodes 16..=23. Only the X forms set sf.
		Kind::Alu if word & 0x7fe0_e000 == 0x1ac0_4000 && bit(word, 31) == (field(word, 10, 2) == 3) => {
			Some((libc::HWCAP_CRC32, "crc32"))
		}
		Kind::FpNeon { .. } => simd(word).map(|(feature, _)| match feature {
			Feature::Aes => (libc::HWCAP_AES, "aes"),
			Feature::Pmull => (libc::HWCAP_PMULL, "pmull"),
			Feature::Sha1 => (libc::HWCAP_SHA1, "sha1"),
			Feature::Sha2 => (libc::HWCAP_SHA2, "sha2"),
			Feature::Sha3 => (libc::HWCAP_SHA3, "sha3"),
			Feature::Sha512 => (libc::HWCAP_SHA512, "sha512"),
			Feature::DotProd => (libc::HWCAP_ASIMDDP, "asimddp"),
			Feature::Rdm => (libc::HWCAP_ASIMDRDM, "asimdrdm"),
		}),
		_ => None,
	};
	if let Some((bit, name)) = extension {
		return if hwcap & bit != 0 {
			Ok(())
		} else {
			Err(Refusal::Missing(name))
		};
	}
	if has(instruction) {
		Ok(())
	} else {
		Err(Refusal::Unsupported)
	}
}

/// Whether every guest CPU has `instruction`.
fn has(instruction: &DecodedInstruction) -> bool {
	let word = instruction.word;
	match instruction.kind {
		// SwoleSim runs these itself, and every CPU ignores a hint or prefetch it does not know.
		Kind::System { .. }
		| Kind::Svc { .. }
		| Kind::Undefined
		| Kind::Break { .. }
		| Kind::ClientRequest
		| Kind::Nop
		| Kind::Prefetch => true,
		// The decoder knows the baseline's branches alone.
		Kind::Branch { .. }
		| Kind::ConditionalBranch { .. }
		| Kind::CompareBranch { .. }
		| Kind::TestBranch { .. }
		| Kind::IndirectBranch { .. }
		| Kind::Adr { .. }
		| Kind::Clrex => true,
		Kind::Barrier => field(word, 5, 3) != 7, // SB
		Kind::LseAtomic { .. } => false,
		Kind::Exclusive { .. } | Kind::OrderedLoadStore { .. } => exclusive(word),
		Kind::LiteralLoad { .. } => field(word, 30, 2) != 3,
		Kind::IntegerLoadStore | Kind::NeonLoadStore => memory(word),
		Kind::Alu if word & 0x1c00_0000 == 0x1000_0000 => immediate(word),
		Kind::Alu => register(word),
		Kind::FpNeon { .. } => match word >> 24 {
			0x1e | 0x9e => scalar_fp(word),
			0x1f => field(word, 22, 2) < 2,
			0x0e | 0x2e | 0x4e | 0x6e => vector(word),
			0x0f | 0x2f | 0x4f | 0x6f => vector_immediate(word),
			0x5e | 0x7e => scalar_vector(word),
			0x5f | 0x7f => scalar_immediate(word),
			_ => false,
		},
	}
}

fn field(word: u32, low: u32, width: u32) -> u32 {
	(word >> low) & ((1 << width) - 1)
}

fn bit(word: u32, at: u32) -> bool {
	word >> at & 1 == 1
}

/// Exclusives, LDAR and STLR, without LORegions, CASP, or LDAPR.
fn exclusive(word: u32) -> bool {
	word & 0x3f00_0000 == 0x0800_0000
		&& match (bit(word, 23), bit(word, 21)) {
			(false, pair) => !pair || bit(word, 31),
			(true, pair) => !pair && bit(word, 15),
		}
}

fn memory(word: u32) -> bool {
	let (size, opc, simd) = (field(word, 30, 2), field(word, 22, 2), bit(word, 26));
	// LD1 to LD4 and ST1 to ST4.
	if matches!(word & 0xbf00_0000, 0x0c00_0000 | 0x0d00_0000) {
		let (single, post) = (bit(word, 24), bit(word, 23));
		if !post && field(word, 16, 5) != 0 || !single && bit(word, 21) {
			return false;
		}
		return match field(word, 12, 4) {
			_ if single => field(word, 13, 3) < 6 || bit(word, 22), // A replicated lane only loads.
			0 | 4 | 8 => field(word, 10, 2) != 3 || bit(word, 30),
			2 | 6 | 7 | 10 => true,
			_ => false,
		};
	}
	if word & 0x3a00_0000 == 0x2800_0000 {
		return match (size, simd) {
			(3, _) => false,
			// LDPSW, which has no store (STGP) and no non-temporal form.
			(1, false) => bit(word, 22) && field(word, 23, 2) != 0,
			_ => true,
		};
	}
	// PRFM, the remaining opc of its size, is no memory instruction to the decoder.
	let known = match (simd, size) {
		(true, 0) | (false, 0 | 1) => true,
		(true, _) | (false, 3) => opc < 2,
		(false, _) => opc < 3,
	};
	let addressing = match word & 0x3b00_0000 {
		0x3900_0000 => true,
		0x3800_0000 if bit(word, 21) => field(word, 10, 2) == 2 && bit(word, 14),
		0x3800_0000 => field(word, 10, 2) != 2 || !simd, // LDTR has no SIMD form.
		_ => false,
	};
	known && addressing
}

/// Data processing with an immediate.
fn immediate(word: u32) -> bool {
	let (wide, n, immr, imms) = (bit(word, 31), bit(word, 22), field(word, 16, 6), field(word, 10, 6));
	match field(word, 23, 3) {
		2 => true, // ADD and SUB
		4 => {
			// A logical immediate repeats an element of 2 to 64 bits, which is not all ones.
			let pattern = u32::from(n) << 6 | (!imms & 63);
			let Some(len) = pattern.checked_ilog2().filter(|&len| len > 0) else {
				return false;
			};
			let ones = (1 << len) - 1;
			(wide || !n) && imms & ones != ones
		}
		5 => field(word, 29, 2) != 1 && (wide || !bit(word, 22)),
		6 => field(word, 29, 2) != 3 && n == wide && (wide || immr < 32 && imms < 32),
		7 => field(word, 29, 2) == 0 && !bit(word, 21) && n == wide && (wide || imms < 32),
		_ => false, // ADDG, and the immediate minimum and maximum
	}
}

/// Data processing with registers.
fn register(word: u32) -> bool {
	let wide = bit(word, 31);
	let shift = wide || !bit(word, 15);
	let opcode = field(word, 10, 6);
	match field(word, 24, 5) {
		0x0a => shift,
		0x0b if bit(word, 21) => field(word, 22, 2) == 0 && field(word, 10, 3) <= 4,
		0x0b => field(word, 22, 2) != 3 && shift,
		0x1a => match field(word, 21, 3) {
			0 => opcode == 0,
			2 => bit(word, 29) && !bit(word, 10) && !bit(word, 4),
			4 => !bit(word, 29) && !bit(word, 11),
			6 if bit(word, 29) => false,
			6 if bit(word, 30) => field(word, 16, 5) == 0 && (matches!(opcode, 0..=2 | 4 | 5) || opcode == 3 && wide),
			6 => matches!(opcode, 2 | 3 | 8..=11), // No CRC32 or PACGA
			_ => false,
		},
		0x1b => {
			field(word, 29, 2) == 0
				&& match field(word, 21, 3) {
					0 => true,
					1 | 5 => wide,
					2 | 6 => wide && !bit(word, 15),
					_ => false,
				}
		}
		_ => false,
	}
}

/// Scalar FP, in single and double precision alone but for FCVT's half.
fn scalar_fp(word: u32) -> bool {
	let (wide, kind, rmode, opcode) = (
		bit(word, 31),
		field(word, 22, 2),
		field(word, 19, 2),
		field(word, 16, 3),
	);
	if !bit(word, 21) {
		return kind < 2 && (wide || bit(word, 15)) && matches!((rmode, opcode), (0, 2 | 3) | (3, 0 | 1));
	}
	if field(word, 10, 6) == 0 {
		return match opcode {
			_ if kind == 2 => wide && rmode == 1 && opcode >= 6,
			_ if kind == 3 => false,
			0 | 1 => true,
			6 | 7 => rmode == 0 && wide == (kind == 1),
			_ => rmode == 0,
		};
	}
	if wide {
		return false;
	}
	if field(word, 10, 5) == 16 {
		let opcode = field(word, 15, 6);
		return match kind {
			0 | 1 => matches!(opcode, 0..=3 | 7..=12 | 14 | 15) || opcode == 5 - kind,
			3 => matches!(opcode, 4 | 5),
			_ => false,
		};
	}
	kind < 2
		&& match field(word, 10, 2) {
			1 | 3 => true,
			2 => field(word, 12, 4) <= 8,
			_ if bit(word, 12) => field(word, 5, 5) == 0, // FMOV's immediate
			_ => field(word, 10, 6) == 8 && field(word, 0, 3) == 0, // FCMP
		}
}

/// Advanced SIMD vectors whose bits 28 to 24 are 01110.
fn vector(word: u32) -> bool {
	let (q, u, size) = (bit(word, 30), bit(word, 29), field(word, 22, 2));
	// An element of 64 bits needs a whole register to hold more than one.
	let (lanes, narrow) = (size != 3 || q, size != 3);
	// FP names its size in one bit, and its operation in the other.
	let (fp, high) = (!bit(word, 22) || q, bit(word, 23));
	if !bit(word, 21) {
		if word & 0x9fe0_8400 == 0x0e00_0400 {
			return copy(word, q, u);
		}
		return match word & 0x3f20_8c00 {
			0x0e00_0000 => size == 0,                                            // TBL and TBX
			0x0e00_0800 => matches!(field(word, 12, 3), 1..=3 | 5..=7) && lanes, // UZP, TRN and ZIP
			_ => word & 0x3fe0_8400 == 0x2e00_0000 && (q || !bit(word, 14)),     // EXT
		};
	}
	if bit(word, 10) {
		return match field(word, 11, 5) {
			0 | 2 | 4 | 12..=15 | 18 | 20 | 21 => narrow,
			1 | 5..=11 | 16 | 17 => lanes,
			3 => true,
			19 => {
				if u {
					size == 0
				} else {
					narrow
				}
			} // PMUL and MUL
			22 => matches!(size, 1 | 2),
			23 => !u && lanes,
			opcode => {
				fp && match (u, high) {
					(false, false) => matches!(opcode, 24..=28 | 30 | 31),
					(false, true) => matches!(opcode, 24..=26 | 30 | 31),
					(true, false) => matches!(opcode, 24 | 26..=31),
					(true, true) => matches!(opcode, 24 | 26 | 28..=30),
				}
			}
		};
	}
	if !bit(word, 11) {
		return match field(word, 12, 4) {
			9 | 11 | 13 => !u && matches!(size, 1 | 2),
			14 => !u && size == 0, // PMULL of a doubleword is an extension's.
			15 => false,
			_ => narrow,
		};
	}
	let opcode = field(word, 12, 5);
	match field(word, 17, 4) {
		0 => match opcode {
			0 => {
				if u {
					size < 2
				} else {
					narrow
				}
			}
			1 => !u && size == 0,
			2 | 4 | 6 | 18 | 20 => narrow,
			3 | 7..=9 | 11 => lanes,
			10 => !u && lanes,
			5 => {
				if u {
					size < 2
				} else {
					size == 0
				}
			}
			19 => u && narrow,
			22 => !high && (!u || bit(word, 22)),
			23 => !u && !high,
			28 if high => size == 2,
			_ => {
				fp && match (u, high) {
					(false, false) => matches!(opcode, 24..=29),
					(false, true) => matches!(opcode, 12..=15 | 24..=27 | 29),
					(true, false) => matches!(opcode, 24..=29),
					(true, true) => matches!(opcode, 12 | 13 | 15 | 25..=27 | 29 | 31),
				}
			}
		},
		// Across the lanes, of which a pair is too few.
		8 => match opcode {
			3 | 10 | 26 => narrow && (size != 2 || q),
			27 => !u && narrow && (size != 2 || q),
			12 | 15 => u && q && !bit(word, 22),
			_ => false,
		},
		_ => false,
	}
}

/// DUP, INS, SMOV and UMOV.
fn copy(word: u32, q: bool, insert: bool) -> bool {
	let size = field(word, 16, 5).trailing_zeros();
	size < 4
		&& match field(word, 11, 4) {
			_ if insert => q,
			0 | 1 => size < 3 || q,
			3 => q,
			5 => size < if q { 3 } else { 2 },
			7 => (size == 3) == q,
			_ => false,
		}
}

/// Advanced SIMD vectors whose bits 28 to 24 are 01111: an immediate, a shift, or one lane.
fn vector_immediate(word: u32) -> bool {
	let (q, u) = (bit(word, 30), bit(word, 29));
	if !bit(word, 10) {
		return lane(word, field(word, 12, 4), u)
			|| matches!((u, field(word, 12, 4)), (true, 0 | 4) | (false, 8) | (_, 2 | 6 | 10))
				&& matches!(field(word, 22, 2), 1 | 2);
	}
	let element = field(word, 19, 4);
	if bit(word, 23) {
		return false;
	}
	if element == 0 {
		// FMOV of doublewords needs a whole register, and of halves an extension.
		return !bit(word, 11) && (field(word, 12, 4) != 15 || !u || q);
	}
	let lanes = element < 8 || q;
	match field(word, 11, 5) {
		0 | 2 | 4 | 6 | 10 | 14 => lanes,
		8 | 12 => u && lanes,
		16..=20 => element < 8,
		28 | 31 => element >= 4 && lanes,
		_ => false,
	}
}

/// The operations by one lane that have both vector and scalar forms.
fn lane(word: u32, opcode: u32, u: bool) -> bool {
	let size = field(word, 22, 2);
	match (u, opcode) {
		(false, 1 | 5) | (_, 9) => {
			// A scalar needs no whole register, and sets the same bit 30.
			size == 2 || size == 3 && !bit(word, 21) && bit(word, 30)
		}
		(false, 3 | 7 | 11..=13) => matches!(size, 1 | 2),
		_ => false,
	}
}

/// Advanced SIMD scalars whose bits 28 to 24 are 11110.
fn scalar_vector(word: u32) -> bool {
	let (u, size, high) = (bit(word, 29), field(word, 22, 2), bit(word, 23));
	if !bit(word, 21) {
		return word & 0xffe0_fc00 == 0x5e00_0400 && field(word, 16, 4) != 0; // DUP
	}
	if bit(word, 10) {
		return match field(word, 11, 5) {
			1 | 5 | 9 | 11 => true,
			6..=8 | 10 | 16 | 17 => size == 3,
			22 => matches!(size, 1 | 2),
			opcode => match (u, high) {
				(false, false) => matches!(opcode, 27 | 28 | 31),
				(false, true) => opcode == 31,
				(true, false) => matches!(opcode, 28 | 29),
				(true, true) => matches!(opcode, 26 | 28 | 29),
			},
		};
	}
	if !bit(word, 11) {
		return !u && matches!(field(word, 12, 4), 9 | 11 | 13) && matches!(size, 1 | 2);
	}
	let opcode = field(word, 12, 5);
	match field(word, 17, 4) {
		0 => match opcode {
			3 | 7 => true,
			8 | 9 | 11 => size == 3,
			10 => !u && size == 3,
			18 => u && size != 3,
			20 => size != 3,
			22 => u && size == 1,
			_ => match (u, high) {
				(_, false) => matches!(opcode, 26..=29),
				(false, true) => matches!(opcode, 12..=14 | 26 | 27 | 29 | 31),
				(true, true) => matches!(opcode, 12 | 13 | 26 | 27 | 29),
			},
		},
		8 if u => matches!(opcode, 12 | 15) || opcode == 13 && !high,
		8 => opcode == 27 && size == 3,
		_ => false,
	}
}

/// Advanced SIMD scalars whose bits 28 to 24 are 11111: a shift, or one lane.
fn scalar_immediate(word: u32) -> bool {
	let (u, element) = (bit(word, 29), field(word, 19, 4));
	if !bit(word, 10) {
		return lane(word, field(word, 12, 4), u);
	}
	!bit(word, 23)
		&& match field(word, 11, 5) {
			0 | 2 | 4 | 6 | 10 => element >= 8,
			8 => u && element >= 8,
			12 => u && element != 0,
			14 => element != 0,
			16 | 17 => u && matches!(element, 1..=7),
			18 | 19 => matches!(element, 1..=7),
			28 | 31 => element >= 4,
			_ => false,
		}
}

#[cfg(test)]
mod test;
