use std::fmt::Write as _;

use super::Refusal;
use crate::aarch64::{decode_one, linux::SUPPORTED_HWCAP};

const BASELINE: u64 = libc::HWCAP_FP | libc::HWCAP_ASIMD;
const AES: u64 = libc::HWCAP_AES | libc::HWCAP_PMULL;
const SHA: u64 = libc::HWCAP_SHA1 | libc::HWCAP_SHA2;

fn check(word: u32, hwcap: u64) -> Result<(), Refusal> {
	// The decoder knows no form of some extensions, which refuses them as well.
	decode_one(word, 0x1000, "baseline").map_or(Err(Refusal::Unsupported), |i| super::check(&i, hwcap))
}

#[test]
fn has_the_baseline_and_no_unsupported_extension() {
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
		for hwcap in [BASELINE, SUPPORTED_HWCAP] {
			assert_eq!(check(word, hwcap), Ok(()), "{name}");
		}
	}
	for (word, name) in [
		(0x4821_7c22, "odd CASP Rs"),
		(0x0820_7c23, "odd CASP Rt"),
		(0x1ac2_4c20, "CRC32X without sf"),
		(0x9ac2_4020, "CRC32B with sf"),
		(0x4e83_a441, "smmla v1.4s,v2.16b,v3.16b"),
		(0x6e43_fc41, "bfdot v1.4s,v2.8h,v3.8h"),
		(0xd920_0820, "stg x0,[x1]"),
		(0xb8bf_c020, "ldapr w0, [x1]"),
		(0x88df_7c20, "ldlar w0, [x1]"),
		(0x9ac2_3020, "pacga x0, x1, x2"),
		(0xdac0_1c20, "cnt x0, x1"),
		(0xd503_30ff, "sb"),
		(0x1ee2_2820, "fadd h0, h1, h2"),
		(0x1e7e_0020, "fjcvtzs w0, d1"),
		(0x0e42_1420, "fadd v0.4h, v1.4h, v2.4h"),
		(0x0e22_ec20, "fmlal v0.2s, v1.2h, v2.2h"),
		(0xce62_c020, "sm3partw1 v0.4s, v1.4s, v2.4s"),
		(0xcec0_8420, "sm4e v0.4s, v1.4s"),
	] {
		// Whatever the host has, past what SwoleSim supports, allows none of them.
		for hwcap in [BASELINE, SUPPORTED_HWCAP, u64::MAX] {
			assert_eq!(check(word, hwcap), Err(Refusal::Unsupported), "{name}");
		}
	}
}

#[test]
fn has_each_extension_with_its_hwcap_alone() {
	for (bit, name, words) in [
		(
			libc::HWCAP_ATOMICS,
			"atomics",
			&[0xb821_0020, 0x4820_7c22, 0xc8a0_7c22, 0xf820_803f][..],
		),
		(libc::HWCAP_CRC32, "crc32", &[0x1ac2_4020, 0x9ac2_5c20]),
		(libc::HWCAP_ASIMDDP, "asimddp", &[0x4e82_9420, 0x6fa2_e820]),
		(libc::HWCAP_ASIMDRDM, "asimdrdm", &[0x6e82_8420, 0x7f72_f820]),
		(
			libc::HWCAP_SHA3,
			"sha3",
			&[0xce02_0020, 0xce22_0020, 0xce62_8c20, 0xce82_fc20],
		),
		(
			libc::HWCAP_SHA512,
			"sha512",
			&[0xce62_8020, 0xce62_8420, 0xce62_8820, 0xcec0_8020],
		),
		(
			libc::HWCAP_AES,
			"aes",
			&[0x4e28_4820, 0x4e28_5820, 0x4e28_6820, 0x4e28_7820][..],
		),
		(libc::HWCAP_PMULL, "pmull", &[0x0ee2_e020, 0x4ee2_e020]),
		(
			libc::HWCAP_SHA1,
			"sha1",
			&[
				0x5e02_0020,
				0x5e02_1020,
				0x5e02_2020,
				0x5e02_3020,
				0x5e28_0820,
				0x5e28_1820,
			],
		),
		(
			libc::HWCAP_SHA2,
			"sha2",
			&[0x5e02_4020, 0x5e02_5020, 0x5e02_6020, 0x5e28_2820],
		),
	] {
		for &word in words {
			assert_eq!(check(word, BASELINE | bit), Ok(()), "{word:#x}");
			for hwcap in [0, BASELINE, SUPPORTED_HWCAP & !bit, !bit] {
				let refusal = check(word, hwcap).unwrap_err();
				assert_eq!(refusal, Refusal::Missing(name), "{word:#x}");
				let text = refusal.to_string();
				assert!(text.contains(&format!("needs the CPU feature {name},")), "{text}");
			}
		}
	}
	// What each class leaves unallocated, or a later extension gives another size or opcode.
	for word in [
		0x0e28_4820, // aese of 8 bytes
		0x4e68_4820, // aese with size 1
		0x4e28_3820, // the opcodes around the AES ones
		0x4e28_8820,
		0x0ea2_e020, // pmull of words
		0x2ee2_e020, // pmull with U set
		0x5e02_7020, // the opcodes past the SHA ones
		0x5e28_3820,
		0x5e42_0020, // sha1c with size 1
		0x5e68_0820, // sha1h with size 1
		0x7e02_0020, // sha1c with U set
		0x5e02_8020, // sha1c with bit 15 set
	] {
		assert_eq!(check(word, SUPPORTED_HWCAP), Err(Refusal::Unsupported), "{word:#x}");
	}
}

/// Every FP/SIMD opcode, every two-source integer opcode, the atomic classes
/// (including both parities of each CASP register), and a seeded sample elsewhere.
/// SWOLESIM_BASELINE dumps each word and verdict for comparison with LLVM 21.1.8
/// llvm-mc --disassemble --triple=aarch64 -mattr=+v8a,+fp-armv8,+neon, adding
/// +aes, +sha2, +lse, +crc, +dotprod, +rdm, +sha2,+sha3, then all of them.
/// LLVM bundles SHA512 with SHA3. Linux can advertise each independently.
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
		0x0e, 0x0f, 0x1e, 0x1f, 0x2e, 0x2f, 0x4e, 0x4f, 0x5e, 0x5f, 0x6e, 0x6f, 0x7e, 0x7f, 0x9e, 0xce, 0x1a, 0x9a,
	] {
		words.extend((0..1 << 14).map(|opcode| top << 24 | opcode << 10 | random() >> 22));
	}
	for size in 0..4 {
		for order in 0..4 {
			for opcode in 0..16 {
				words.push(size << 30 | 0x3820_0022 | order << 22 | opcode << 12);
			}
			for rs in 0..32 {
				for rt in 0..32 {
					let regs = rs << 16 | 4 << 5 | rt;
					let cas = size << 30 | 0x0820_7c00 | (order >> 1) << 22 | (order & 1) << 15 | regs;
					words.push(cas | 1 << 23);
					if size < 2 {
						words.push(cas);
					}
				}
			}
		}
	}
	let guests = [
		0,
		AES,
		SHA,
		libc::HWCAP_ATOMICS,
		libc::HWCAP_CRC32,
		libc::HWCAP_ASIMDDP,
		libc::HWCAP_ASIMDRDM,
		SHA | libc::HWCAP_SHA3 | libc::HWCAP_SHA512,
		SUPPORTED_HWCAP,
	]
	.map(|extensions| BASELINE | extensions);
	let mut verdicts = guests.map(|_| Vec::with_capacity(words.len()));
	let mut text = String::new();
	let out = std::env::var_os("SWOLESIM_BASELINE");
	for word in words {
		let decoded = decode_one(word, 0x1000, "baseline");
		let has = guests.map(|hwcap| decoded.as_ref().is_ok_and(|i| super::check(i, hwcap).is_ok()));
		for (verdicts, has) in verdicts.iter_mut().zip(has) {
			verdicts.push(u8::from(has));
		}
		if out.is_some() {
			let kind = decoded.map_or("-".to_owned(), |i| format!("{:?}", i.kind));
			let kind = kind.split(' ').next().unwrap();
			let has = has.map(|has| if has { '1' } else { '0' });
			writeln!(text, "{word:08x} {} {kind}", String::from_iter(has)).unwrap();
		}
	}
	if let Some(path) = out {
		std::fs::write(path, text).unwrap();
	}
	let accepted = verdicts.each_ref().map(|v| v.iter().filter(|&&has| has != 0).count());
	assert_eq!(
		verdicts.map(|verdicts| blake3::hash(&verdicts).to_hex().to_string()),
		[
			"45ef8dd3347a44e81d8447aa294fd9cc51d5dbf15210746b4677aa5c4a086251",
			"6ec49674da35dcc532b9c18d08f9c511d6d47ff92b87dfedb81a28584c69d467",
			"f19595e4a83f1d3b3149dd2e90f3cfc14ea9c6352ee84d8ab49eb564ecda7f65",
			"22b4d6a8ddcbf3c3b1b9161f30b277c875a0d267fd4e26edadf0136c784475b9",
			"c279091409036acbb0543ec3958fdadcfee2d35e3d1fbc5c7f133a307bc9a02c",
			"18775d5bc1a0c88e41ecbe00a84303de9dd927a344b482210b74f5837fc7daf4",
			"cc255519ad05fe9317dcc918accdc04e308ddc182c9cd1eba68f72310cf08031",
			"af660283e02abe7b42146b13221b0b11cd78d08a415c87399d8195ae73b3656d",
			"4bf3bf726ca12cc26fe7d2c5256b22aed472252f40e83a7a24ee355993d596da"
		],
		"{accepted:?} accepted"
	);
}
