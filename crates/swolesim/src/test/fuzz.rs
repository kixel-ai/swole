//! Seeded, dependency-free coverage for the x86-64 decoder and translator boundary.
//!
//! This is deliberately a test module rather than a runtime fuzzer.  A fixed stream is quick
//! enough for the normal test suite, and the two environment variables make a reproducer or a
//! longer soak run possible without changing the test binary.

use std::panic::{catch_unwind, AssertUnwindSafe};

use iced_x86::{
	Code, CpuidFeature, Decoder, DecoderOptions, Encoder, FlowControl, Instruction, InstructionInfoFactory,
	MemoryOperand, Mnemonic, OpKind, Register,
};
use libc::{PROT_EXEC, PROT_READ, PROT_WRITE};
use memmap2::MmapMut;

use super::*;
use super::oracle::{self, assert_snapshot_eq, CodeCache, Rng};
use crate::jit::{plan_with_features, Planned, Point};
use crate::mem::Mem;
use crate::state::{self, slot};
use crate::trace::Kind;

const DEFAULT_SEED: u64 = 0x5357_4f4c_4553_494d;
pub(super) const DEFAULT_ITERS: usize = 256;
const RIP: u64 = 0x1000;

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
	static MASKS: std::sync::LazyLock<Vec<Instruction>> = std::sync::LazyLock::new(oracle::vex_mask_encodings);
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
		let instruction = match rng.range(14) {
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
			13 if std::arch::is_x86_feature_detected!("avx512bw")
				&& std::arch::is_x86_feature_detected!("avx512dq") =>
			{
				MASKS[rng.range(MASKS.len())]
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
		vec![0x66, 0x66, 0x48, 0xe8, 0, 0, 0, 0, 0xc3], // __tls_get_addr REX.W call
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

/// The plan for an instruction of `bytes`, which start at `base`, on this host.
fn plan_instruction(instruction: &Instruction, bytes: &[u8], base: u64) -> Result<Vec<Planned>, &'static str> {
	plan_with_features(
		instruction,
		InstructionInfoFactory::new().info(instruction),
		&bytes[(instruction.ip() - base) as usize..],
		std::is_x86_feature_detected!("avx512f"),
		std::is_x86_feature_detected!("avx512bw"),
	)
}

fn assert_plan_policy(instruction: &Instruction, plan: &[Planned]) {
	for planned in plan {
		assert!(planned.kind.entries() > 0, "zero-entry plan for {instruction:?}");
	}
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

/// Checks what the translator emitted for a block, whatever it accepted: only valid instructions
/// that run unattended, GS only to reach the translator's own slots, and no branch out of the
/// cache. An unsupported guest instruction that was copied through breaks one of these.
fn assert_emitted_policy(emitted: &[Instruction], cache: std::ops::Range<u64>, guest_features_available: bool) {
	for instruction in emitted {
		// A guest instruction is copied through, so do not mistake one this host cannot run for
		// translator output.
		assert!(
			!guest_features_available
				|| instruction.cpuid_features().iter().all(|&feature| emitted_feature_available(feature)),
			"emitted unsupported instruction {instruction:?}"
		);
		assert!(!instruction.is_privileged(), "emitted privileged instruction {instruction:?}");
		assert!(
			!matches!(
				instruction.mnemonic(),
				Mnemonic::Cpuid
					| Mnemonic::Xgetbv | Mnemonic::Rdtsc
					| Mnemonic::Rdtscp | Mnemonic::Rdrand
					| Mnemonic::Rdseed | Mnemonic::Rdpmc
					| Mnemonic::Rdpid
			),
			"emitted a host-dependent read {instruction:?}"
		);
		let gs_slot = instruction.memory_segment() == Register::GS
			&& instruction.memory_base() == Register::None
			&& instruction.memory_index() == Register::None
			&& (slot::FS * 8..(slot::S0 + 8) * 8).contains(&instruction.memory_displacement64());
		let uses_gs = instruction.segment_prefix() == Register::GS
			|| (0..instruction.op_count()).any(|op| {
				instruction.op_kind(op) == OpKind::Register && instruction.op_register(op) == Register::GS
			});
		assert!(!uses_gs || gs_slot, "emitted a guest GS access {instruction:?}");
		match instruction.flow_control() {
			FlowControl::Next => {}
			FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => assert!(
				matches!(
					instruction.op0_kind(),
					OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
				) && cache.contains(&instruction.near_branch_target()),
				"emitted branch escaped code cache: {instruction:?}"
			),
			FlowControl::IndirectBranch => assert!(gs_slot, "emitted a guest branch {instruction:?}"),
			_ => panic!("emitted unattended control flow {instruction:?}"),
		}
	}
}

/// A point may only restore what the emitted code before it has already saved: each register from
/// the last value stored in its slot, and RSP once the guest's push moved it. Each other point
/// restores nothing.
fn assert_points_follow_their_spills(emitted: &[Instruction], points: &[(u64, Point)]) {
	let mut start = points[0];
	for &(code, point) in points {
		if point.rip != start.1.rip {
			start = (code, point);
		}
		assert!(
			start.1.undo.rsp == 0 && start.1.undo.regs == [None; 2],
			"guest instruction {:#x} starts with something to undo",
			point.rip
		);
		let before = || emitted.iter().filter(|i| (start.0..code).contains(&i.ip()));
		for (register, slot) in point.undo.regs.into_iter().flatten() {
			let stored = before()
				.rfind(|i| {
					i.code() == Code::Mov_rm64_r64
						&& i.segment_prefix() == Register::GS
						&& i.memory_displacement64() == slot * 8
				})
				.unwrap_or_else(|| panic!("point {code:#x} restores a slot its instruction never stored"));
			assert_eq!(
				stored.op1_register(),
				Register::RAX + register as u32,
				"point {code:#x} restores another register's value"
			);
		}
		let pushed = before()
			.filter(|i| i.code() == Code::Lea_r64_m && i.op0_register() == Register::RSP)
			.map(|i| i.memory_displacement64().wrapping_neg())
			.fold(0, u64::wrapping_add);
		assert_eq!(point.undo.rsp, pushed, "point {code:#x} undoes a push that has not run");
	}
}

/// Translates `bytes` in both modes and checks every invariant of what came out, returning whether
/// the block was supported.
fn translate_and_check(cache: &mut CodeCache, bytes: &[u8]) -> bool {
	let instructions = decode(bytes, RIP);
	if instructions.is_empty() {
		return false;
	}
	let [setup, counted] = [0, 1].map(|mode| translate_mode_and_check(cache, mode, bytes, &instructions));
	assert_eq!(setup, counted, "the translation modes support different encodings: {bytes:02x?}");
	counted
}

fn translate_mode_and_check(cache: &mut CodeCache, mode: usize, bytes: &[u8], instructions: &[Instruction]) -> bool {
	let (jit, translated) = catch_unwind(AssertUnwindSafe(|| cache.translate(RIP, mode, bytes)))
		.unwrap_or_else(|_| panic!("translator panicked on generated encoding {bytes:02x?}, instructions {instructions:?}"));
	let Ok(translated) = translated else {
		return false;
	};
	let (code, _) = translated.expect("one block fits an empty cache");
	let info = &jit.infos[0];
	let guest = &instructions[..info.instrs as usize];
	let guest_has = |feature: fn(CpuidFeature) -> bool| {
		guest.iter().any(|instruction| instruction.cpuid_features().iter().any(|&f| feature(f)))
	};
	assert!(
		std::is_x86_feature_detected!("avx512f") && std::is_x86_feature_detected!("avx512bw")
			|| !guest_has(|feature| format!("{feature:?}").starts_with("AVX512")),
		"AVX-512 accepted without AVX-512F and BW: {guest:?}"
	);

	let end = jit.test_code_end(mode);
	let mut decoder = Decoder::with_ip(64, cache.emitted(code), code, DecoderOptions::NONE);
	let mut emitted = Vec::new();
	while decoder.ip() < end {
		let instruction = decoder.decode();
		assert!(!instruction.is_invalid(), "emitted invalid code at {:#x} for {bytes:02x?}", instruction.ip());
		emitted.push(instruction);
	}
	let cache_start = state::CODE + mode as u64 * state::CODE_SIZE / 2;
	assert_emitted_policy(&emitted, cache_start..end, !guest_has(|feature| !emitted_feature_available(feature)));

	let mut events = vec![Kind::Block];
	// Each instruction's entries by the time it can fault.
	let mut entries = std::collections::HashMap::new();
	let mut total = 1u64;
	for instruction in guest {
		let plan = plan_instruction(instruction, bytes, RIP).expect("translated instruction was not plannable");
		let added = plan.iter().map(|planned| planned.kind.entries() as u64).sum::<u64>();
		// A REP records its operands once it stopped.
		let rep = plan.iter().any(|planned| matches!(planned.kind, Kind::Rep { .. }));
		entries.insert(instruction.ip(), total + if rep { 0 } else { added });
		total += added;
		events.extend(plan.into_iter().map(|planned| planned.kind));
	}
	if mode == 1 {
		events.extend_from_slice(terminal_events(guest.last().unwrap()));
	}
	assert_eq!(
		jit.events[info.first_event as usize..].iter().map(|event| event.kind).collect::<Vec<_>>(),
		events,
		"trace event stream does not match planned encoding"
	);
	assert!(events.iter().all(|kind| kind.entries() > 0), "zero-entry trace event for {bytes:02x?}");

	let points: Vec<_> = jit.test_points().map(|(&code, &point)| (code, point)).collect();
	let mut rips: Vec<_> = points.iter().map(|(_, point)| point.rip).collect();
	rips.dedup();
	assert!(
		rips.iter().copied().eq(guest.iter().map(Instruction::ip)),
		"fault points do not follow the guest instructions: {rips:x?}"
	);
	for (_, point) in &points {
		assert_eq!(point.entries, entries[&point.rip], "trace entry delta drift at {:#x}", point.rip);
	}
	assert_points_follow_their_spills(&emitted, &points);
	true
}

/// What counted mode records of a block's last instruction beyond its memory accesses.
fn terminal_events(instruction: &Instruction) -> &'static [Kind] {
	if crate::jit::special(instruction).is_some() {
		return &[];
	}
	match instruction.flow_control() {
		FlowControl::ConditionalBranch => &[Kind::Cond],
		FlowControl::Call | FlowControl::Return => &[Kind::Stack],
		FlowControl::IndirectCall | FlowControl::IndirectBranch => &[Kind::Stack, Kind::Indirect],
		_ => &[],
	}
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
	let mut rng = Rng(seed);
	let mut translated_blocks = 0;
	let mut cache = CodeCache::new();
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
				plan_instruction(instruction, &bytes, RIP)
			}))
			.expect("planner panicked on a generated encoding");
			if let Ok(ref plan) = planned {
				assert_plan_policy(instruction, plan);
			}
			if instruction.encoding() == iced_x86::EncodingKind::EVEX && !std::is_x86_feature_detected!("avx512f") {
				assert!(planned.is_err(), "EVEX accepted without AVX-512F: {instruction:?}");
			}
		}
		translated_blocks += usize::from(translate_and_check(&mut cache, &bytes));
		let classified = classify(&bytes);
		assert!(matches!(classified, ReturnKind::Empty | ReturnKind::Constant | ReturnKind::Work));
	}
	assert!(translated_blocks > 0, "arbitrary corpus never translated a block");
}

#[test]
fn encoded_control_flow_and_prefix_corpus_translates_without_truncating_points() {
	let mut cache = CodeCache::new();
	for bytes in encoded_control_flow_prefix_corpus() {
		assert!(translate_and_check(&mut cache, &bytes), "corpus did not translate: {bytes:02x?}");
	}
}

#[test]
fn unsupported_control_flow_is_rejected_independently() {
	let mut cache = CodeCache::new();
	for bytes in [
		&[0xcb][..],
		&[0xff, 0x1b][..],
		&[0xff, 0x2b][..],
		&[0x48, 0x66, 0xff, 0xd0][..],         // call ax, its REX void
		&[0x66, 0x48, 0x40, 0xff, 0xe0][..],   // jmp ax, its REX.W overridden
		&[0x66, 0x74, 0, 0xc3][..],            // 16-bit jcc rel8
		&[0x66, 0xeb, 0, 0xc3][..],            // 16-bit jmp rel8
		&[0x66, 0xe3, 0, 0xc3][..],            // 16-bit jrcxz rel8
		&[0x66, 0xe2, 0, 0xc3][..],            // 16-bit loop rel8
		&[0x66, 0xe1, 0, 0xc3][..],            // 16-bit loope rel8
		&[0x66, 0xe0, 0, 0xc3][..],            // 16-bit loopne rel8
		&[0x66, 0xe8, 0, 0, 0, 0, 0xc3][..],   // 16-bit call rel32
		&[0x66, 0xe9, 0, 0, 0, 0, 0xc3][..],   // 16-bit jmp rel32
		&[0x66, 0x0f, 0x84, 0, 0, 0, 0, 0xc3], // 16-bit je rel32
		&[0x48, 0x66, 0xe8, 0, 0, 0, 0, 0xc3], // REX before 66 is void
	] {
		assert!(!translate_and_check(&mut cache, bytes), "unsupported control flow was translated: {bytes:02x?}");
	}
	for bytes in [
		&[0x66, 0x48, 0xe8, 0, 0, 0, 0, 0xc3][..],     // REX.W overrides 66
		&[0x66, 0x66, 0x48, 0xe8, 0, 0, 0, 0, 0xc3][..], // __tls_get_addr call
	] {
		assert!(translate_and_check(&mut cache, bytes), "valid REX.W control flow was rejected: {bytes:02x?}");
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
	let mut encodings = oracle::vex_mask_encodings();
	encodings.push(evex);
	// The guest's CPUID shows AVX-512 only when the host has both F and BW. Without them neither an
	// EVEX form nor any of the VEX mask instructions may run, those of F and DQ included.
	for instruction in encodings {
		let mut factory = InstructionInfoFactory::new();
		let bytes = encode(instruction, RIP);
		let mut plan = |f, bw| plan_with_features(&instruction, factory.info(&instruction), &bytes, f, bw).err();
		for (f, bw) in [(false, false), (true, false), (false, true)] {
			assert_eq!(
				plan(f, bw),
				Some("AVX-512 requires a host with AVX-512F and AVX-512BW"),
				"{instruction:?} with avx512f {f} and avx512bw {bw}"
			);
		}
		assert_eq!(plan(true, true), None, "{instruction:?}");
	}
}

#[test]
fn planner_refuses_untraceable_architectural_forms() {
	let mut factory = InstructionInfoFactory::new();
	for bytes in [&[0xd7][..], &[0x67, 0xf3, 0xa4][..]] {
		let instruction = decode(bytes, RIP).into_iter().next().expect("known unsupported encoding");
		assert!(
			plan_with_features(&instruction, factory.info(&instruction), bytes, true, true).is_err(),
			"unsupported encoding was accepted: {instruction:?}"
		);
	}

	let tile = Instruction::with1(Code::VEX_Ldtilecfg_m512, MemoryOperand::with_base(Register::RAX)).unwrap();
	assert!(plan_with_features(&tile, factory.info(&tile), &encode(tile, RIP), true, true).is_err());

	let mut gather = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM0,
		MemoryOperand::with_base_index_scale(Register::EAX, Register::ZMM1, 4),
	)
	.unwrap();
	gather.set_op_mask(Register::K1);
	assert!(plan_with_features(&gather, factory.info(&gather), &encode(gather, RIP), true, true).is_err());
}

#[test]
fn seeded_encoder_sequences_have_stable_decode_and_translation() {
	let (seed, iters) = config();
	let mut rng = Rng(seed ^ 0x454e_434f_4445_5253);
	let mut evex_blocks = 0;
	let mut cache = CodeCache::new();
	let mut translated_evex_blocks = 0;
	for _ in 0..iters {
		let bytes = encoded_bytes(&mut rng);
		let first = decode(&bytes, RIP);
		let second = decode(&bytes, RIP);
		assert_eq!(first, second, "decoder changed its result for {:02x?}", bytes);
		let has_evex = first.iter().any(|instruction| instruction.encoding() == iced_x86::EncodingKind::EVEX);
		evex_blocks += usize::from(has_evex);
		for instruction in &first {
			if let Ok(plan) = plan_instruction(instruction, &bytes, RIP) {
				assert_plan_policy(instruction, &plan);
			}
		}
		let translated = translate_and_check(&mut cache, &bytes);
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
	let mut rng = Rng(seed ^ 0x5343_414c_4152_4449);
	let mut cache = CodeCache::new();
	oracle::translated_cases(iters, |_, worker| {
		let (input, expected, bytes) = scalar_sequence(&mut rng);
		assert!(translate_and_check(&mut cache, &bytes), "scalar corpus failed to translate");
		let native = oracle::native_snapshot(&bytes, input, 0x202);
		assert_eq!(native.gprs[state::reg::RAX], expected, "native execution drift for {bytes:02x?}");
		let translated = worker.execution(&bytes, input, 0x202);
		assert_snapshot_eq(&translated.state, &native, format_args!("scalar corpus {bytes:02x?}"));
	});
}

#[test]
fn seeded_encoder_sequences_match_full_architectural_state() {
	let (seed, iters) = config();
	let mut rng = Rng(seed ^ 0x4655_4c4c_5354_4154);
	// The architectural corpus is intentionally bounded by the caller's iteration budget, so an
	// extended soak exercises the same state surface instead of only the decoder path.
	oracle::translated_cases(iters, |n, worker| {
		let (bytes, take_branch) = architectural_sequence(&mut rng);
		let native = oracle::native_snapshot(&bytes, 0, 0x202);
		let translated = worker.execution(&bytes, 0, 0x202);
		let expected_ir = translated.expected_ir - u64::from(take_branch);
		assert_eq!(translated.ir, expected_ir, "translated Ir drift for architectural corpus {n}");
		assert_snapshot_eq(&translated.state, &native, format_args!("architectural corpus {n}"));
	});
}
