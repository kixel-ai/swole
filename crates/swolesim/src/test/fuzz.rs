//! Seeded, dependency-free coverage for the x86-64 decoder and translator boundary.
//!
//! This is deliberately a test module rather than a runtime fuzzer.  A fixed stream is quick
//! enough for the normal test suite, and the two environment variables make a reproducer or a
//! longer soak run possible without changing the test binary.

use std::arch::asm;
use std::panic::{catch_unwind, AssertUnwindSafe};

use iced_x86::{Code, CodeSize, CpuidFeature, Decoder, DecoderOptions, Encoder, EncodingKind, Instruction, InstructionInfoFactory, MemoryOperand, Register};
use libc::{PROT_EXEC, PROT_READ, PROT_WRITE};
use memmap2::MmapMut;

use super::*;
use crate::jit::{has_effective_operand_size_16, plan_with_features, plan_with_features_and_prefix, Jit, Planned};
use crate::mem::Mem;
use crate::trace::Kind;
use super::oracle;

const DEFAULT_SEED: u64 = 0x5357_4f4c_4553_494d;
pub(super) const DEFAULT_ITERS: usize = 256;
const RIP: u64 = 0x1000;

#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
	fn new(seed: u64) -> Self {
		Self(seed)
	}

	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	fn range(&mut self, end: usize) -> usize {
		assert!(end != 0);
		(self.next() as usize) % end
	}

	fn byte(&mut self) -> u8 {
		self.next() as u8
	}
}

fn config() -> (u64, usize) {
	let seed = std::env::var("SWOLESIM_FUZZ_SEED")
		.map(|value| value.parse().expect("SWOLESIM_FUZZ_SEED must be an integer"))
		.unwrap_or(DEFAULT_SEED);
	let iters = std::env::var("SWOLESIM_FUZZ_ITERS")
		.map(|value| value.parse().expect("SWOLESIM_FUZZ_ITERS must be an integer"))
		.unwrap_or(DEFAULT_ITERS);
	assert!(iters != 0, "SWOLESIM_FUZZ_ITERS must be greater than zero");
	(seed, iters)
}

fn decode(bytes: &[u8], rip: u64) -> Vec<Instruction> {
	let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
	let mut result = Vec::new();
	while decoder.can_decode() {
		let instruction = decoder.decode();
		if instruction.is_invalid() {
			break;
		}
		result.push(instruction);
	}
	result
}

fn classify(bytes: &[u8]) -> ReturnKind {
	let mut map = MmapMut::map_anon(4096).expect("map classifier corpus");
	map[..bytes.len()].copy_from_slice(bytes);
	let start = map.as_ptr() as u64;
	let mut mem = Mem::default();
	mem.insert(start, start + bytes.len() as u64, PROT_READ | PROT_WRITE | PROT_EXEC, None);
	let instrs = decode(bytes, start).len() as u32;
	ReturnKind::classify(&mem, start, instrs)
}

fn random_bytes(rng: &mut Rng) -> Vec<u8> {
	let len = 1 + rng.range(96);
	let mut bytes = (0..len).map(|_| rng.byte()).collect::<Vec<_>>();
	match rng.range(8) {
		0 => bytes[0] = 0xf0, // LOCK
		1 => bytes[0] = 0x40 | rng.byte() & 0x0f, // REX
		2 => {
			bytes[0] = 0xc4;
			if len > 1 {
				bytes[1] = rng.byte();
			}
			if len > 2 {
				bytes[2] = rng.byte();
			}
		}
		3 => {
			bytes[0] = 0xc5;
			if len > 1 {
				bytes[1] = rng.byte();
			}
		}
		4 => {
			bytes[0] = 0x62;
			if len > 1 {
				bytes[1] = rng.byte();
			}
			if len > 2 {
				bytes[2] = rng.byte();
			}
			if len > 3 {
				bytes[3] = rng.byte();
			}
		}
		5 => {
			bytes[0] = 0x67; // 32-bit address-size mutations
			if len > 1 {
				bytes[1] = rng.byte();
			}
		}
		6 => {
			bytes[0] = 0x0f;
			if len > 1 {
				bytes[1] = 0x38;
			}
			if len > 2 {
				bytes[2] = rng.byte();
			}
		}
		_ => {}
	}
	if rng.range(3) == 0 {
		bytes.push(0xc3);
	}
	bytes
}

fn mutate_encoded_bytes(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
	match rng.range(6) {
		0 => bytes.insert(rng.range(bytes.len()), [0x66, 0x67, 0xf2, 0xf3][rng.range(4)]),
		1 => bytes.insert(rng.range(bytes.len()), 0x40 | rng.byte() & 0x0f),
		2 => {
			if let Some(at) = bytes.iter().position(|byte| matches!(byte, 0xc4 | 0xc5 | 0x62)) {
				match bytes[at] {
					0xc4 if at + 2 < bytes.len() => {
						bytes[at + 1] = (bytes[at + 1] & 0xe0) | (1 + rng.range(3)) as u8;
						bytes[at + 2] ^= 0x80;
					}
					0xc5 if at + 1 < bytes.len() => bytes[at + 1] ^= 0x80,
					0x62 if at + 3 < bytes.len() => {
						bytes[at + 1] = (bytes[at + 1] & 0xc0) | (1 + rng.range(3)) as u8;
						bytes[at + 3] = (bytes[at + 3] & 0xf8) | (1 + rng.range(7)) as u8;
					}
					_ => {}
				}
			}
		}
		3 => {
			let at = 1 + rng.range(bytes.len() - 1);
			bytes[at] ^= 1 << rng.range(8);
		}
		4 => bytes.truncate(1 + rng.range(bytes.len())),
		_ => bytes.push([0x67, 0x0f, 0x38, rng.byte()][rng.range(4)]),
	}
	bytes
}

fn encode(instruction: Instruction, ip: u64) -> Vec<u8> {
	let mut encoder = Encoder::new(64);
	encoder
		.encode(&instruction, ip)
		.unwrap_or_else(|error| panic!("cannot encode {:?}: {error}", instruction.code()));
	encoder.take_buffer()
}

fn encode_rip(instruction: &mut Instruction, target: u64, ip: u64) -> Vec<u8> {
	instruction.set_memory_displacement64(target);
	instruction.set_memory_displ_size(4);
	instruction.set_ip(ip);
	encode(*instruction, ip)
}

fn encoded_random_control_flow(rng: &mut Rng) -> Vec<u8> {
	let mut bytes = Vec::new();
	if rng.range(2) == 0 {
		bytes.push(0x2e);
	}
	if rng.range(2) == 0 {
		bytes.push(0x40 | rng.range(16) as u8);
	}
	if rng.range(4) == 0 {
		bytes.push(0x66);
	}
	if rng.range(4) == 0 {
		bytes.push(0x67);
	}
	match rng.range(7) {
		0 => bytes.extend([0x74, 0, 0xc3]),
		1 => bytes.extend([0xeb, 0, 0xc3]),
		2 => bytes.extend([0xe3, 0, 0xc3]),
		3 => bytes.extend([0xe2, 0, 0xc3]),
		4 => bytes.extend([0xe1, 0, 0xc3]),
		5 => bytes.extend([0xe0, 0, 0xc3]),
		_ => bytes.extend([0xe8, 0, 0, 0, 0, 0xc3]),
	}
	bytes
}

fn encoded_bytes(rng: &mut Rng) -> Vec<u8> {
	let mut bytes = Vec::new();
	let index_registers = [
		Register::RAX,
		Register::RCX,
		Register::RDX,
		Register::RBX,
		Register::RBP,
		Register::RSI,
		Register::RDI,
		Register::R8,
		Register::R9,
		Register::R10,
		Register::R11,
		Register::R13,
		Register::R14,
		Register::R15,
	];
	for _ in 0..2 + rng.range(12) {
		let at = RIP + bytes.len() as u64;
		let instruction = match rng.range(13) {
			0 => Instruction::with2(Code::Mov_r64_imm64, random_gpr(rng), rng.next()).unwrap(),
			1 => Instruction::with2(Code::Add_rm64_imm32, random_gpr(rng), rng.next() as i32).unwrap(),
			2 => Instruction::with2(Code::Xor_r64_rm64, random_gpr(rng), random_gpr(rng)).unwrap(),
			3 => {
				let base = random_gpr(rng);
				let index = index_registers[rng.range(index_registers.len())];
				Instruction::with2(
					Code::Mov_r64_rm64,
					random_gpr(rng),
					MemoryOperand::with_base_index_scale(base, index, 1 << rng.range(4)),
				)
				.unwrap()
			}
			4 => {
				let base = random_gpr(rng);
				let index = index_registers[rng.range(index_registers.len())];
				Instruction::with2(
					Code::Mov_rm64_r64,
					MemoryOperand::with_base_index_scale(base, index, 1 << rng.range(4)),
					random_gpr(rng),
				)
				.unwrap()
			}
			5 if std::arch::is_x86_feature_detected!("avx2") => Instruction::with2(
				Code::VEX_Vmovdqu_ymmm256_ymm,
				MemoryOperand::with_base(random_gpr(rng)),
				Register::YMM0 + rng.range(16) as u32,
			)
			.unwrap(),
			6 if std::arch::is_x86_feature_detected!("avx2") => Instruction::with3(
				Code::VEX_Vaddps_ymm_ymm_ymmm256,
				Register::YMM0 + rng.range(16) as u32,
				Register::YMM0 + rng.range(16) as u32,
				MemoryOperand::with_base(random_gpr(rng)),
			)
			.unwrap(),
			7 => Instruction::with2(Code::Mov_r8_imm8, Register::AH, rng.byte() as i32).unwrap(),
			8 if std::arch::is_x86_feature_detected!("avx512f") => {
				let mut i = Instruction::with2(
					Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
					Register::ZMM0 + rng.range(16) as u32,
					MemoryOperand::with_base(random_gpr(rng)),
				)
				.unwrap();
				i.set_op_mask(Register::K1 + rng.range(7) as u32);
				i
			}
			9 if std::arch::is_x86_feature_detected!("avx512f") => {
				let mut i = Instruction::with2(
					Code::EVEX_Vmovdqu32_xmm_k1z_xmmm128,
					Register::XMM0 + rng.range(16) as u32,
					MemoryOperand::with_base_index_scale_displ_size(Register::RAX, Register::RCX, 4, 16, 1),
				)
				.unwrap();
				i.set_op_mask(Register::K1 + rng.range(7) as u32);
				i
			}
			10 if std::arch::is_x86_feature_detected!("avx512f") => {
				let mut i = Instruction::with2(
					Code::EVEX_Vmovdqu32_ymmm256_k1z_ymm,
					MemoryOperand::with_base_index_scale_displ_size(Register::RAX, Register::RCX, 8, 32, 1),
					Register::YMM0 + rng.range(16) as u32,
				)
				.unwrap();
				i.set_op_mask(Register::K1 + rng.range(7) as u32);
				i
			}
			11 if std::arch::is_x86_feature_detected!("avx512f") => {
				let mut i = Instruction::with3(
					Code::EVEX_Vaddps_zmm_k1z_zmm_zmmm512b32_er,
					Register::ZMM0 + rng.range(16) as u32,
					Register::ZMM1 + rng.range(15) as u32,
					MemoryOperand::with_base_index_scale_displ_size(Register::RAX, Register::RCX, 4, 0, 1),
				)
				.unwrap();
				i.set_op_mask(Register::K1 + rng.range(7) as u32);
				i.set_is_broadcast(true);
				i
			}
			12 if std::arch::is_x86_feature_detected!("avx512f") => {
				let mut i = Instruction::with2(
					Code::EVEX_Vmovdqu32_zmmm512_k1z_zmm,
					MemoryOperand::with_base_index_scale_displ_size(Register::RAX, Register::RCX, 8, 64, 1),
					Register::ZMM0 + rng.range(16) as u32,
				)
				.unwrap();
				i.set_op_mask(Register::K1 + rng.range(7) as u32);
				i
			}
			_ => Instruction::with(Code::Nopd),
		};
		bytes.extend(encode(instruction, at));
	}
	if rng.range(8) == 0 {
		bytes.extend(encoded_random_control_flow(rng));
		return bytes;
	}
	bytes.push(0xc3);
	bytes
}

fn encoded_control_flow_prefix_corpus() -> Vec<Vec<u8>> {
	[
		vec![0xe8, 0, 0, 0, 0, 0xc3],               // call rel32
		vec![0xe9, 0, 0, 0, 0, 0xc3],               // jmp rel32
		vec![0xff, 0xd0, 0xc3],                     // call rax
		vec![0xff, 0xe0, 0xc3],                     // jmp rax
		vec![0x74, 0, 0xc3],                        // jcc rel8
		vec![0x2e, 0x40, 0xe3, 0, 0xc3],            // prefixed jrcxz
		vec![0x2e, 0xe2, 0, 0xc3],                  // prefixed loop
		vec![0x67, 0xe3, 0, 0xc3],                  // prefixed jecxz
		vec![0x66, 0x48, 0xff, 0x15, 0, 0, 0, 0, 0xc3], // REX.W call keeps 64-bit width
		vec![0xc2, 8, 0, 0xc3],                     // ret imm16
		vec![0xf3, 0xa4, 0xc3],                    // rep movsb
		vec![0xc8, 0, 0, 0, 0xc3],                 // enter imm16, 0
		vec![0x64, 0x48, 0x8b, 0x05, 0, 0, 0, 0, 0xc3], // fs-relative RIP load
		vec![0x67, 0x8b, 0x00, 0xc3],               // 32-bit address-size load
	]
	.into_iter()
	.collect()
}

fn random_gpr(rng: &mut Rng) -> Register {
	Register::RAX + rng.range(16) as u32
}

fn plan_instruction(instruction: &Instruction, bytes: &[u8], avx512f: bool) -> Result<Vec<Planned>, &'static str> {
	let mut factory = InstructionInfoFactory::new();
	let offset = usize::try_from(instruction.ip() - RIP).expect("generated instruction before corpus");
	plan_with_features_and_prefix(
		instruction,
		factory.info(instruction),
		avx512f,
		std::is_x86_feature_detected!("avx512bw"),
		has_effective_operand_size_16(&bytes[offset..]),
	)
}

fn assert_plan_policy(instruction: &Instruction, plan: &[Planned]) {
	for planned in plan {
		assert!(planned.kind.entries() > 0, "zero-entry plan for {instruction:?}");
	}
}

fn independently_unsupported(instruction: &Instruction, info: &iced_x86::InstructionInfo, bytes: &[u8], base: u64) -> bool {
	let offset = usize::try_from(instruction.ip() - base).expect("generated instruction before corpus");
	instruction.code().is_jmp_far()
		|| instruction.code().is_call_far()
		|| instruction.op0_kind() == iced_x86::OpKind::NearBranch16
		|| matches!(
			instruction.code(),
			Code::Call_rm64 | Code::Jmp_rm64 | Code::Retnq_imm16 | Code::Retnq
		) && has_effective_operand_size_16(&bytes[offset..])
		|| matches!(
			instruction.code(),
			Code::Call_rm16
				| Code::Jmp_rm16
				| Code::Retnw_imm16
				| Code::Retnw
				| Code::Retfw_imm16
				| Code::Retfd_imm16
				| Code::Retfq_imm16
				| Code::Retfw
				| Code::Retfd
				| Code::Retfq
		)
		|| instruction.segment_prefix() == Register::GS
		|| info.used_registers().iter().any(|r| r.register() == Register::GS || r.register().is_tmm())
		|| matches!(
			instruction.mnemonic(),
			iced_x86::Mnemonic::Rdgsbase
				| iced_x86::Mnemonic::Wrgsbase
				| iced_x86::Mnemonic::Swapgs
				| iced_x86::Mnemonic::Wrfsbase
				| iced_x86::Mnemonic::Lfs
				| iced_x86::Mnemonic::Lgs
				| iced_x86::Mnemonic::Rdpmc
				| iced_x86::Mnemonic::Rdpid
				| iced_x86::Mnemonic::Xsetbv
				| iced_x86::Mnemonic::Xsave
				| iced_x86::Mnemonic::Xsave64
				| iced_x86::Mnemonic::Fxsave
				| iced_x86::Mnemonic::Fxsave64
				| iced_x86::Mnemonic::Fnstenv
				| iced_x86::Mnemonic::Fnsave
				| iced_x86::Mnemonic::Fstenv
				| iced_x86::Mnemonic::Fsave
				| iced_x86::Mnemonic::Xsaveopt
				| iced_x86::Mnemonic::Xsaveopt64
				| iced_x86::Mnemonic::Xsavec
				| iced_x86::Mnemonic::Xsavec64
		)
		|| instruction.is_privileged()
		|| (instruction.mnemonic() == iced_x86::Mnemonic::Enter && instruction.immediate8_2nd() & 0x1f == 31)
		|| info.used_memory().iter().any(|m| m.vsib_size() != 0 && m.address_size() != CodeSize::Code64)
		|| (instruction.encoding() == EncodingKind::EVEX
			&& instruction.has_op_mask()
			&& matches!(instruction.code(), Code::EVEX_Vinserti32x4_zmm_k1z_zmm_xmmm128_imm8))
}

fn emitted_feature_available(feature: CpuidFeature) -> bool {
	match feature {
		CpuidFeature::AVX512F => std::arch::is_x86_feature_detected!("avx512f"),
		CpuidFeature::AVX512BW => std::arch::is_x86_feature_detected!("avx512bw"),
		CpuidFeature::AVX512CD => std::arch::is_x86_feature_detected!("avx512cd"),
		CpuidFeature::AVX512DQ => std::arch::is_x86_feature_detected!("avx512dq"),
		CpuidFeature::AVX512VL => std::arch::is_x86_feature_detected!("avx512vl"),
		CpuidFeature::AVX2 => std::arch::is_x86_feature_detected!("avx2"),
		CpuidFeature::AVX => std::arch::is_x86_feature_detected!("avx"),
		_ => true,
	}
}

fn assert_emitted_isa_policy(cache: &[u8], code: u64, end: u64) {
	let offset = usize::try_from(code - crate::state::CODE).expect("translated code below cache");
	let mut decoder = Decoder::with_ip(64, &cache[offset..], code, DecoderOptions::NONE);
	for _ in 0..4096 {
		if !decoder.can_decode() || decoder.ip() >= end {
			break;
		}
		let instruction = decoder.decode();
		if instruction.is_invalid() {
			break;
		}
		assert!(instruction.cpuid_features().iter().all(|feature| emitted_feature_available(*feature)), "emitted unsupported instruction {instruction:?}");
	}
}

fn translate_and_check(bytes: &[u8]) -> bool {
	let mut guest = MmapMut::map_anon(4096).expect("map guest encoding");
	guest[..bytes.len()].copy_from_slice(bytes);
	let rip = guest.as_ptr() as u64;
	let instructions = decode(bytes, rip);
	if instructions.is_empty() {
		return false;
	}
	let mut factory = InstructionInfoFactory::new();
	// Guest instructions are copied into the translated block.  Do not let the emitted-ISA
	// assertion mistake a guest feature that this host cannot execute for translator output.
	let guest_features_available = !instructions.iter().any(|instruction| {
		instruction.cpuid_features().iter().any(|feature| !emitted_feature_available(*feature))
	});
	let mut cache = MmapMut::map_anon(state::CODE_SIZE as usize).expect("map translation cache");
	let mut jit = Jit::new(cache.as_mut_ptr() as u64);
	let translated = catch_unwind(AssertUnwindSafe(|| jit.translate(rip, rip, 1, bytes, None)))
		.unwrap_or_else(|_| panic!("translator panicked on generated encoding {bytes:02x?}, instructions {instructions:?}"));
	if let Ok(Some(_)) = translated {
		let instrs = jit.infos.first().map_or(0, |info| info.instrs as usize);
		assert!(
			!instructions
				.iter()
				.take(instrs)
				.any(|instruction| independently_unsupported(instruction, factory.info(instruction), bytes, rip)),
			"unsupported encoding was accepted: {instructions:?}"
		);
	}
	let Ok(Some((code, _))) = translated else {
		return false;
	};
	let cache_bytes = &cache[..];
	if guest_features_available {
		assert_emitted_isa_policy(cache_bytes, code, jit.test_code_end(1));
	}
	let info = &jit.infos[0];
	let mut expected = vec![Kind::Block];
	for instruction in instructions.iter().take(info.instrs as usize) {
		let offset = usize::try_from(instruction.ip() - rip).expect("translated instruction before guest");
		let planned = plan_with_features_and_prefix(
			instruction,
			factory.info(instruction),
			std::is_x86_feature_detected!("avx512f"),
			std::is_x86_feature_detected!("avx512bw"),
			has_effective_operand_size_16(&bytes[offset..]),
		)
			.expect("translated instruction was not plannable");
		expected.extend(planned.into_iter().map(|planned| planned.kind));
	}
	let actual = &jit.events[info.first_event as usize..][..expected.len()];
	assert_eq!(
		actual.iter().map(|event| event.kind).collect::<Vec<_>>(),
		expected,
		"trace event stream does not match planned encoding"
	);
	for event in actual {
		assert!(event.kind.entries() > 0, "zero-entry trace event for {bytes:02x?}");
	}
	let guest_instructions = &instructions[..info.instrs as usize];
	let points: Vec<_> = jit.test_points().copied().collect();
	assert!(points.len() >= guest_instructions.len(), "translator dropped a fault point");
	let mut entries = 1u64;
	let mut expected_points = std::collections::HashMap::new();
	for instruction in guest_instructions {
		let plan = plan_with_features(instruction, factory.info(instruction), std::is_x86_feature_detected!("avx512f"), std::is_x86_feature_detected!("avx512bw"))
			.expect("translated instruction was not plannable");
		let added = plan.iter().map(|planned| planned.kind.entries() as u64).sum::<u64>();
		let expected = if plan.iter().any(|planned| matches!(planned.kind, Kind::Rep { .. })) {
			entries
		} else {
			entries + added
		};
		expected_points.insert(instruction.ip(), expected);
		entries += added;
	}
	for point in &points {
		let expected = expected_points
			.get(&point.rip)
			.unwrap_or_else(|| panic!("point has no decoded guest instruction: {:#x}", point.rip));
		assert_eq!(point.entries, *expected, "trace entry delta drift at {:#x}", point.rip);
	}
	let cache_offset = usize::try_from(code - crate::state::CODE).expect("translated code below cache");
	let mut emitted = Decoder::with_ip(64, &cache_bytes[cache_offset..], code, DecoderOptions::NONE);
	while emitted.can_decode() && emitted.ip() < jit.test_code_end(1) {
		let instruction = emitted.decode();
		if instruction.is_invalid() {
			break;
		}
		if matches!(instruction.flow_control(), iced_x86::FlowControl::ConditionalBranch | iced_x86::FlowControl::UnconditionalBranch)
			&& matches!(instruction.op0_kind(), iced_x86::OpKind::NearBranch16 | iced_x86::OpKind::NearBranch32 | iced_x86::OpKind::NearBranch64)
		{
			let cache_start = crate::state::CODE + crate::state::CODE_SIZE / 2;
			assert!((cache_start..jit.test_code_end(1)).contains(&instruction.near_branch_target()), "emitted branch escaped code cache: {instruction:?}");
		}
	}
	true
}

/// Execute the scalar subset generated below.  The model and the native block are independent
/// implementations, while `translate_and_check` runs the same bytes through SwoleSim's planner.
unsafe fn execute_scalar(code: *const u8, input: u64) -> u64 {
	let result: u64;
	// SAFETY: `code` points at a private, RX mapping containing only a ret-terminated scalar block.
	unsafe {
		asm!(
			"mov rax, rsi",
			"call rdx",
			out("rax") result,
			in("rsi") input,
			in("rdx") code,
			clobber_abi("C"),
		);
	}
	result
}

fn scalar_sequence(rng: &mut Rng) -> (u64, u64, Vec<u8>) {
	let input = rng.next();
	let mut expected = input;
	let mut bytes = Vec::new();
	for _ in 0..2 + rng.range(10) {
		let immediate = rng.next() as u32;
		let instruction = match rng.range(3) {
			0 => {
				expected = u64::from(immediate);
				Instruction::with2(Code::Mov_r32_imm32, Register::EAX, immediate as i32).unwrap()
			}
			1 => {
				expected = u64::from((expected as u32).wrapping_add(immediate));
				Instruction::with2(Code::Add_rm32_imm32, Register::EAX, immediate as i32).unwrap()
			}
			_ => {
				expected = u64::from((expected as u32) ^ immediate);
				Instruction::with2(Code::Xor_rm32_imm32, Register::EAX, immediate as i32).unwrap()
			}
		};
		bytes.extend(encode(instruction, RIP + bytes.len() as u64));
	}
	bytes.push(0xc3);
	(input, expected, bytes)
}

fn architectural_sequence(rng: &mut Rng) -> (Vec<u8>, bool) {
	let mut bytes = Vec::new();
	let base = crate::test::oracle::TEST_MEMORY_BASE;
	let guest = crate::test::oracle::TEST_GUEST_BASE;
	let at = |bytes: &[u8]| guest + bytes.len() as u64;
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::RAX, base).unwrap(), at(&bytes)));
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::R14, base).unwrap(), at(&bytes)));
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, 1).unwrap(), at(&bytes)));
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::R15, 2).unwrap(), at(&bytes)));
	for register in [Register::RDX, Register::RBX, Register::RBP, Register::RSI, Register::RDI, Register::R8, Register::R9, Register::R10, Register::R11, Register::R12, Register::R13] {
		bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, register, rng.next()).unwrap(), at(&bytes)));
	}
	let bases = [Register::RAX, Register::R14];
	let indexes = [Register::RCX, Register::R15];
	let sources = [Register::RDX, Register::RBX, Register::R8, Register::R9];
	let destinations = [Register::R10, Register::R11, Register::R12, Register::R13];
	for _ in 0..(4 + rng.range(8)) {
		let offset = (rng.range(8) * 8) as i64;
		let base_register = bases[rng.range(bases.len())];
		let index_register = indexes[rng.range(indexes.len())];
		let scale = 1 << rng.range(4);
		let memory = MemoryOperand::with_base_index_scale_displ_size(base_register, index_register, scale, offset, 1);
		let source = sources[rng.range(sources.len())];
		bytes.extend(encode(Instruction::with2(Code::Mov_rm64_r64, memory, source).unwrap(), at(&bytes)));
		let memory = MemoryOperand::with_base_index_scale_displ_size(base_register, index_register, scale, offset, 1);
		let destination = destinations[rng.range(destinations.len())];
		bytes.extend(encode(Instruction::with2(Code::Mov_r64_rm64, destination, memory).unwrap(), at(&bytes)));
	}
	let load_ip = at(&bytes);
	let mut rip_load = Instruction::with2(Code::Mov_r64_rm64, Register::R12, MemoryOperand::with_base(Register::RIP)).unwrap();
	bytes.extend(encode_rip(&mut rip_load, base + 48, load_ip));
	let store_ip = at(&bytes);
	let mut rip_store = Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base(Register::RIP), Register::R12).unwrap();
	bytes.extend(encode_rip(&mut rip_store, base + 56, store_ip));
	bytes.extend(encode(Instruction::with2(Code::Add_rm64_imm32, Register::R10, rng.next() as i32).unwrap(), at(&bytes)));
	bytes.extend(encode(Instruction::with2(Code::Xor_r64_rm64, Register::R11, Register::R10).unwrap(), at(&bytes)));
	// The branch sometimes skips a register write, exercising relative-target decoding and both
	// taken and fall-through paths while keeping all memory operands deterministic.
	let take_branch = rng.range(2) == 0;
	bytes.extend(encode(Instruction::with2(Code::Cmp_rm64_imm32, Register::R15, if take_branch { 2 } else { 3 }).unwrap(), at(&bytes)));
	let branch_ip = at(&bytes);
	bytes.extend(encode(Instruction::with_branch(Code::Je_rel8_64, branch_ip + 12).unwrap(), branch_ip));
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::R13, rng.next()).unwrap(), at(&bytes)));
	if std::arch::is_x86_feature_detected!("avx2") {
		for vector in 0..16 {
			let register = Register::YMM0 + vector;
			bytes.extend(encode(Instruction::with3(Code::VEX_Vxorps_ymm_ymm_ymmm256, register, register, register).unwrap(), at(&bytes)));
		}
		for _ in 0..4 {
			let vector = rng.range(16) as u32;
			let base_register = bases[rng.range(bases.len())];
			let offset = (rng.range(7) * 16) as i64;
			let memory = MemoryOperand::with_base_displ(base_register, offset);
			bytes.extend(encode(Instruction::with2(Code::VEX_Vmovdqu_xmm_xmmm128, Register::XMM0 + vector, memory).unwrap(), at(&bytes)));
			let memory = MemoryOperand::with_base_displ(base_register, offset + 16);
			bytes.extend(encode(Instruction::with2(Code::VEX_Vmovdqu_xmmm128_xmm, memory, Register::XMM0 + vector).unwrap(), at(&bytes)));
		}
		let vector = Register::YMM0 + rng.range(16) as u32;
		let memory = MemoryOperand::with_base_displ(bases[rng.range(bases.len())], (rng.range(3) * 32) as i64);
		bytes.extend(encode(Instruction::with2(Code::VEX_Vmovdqu_ymm_ymmm256, vector, memory).unwrap(), at(&bytes)));
		let memory = MemoryOperand::with_base_displ(bases[rng.range(bases.len())], (rng.range(3) * 32) as i64);
		bytes.extend(encode(Instruction::with2(Code::VEX_Vmovdqu_ymmm256_ymm, memory, vector).unwrap(), at(&bytes)));
	}
	if std::arch::is_x86_feature_detected!("avx512f") {
		for vector in 0..32 {
			let register = Register::ZMM0 + vector;
			bytes.extend(encode(Instruction::with3(Code::EVEX_Vxorps_zmm_k1z_zmm_zmmm512b32, register, register, register).unwrap(), at(&bytes)));
		}
	}
	if std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw") {
		bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::RDX, u64::MAX).unwrap(), at(&bytes)));
		for mask in 1..=7 {
			bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::RDX, rng.next()).unwrap(), at(&bytes)));
			bytes.extend(encode(Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1 + mask - 1, Register::RDX).unwrap(), at(&bytes)));
		}
		let mut load = Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM0,
			MemoryOperand::with_base_displ(Register::RAX, 0),
		)
		.unwrap();
		load.set_op_mask(Register::K1);
		bytes.extend(encode(load, at(&bytes)));
		for mask in 1..=7 {
			let mut store = Instruction::with2(
				Code::EVEX_Vmovdqu32_zmmm512_k1z_zmm,
				MemoryOperand::with_base_displ(Register::RAX, 64),
				Register::ZMM0 + rng.range(32) as u32,
			)
			.unwrap();
			store.set_op_mask(Register::K1 + mask - 1);
			bytes.extend(encode(store, at(&bytes)));
		}
		let mut broadcast = Instruction::with3(
			Code::EVEX_Vaddps_zmm_k1z_zmm_zmmm512b32_er,
			Register::ZMM0 + rng.range(32) as u32,
			Register::ZMM1 + rng.range(31) as u32,
			MemoryOperand::with_base(Register::RAX),
		)
		.unwrap();
		broadcast.set_op_mask(Register::K7);
		broadcast.set_is_broadcast(true);
		bytes.extend(encode(broadcast, at(&bytes)));
	}
	// Keep high-byte registers after all RAX-based addressing and before the indirect jump.
	for register in [Register::AH, Register::BH, Register::CH, Register::DH] {
		bytes.extend(encode(Instruction::with2(Code::Mov_r8_imm8, register, rng.byte() as i32).unwrap(), at(&bytes)));
	}
	let jump_ip = at(&bytes);
	bytes.extend(encode(Instruction::with2(Code::Mov_r64_imm64, Register::R14, jump_ip + 13).unwrap(), jump_ip));
	bytes.extend(encode(Instruction::with1(Code::Jmp_rm64, Register::R14).unwrap(), at(&bytes)));
	bytes.push(0xc3);
	(bytes, take_branch)
}

#[test]
fn seeded_arbitrary_encodings_decode_and_plan_fail_closed() {
	let (seed, iters) = config();
	let mut rng = Rng::new(seed);
	let mut translated_blocks = 0;
	for n in 0..iters {
		let mut bytes = match n % 3 {
			0 => encoded_bytes(&mut rng),
			1 => {
				let corpus = encoded_bytes(&mut rng);
				mutate_encoded_bytes(&mut rng, corpus)
			}
			_ => random_bytes(&mut rng),
		};
		bytes.truncate(4096);
		let instructions = decode(&bytes, RIP);
		for instruction in &instructions {
			let planned = catch_unwind(AssertUnwindSafe(|| {
				plan_instruction(instruction, &bytes, std::is_x86_feature_detected!("avx512f"))
			}))
			.expect("planner panicked on a generated encoding");
			if let Ok(ref plan) = planned {
				assert_plan_policy(instruction, plan);
			}
			if instruction.encoding() == iced_x86::EncodingKind::EVEX && !std::is_x86_feature_detected!("avx512f") {
				assert!(planned.is_err(), "EVEX accepted without AVX-512F: {instruction:?}");
			}
		}
		translated_blocks += usize::from(translate_and_check(&bytes));
		let classified = classify(&bytes);
		assert!(matches!(classified, ReturnKind::Empty | ReturnKind::Constant | ReturnKind::Work));
	}
	assert!(translated_blocks > 0, "arbitrary corpus never translated a block");
}

#[test]
fn encoded_control_flow_and_prefix_corpus_translates_without_truncating_points() {
	for bytes in encoded_control_flow_prefix_corpus() {
		assert!(translate_and_check(&bytes), "corpus did not translate: {bytes:02x?}");
	}
}

#[test]
fn unsupported_control_flow_is_rejected_independently() {
	for bytes in [
		&[0xcb][..],
		&[0xff, 0x1b][..],
		&[0xff, 0x2b][..],
	] {
		assert!(!translate_and_check(bytes), "unsupported control flow was translated: {bytes:02x?}");
	}
	for bytes in [
		&[0x66, 0x74, 0, 0xc3][..],
		&[0x66, 0xeb, 0, 0xc3][..],
		&[0x66, 0xe3, 0, 0xc3][..],
		&[0x66, 0xe2, 0, 0xc3][..],
	] {
		assert!(translate_and_check(bytes), "valid short control flow was rejected: {bytes:02x?}");
	}
}

#[test]
fn planner_feature_matrix_refuses_avx512_without_required_bits() {
	let evex = Instruction::with2(
		Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	let kmovq = Instruction::with2(Code::VEX_Kmovq_r64_kr, Register::RAX, Register::K1).unwrap();
	let mut factory = InstructionInfoFactory::new();
	assert!(plan_with_features(&evex, factory.info(&evex), false, false).is_err());
	assert!(plan_with_features(&evex, factory.info(&evex), true, false).is_err());
	assert!(plan_with_features(&kmovq, factory.info(&kmovq), true, false).is_err());
}

#[test]
fn planner_refuses_untraceable_architectural_forms() {
	let mut factory = InstructionInfoFactory::new();
	for bytes in [&[0xd7][..], &[0x67, 0xf3, 0xa4][..]] {
		let instruction = decode(bytes, RIP).into_iter().next().expect("known unsupported encoding");
		assert!(
			plan_with_features(&instruction, factory.info(&instruction), true, true).is_err(),
			"unsupported encoding was accepted: {instruction:?}"
		);
	}

	let tile = Instruction::with1(Code::VEX_Ldtilecfg_m512, MemoryOperand::with_base(Register::RAX)).unwrap();
	assert!(plan_with_features(&tile, factory.info(&tile), true, true).is_err());

	let mut gather = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM0,
		MemoryOperand::with_base_index_scale(Register::EAX, Register::ZMM1, 4),
	)
	.unwrap();
	gather.set_op_mask(Register::K1);
	assert!(plan_with_features(&gather, factory.info(&gather), true, true).is_err());
}

#[test]
fn seeded_encoder_sequences_have_stable_decode_and_translation() {
	let (seed, iters) = config();
	let mut rng = Rng::new(seed ^ 0x454e_434f_4445_5253);
	let mut evex_blocks = 0;
	let mut translated_evex_blocks = 0;
	for _ in 0..iters {
		let bytes = encoded_bytes(&mut rng);
		let first = decode(&bytes, RIP);
		let second = decode(&bytes, RIP);
		assert_eq!(first, second, "decoder changed its result for {:02x?}", bytes);
		let has_evex = first.iter().any(|instruction| instruction.encoding() == iced_x86::EncodingKind::EVEX);
		evex_blocks += usize::from(has_evex);
		for instruction in &first {
			if let Ok(plan) = plan_instruction(instruction, &bytes, std::is_x86_feature_detected!("avx512f")) {
				assert_plan_policy(instruction, &plan);
			}
		}
		let translated = translate_and_check(&bytes);
		translated_evex_blocks += usize::from(has_evex && translated);
	}
	if std::arch::is_x86_feature_detected!("avx512f") {
		assert!(evex_blocks > 0, "Encoder corpus did not generate a valid EVEX block");
		assert!(translated_evex_blocks > 0, "valid EVEX blocks were never translated");
	}
}

#[test]
fn seeded_encoder_scalar_sequences_match_native_execution() {
	let (seed, iters) = config();
	let mut rng = Rng::new(seed ^ 0x5343_414c_4152_4449);
	oracle::translated_cases(iters, |_, worker| {
		let (input, expected, bytes) = scalar_sequence(&mut rng);
		assert!(translate_and_check(&bytes), "scalar corpus failed to translate");
		let mut map = MmapMut::map_anon(4096).expect("map native scalar corpus");
		map[..bytes.len()].copy_from_slice(&bytes);
		// SAFETY: this test owns the page and has populated only the ret-terminated block.
		assert_eq!(unsafe { libc::mprotect(map.as_mut_ptr().cast(), map.len(), PROT_READ | PROT_EXEC) }, 0);
		// SAFETY: the generated block contains only the three scalar operations above and ret.
		let actual = unsafe { execute_scalar(map.as_ptr(), input) };
		assert_eq!(actual, expected, "native execution drift for {bytes:02x?}");
		let native = oracle::native_snapshot(&bytes, input, 0x202);
		let translated = worker.execution(&bytes, input, 0x202);
		assert_eq!(translated.0[0], native.0[0], "translated RAX state drift for {bytes:02x?}");
		assert_eq!(translated.1 & 0x8d5, native.1 & 0x8d5, "translated flags drift for {bytes:02x?}");
	});
}

#[test]
fn seeded_encoder_sequences_match_full_architectural_state() {
	let (seed, iters) = config();
	let mut rng = Rng::new(seed ^ 0x4655_4c4c_5354_4154);
	// The architectural corpus is intentionally bounded by the caller's iteration budget, so an
	// extended soak exercises the same state surface instead of only the decoder path.
	oracle::translated_cases(iters, |n, worker| {
		let (bytes, take_branch) = architectural_sequence(&mut rng);
		let native = oracle::native_snapshot(&bytes, 0, 0x202);
		let translated = worker.execution(&bytes, 0, 0x202);
		let expected_ir = translated.5 - u64::from(take_branch);
		assert_eq!(translated.4, expected_ir, "translated Ir drift for architectural corpus {n}");
		for register in 0..16 {
			if register != crate::state::reg::RSP {
				assert_eq!(translated.0[register], native.0[register], "GPR {register} drift for architectural corpus {n}");
			}
		}
		assert_eq!(translated.1 & 0x8d5, native.1 & 0x8d5, "flags drift for architectural corpus {n}");
		assert_eq!(translated.2.0, native.2.0, "YMM state drift for architectural corpus {n}");
		assert_eq!(translated.2.1, native.2.1, "ZMM state drift for architectural corpus {n}");
		assert_eq!(translated.2.2, native.2.2, "mask state drift for architectural corpus {n}");
		assert_eq!(translated.3, native.3, "memory state drift for architectural corpus {n}");
	});
}
