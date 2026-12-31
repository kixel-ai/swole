use super::Mem;
use super::ReturnKind::{self, *};
use iced_x86::{Code, Decoder, DecoderOptions, Encoder, Instruction, Mnemonic, Register};
use libc::{PROT_READ, PROT_WRITE};

fn classify(code: &[u8], instrs: u32) -> ReturnKind {
	let addr = code.as_ptr() as u64;
	let mut mem = Mem::default();
	mem.insert(addr, addr + code.len() as u64, PROT_READ, None);
	ReturnKind::classify(&mem, addr, instrs)
}

fn count_instructions(code: &[u8]) -> u32 {
	let mut decoder = Decoder::with_ip(64, code, code.as_ptr() as u64, DecoderOptions::NONE);
	let mut count = 0;
	while decoder.can_decode() {
		let instruction = decoder.decode();
		if instruction.is_invalid() {
			break;
		}
		count += 1;
		if instruction.mnemonic() == Mnemonic::Ret {
			break;
		}
	}
	count
}

#[test]
fn empty_returns_allow_frames_and_padding() {
	assert_eq!(classify(&[0xc3], 1), Empty);
	assert_eq!(classify(&[0xf3, 0x0f, 0x1e, 0xfa, 0xc3], 2), Empty); // endbr64
	assert_eq!(classify(&[0x55, 0x48, 0x89, 0xe5, 0x5d, 0xc3], 4), Empty); // push/mov/pop
	assert_eq!(classify(&[0x55, 0x48, 0x89, 0xe5, 0x66, 0x90, 0xc9, 0xc3], 5), Empty); // nop/leave
}

#[test]
fn constant_returns_include_register_copies_and_addresses() {
	assert_eq!(classify(&[0xb8, 42, 0, 0, 0, 0xc3], 2), Constant); // mov eax,42
	assert_eq!(classify(&[0x31, 0xc0, 0xc3], 2), Constant); // xor eax,eax
	assert_eq!(classify(&[0x31, 0xc0, 0x89, 0xc2, 0xc3], 3), Constant); // then mov edx,eax
	assert_eq!(classify(&[0xc5, 0xf9, 0xef, 0xc0, 0xc3], 2), Constant); // vpxor xmm0,xmm0,xmm0
	let mut encoder = Encoder::new(64);
	encoder
		.encode(
			&Instruction::with3(Code::EVEX_Vpxord_zmm_k1z_zmm_zmmm512b32, Register::ZMM0, Register::ZMM0, Register::ZMM0)
				.unwrap(),
			0,
		)
		.unwrap();
	let mut zmm = encoder.take_buffer();
	zmm.push(0xc3);
	assert_eq!(classify(&zmm, 2), Constant); // vpxord zmm0,zmm0,zmm0
	// lea rax,[rip]; mov edx,1; ret
	assert_eq!(
		classify(&[0x48, 0x8d, 5, 0, 0, 0, 0, 0xba, 1, 0, 0, 0, 0xc3], 3),
		Constant
	);
}

#[test]
fn arguments_stores_and_uncertain_decodes_are_work() {
	assert_eq!(classify(&[0x48, 0x89, 0xf8, 0xc3], 2), Work); // mov rax,rdi
	assert_eq!(classify(&[0x48, 0x8b, 0x07, 0xc3], 2), Work); // mov rax,[rdi]
	assert_eq!(classify(&[0x48, 0xc7, 0x07, 0, 0, 0, 0, 0xc3], 2), Work); // mov qword [rdi],0
	assert_eq!(classify(&[0x40, 0xb7, 1, 0x48, 0x89, 0xf8, 0xc3], 3), Work); // dil leaves upper rdi live
	assert_eq!(classify(&[0x30, 0xe0, 0xc3], 2), Work); // xor al,ah
	assert_eq!(classify(&[0x31, 0xc0], 2), Work); // missing return
	assert_eq!(classify(&[0xb8, 42], 2), Work); // truncated immediate
}

#[test]
fn rip_loads_depend_on_live_permissions_across_the_entire_operand() {
	// movsd xmm0,[rip+1]; ret; eight bytes of data
	let code: [u8; 17] = [0xf2, 0x0f, 0x10, 5, 1, 0, 0, 0, 0xc3, 0, 0, 0, 0, 0, 0, 0, 0];
	let addr = code.as_ptr() as u64;
	let end = addr + code.len() as u64;
	let mut mem = Mem::default();
	mem.insert(addr, end - 1, PROT_READ, None);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
	mem.insert(end - 1, end, PROT_READ, None);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Constant);
	mem.protect(end - 1, end, PROT_READ | PROT_WRITE);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
	mem.protect(addr + 9, end, PROT_READ);
	mem.protect(addr + 8, addr + 9, libc::PROT_NONE);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
}

#[test]
fn segment_prefixed_rip_loads_are_argument_dependent() {
	// mov rax, fs:[rip+1]; ret. FS is a thread-local base, so the nominal RIP
	// address cannot establish that this load is a read-only constant.
	assert_eq!(classify(&[0x64, 0x48, 0x8b, 0x05, 1, 0, 0, 0, 0xc3], 2), Work);
}

#[test]
fn seeded_leaf_corpus_never_panics_and_rejects_unknown_effects() {
	let mut seed = 0x424f_4459_5f46_555a_u64;
	for n in 0..512 {
		seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
		let mut bytes = Vec::with_capacity(32);
		// A valid leaf's prefix is generated from a small instruction alphabet. The final RET
		// keeps the instruction count explicit, while random immediate bits exercise decoder
		// aliases and partial-width writes.
		let mut effectful = false;
		for k in 0..(seed as usize % 5) {
			let value = seed.rotate_left(k as u32) as u32;
			match (value as usize + k) % 7 {
				0 => bytes.extend([0x31, 0xc0]), // xor eax,eax
				1 => {
					bytes.push(0xb8);
					bytes.extend(value.to_le_bytes());
				}
				2 => {
					effectful = true;
					bytes.extend([0x48, 0x89, 0xf8]); // argument-dependent
				}
				3 => {
					effectful = true;
					bytes.extend([0x48, 0x8b, 0x07]); // argument-dependent load
				}
				4 => {
					effectful = true;
					bytes.extend([0x48, 0x89, 0x07]); // side-effecting store
				}
				5 => {
					bytes.extend([0x40, 0xb7, value as u8]); // high-byte partial write
				}
				_ => bytes.extend([0x90]),
			}
		}
		bytes.push(0xc3);
		let result = classify(&bytes, count_instructions(&bytes));
		if effectful {
			assert_eq!(result, Work, "effectful leaf {n} was classified {result:?}");
		} else {
			assert!(
				matches!(result, Empty | Constant),
				"pure leaf {n} was classified {result:?}"
			);
		}
	}
}

#[test]
fn classifier_refuses_random_truncations_without_reading_past_the_mapping() {
	let mut seed = 0x5452_554e_435f_4241u64;
	for n in 0..256 {
		seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(11);
		let len = (seed as usize % 32).max(1);
		let mut bytes = vec![0u8; len];
		for byte in &mut bytes {
			seed ^= seed << 7;
			seed ^= seed >> 9;
			*byte = seed as u8;
		}
		bytes.push(0xc3);
		let result = classify(&bytes, count_instructions(&bytes));
		assert!(
			matches!(result, Empty | Constant | Work),
			"unexpected result {result:?} at {n}"
		);
	}
}
