//! The Armv8.0 cryptographic extensions' encodings, each exact but for its register fields, so a
//! neighbor the architecture leaves unallocated, or a later extension allocates, is none of them.

/// An optional feature of Armv8.0-A, by the name `/proc/cpuinfo` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoFeature {
	Aes,
	Pmull,
	Sha1,
	Sha2,
}

/// What a cryptographic instruction needs of the CPU, and which of its vector registers it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crypto {
	pub feature: CryptoFeature,
	/// Whether it reads `Vd`, which it always writes. It always reads `Vn`.
	pub reads_destination: bool,
	/// Whether it has a `Vm`, which it reads. Those bits select the operation otherwise.
	pub reads_second: bool,
}

/// The cryptographic instruction `word` encodes, if it is one.
pub fn crypto(word: u32) -> Option<Crypto> {
	use CryptoFeature::{Aes, Pmull, Sha1, Sha2};
	let (feature, reads_destination, reads_second) = match word & 0xffff_fc00 {
		0x4e28_4800 | 0x4e28_5800 => (Aes, true, false),  // AESE and AESD
		0x4e28_6800 | 0x4e28_7800 => (Aes, false, false), // AESMC and AESIMC
		0x5e28_0800 => (Sha1, false, false),              // SHA1H
		0x5e28_1800 => (Sha1, true, false),               // SHA1SU1
		0x5e28_2800 => (Sha2, true, false),               // SHA256SU0
		_ => match word & 0xffe0_fc00 {
			0x0ee0_e000 | 0x4ee0_e000 => (Pmull, false, true), // PMULL and PMULL2 of a doubleword
			// SHA1C, SHA1P, SHA1M and SHA1SU0
			0x5e00_0000 | 0x5e00_1000 | 0x5e00_2000 | 0x5e00_3000 => (Sha1, true, true),
			// SHA256H, SHA256H2 and SHA256SU1
			0x5e00_4000 | 0x5e00_5000 | 0x5e00_6000 => (Sha2, true, true),
			_ => return None,
		},
	};
	Some(Crypto {
		feature,
		reads_destination,
		reads_second,
	})
}
