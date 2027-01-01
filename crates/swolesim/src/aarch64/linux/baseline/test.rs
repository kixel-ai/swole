use std::fmt::Write as _;

use crate::aarch64::decode_one;

fn has(word: u32) -> bool {
	decode_one(word, 0x1000, "baseline").is_ok_and(|i| super::has(&i))
}

#[test]
fn has_the_baseline_and_no_extension() {
	for (word, name) in [
		(0x4ea2_8420, "add v0.4s, v1.4s, v2.4s"),
		(0x0e20_5820, "cnt v0.8b, v1.8b"),
		(0x1e62_2820, "fadd d0, d1, d2"),
		(0x1ee2_4020, "fcvt s0, h1"),
		(0x0e22_e020, "pmull v0.8h, v1.8b, v2.8b"),
		(0x885f_fc20, "ldaxr w0, [x1]"),
		(0xc8df_fc20, "ldar x0, [x1]"),
		(0x389f_c020, "ldursb x0, [x1, #-4]"),
		(0xb89f_c020, "ldursw x0, [x1, #-4]"),
		(0xd503_3bbf, "dmb ish"),
		(0xd503_233f, "paciasp, a hint"),
		(0xd53b_2400, "mrs x0, rndr, which SwoleSim answers"),
	] {
		assert!(has(word), "{name}");
	}
	for (word, name) in [
		(0xb821_0020, "ldadd w1, w0, [x1]"),
		(0xc8a0_7c22, "cas x0, x2, [x1]"),
		(0x4820_7c22, "casp x0, x1, x2, x3, [x1]"),
		(0xb8bf_c020, "ldapr w0, [x1]"),
		(0x88df_7c20, "ldlar w0, [x1]"),
		(0x1ac2_4020, "crc32b w0, w1, w2"),
		(0x9ac2_3020, "pacga x0, x1, x2"),
		(0xdac0_1c20, "cnt x0, x1"),
		(0xd503_30ff, "sb"),
		(0x1ee2_2820, "fadd h0, h1, h2"),
		(0x1e7e_0020, "fjcvtzs w0, d1"),
		(0x0e42_1420, "fadd v0.4h, v1.4h, v2.4h"),
		(0x4e82_9420, "sdot v0.4s, v1.16b, v2.16b"),
		(0x6e82_8420, "sqrdmlah v0.4s, v1.4s, v2.4s"),
		(0x0e22_ec20, "fmlal v0.2s, v1.2h, v2.2h"),
		(0x4e28_4820, "aese v0.16b, v1.16b"),
		(0x0ee2_e020, "pmull v0.1q, v1.1d, v2.1d"),
		(0x5e02_4020, "sha256h q0, q1, v2.4s"),
		(0xce02_0020, "eor3 v0.16b, v1.16b, v2.16b, v0.16b"),
	] {
		assert!(!has(word), "{name}");
	}
}

/// Every opcode of scalar FP and Advanced SIMD, and a seeded sample of every other. The list and
/// `llvm-mc --disassemble --triple=aarch64 -mattr=+v8a,+fp-armv8,+neon` of LLVM 21.1.8 accept the
/// same of these words, but for those SwoleSim answers itself and those its decoder refuses. To
/// compare them again after a change, set `SWOLESIM_BASELINE` to a file for each word and verdict.
#[test]
fn matches_the_verdicts_compared_with_llvm() {
	let mut seed = 0x6261_7365_6c69_6e65u64;
	let mut random = || {
		seed = seed
			.wrapping_mul(0x5851_f42d_4c95_7f2d)
			.wrapping_add(0x1405_7b7e_f767_814f);
		(seed >> 32) as u32
	};
	let mut words: Vec<u32> = (0..256 * 2048).map(|n| (n % 256) << 24 | random() >> 8).collect();
	for top in [
		0x0e, 0x0f, 0x1e, 0x1f, 0x2e, 0x2f, 0x4e, 0x4f, 0x5e, 0x5f, 0x6e, 0x6f, 0x7e, 0x7f, 0x9e,
	] {
		words.extend((0..1 << 14).map(|opcode| top << 24 | opcode << 10 | random() >> 22));
	}
	let mut verdicts = Vec::with_capacity(words.len());
	let mut text = String::new();
	let out = std::env::var_os("SWOLESIM_BASELINE");
	for word in words {
		let decoded = decode_one(word, 0x1000, "baseline");
		let has = decoded.as_ref().is_ok_and(super::has);
		verdicts.push(u8::from(has));
		if out.is_some() {
			let kind = decoded.map_or("-".to_owned(), |i| format!("{:?}", i.kind));
			let kind = kind.split(' ').next().unwrap();
			writeln!(text, "{word:08x} {} {kind}", u8::from(has)).unwrap();
		}
	}
	if let Some(path) = out {
		std::fs::write(path, text).unwrap();
	}
	assert_eq!(
		blake3::hash(&verdicts).to_hex().as_str(),
		"6069f7e21701a01c0ed1ae50612906b0b3449dbe6144ce31a7f134ef953921bf",
		"{} accepted",
		verdicts.iter().filter(|&&has| has != 0).count()
	);
}
