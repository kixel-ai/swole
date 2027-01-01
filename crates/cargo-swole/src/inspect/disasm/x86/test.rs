use super::*;
use crate::inspect::{Elf, Step, landing, lcs, settle};

fn code(start: u64, bytes: &[u8]) -> Vec<Insn> {
	decode(bytes, start, &Rc::default()).unwrap()
}

#[test]
fn finds_the_edits_between_two_listings() {
	// push %rbp; mov %rsp,%rbp; [xor %eax,%eax;] add %eax,%ebx; ret
	let a = code(0x10, &[0x55, 0x48, 0x89, 0xe5, 0x01, 0xc3, 0xc3]);
	let b = code(0x20, &[0x55, 0x48, 0x89, 0xe5, 0x31, 0xc0, 0x01, 0xc3, 0xc3]);
	assert_eq!(
		lcs(&a, &b),
		[
			Step::Same(0, 0),
			Step::Same(1, 1),
			Step::Add(2),
			Step::Same(2, 3),
			Step::Same(3, 4)
		]
	);
	assert_eq!(lcs(&b, &a)[2], Step::Del(2));
	assert_eq!(lcs(&[], &a).len(), 4);
	assert!(lcs(&[], &[]).is_empty());
}

#[test]
fn aligns_a_branch_by_its_landing_even_when_it_grows() {
	let settled = |a: &[Insn], b: &[Insn]| settle(lcs(a, b), a, b);
	// jne ret; inc %rax; ret. The second build widens the jump and inserts a nop before ret.
	let base = code(0x10, &[0x75, 3, 0x48, 0xff, 0xc0, 0xc3]);
	let shifted = code(0x200, &[0x0f, 0x85, 4, 0, 0, 0, 0x48, 0xff, 0xc0, 0x90, 0xc3]);
	assert_eq!(base[0].branch_target, Some(0x15));
	assert_eq!(landing(&base, 0), Some(2));
	assert_eq!(landing(&shifted, 0), Some(3));
	assert_eq!(
		settled(&base, &shifted),
		[Step::Same(0, 0), Step::Same(1, 1), Step::Add(2), Step::Same(2, 3)]
	);
	let moved = code(0x10, &[0x75, 0, 0x48, 0xff, 0xc0, 0xc3]);
	assert_eq!(settled(&base, &moved)[0], Step::Retargeted(0, 0));

	// Two destinations start alike. Only where the jump lands tells them apart.
	let blocks = |offset| code(0x10, &[0x75, offset, 0x89, 0xc3, 0x01, 0xc1, 0x89, 0xc3, 0x29, 0xc1]);
	assert_eq!(settled(&blocks(0), &blocks(4))[0], Step::Retargeted(0, 0));
	assert_eq!(settled(&blocks(0), &blocks(0))[0], Step::Same(0, 0));
}

#[test]
fn compares_calls_and_rip_relative_memory_by_symbol() {
	let names = Rc::new([(0x1000, (16, Rc::from("a::grow"))), (0x2000, (32, Rc::from("data")))].into());
	let listing = |start, callee: &str, data: &str| {
		let names = Rc::new([(0x1000, (16, Rc::from(callee))), (0x2000, (32, Rc::from(data)))].into());
		let mut bytes = Vec::new();
		for (opcode, target) in [
			(&[0xe8][..], 0x1000),         // call
			(&[0x48, 0x8b, 0x05], 0x2010), // mov data+16(%rip),%rax
			(&[0xff, 0x15], 0x2000),       // call *data(%rip)
		] {
			bytes.extend_from_slice(opcode);
			let displacement = target - (start as i32 + bytes.len() as i32 + 4);
			bytes.extend_from_slice(&displacement.to_le_bytes());
		}
		decode(&bytes, start, &names).unwrap()
	};
	let a = listing(0x100, "a::grow", "data");
	let b = listing(0x3000, "a::grow", "data");
	assert_eq!(a[0].text, "call a::grow");
	assert!(a[1].text.contains("data+0x10(%rip),%rax"), "{}", a[1].text);
	assert!(a[2].text.contains("*data(%rip)"), "{}", a[2].text);
	assert_eq!(
		settle(lcs(&a, &b), &a, &b),
		[Step::Same(0, 0), Step::Same(1, 1), Step::Same(2, 2)]
	);
	let shifted_data = {
		let start = 0x100u64;
		let target = 0x2008u64;
		let displacement = (target as i64 - (start + 7) as i64) as i32;
		let mut bytes = vec![0x48, 0x8b, 0x05];
		bytes.extend(displacement.to_le_bytes());
		decode(&bytes, start, &names).unwrap()
	};
	assert_ne!(a[1].normal, shifted_data[0].normal);
	let other = listing(0x100, "b::sort", "other");
	for (before, after) in a.iter().zip(other) {
		assert_ne!(before.normal, after.normal);
	}
}

#[test]
fn names_the_plt_entry_before_the_jump() {
	// A mold stub with and without endbr64. Only the GOT slot has a symbol in a stripped file.
	let stub = [0x41, 0xbb, 1, 0, 0, 0, 0xff, 0x25, 0x1c, 0x13, 0, 0];
	let mut names = Names::from([(0x2a38, (0, Rc::from("getpid")))]);
	plt(&stub, 0x1710, &mut names);
	assert_eq!(&*names[&0x1710].1, "getpid@plt");
	let cet = [&[0xf3, 0x0f, 0x1e, 0xfa][..], &stub].concat();
	plt(&cet, 0x170c, &mut names);
	assert_eq!(&*names[&0x170c].1, "getpid@plt");
}

#[cfg(not(target_feature = "crt-static"))]
std::arch::global_asm!(
	r#".pushsection hot_code,"ax",@progbits"#,
	".globl swole_inspect_calls",
	".type swole_inspect_calls, @function",
	"swole_inspect_calls:",
	"call getpid@PLT",
	"call getppid@PLT",
	"call [rip + getuid@GOTPCREL]",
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
	assert_eq!(calls[0].text, "call getpid@plt");
	assert_eq!(calls[1].text, "call getppid@plt");
	assert_ne!(calls[0].normal, calls[1].normal);
	assert!(calls[2].text.contains("*getuid(%rip)"), "{}", calls[2].text);
}

#[test]
fn keeps_registers_and_immediates_that_look_like_addresses() {
	let names = Rc::new([(0x1000, (4, Rc::from("data")))].into());
	// cmpl $0x1000, data(%rip)
	let cmp = |immediate| decode(&[0x81, 0x3d, 0xf6, 0x0e, 0, 0, immediate, 0x10, 0, 0], 0x100, &names).unwrap();
	let a = cmp(0);
	assert!(a[0].text.contains("$0x1000,data(%rip)"), "{}", a[0].text);
	assert_ne!(a[0].normal, cmp(1)[0].normal);
	assert_eq!(a[0].branch_target, None);
	let load = |register, offset| code(0x10, &[0x48, 0x8b, register, offset, 0, 0, 0]);
	assert!(load(5, 1)[0].text.ends_with(" # 0x18"));
	assert_eq!(load(5, 0)[0].normal, load(5, 1)[0].normal);
	assert_ne!(load(5, 0)[0].normal, load(13, 0)[0].normal);
}

#[test]
fn refuses_missing_or_truncated_code() {
	let elf = Elf {
		code: [(0x100, vec![0x48, 0x89, 0xe5, 0xc3])].into(),
		..Elf::default()
	};
	assert_eq!(elf.decode(0x103, 1).unwrap()[0].text, "ret");
	for (start, size) in [(0xff, 1), (0x100, 0), (0x103, 2), (0x100, u64::MAX)] {
		assert!(elf.decode(start, size).is_err());
	}
	assert!(
		elf.decode(0x100, 2)
			.err()
			.unwrap()
			.contains("cannot decode x86_64 instruction at 0x100")
	);
}

#[test]
fn rejects_a_profile_in_the_middle_of_an_instruction() {
	use crate::inspect::Spot;
	use crate::profile::{Costs, Function, Instr};

	let elf = Elf {
		code: [(0x100, vec![0x48, 0x89, 0xe5, 0xc3])].into(),
		..Elf::default()
	};
	let mut costs = Costs::default();
	costs.0[0] = 1;
	costs.0[crate::profile::EVENTS.len()] = 1;
	let instr = Instr {
		costs,
		at: ("f.rs".into(), 1),
	};
	let spot = Spot {
		function: &Function {
			name: "f".into(),
			object: "bench".into(),
		},
		copy: 0,
		costs,
		instrs: [(0x101, &instr)].into(),
		symbol: Some((0x100, 4)),
	};
	assert!(
		elf.disassemble(&spot)
			.is_err_and(|e| e.contains("only 0 match the disassembly"))
	);
}
