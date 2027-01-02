//! Exact encodings and vector inputs of optional Advanced SIMD instructions.
//! The decoder and the Linux CPU policy must agree on which fields are operands.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Feature {
	Aes,
	Pmull,
	Sha1,
	Sha2,
	Sha3,
	Sha512,
	DotProd,
	Rdm,
}

/// Each form writes Vd. Its inputs are the register fields at these bit offsets.
/// Indexed halfword RDM borrows the high bit of Vm for the lane.
pub(super) struct Inputs {
	pub shifts: &'static [u8],
	pub halfword_lane: bool,
}

pub(super) fn simd(word: u32) -> Option<(Feature, Inputs)> {
	use Feature::*;
	const N: &[u8] = &[5];
	const DN: &[u8] = &[5, 0];
	const NM: &[u8] = &[5, 16];
	const DNM: &[u8] = &[5, 0, 16];
	const NMA: &[u8] = &[5, 16, 10];
	let mut halfword_lane = false;
	let (feature, shifts) = match word & 0xffff_fc00 {
		0x4e28_4800 | 0x4e28_5800 => (Aes, DN), // AESE, AESD
		0x4e28_6800 | 0x4e28_7800 => (Aes, N),  // AESMC, AESIMC
		0x5e28_0800 => (Sha1, N),               // SHA1H
		0x5e28_1800 => (Sha1, DN),              // SHA1SU1
		0x5e28_2800 => (Sha2, DN),              // SHA256SU0
		0xcec0_8000 => (Sha512, DN),            // SHA512SU0
		_ => match word & 0xffe0_fc00 {
			0x0ee0_e000 | 0x4ee0_e000 => (Pmull, NM), // PMULL, PMULL2
			0x5e00_0000 | 0x5e00_1000 | 0x5e00_2000 | 0x5e00_3000 => (Sha1, DNM),
			0x5e00_4000 | 0x5e00_5000 | 0x5e00_6000 => (Sha2, DNM),
			0xce60_8000 | 0xce60_8400 | 0xce60_8800 => (Sha512, DNM),
			0xce60_8c00 => (Sha3, NM),                             // RAX1
			_ if word & 0xffc0_8000 == 0xce00_0000 => (Sha3, NMA), // EOR3, BCAX
			_ if word & 0xffe0_0000 == 0xce80_0000 => (Sha3, NM),  // XAR, imm6
			// SDOT, UDOT: Q and U vary, as do H:L for the indexed forms.
			_ if word & 0x9fe0_fc00 == 0x0e80_9400 || word & 0x9fc0_f400 == 0x0f80_e000 => (DotProd, DNM),
			// SQRDMLAH, SQRDMLSH: vector (both Q) and scalar (Q=1), H or S.
			_ if matches!(word >> 24, 0x2e | 0x6e | 0x7e)
				&& matches!(word & 0x00e0_f400, 0x0040_8400 | 0x0080_8400) =>
			{
				(Rdm, DNM)
			}
			_ if matches!(word >> 24, 0x2f | 0x6f | 0x7f)
				&& matches!(word & 0x00c0_d400, 0x0040_d000 | 0x0080_d000) =>
			{
				halfword_lane = word & (1 << 22) != 0;
				(Rdm, DNM)
			}
			_ => return None,
		},
	};
	Some((feature, Inputs { shifts, halfword_lane }))
}
