use std::fmt::Write as _;

use super::{CryptoFeature, Refusal};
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
		(0xce02_0020, "eor3 v0.16b, v1.16b, v2.16b, v0.16b"),
		(0xce62_8020, "sha512h q0, q1, v2.2d"),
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
fn has_each_cryptographic_extension_with_its_hwcap_alone() {
	for (feature, bit, name, words) in [
		(
			CryptoFeature::Aes,
			libc::HWCAP_AES,
			"aes",
			&[0x4e28_4820, 0x4e28_5820, 0x4e28_6820, 0x4e28_7820][..],
		),
		(
			CryptoFeature::Pmull,
			libc::HWCAP_PMULL,
			"pmull",
			&[0x0ee2_e020, 0x4ee2_e020],
		),
		(
			CryptoFeature::Sha1,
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
			CryptoFeature::Sha2,
			libc::HWCAP_SHA2,
			"sha2",
			&[0x5e02_4020, 0x5e02_5020, 0x5e02_6020, 0x5e28_2820],
		),
	] {
		for &word in words {
			assert_eq!(check(word, BASELINE | bit), Ok(()), "{word:#x}");
			for hwcap in [0, BASELINE, SUPPORTED_HWCAP & !bit, !bit] {
				let refusal = check(word, hwcap).unwrap_err();
				assert_eq!(refusal, Refusal::Missing(feature), "{word:#x}");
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

/// Every opcode of scalar FP and Advanced SIMD, and a seeded sample of every other, for a guest with
/// no cryptographic extension, with each pair LLVM enables together, and with all of them. The list
/// and `llvm-mc --disassemble --triple=aarch64 -mattr=+v8a,+fp-armv8,+neon` of LLVM 21.1.8, with
/// `+aes` and `+sha2` as the guest has them, accept the same of these words, but for those SwoleSim
/// answers itself and those its decoder refuses. To compare them again after a change, set
/// `SWOLESIM_BASELINE` to a file for each word and its verdict for each guest.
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
	let guests = [BASELINE, BASELINE | AES, BASELINE | SHA, SUPPORTED_HWCAP];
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
			"6069f7e21701a01c0ed1ae50612906b0b3449dbe6144ce31a7f134ef953921bf",
			"f9d42376e5b0b54e96a76ff44dbed362e38b613cf4cc8664c43eff884cb7b461",
			"47fb303250e9cad22bd1cc2e795c1eb55d155bfb06c0d9f4e78000af72595879",
			"3355483dd089ee3a25893fc7ab686ee7349fd7cd65470e386049394578021ab9",
		],
		"{accepted:?} accepted"
	);
}
