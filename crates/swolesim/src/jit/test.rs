use iced_x86::{Decoder, DecoderOptions, Encoder};

use super::*;

/// The plan for `i`, as the translator decodes it from guest bytes.
fn planned(i: Instruction) -> Vec<Planned> {
	let mut e = Encoder::new(64);
	e.encode(&i, 0x1000).unwrap();
	plan_bytes(&e.take_buffer())
}

fn plan_bytes(bytes: &[u8]) -> Vec<Planned> {
	try_plan(bytes).unwrap()
}

fn try_plan(bytes: &[u8]) -> Result<Vec<Planned>, &'static str> {
	try_plan_on(bytes, true, true)
}

/// A refusal case must decode, or it would pass without reaching the legality gate.
fn try_plan_on(bytes: &[u8], avx512f: bool, avx512bw: bool) -> Result<Vec<Planned>, &'static str> {
	let i = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE).decode();
	assert!(!i.is_invalid(), "invalid test encoding {bytes:02x?}");
	let mut info = InstructionInfoFactory::new();
	plan_with_features(&i, info.info(&i), bytes, avx512f, avx512bw)
}

fn kinds(plan: &[Planned]) -> Vec<Kind> {
	plan.iter().map(|p| p.kind).collect()
}

#[test]
fn rep_string_operations_record_each_operand() {
	// rep movsb, repne scasb, rep stosq, repe cmpsd.
	let movsb = plan_bytes(&[0xf3, 0xa4]);
	assert_eq!(
		kinds(&movsb),
		[Kind::Rep {
			kind: RepKind::Movs,
			size: 1,
			first: Rw::Read,
			second: Some(Rw::Write)
		}]
	);
	assert_eq!(
		movsb[0].mem.iter().map(|m| m.base()).collect::<Vec<_>>(),
		[Register::RSI, Register::RDI]
	);
	assert_eq!(
		kinds(&plan_bytes(&[0xf2, 0xae])),
		[Kind::Rep {
			kind: RepKind::Scas,
			size: 1,
			first: Rw::Read,
			second: None
		}]
	);
	assert_eq!(
		kinds(&plan_bytes(&[0xf3, 0x48, 0xab])),
		[Kind::Rep {
			kind: RepKind::Stos,
			size: 8,
			first: Rw::Write,
			second: None
		}]
	);
	assert_eq!(
		kinds(&plan_bytes(&[0xf3, 0xa7])),
		[Kind::Rep {
			kind: RepKind::Cmps,
			size: 4,
			first: Rw::Read,
			second: Some(Rw::Read)
		}]
	);
	// Without REP, a string instruction is a plain access.
	assert_eq!(kinds(&plan_bytes(&[0xa4])), [Kind::Write(1), Kind::Read(1)]);
}

#[test]
fn string_codes_and_address_forms_are_classified_from_the_encoding() {
	assert_eq!(kinds(&plan_bytes(&[0xf2, 0x0f, 0x10, 0x00])), [Kind::Read(8)]); // SSE2 movsd
	assert_eq!(kinds(&plan_bytes(&[0xa4])), [Kind::Write(1), Kind::Read(1)]); // movsb
	assert!(matches!(plan_bytes(&[0x67, 0x8b, 0x00])[0].kind, Kind::Read(4))); // 32-bit address size
	assert!(matches!(plan_bytes(&[0x64, 0x48, 0x8b, 0x05, 0, 0, 0, 0])[0].kind, Kind::Read(8))); // fs:
}

#[test]
fn rep_with_a_32_bit_address_size_fails() {
	assert!(matches!(
		try_plan(&[0x67, 0xf3, 0xa4]),
		Err("REP string operation with a 32-bit address size")
	));
}

#[test]
fn legality_gate_refuses_each_unsupported_class() {
	for (reason, encodings) in [
		(
			"far control flow",
			&[
				&[0xcb][..],             // retf
				&[0xca, 0, 0],           // retf imm16
				&[0xff, 0x18],           // call far [rax]
				&[0xff, 0x28],           // jmp far [rax]
				&[0x48, 0xff, 0x28],     // jmp far m16:64
			][..],
		),
		(
			"guest segment register access",
			&[
				&[0x65, 0x8b, 0x00],             // mov eax, gs:[rax]
				&[0x8e, 0xe8],                   // mov gs, eax
				&[0x0f, 0xa8],                   // push gs
				&[0xf3, 0x0f, 0xae, 0xc8],       // rdgsbase eax
				&[0xf3, 0x0f, 0xae, 0xd8],       // wrgsbase eax
				&[0xf3, 0x0f, 0xae, 0xd0],       // wrfsbase eax
				&[0x0f, 0xb4, 0x00],             // lfs eax, [rax]
			],
		),
		(
			"unvirtualized processor state",
			&[
				&[0xf4],                   // hlt
				&[0x0f, 0x33],             // rdpmc
				&[0xf3, 0x0f, 0xc7, 0xf8], // rdpid rax
				&[0x0f, 0x01, 0xd1],       // xsetbv
			],
		),
		("ENTER nesting depth exceeds trace budget", &[&[0xc8, 0, 0, 31]]),
		("XLAT with an 8-bit index is not traceable", &[&[0xd7]]),
		("MMX masked store", &[&[0x0f, 0xf7, 0xc1]]),
	] {
		for bytes in encodings {
			assert_eq!(try_plan(bytes).err(), Some(reason), "{bytes:02x?}");
		}
	}
}

#[test]
fn operand_size_prefix_rejects_16_bit_near_control_flow() {
	let targets = [
		&[0xff, 0xd0][..],                   // call ax
		&[0xff, 0xe1],                       // jmp cx
		&[0xff, 0x10],                       // call word ptr [rax]
		&[0xff, 0x20],                       // jmp word ptr [rax]
		&[0xc3],                             // retw
		&[0xc2, 0, 0],                       // retw imm16
		&[0xe8, 0, 0, 0, 0],                 // call rel32 (forward)
		&[0xe8, 0xf0, 0xff, 0xff, 0xff],     // call rel32 (backward)
		&[0xe9, 0, 0, 0, 0],                 // jmp rel32 (forward)
		&[0xe9, 0xf0, 0xff, 0xff, 0xff],     // jmp rel32 (backward)
		&[0x0f, 0x84, 0, 0, 0, 0],           // je rel32 (forward)
		&[0x0f, 0x85, 0xf0, 0xff, 0xff, 0xff], // jne rel32 (backward)
		&[0xeb, 0],                          // jmp rel8 (forward)
		&[0xeb, 0xfe],                       // jmp rel8 (backward)
		&[0x74, 0],                          // je rel8 (forward)
		&[0x75, 0xfe],                       // jne rel8 (backward)
		&[0xe0, 0],                          // loopne rel8
		&[0xe1, 0],                          // loope rel8
		&[0xe2, 0],                          // loop rel8
		&[0xe3, 0],                          // jrcxz rel8
	];
	for target in targets {
		for (prefixes, refused) in [
			(&[0x66][..], true),
			(&[0x48, 0x66], true),             // a REX before a legacy prefix is void
			(&[0x66, 0x48, 0x40], true),       // the last REX wins
			(&[0x66, 0x48, 0x2e], true),       // any legacy prefix voids it
			(&[0x66, 0x48, 0x66], true),
			(&[0x66, 0x48], false),            // REX.W overrides 66
			(&[0x66, 0x66, 0x48], false),      // __tls_get_addr sequence (data16 data16 rex64)
			(&[0x66, 0x40, 0x48], false),
			(&[0x48, 0x66, 0x48], false),
			(&[0x48], false),
			(&[], false),
		] {
			let bytes = [prefixes, target].concat();
			let expected = refused.then_some("16-bit near control flow");
			assert_eq!(try_plan(&bytes).err(), expected, "{bytes:02x?}");
		}
	}
	// Address-size prefix (67) combined with 66 still leaves 16-bit operand size unless REX.W follows.
	for bytes in [
		&[0x66, 0x67, 0xe3, 0][..], // jecxz with 66
		&[0x67, 0x66, 0xe2, 0],     // loop (ecx) with 66
		&[0x66, 0x67, 0xe1, 0],     // loope (ecx) with 66
		&[0x66, 0x67, 0xe0, 0],     // loopne (ecx) with 66
	] {
		assert_eq!(try_plan(bytes).err(), Some("16-bit near control flow"), "{bytes:02x?}");
	}
	for bytes in [
		&[0x66, 0x66, 0x48, 0xe8, 0, 0, 0, 0][..], // __tls_get_addr call
		&[0x66, 0x67, 0x48, 0xe8, 0, 0, 0, 0],     // REX.W overrides 66 after 67
		&[0xf3, 0xc3],                             // repz ret
		&[0x66, 0x0f, 0x05],                       // 66-prefixed syscall is unaffected
	] {
		assert!(try_plan(bytes).is_ok(), "rejected valid bytes {bytes:02x?}");
	}
}

/// Translation reads only the bytes it was given. `rip` is where the guest runs them.
#[test]
fn translate_reads_only_the_bytes_it_was_given() {
	let bytes = [
		0x48, 0x89, 0xd8, // mov rax, rbx
		0x48, 0x83, 0xc0, 0x07, // add rax, 7
		0x0f, 0xa2, // cpuid, a terminal that copies nothing
	];
	for mode in 0..2 {
		let mut cache = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let mut jit = Jit::new(cache.as_mut_ptr() as u64);
		// The first page is never mapped.
		let (code, end) = jit.translate(0x100, 0x100, mode, &bytes, None).unwrap().unwrap();
		assert_eq!(end, 0x100 + bytes.len() as u64);
		let at = (code - state::CODE) as usize;
		let emitted = &cache[at..(jit.test_code_end(mode) - state::CODE) as usize];
		for copied in [&bytes[..3], &bytes[3..7]] {
			assert!(emitted.windows(copied.len()).any(|w| w == copied), "{copied:02x?} was not copied");
		}
	}
}

#[test]
fn legality_gate_rejects_unvirtualized_fpu_and_xsave_state() {
	for bytes in [
		&[0xd9, 0x30][..],       // fstenv [rax]
		&[0xdd, 0x30][..],       // fsave [rax]
		&[0x0f, 0xae, 0x30][..], // xsaveopt [rax]
		&[0x0f, 0xc7, 0x20][..], // xsavec [rax]
	] {
		assert_eq!(try_plan(bytes).err(), Some("unvirtualized processor state"), "{bytes:02x?}");
	}
}

#[test]
fn prefixed_short_counter_branches_target_after_the_short_jump() {
	let mut guest = memmap2::MmapMut::map_anon(4096).unwrap();
	let rip = guest.as_mut_ptr() as u64;
	guest[..6].copy_from_slice(&[0x2e, 0x40, 0xe3, 0x00, 0xc3, 0xc3]);
	let mut cache = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut jit = Jit::new(cache.as_mut_ptr() as u64);
	let (code, _) = jit.translate(rip, rip, 1, &guest[..7], None).unwrap().unwrap();
	let offset = usize::try_from(code - state::CODE).unwrap();
	let mut decoder = Decoder::with_ip(64, &cache[offset..], code, DecoderOptions::NONE);
	let mut found = false;
	while decoder.can_decode() && decoder.ip() < jit.test_code_end(1) {
		let i = decoder.decode();
		if i.code().is_jcx_short() || i.code().is_loopcc() {
			assert_eq!(i.near_branch_target(), i.next_ip() + 2, "short branch did not hop over the rel32 jump");
			found = true;
		}
	}
	assert!(found, "translated block did not contain the short counter branch");
}

#[test]
fn rip_relocation_checks_both_ends_of_the_encoded_instruction() {
	let mut instruction = Instruction::with2(
		Code::Mov_r64_rm64,
		Register::RAX,
		MemoryOperand::with_base(Register::RIP),
	)
	.unwrap();
	let base = 0x1000_0000_0000;
	instruction.set_ip(base);
	let mut emit = Emit {
		entries: 0,
		buf: Vec::new(),
		base,
	};
	instruction.set_memory_displacement64(base + i32::MAX as u64 - 14);
	instruction.set_memory_displ_size(4);
	assert!(emit.relocated(instruction, &[]).is_none());
	let mut far_emit = Emit {
		entries: 0,
		buf: Vec::new(),
		base,
	};
	instruction.set_memory_displacement64(base + i32::MAX as u64 + 1);
	let (reg, spilled) = far_emit.relocated(instruction, &[]).expect("a far operand borrows a register");
	// The guest value is in S4 exactly from the end of the spill, which comes first.
	let mut spill = Emit {
		entries: 0,
		buf: Vec::new(),
		base,
	};
	spill.store(SCRATCH_S4, reg);
	assert_eq!(spilled, spill.ip());
	assert!(far_emit.buf.starts_with(&spill.buf));
	instruction.set_memory_displacement64(base - i32::MAX as u64 + 14);
	let mut lower_emit = Emit {
		entries: 0,
		buf: Vec::new(),
		base,
	};
	assert!(lower_emit.relocated(instruction, &[]).is_none());
	instruction.set_memory_displacement64(base - i32::MAX as u64 - 1);
	assert!(lower_emit.relocated(instruction, &[]).is_some());
}

#[test]
fn xlatb_fails_closed_before_address_emission() {
	assert!(matches!(try_plan(&[0xd7]), Err("XLAT with an 8-bit index is not traceable")));
}

#[test]
fn avx2_gather_records_its_index_and_mask() {
	let p = planned(
		Instruction::with3(
			Code::VEX_Vpgatherdd_ymm_vm32y_ymm,
			Register::YMM0,
			MemoryOperand::with_base_index_scale(Register::RAX, Register::YMM1, 4),
			Register::YMM2,
		)
		.unwrap(),
	);
	assert_eq!(
		kinds(&p),
		[Kind::Gather {
			size: 4,
			index: 4,
			scale: 4,
			index_bytes: 32,
			mask_bytes: 32
		}]
	);
	assert_eq!(p[0].regs, [Register::YMM1, Register::YMM2]);
	let p = planned(
		Instruction::with3(
			Code::VEX_Vgatherqpd_xmm_vm64x_xmm,
			Register::XMM0,
			MemoryOperand::with_base_index_scale(Register::RAX, Register::XMM1, 8),
			Register::XMM2,
		)
		.unwrap(),
	);
	assert_eq!(
		kinds(&p),
		[Kind::Gather {
			size: 8,
			index: 8,
			scale: 8,
			index_bytes: 16,
			mask_bytes: 16
		}]
	);
}

#[test]
fn evex_planning_refuses_without_avx512f() {
	let mut e = Encoder::new(64);
	e.encode(
		&Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM0,
			MemoryOperand::with_base(Register::RAX),
		)
		.unwrap(),
		0x1000,
	)
	.unwrap();
	assert!(matches!(
		try_plan_on(&e.take_buffer(), false, false),
		Err("AVX-512 requires a host with AVX-512F and AVX-512BW")
	));
}

#[test]
fn avx512f_without_bw_refuses_before_emitting_kmovq() {
	let mut e = Encoder::new(64);
	e.encode(
		&Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM0,
			MemoryOperand::with_base(Register::RAX),
		)
		.unwrap(),
		0x1000,
	)
	.unwrap();
	assert!(matches!(
		try_plan_on(&e.take_buffer(), true, false),
		Err("AVX-512 requires a host with AVX-512F and AVX-512BW")
	));
}

#[test]
fn record_vector_sources_are_unmasked_and_leave_k1_untouched() {
	let mut e = Emit {
		entries: 0,
		buf: Vec::new(),
		base: 0x1000,
	};
	e.record(&[
		Src::Vector(Register::ZMM0),
		Src::Vector(Register::YMM16),
		Src::Vector(Register::XMM16),
	]);
	let mut decoder = Decoder::with_ip(64, &e.buf, e.base, DecoderOptions::NONE);
	let mut evex = 0;
	while decoder.can_decode() {
		let i = decoder.decode();
		if i.encoding() == EncodingKind::EVEX {
			evex += 1;
			assert_eq!(i.op_mask(), Register::None, "{i:?}");
			assert!(!i.zeroing_masking(), "{i:?}");
			let mut info = InstructionInfoFactory::new();
			assert!(!info.info(&i).used_registers().iter().any(|r| r.register().is_k()), "{i:?}");
		}
		assert!(!matches!(i.code(), Code::VEX_Kmovq_r64_kr | Code::VEX_Kmovq_kr_r64), "{i:?}");
	}
	assert_eq!(evex, 3);
}

#[test]
fn masked_loads_and_stores_record_their_mask() {
	let load = planned(
		Instruction::with3(
			Code::VEX_Vpmaskmovd_ymm_ymm_m256,
			Register::YMM0,
			Register::YMM1,
			MemoryOperand::with_base(Register::RAX),
		)
		.unwrap(),
	);
	assert_eq!(
		kinds(&load),
		[Kind::Masked {
			size: 4,
			rw: Rw::Read,
			mask_bytes: 32
		}]
	);
	assert_eq!(load[0].regs, [Register::YMM1]);
	let store = planned(
		Instruction::with3(
			Code::VEX_Vmaskmovpd_m128_xmm_xmm,
			MemoryOperand::with_base(Register::RAX),
			Register::XMM3,
			Register::XMM4,
		)
		.unwrap(),
	);
	assert_eq!(
		kinds(&store),
		[Kind::Masked {
			size: 8,
			rw: Rw::Write,
			mask_bytes: 16
		}]
	);
	assert_eq!(store[0].regs, [Register::XMM3]);
	// maskmovdqu xmm0, xmm1 stores xmm0's bytes that xmm1 selects to [rdi].
	let dqu = plan_bytes(&[0x66, 0x0f, 0xf7, 0xc1]);
	assert_eq!(
		kinds(&dqu),
		[Kind::Masked {
			size: 1,
			rw: Rw::Write,
			mask_bytes: 16
		}]
	);
	assert_eq!((dqu[0].regs[0], dqu[0].mem[0].base()), (Register::XMM1, Register::RDI));
}

#[test]
fn untraceable_vector_accesses_fail() {
	if !(std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")) {
		return;
	}
	let mut i = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM0,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::ZMM1, 4),
	)
	.unwrap();
	i.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&i, 0x1000).unwrap();
	let gathered = try_plan(&e.take_buffer()).unwrap();
	assert!(matches!(
		gathered[0].kind,
		Kind::EvexGather {
			size: 4,
			rw: Rw::Read,
			index: 4,
			scale: 4,
			index_bytes: 64,
			lanes: 16
		}
	));
	let mut gather32 = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM0,
		MemoryOperand::with_base_index_scale(Register::EAX, Register::ZMM1, 4),
	)
	.unwrap();
	gather32.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&gather32, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("gather or scatter with a 32-bit address size")));
	let tile = Instruction::with1(Code::VEX_Ldtilecfg_m512, MemoryOperand::with_base(Register::RAX)).unwrap();
	let mut e = Encoder::new(64);
	e.encode(&tile, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("AMX tile state")));
	// maskmovq mm0, mm1.
	assert!(matches!(try_plan(&[0x0f, 0xf7, 0xc1]), Err("MMX masked store")));
	let mut insert = Instruction::with4(
		Code::EVEX_Vinserti32x4_zmm_k1z_zmm_xmmm128_imm8,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
		2,
	)
	.unwrap();
	insert.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&insert, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	let mut scalar = Instruction::with3(
		Code::EVEX_Vaddss_xmm_k1z_xmm_xmmm32_er,
		Register::XMM0,
		Register::XMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	scalar.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&scalar, 0x1000).unwrap();
	assert!(matches!(
		try_plan(&e.take_buffer()).unwrap()[0].kind,
		Kind::EvexMasked {
			size: 4,
			rw: Rw::Read,
			lanes: 1,
			layout: Layout::Lanes,
		}
	));
	let mut compare = Instruction::with3(
		Code::EVEX_Vpcmpeqb_kr_k1_ymm_ymmm256,
		Register::K1,
		Register::YMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	compare.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&compare, 0x1000).unwrap();
	assert!(matches!(
		try_plan(&e.take_buffer()).unwrap()[0].kind,
		Kind::EvexMasked {
			size: 1,
			rw: Rw::Read,
			lanes: 32,
			layout: Layout::Lanes,
		}
	));
	let mut broadcast = Instruction::with2(
		Code::EVEX_Vbroadcastf32x4_zmm_k1z_m128,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	broadcast.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&broadcast, 0x1000).unwrap();
	assert!(matches!(
		try_plan(&e.take_buffer()).unwrap()[0].kind,
		Kind::EvexMasked {
			size: 16,
			rw: Rw::Read,
			lanes: 16,
			layout: Layout::Broadcast,
		}
	));
	let mut permute = Instruction::with3(
		Code::EVEX_Vpermq_zmm_k1z_zmmm512b64_imm8,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
		1,
	)
	.unwrap();
	permute.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&permute, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	let mut shuffle = Instruction::with4(
		Code::EVEX_Vshufi32x4_zmm_k1z_zmm_zmmm512b32_imm8,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
		1,
	)
	.unwrap();
	shuffle.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&shuffle, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	let mut duplicate = Instruction::with2(
		Code::EVEX_Vmovddup_zmm_k1z_zmmm512,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	duplicate.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&duplicate, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	let mut bit_shuffle = Instruction::with3(
		Code::EVEX_Vpshufbitqmb_kr_k1_zmm_zmmm512,
		Register::K1,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	bit_shuffle.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&bit_shuffle, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	for instruction in [
		Instruction::with3(
			Code::EVEX_Vpermb_zmm_k1z_zmm_zmmm512,
			Register::ZMM0,
			Register::ZMM1,
			MemoryOperand::with_base(Register::RAX),
		),
		Instruction::with3(
			Code::EVEX_Vunpcklps_zmm_k1z_zmm_zmmm512b32,
			Register::ZMM0,
			Register::ZMM1,
			MemoryOperand::with_base(Register::RAX),
		),
		Instruction::with2(
			Code::EVEX_Vpconflictd_zmm_k1z_zmmm512b32,
			Register::ZMM0,
			MemoryOperand::with_base(Register::RAX),
		),
	] {
		let mut instruction = instruction.unwrap();
		instruction.set_op_mask(Register::K2);
		let mut e = Encoder::new(64);
		e.encode(&instruction, 0x1000).unwrap();
		assert!(matches!(try_plan(&e.take_buffer()), Err("EVEX masked non-elementwise memory form")));
	}
	let mut vector_shift = Instruction::with3(
		Code::EVEX_Vpsllvd_zmm_k1z_zmm_zmmm512b32,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	vector_shift.set_op_mask(Register::K2);
	assert_eq!(
		kinds(&planned(vector_shift)),
		[Kind::EvexMasked {
			size: 4,
			rw: Rw::Read,
			lanes: 16,
			layout: Layout::Lanes,
		}]
	);
	let mut count_shift = Instruction::with3(
		Code::EVEX_Vpslld_zmm_k1z_zmm_xmmm128,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	count_shift.set_op_mask(Register::K2);
	let mut e = Encoder::new(64);
	e.encode(&count_shift, 0x1000).unwrap();
	assert!(matches!(
		try_plan(&e.take_buffer()),
		Err("EVEX masked vector shift count")
	));
}

#[test]
fn evex_masked_memory_records_k_masks_and_zmm_lanes() {
	if !(std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")) {
		return;
	}
	let mut load = Instruction::with2(
		Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
		Register::ZMM0,
		MemoryOperand::with_base_displ(Register::RAX, 0x200),
	)
	.unwrap();
	load.set_op_mask(Register::K3);
	let p = planned(load);
	assert_eq!(
		kinds(&p),
		[Kind::EvexMasked {
			size: 4,
			rw: Rw::Read,
			lanes: 16,
			layout: Layout::Lanes,
		}]
	);
	assert_eq!(p[0].regs, [Register::K3]);
	assert_eq!(p[0].mem[0].displacement(), 0x200);

	let mut store = Instruction::with2(
		Code::EVEX_Vmovdqu64_zmmm512_k1z_zmm,
		MemoryOperand::with_base(Register::RAX),
		Register::ZMM1,
	)
	.unwrap();
	store.set_op_mask(Register::K2);
	let p = planned(store);
	assert_eq!(
		kinds(&p),
		[Kind::EvexMasked {
			size: 8,
			rw: Rw::Write,
			lanes: 8,
			layout: Layout::Lanes,
		}]
	);
	assert_eq!(p[0].regs, [Register::K2]);

	let mut convert = Instruction::with2(
		Code::EVEX_Vcvtpd2ps_ymm_k1z_zmmm512b64_er,
		Register::YMM2,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	convert.set_is_broadcast(true);
	convert.set_op_mask(Register::K4);
	let p = planned(convert);
	assert_eq!(
		kinds(&p),
		[Kind::EvexMasked {
			size: 8,
			rw: Rw::Read,
			lanes: 8,
			layout: Layout::Broadcast,
		}]
	);

	let mut narrow = Instruction::with2(
		Code::EVEX_Vpmovdb_xmmm128_k1z_zmm,
		MemoryOperand::with_base(Register::RAX),
		Register::ZMM3,
	)
	.unwrap();
	narrow.set_op_mask(Register::K5);
	let p = planned(narrow);
	assert_eq!(
		kinds(&p),
		[Kind::EvexMasked {
			size: 1,
			rw: Rw::Write,
			lanes: 16,
			layout: Layout::Lanes,
		}]
	);

	let mut widen = Instruction::with2(
		Code::EVEX_Vpmovzxbd_zmm_k1z_xmmm128,
		Register::ZMM4,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	widen.set_op_mask(Register::K6);
	let p = planned(widen);
	assert_eq!(
		kinds(&p),
		[Kind::EvexMasked {
			size: 1,
			rw: Rw::Read,
			lanes: 16,
			layout: Layout::Lanes,
		}]
	);

	let mut gather = Instruction::with2(
		Code::EVEX_Vpgatherqq_zmm_k1_vm64z,
		Register::ZMM5,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::ZMM6, 8),
	)
	.unwrap();
	gather.set_op_mask(Register::K2);
	assert_eq!(
		kinds(&planned(gather)),
		[Kind::EvexGather {
			size: 8,
			rw: Rw::Read,
			index: 8,
			scale: 8,
			index_bytes: 64,
			lanes: 8,
		}]
	);

	let mut scatter = Instruction::with2(
		Code::EVEX_Vpscatterqq_vm64z_k1_zmm,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::ZMM6, 8),
		Register::ZMM5,
	)
	.unwrap();
	scatter.set_op_mask(Register::K3);
	assert_eq!(
		kinds(&planned(scatter)),
		[Kind::EvexGather {
			size: 8,
			rw: Rw::Write,
			index: 8,
			scale: 8,
			index_bytes: 64,
			lanes: 8,
		}]
	);

	let mut ifma = Instruction::with3(
		Code::EVEX_Vpmadd52luq_zmm_k1z_zmm_zmmm512b64,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	ifma.set_op_mask(Register::K2);
	assert!(matches!(planned(ifma)[0].kind, Kind::EvexMasked { size: 8, lanes: 8, .. }));

	let mut test_mask = Instruction::with3(
		Code::EVEX_Vptestmd_kr_k1_zmm_zmmm512b32,
		Register::K1,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	test_mask.set_op_mask(Register::K2);
	assert!(matches!(planned(test_mask)[0].kind, Kind::EvexMasked { size: 4, lanes: 16, .. }));

	let mut blend = Instruction::with3(
		Code::EVEX_Vpblendmd_zmm_k1z_zmm_zmmm512b32,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	blend.set_op_mask(Register::K2);
	assert!(matches!(planned(blend)[0].kind, Kind::EvexMasked { size: 4, lanes: 16, .. }));

	let mut sign_extend = Instruction::with2(
		Code::EVEX_Vpmovsxbd_zmm_k1z_xmmm128,
		Register::ZMM0,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	sign_extend.set_op_mask(Register::K2);
	assert!(matches!(planned(sign_extend)[0].kind, Kind::EvexMasked { size: 1, lanes: 16, .. }));

	let mut rotate = Instruction::with3(
		Code::EVEX_Vprolvd_zmm_k1z_zmm_zmmm512b32,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	rotate.set_op_mask(Register::K2);
	assert!(matches!(planned(rotate)[0].kind, Kind::EvexMasked { size: 4, lanes: 16, .. }));

	let mut fp16_fma = Instruction::with3(
		Code::EVEX_Vfmadd132ph_zmm_k1z_zmm_zmmm512b16_er,
		Register::ZMM0,
		Register::ZMM1,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	fp16_fma.set_op_mask(Register::K2);
	assert!(matches!(planned(fp16_fma)[0].kind, Kind::EvexMasked { size: 2, lanes: 32, .. }));
}

#[test]
fn every_planned_event_fits_a_block() {
	for kind in [
		Kind::Gather {
			size: 4,
			index: 8,
			scale: 1,
			index_bytes: 32,
			mask_bytes: 32,
		},
		Kind::Rep {
			kind: RepKind::Movs,
			size: 1,
			first: Rw::Read,
			second: Some(Rw::Write),
		},
		Kind::EvexGather {
			size: 8,
			rw: Rw::Read,
			index: 8,
			scale: 8,
			index_bytes: 64,
			lanes: 8,
		},
		Kind::EvexMasked {
			size: 4,
			rw: Rw::Read,
			lanes: 16,
			layout: Layout::Lanes,
		},
	] {
		assert!(2 + kind.entries() as u64 <= MAX_ENTRIES);
	}
}

/// Keep the first block buffered when its successor forces a cache flush. Both
/// translations must still describe the same trace after the storage is reused.
#[test]
fn exhaustion_keeps_buffered_events_and_repeats_the_count() {
	use crate::{Cpuid, Dbt, process::Launch, sim::Costs};
	let guest = [0x8bu8, 7, 0x0f, 5, 0x8b, 6, 0x0f, 5];
	let rip = guest.as_ptr() as u64;
	let run = |exhaust: bool| {
		// No translated code runs here. Only the writable view is needed.
		let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let mut d = Dbt::new(
			Cpuid::default(),
			Launch::new(None, None, String::new(), false),
			code.as_mut_ptr() as u64,
		);
		d.mem.insert(rip, rip + 8, libc::PROT_READ | libc::PROT_EXEC, None);
		d.mode = 1;
		let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
		// SAFETY: this test owns the zeroed scratch mapping for the duration of the translation.
		let s = unsafe { &mut *memory.as_mut_ptr().cast::<state::State>() };
		Dbt::reset_trace(s);
		let mut trace = Vec::new();
		for at in [rip, rip + 4, rip] {
			if exhaust {
				let c = &mut d.jit.caches[1];
				c.cursor = c.end;
			}
			d.code_for(s, at);
			let block = d.jit.infos.iter().rev().find(|i| i.addr == at).unwrap();
			trace.extend([u64::from(block.first_event), 0x1000]);
		}
		assert_eq!(d.jit.infos.len(), if exhaust { 3 } else { 2 });
		d.sim.process(&trace, &d.jit.events, &d.jit.infos);
		let mut total = Costs::default();
		for (_, cost) in d.sim.block_costs(&d.jit.infos) {
			total.add(&cost);
		}
		total
	};
	let baseline = run(false);
	assert_eq!(baseline.ir(), 6);
	assert_eq!(baseline, run(true));
}
