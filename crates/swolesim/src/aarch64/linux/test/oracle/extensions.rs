//! Optional instructions shared by the trap and retired-instruction oracles.
use super::*;

pub(super) fn supported(bit: u64, name: &str) -> bool {
	if aarch64::linux::auxv().hwcap & bit != 0 {
		return true;
	}
	eprintln!("skipping {name}: the host lacks it");
	false
}

pub(super) const CRC: [(&str, u32); 8] = [
	("crc32b", 0x1ac0_4000),
	("crc32h", 0x1ac0_4400),
	("crc32w", 0x1ac0_4800),
	("crc32x", 0x9ac0_4c00),
	("crc32cb", 0x1ac0_5000),
	("crc32ch", 0x1ac0_5400),
	("crc32cw", 0x1ac0_5800),
	("crc32cx", 0x9ac0_5c00),
];

#[test]
fn crc_differential() {
	if !supported(libc::HWCAP_CRC32, "crc32") {
		return;
	}
	isolated(|| {
		let (mut d, mut s) = machine();
		for (name, op) in CRC {
			for [rd, rn, rm] in [[28, 30, 0], [30, 0, 28], [0, 28, 30], [30, 30, 30], [31, 28, 28]] {
				let word = op | rd | rn << 5 | rm << 16;
				let trap = compare(&mut d, &mut s, name, &[word, BRK]);
				assert_eq!(trap.signal, libc::SIGTRAP, "{word:#x}");
			}
		}
	});
}

/// Supply the expected byte width independently of the decoder. Exercise every
/// ordering at every width, including a discarded result (the ST aliases).
pub(super) fn atomics(mut run: impl FnMut(&str, u32, u32)) {
	if !supported(libc::HWCAP_ATOMICS, "LSE") {
		return;
	}
	for size in 0..4 {
		for order in 0..4 {
			let cas = size << 30 | 0x0820_7c00 | (order >> 1) << 22 | (order & 1) << 15;
			run("cas", cas | 1 << 23, 1 << size);
			if size < 2 {
				run("casp", cas, 8 << size);
			}
			for (op, name) in [
				"ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin", "swp",
			]
			.into_iter()
			.enumerate()
			{
				let word = size << 30 | 0x3820_0000 | order << 22 | (op as u32) << 12;
				run(name, word, 1 << size);
				run(name, word | 31, 1 << size);
			}
		}
	}
}

#[test]
fn lse_differential() {
	isolated(|| {
		let (mut d, mut s) = machine();
		atomics(|name, op, width| {
			// The first CAS misses and loads memory into Rs. The second
			// matches and writes Rt, including the implicit second word.
			let word = op | 28 << 16 | 1 << 5 | 30;
			let label = format!("{name} {word:#x}");
			// str q0,[x1] distinguishes both halves of 32- and 64-bit pairs.
			let trap = compare(&mut d, &mut s, &label, &[0x3d80_0020, word, word, BRK]);
			assert_eq!(trap.signal, libc::SIGTRAP, "{label}");
			let i = aarch64::decode_one(word, PC, name).unwrap();
			assert_eq!(u32::from(i.memory_size), width, "{label}");
		});
	});
}

#[test]
fn atomic_aliases_and_fault_undo() {
	if !supported(libc::HWCAP_ATOMICS, "LSE") {
		return;
	}
	isolated(|| {
		let (mut d, mut s) = machine();
		// Include x0/x1 and x2/x3 (first scratch candidates), pairs
		// with xzr, and bases aliasing either half of a pair.
		for [rs, rt, rn] in [
			[28, 30, 0],
			[30, 28, 1],
			[0, 2, 28],
			[2, 0, 30],
			[28, 28, 30],
			[30, 30, 28],
			[28, 2, 29],
			[28, 30, 30],
			[30, 28, 28],
		] {
			for op in [0x0860_fc00, 0x4860_fc00, 0xc8e0_fc00, 0xf8e0_0000, 0xb8e0_8000] {
				let word = op | rs << 16 | rn << 5 | rt;
				let label = format!("{word:#x}");
				// str q0,[x1]; mov Rn,x1. The base may be overwritten.
				let trap = compare(&mut d, &mut s, &label, &[0x3d80_0020, 0xaa01_03e0 | rn, word, BRK]);
				assert_eq!(trap.signal, libc::SIGTRAP, "{label}");
				// mov Rn,x2 (zero) so the fault captures all the displaced registers.
				let trap = compare(&mut d, &mut s, &label, &[0xaa02_03e0 | rn, word, BRK]);
				assert_eq!((trap.signal, trap.pc, trap.addr), (libc::SIGSEGV, PC + 4, 0), "{label}");
			}
		}
	});
}

#[test]
fn atomics_trace_one_write_at_the_original_base() {
	if !supported(libc::HWCAP_ATOMICS, "LSE") {
		return;
	}
	isolated(|| {
		let (mut d, mut s) = machine();
		// mov x28,x1; casp x2,x3,x4,x5,[x28] (miss then hit);
		// mov x30,x1; ldadd x2,x30,[x30]; ret x9.
		let words = [
			0xaa1e_03e9,
			0xaa01_03fc,
			0x4822_7f84,
			0x4822_7f84,
			0xaa01_03fe,
			0xf822_03de,
			0xd65f_0120,
		];
		d.copy_to_guest(PC, &bytes(&words)).unwrap();
		protect(&mut d, RX);
		measure(&mut d, &mut s, words.len());
		// Each atomic starts a block. Its first event records the address.
		assert_eq!([s.trace[2], s.trace[4], s.trace[6]], [BSS; 3]);
		let writes: Vec<_> = d
			.jit
			.events
			.iter()
			.filter_map(|e| match e.kind {
				crate::trace::Kind::Write(size) => Some(size),
				_ => None,
			})
			.collect();
		assert_eq!(writes, [16, 16, 8]);
		let counts = costs(&mut d, &mut s).events;
		assert_eq!([IR, DR, DW].map(|i| counts[i]), [7, 0, 3]);
	});
}
