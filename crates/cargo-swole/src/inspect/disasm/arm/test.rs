use super::*;
use crate::inspect::{Elf, Step, landing, lcs, settle};

const RET: u32 = 0xd65f_03c0;
const NOP: u32 = 0xd503_201f;

fn bytes(words: &[u32]) -> Vec<u8> {
	words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn listed(start: u64, words: &[u32], names: &Names) -> Vec<Insn> {
	decode(&bytes(words), start, &Rc::new(names.clone())).unwrap()
}

fn code(start: u64, words: &[u32]) -> Vec<Insn> {
	listed(start, words, &Names::default())
}

fn texts(insns: &[Insn]) -> Vec<&str> {
	insns.iter().map(|insn| insn.text.as_str()).collect()
}

/// `adrp xN, page`, from an instruction at `at`.
fn adrp(register: u32, at: u64, to: u64) -> u32 {
	let pages = ((to >> 12) as i64 - (at >> 12) as i64) as u32;
	0x9000_0000 | register | (pages & 3) << 29 | (pages >> 2 & 0x7_ffff) << 5
}

/// `add xD, xN, #low`.
fn add(to: u32, from: u32, low: u64) -> u32 {
	0x9100_0000 | to | from << 5 | (low as u32 & 0xfff) << 10
}

/// `ldr xD, [xN, #low]`.
fn ldr(to: u32, from: u32, low: u64) -> u32 {
	0xf940_0000 | to | from << 5 | ((low as u32 / 8) & 0xfff) << 10
}

fn branch(opcode: u32, at: u64, to: u64) -> u32 {
	opcode | ((to as i64 - at as i64) / 4) as u32 & 0x03ff_ffff
}

fn names(of: &[(u64, u64, &str)]) -> Names {
	of.iter()
		.map(|&(at, size, name)| (at, (size, Rc::from(name))))
		.collect()
}

#[test]
fn spells_every_kind_of_address() {
	let names = names(&[(0x1000, 16, "a::grow"), (0x5010, 32, "data")]);
	let words = [
		branch(0x9400_0000, 0x100, 0x1000), // bl a::grow
		branch(0x1400_0000, 0x104, 0x1008), // b into a::grow
		0x5400_0040,                        // b.eq .+8
		0xb5ff_ffe0,                        // cbnz x0, .-4
		0x3618_0040,                        // tbz w0, #3, .+8
		0x1000_0048,                        // adr x8, .+8
		0x5800_0040,                        // ldr x0, .+8
		adrp(8, 0x11c, 0x5000),
		ldr(9, 8, 0x18),
		add(9, 9, 16),
		0xd503_245f,
		0x0000_0000,
		0x04a0_0001, // add z1.s, z0.s, z0.s
		0xffff_ffff,
		RET,
	];
	assert_eq!(
		texts(&listed(0x100, &words, &names)),
		[
			"bl a::grow",
			"b a::grow+0x8",
			"b.eq 0x110",
			"cbnz x0, 0x108",
			"tbz w0, #0x3, 0x118",
			"adr x8, 0x11c",
			"ldr x0, 0x120",
			"adrp x8, 0x5000",
			"ldr x9, [x8, #0x18] // data+0x8",
			"add x9, x9, #0x10",
			"bti c",
			"udf #0x0",
			".inst 0x04a00001",
			".inst 0xffffffff",
			"ret",
		]
	);
}

#[test]
fn a_moved_function_and_its_data_compare_equal() {
	let listing = |start: u64, grow: u64, data: u64, symbols: [&str; 2]| {
		let names = names(&[(grow, 16, symbols[0]), (data, 64, symbols[1])]);
		listed(
			start,
			&[
				adrp(8, start, data + 16),
				add(0, 8, (data + 16) & 0xfff),
				ldr(1, 8, (data + 24) & 0xfff),
				branch(0x9400_0000, start + 12, grow),
				RET,
			],
			&names,
		)
	};
	let a = listing(0x1100, 0x2000, 0x8010, ["a::grow", "data"]);
	let b = listing(0x4_3200, 0x9_0000, 0x12_3a40, ["a::grow", "data"]);
	assert_ne!(a[1].text, b[0].text);
	let same: Vec<Step> = (0..5).map(|i| Step::Same(i, i)).collect();
	assert_eq!(settle(lcs(&a, &b), &a, &b), same);
	let other = listing(0x1100, 0x2000, 0x8010, ["b::sort", "other"]);
	for i in 1..4 {
		assert_ne!(a[i].normal, other[i].normal, "{}", a[i].text);
	}
	// Another field of the same symbol is another operand.
	let field = |offset| {
		let names = names(&[(0x8010, 64, "data")]);
		listed(0x1100, &[adrp(8, 0x1100, 0x8000), ldr(1, 8, offset)], &names)
	};
	assert_ne!(field(0x18)[1].normal, field(0x20)[1].normal);
	// An offset no page is behind is the instruction's own.
	assert_ne!(
		code(0, &[ldr(1, 8, 0x18)])[0].normal,
		code(0, &[ldr(1, 8, 0x20)])[0].normal
	);
}

/// A page is known only where every path there carries it.
#[test]
fn follows_a_page_along_every_path() {
	let names = names(&[(0x5000, 0x1000, "data"), (0x7000, 0x1000, "other")]);
	let named = |words: &[u32], i: usize| listed(0x1000, words, &names)[i].text.contains("// data");
	let page = adrp(19, 0x1000, 0x5000);
	// Hoisted out of a loop, whose back edge and calls keep a callee-saved register.
	let hoisted = [
		page,
		ldr(0, 19, 8),
		branch(0x9400_0000, 0x1008, 0x9000),
		0xb5ff_ffc0,
		RET,
	];
	assert!(named(&hoisted, 1));
	// A call clobbers x8.
	let clobbered = [
		adrp(8, 0x1000, 0x5000),
		branch(0x9400_0000, 0x1004, 0x9000),
		ldr(0, 8, 8),
	];
	assert!(!named(&clobbered, 2));
	// So does a write, and a base written back.
	assert!(!named(&[page, 0xaa01_03f3, ldr(0, 19, 8)], 2)); // mov x19, x1
	assert!(!named(&[page, 0xf840_8e60, ldr(0, 19, 8)], 2)); // ldr x0, [x19, #8]!
	// A branch skips the second page: cbz x0, .+8.
	let join = |second| [page, 0xb400_0040, adrp(19, 0x1008, second), ldr(0, 19, 8), RET];
	assert!(named(&join(0x5000), 3));
	assert!(!named(&join(0x7000), 3) && !listed(0x1000, &join(0x7000), &names)[3].text.contains("other"));
	// The loop's own later write reaches its head: cbnz x0, .-8.
	let rewritten = [page, ldr(0, 19, 8), adrp(19, 0x1008, 0x7000), 0xb5ff_ffc0, RET];
	assert!(!named(&rewritten, 1));
	// Only a jump table leads past `br x1`.
	assert!(!named(&[page, 0xd61f_0020, ldr(0, 19, 8)], 2));
}

/// Scales each access by its size, a vector's included.
#[test]
fn scales_offsets_by_the_access() {
	let names = names(&[(0x5000, 0x1_0000, "data")]);
	for (word, offset) in [
		(0x3940_0400, 1), // ldrb w0, [x0, #1]
		(0x7940_0400, 2),
		(0xb940_0400, 4),
		(0xf940_0400, 8),
		(0xf980_0400, 8),  // prfm pldl1keep, [x0, #8]
		(0x3d40_0400, 1),  // ldr b0
		(0xfd40_0400, 8),  // ldr d0
		(0x3dc0_0400, 16), // ldr q0
		(0x3d80_0400, 16), // str q0
		(0x9100_0400, 1),
	] {
		let text = &listed(0x1000, &[adrp(0, 0x1000, 0x5000), word], &names)[1].text;
		assert!(text.ends_with(&format!("// data+{offset:#x}")), "{text}");
	}
}

/// Every path a random function takes agrees with a page tracked by running it.
#[test]
fn references_hold_on_every_path_a_random_function_runs() {
	let mut seed = 0x5eed_u64;
	let mut next = |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	};
	let mut known = 0;
	for _ in 0..2000 {
		let len = 4 + next(12) as usize;
		let start = 0x1000;
		let words: Vec<u32> = (0..len as u64)
			.map(|i| {
				let at = start + 4 * i;
				let register = [0, 8, 19][next(3) as usize];
				let to = start + 4 * next(len as u64);
				match next(7) {
					0 | 1 => adrp(register, at, 0x5000 + 0x1000 * next(2)),
					2 | 3 => ldr(1, register, 8),
					4 => 0xaa01_03e0 | register,                                               // mov xN, x1
					5 => 0xb500_0002 | (((to as i64 - at as i64) / 4) as u32 & 0x7_ffff) << 5, // cbnz x2
					_ => branch(0x9400_0000, at, 0x9000),
				}
			})
			.chain([RET])
			.collect();
		let function = Function {
			range: start..start + 4 * words.len() as u64,
			code: words
				.iter()
				.enumerate()
				.map(|(i, &word)| (word, one(word, start + 4 * i as u64)))
				.collect(),
		};
		let references = function.references();
		for _ in 0..20 {
			let mut held: Pages = Default::default();
			let mut i = 0;
			for _ in 0..40 {
				let (word, found) = &function.code[i];
				let word = *word;
				let register = (word & 31) as usize;
				match found.as_ref().unwrap().kind {
					Kind::Adr { target, .. } => held[register] = Some(target),
					Kind::Alu => held[register] = None,
					Kind::Branch { .. } => held[..19].fill(None),
					Kind::CompareBranch { target, .. } => {
						if next(2) == 0 {
							i = function.at(target).unwrap();
							continue;
						}
					}
					Kind::IntegerLoadStore => {
						if let Some(address) = references[i].address {
							known += 1;
							assert_eq!(held[(word >> 5 & 31) as usize], Some(address - 8), "{words:x?} at {i}");
						}
						held[1] = None;
					}
					_ => break,
				}
				i += 1;
			}
		}
	}
	assert!(known > 1000, "{known}");
}

#[test]
fn aligns_a_branch_by_its_landing() {
	let settled = |a: &[Insn], b: &[Insn]| settle(lcs(a, b), a, b);
	// b.ne ret; add x0, x0, #1; ret. The second build adds a nop before the ret.
	let base = code(0x10, &[0x5400_0041, add(0, 0, 1), RET]);
	let shifted = code(0x200, &[0x5400_0061, add(0, 0, 1), NOP, RET]);
	assert_eq!(base[0].branch_target, Some(0x18));
	assert_eq!((landing(&base, 0), landing(&shifted, 0)), (Some(2), Some(3)));
	assert_eq!(
		settled(&base, &shifted),
		[Step::Same(0, 0), Step::Same(1, 1), Step::Add(2), Step::Same(2, 3)]
	);
	let moved = code(0x10, &[0x5400_0021, add(0, 0, 1), RET]);
	assert_eq!(settled(&base, &moved)[0], Step::Retargeted(0, 0));
}

#[test]
fn names_the_plt_entry_before_the_jump() {
	let stub = |at| {
		[
			adrp(16, at, 0x2_0000),
			ldr(17, 16, 0x18),
			add(16, 16, 0x18),
			0xd61f_0220,
		]
	};
	let mut found = names(&[(0x2_0018, 0, "getpid")]);
	plt(&bytes(&stub(0x1710)), 0x1710, &mut found);
	assert_eq!(&*found[&0x1710].1, "getpid@plt");
	let marked = [&[BTI_C][..], &stub(0x1804)].concat();
	plt(&bytes(&marked), 0x1800, &mut found);
	assert_eq!(&*found[&0x1800].1, "getpid@plt");
	assert!(!found.contains_key(&0x1804));
}

#[cfg(not(target_feature = "crt-static"))]
std::arch::global_asm!(
	r#".pushsection hot_code,"ax",@progbits"#,
	".balign 4",
	".globl swole_inspect_calls",
	".type swole_inspect_calls, @function",
	"swole_inspect_calls:",
	"bl getpid",
	"bl getppid",
	"adrp x8, :got:getuid",
	"ldr x8, [x8, :got_lo12:getuid]",
	"blr x8",
	"ret",
	".size swole_inspect_calls, . - swole_inspect_calls",
	".popsection",
);

#[cfg(not(target_feature = "crt-static"))]
#[test]
fn tells_imports_apart_in_a_custom_code_section() {
	unsafe extern "C" {
		fn swole_inspect_calls();
	}
	std::hint::black_box(swole_inspect_calls as *const ());
	let elf = Elf::load(&std::env::current_exe().unwrap()).unwrap();
	let &(start, size, _) = elf
		.table
		.entries
		.iter()
		.find(|(_, _, name)| &**name == "swole_inspect_calls")
		.unwrap();
	let calls = elf.decode(start, size).unwrap();
	assert_eq!(calls[0].text, "bl getpid@plt");
	assert_eq!(calls[1].text, "bl getppid@plt");
	assert_ne!(calls[0].normal, calls[1].normal);
	assert!(calls[3].text.ends_with("// getuid"), "{}", calls[3].text);
}

#[test]
fn refuses_missing_or_truncated_code() {
	let elf = Elf {
		code: [(0x100, bytes(&[NOP, RET]))].into(),
		..Elf::default()
	};
	assert_eq!(elf.decode(0x104, 4).unwrap()[0].text, "ret");
	for (start, size) in [
		(0xff, 4),
		(0x100, 0),
		(0x104, 8),
		(0x100, 6),
		(0x102, 4),
		(0x100, u64::MAX),
	] {
		assert!(elf.decode(start, size).is_err(), "{start:#x} {size}");
	}
}
