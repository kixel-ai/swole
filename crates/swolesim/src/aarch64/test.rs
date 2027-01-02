use super::*;
#[test]
fn exact_operand_decoding_does_not_treat_immediates_as_registers() {
	let movz = decode_one(0xd280_0000, 0x1000, "movz").unwrap();
	assert_eq!(movz.uses, vec![RegisterUse::general(0, true, 0)]);
	let add = decode_one(0x9100_0040, 0x1000, "add").unwrap();
	assert_eq!(
		add.uses,
		vec![RegisterUse::general(0, true, 0), RegisterUse::general(2, false, 5)]
	);
	let stxr = decode_one(0x8800_7c20, 0x1000, "stxr").unwrap();
	assert!(stxr.uses.contains(&RegisterUse::general(0, true, 16)));
	assert!(stxr.uses.contains(&RegisterUse::general(0, false, 0)));
	let pair = decode_one(0xa9bf_47f0, 0x1000, "stp_pre").unwrap();
	assert!(pair.uses.contains(&RegisterUse::general(31, true, 5)));
	let movk = decode_one(0xf280_0021, 0x1000, "movk").unwrap();
	assert!(movk.uses.contains(&RegisterUse::general(1, false, 0)));
	let cbz = decode_one(0x3400_0041, 0x1000, "cbz").unwrap();
	assert!(matches!(
		cbz.kind,
		InstructionKind::CompareBranch {
			register: 1,
			width: 32,
			..
		}
	));
	let tbz = decode_one(0x3600_0041, 0x1000, "tbz").unwrap();
	assert!(matches!(
		tbz.kind,
		InstructionKind::TestBranch {
			register: 1,
			width: 32,
			..
		}
	));
	let udiv = decode_one(0x1ac2_0c20, 0x1000, "udiv").unwrap();
	assert!(udiv.uses.contains(&RegisterUse::general(2, false, 16)));
	let ccmp = decode_one(0xfa42_0000, 0x1000, "ccmp").unwrap();
	assert!(!ccmp.uses.iter().any(|usage| usage.number == 0 && usage.write));
	let bfm = decode_one(0xb340_0fe0, 0x1000, "bfm").unwrap();
	assert_eq!(
		bfm.uses
			.iter()
			.filter(|usage| usage.class == RegisterClass::General)
			.count(),
		2
	);
	let fmov = decode_one(0x1e270000 | (28 << 5), 0x1000, "fmov").unwrap();
	assert!(fmov.uses.contains(&RegisterUse::general(28, false, 5)));
	let umov = decode_one(0x0e003c00 | (28 << 5), 0x1000, "umov").unwrap();
	assert!(umov.uses.contains(&RegisterUse::vector(28, false, 5)));
	let mov_x28 = decode_one(0x4e18_3c1c, 0x1000, "umov_x28").unwrap();
	assert_eq!(
		mov_x28.uses,
		vec![RegisterUse::general(28, true, 0), RegisterUse::vector(0, false, 5)]
	);
	let smov_w28 = decode_one(0x0e01_2c1c, 0x1000, "smov_w28").unwrap();
	assert_eq!(
		smov_w28.uses,
		vec![RegisterUse::general(28, true, 0), RegisterUse::vector(0, false, 5)]
	);
	for (word, source, destination) in [
		(0x1e62_0000, true, false),
		(0x1e63_0000, true, false),
		(0x9e22_0000, true, false),
		(0x9e23_0000, true, false),
		(0x9e70_0000, false, true),
		(0x9e68_0000, false, true),
		(0x1e26_0000, false, true),
		(0x1e27_0000, true, false),
		(0x9e66_0000, false, true),
		(0x9e67_0000, true, false),
	] {
		let word = word | (28 << if source { 5 } else { 0 }) | (30 << if source { 0 } else { 5 });
		let decoded = decode_one(word, 0x1000, "scalar_fp").unwrap();
		assert!(
			decoded
				.uses
				.iter()
				.any(|usage| usage.number == 28 && usage.write == destination)
		);
		assert!(decoded.uses.iter().any(|usage| usage.number == 30));
	}
	assert!(decode_one(0x1e66_0000, 0x1000, "unallocated_fmov").is_err());
	for word in [0x1e62_2b80, 0x1e62_3b80, 0x1e62_2f80] {
		let decoded = decode_one(word, 0x1000, "scalar_fp_arithmetic").unwrap();
		assert!(decoded.uses.iter().all(|usage| usage.class == RegisterClass::Vector));
	}
	for (word, write) in [(0x1e18_f01c, true), (0x1e02_f380, false)] {
		let decoded = decode_one(word, 0x1000, "fixed_fp").unwrap();
		assert!(
			decoded
				.uses
				.iter()
				.any(|usage| usage.number == 28 && usage.write == write)
		);
	}
	let dup = decode_one(0x0e04_0780, 0x1000, "dup_vector_element").unwrap();
	assert!(dup.uses.iter().all(|usage| usage.class == RegisterClass::Vector));
}

#[test]
fn optional_simd_operands_are_the_registers_each_form_has() {
	// Every field names a register no other does, so an opcode bit read as one shows.
	let (d, n, m) = (28, 30, 31);
	for (word, name, reads_destination, reads_second) in [
		(0x4e28_4800, "aese", true, false),
		(0x4e28_5800, "aesd", true, false),
		(0x4e28_6800, "aesmc", false, false),
		(0x4e28_7800, "aesimc", false, false),
		(0x0ee0_e000, "pmull", false, true),
		(0x4ee0_e000, "pmull2", false, true),
		(0x5e00_0000, "sha1c", true, true),
		(0x5e00_1000, "sha1p", true, true),
		(0x5e00_2000, "sha1m", true, true),
		(0x5e00_3000, "sha1su0", true, true),
		(0x5e28_0800, "sha1h", false, false),
		(0x5e28_1800, "sha1su1", true, false),
		(0x5e00_4000, "sha256h", true, true),
		(0x5e00_5000, "sha256h2", true, true),
		(0x5e00_6000, "sha256su1", true, true),
		(0x5e28_2800, "sha256su0", true, false),
		(0xce60_8000, "sha512h", true, true),
		(0xce60_8400, "sha512h2", true, true),
		(0xce60_8800, "sha512su1", true, true),
		(0xcec0_8000, "sha512su0", true, false),
		(0xce60_8c00, "rax1", false, true),
		(0xce80_fc00, "xar", false, true),
		(0x0e80_9400, "sdot", true, true),
		(0x6fa0_e800, "udot indexed", true, true),
		(0x2e40_8400, "sqrdmlah", true, true),
		(0x7fa0_f800, "sqrdmlsh indexed", true, true),
	] {
		let word = word | d | n << 5 | if reads_second { m << 16 } else { 0 };
		let decoded = decode_one(word, 0x1000, name).unwrap();
		assert!(matches!(decoded.kind, InstructionKind::FpNeon { .. }), "{name}");
		assert_eq!(
			(decoded.memory, decoded.memory_size, decoded.instruction_count),
			(MemoryAccess::None, 0, 1),
			"{name}"
		);
		let mut uses = vec![
			RegisterUse::vector(d as u8, true, 0),
			RegisterUse::vector(n as u8, false, 5),
		];
		if reads_destination {
			uses.push(RegisterUse::vector(d as u8, false, 0));
		}
		if reads_second {
			uses.push(RegisterUse::vector(m as u8, false, 16));
		}
		assert_eq!(decoded.uses, uses, "{name}");
	}
}

#[test]
fn addressing_modes_are_not_cross_classified() {
	let unsigned = decode_one(0x3960_0820, 0x1000, "unsigned").unwrap();
	assert!(!unsigned.uses.iter().any(|usage| usage.number == 3));
	let pair_exclusive = decode_one(0xc87f_9840, 0x1000, "ldaxp").unwrap();
	assert!(matches!(
		pair_exclusive.kind,
		InstructionKind::Exclusive { load: true, .. }
	));
	assert!(
		!pair_exclusive
			.uses
			.iter()
			.any(|usage| usage.number == 31 && usage.shift == 16)
	);
	let post = decode_one(0xa8c2_7bfd, 0x1000, "ldp_post").unwrap();
	let mut out = Vec::new();
	memory_effective_address(&mut out, &post, 16, 17, 16);
	assert_eq!(out, vec![add_imm(16, 31, 0)]);
	let neon_register = decode_one(0x3ce2_7820, 0x1000, "ldr_q_register").unwrap();
	let mut out = Vec::new();
	memory_effective_address(&mut out, &neon_register, 16, 17, 16);
	assert!(out.contains(&add_reg_extended(16, 16, 17, 3, 4)));
}

#[test]
fn structure_widths_cover_multiple_and_single_structure_tables() {
	for (word, width) in [
		(0x4c40_0000, 64),
		(0x4c40_4000, 48),
		(0x4c40_a000, 32),
		(0x4c40_6000, 48),
		(0x4c40_7000, 16),
		(0x4d40_c800, 4),
		(0x0d40_0000, 1),
	] {
		assert_eq!(
			decode_one(word, 0x1000, "structure").unwrap().memory_size,
			width,
			"{word:#x}"
		);
	}
	for word in [0x4c40_1000, 0x4c40_3000, 0x4d40_d000, 0x0d40_4400, 0x0d40_8800] {
		assert!(decode_one(word, 0x1000, "unallocated_structure").is_err(), "{word:#x}");
	}
	for (word, width) in [(0x0d40_1000, 1), (0x0d40_4800, 2), (0x0d40_9000, 4)] {
		assert_eq!(decode_one(word, 0x1000, "single_lane").unwrap().memory_size, width);
	}
	assert!(decode_one(0x0d40_9400, 0x1000, "bad_d_lane").is_err());
}

#[test]
fn memory_event_widths_follow_each_aarch64_encoding_class() {
	let cases = [
		(0x3940_0020, 1),  // LDRB W0, [X1]
		(0x7940_0020, 2),  // LDRH W0, [X1]
		(0xb940_0020, 4),  // LDR W0, [X1]
		(0xf940_0020, 8),  // LDR X0, [X1]
		(0xa900_0440, 16), // STP X0, X1, [X2]
		(0xad00_0440, 32), // STP Q0, Q1, [X2]
		(0x885f_fc20, 4),  // LDAXR W0, [X1]
		(0xc85f_fc20, 8),  // LDAXR X0, [X1]
		(0x1c00_0000, 4),  // LDR S0, literal
		(0x5c00_0000, 8),  // LDR D0, literal
		(0x9c00_0000, 16), // LDR Q0, literal
	];
	for (word, size) in cases {
		assert_eq!(
			decode_one(word, 0x1000, "widths").unwrap().memory_size,
			size,
			"{word:#x}"
		);
	}
	assert_eq!(decode_one(0x9800_0000, 0x1000, "ldrsw").unwrap().memory_size, 4);
	assert_eq!(
		decode_one(0xb980_0020, 0x1000, "ldrsw").unwrap().memory,
		MemoryAccess::Read
	);
	for (word, access, size) in [
		(0xb900_0020, MemoryAccess::Write, 4),  // STR W0, [X1]
		(0xa900_0440, MemoryAccess::Write, 16), // STP X0, X1, [X2]
		(0x3d00_0020, MemoryAccess::Write, 1),  // STR B0, [X1]
		(0x7d00_0020, MemoryAccess::Write, 2),  // STR H0, [X1]
		(0x3d80_0020, MemoryAccess::Write, 16), // STR Q0, [X1]
		(0x3d40_0020, MemoryAccess::Read, 1),   // LDR B0, [X1]
		(0x7d40_0020, MemoryAccess::Read, 2),   // LDR H0, [X1]
	] {
		let decoded = decode_one(word, 0x1000, "access").unwrap();
		assert_eq!(decoded.memory, access, "{word:#x}");
		assert_eq!(decoded.memory_size, size, "{word:#x}");
	}
	assert!(matches!(
		decode_one(0xf980_0020, 0x1000, "prfm").unwrap().kind,
		InstructionKind::Prefetch
	));
	assert!(matches!(
		decode_one(0xc87f_8440, 0x1000, "ldxp").unwrap().kind,
		InstructionKind::Exclusive { load: true, .. }
	));
	assert_eq!(decode_one(0xc87f_8440, 0x1000, "ldxp").unwrap().memory_size, 16);
	assert_eq!(
		decode_one(0x39c0_0020, 0x1000, "ldrsb").unwrap().memory,
		MemoryAccess::Read
	);
	assert_eq!(
		decode_one(0x79c0_0020, 0x1000, "ldrsh").unwrap().memory,
		MemoryAccess::Read
	);
}

#[test]
fn ordered_accesses_are_not_exclusive() {
	let ldar = decode_one(0x88df_fc20, 0x1000, "ldar").unwrap();
	assert!(matches!(ldar.kind, InstructionKind::OrderedLoadStore { load: true }));
	assert!(!ldar.is_exclusive());
	let stlr = decode_one(0x889f_fc20, 0x1000, "stlr").unwrap();
	assert!(matches!(stlr.kind, InstructionKind::OrderedLoadStore { load: false }));
	let ldaxr = decode_one(0x885f_fc20, 0x1000, "ldaxr").unwrap();
	assert!(matches!(
		ldaxr.kind,
		InstructionKind::Exclusive {
			load: true,
			acquire: true,
			..
		}
	));
}

#[test]
fn system_encodings_and_fail_closed_errors_name_function() {
	assert!(matches!(
		decode_one(0xd53b_d040, 0x1000, "tls").unwrap().kind,
		InstructionKind::System {
			register: SystemRegister::TpidrEl0,
			..
		}
	));
	assert!(matches!(
		decode_one(0xd53b_2400, 0x1000, "rndr").unwrap().kind,
		InstructionKind::System {
			register: SystemRegister::Rndr,
			..
		}
	));
	assert!(matches!(
		decode_one(0xd50b_7423, 0x1000, "dc_zva").unwrap().kind,
		InstructionKind::System {
			register: SystemRegister::DcZva,
			..
		}
	));
	let error = decode_one(0x2518_e3e0, 0x4000, "hot_loop").unwrap_err();
	assert_eq!(error.function, "hot_loop");
}

#[test]
fn decoder_rejects_unallocated_and_unsupported_op0_encodings() {
	for word in [
		0xdc00_0000,
		0xe800_0000,
		0xec00_0000,
		0xfd80_0000,
		0xa540_4000,
		0x8080_0000,
	] {
		assert!(decode_one(word, 0x1000, "decoder").is_err(), "{word:#x}");
	}
}

#[test]
fn extension_operands_distinguish_registers_from_lane_bits_and_immediates() {
	let v = RegisterUse::vector;
	let x = RegisterUse::general;
	for word in [0xce02_0c20, 0xce22_0c20] {
		assert_eq!(
			decode_one(word, 0, "eor3/bcax").unwrap().uses,
			[v(0, true, 0), v(1, false, 5), v(2, false, 16), v(3, false, 10)]
		);
	}
	// Lane 7, not v18.
	assert_eq!(
		decode_one(0x7f72_f820, 0, "sqrdmlsh").unwrap().uses,
		[v(0, true, 0), v(1, false, 5), v(0, false, 0), v(2, false, 16)]
	);
	assert_eq!(
		decode_one(0x9ac0_5f9e, 0, "crc32cx").unwrap().uses,
		[x(30, true, 0), x(28, false, 5), x(0, false, 16)]
	);
}

#[test]
fn atomic_operands_and_sizes() {
	let x = RegisterUse::general;
	for (word, size, uses) in [
		(
			0xc8bc_7c3e,
			8,
			vec![x(1, false, 5), x(28, false, 16), x(28, true, 16), x(30, false, 0)],
		),
		(
			0x4820_7c9e,
			16,
			vec![
				x(4, false, 5),
				x(0, false, 16),
				x(1, false, 16),
				x(0, true, 16),
				x(1, true, 16),
				x(30, false, 0),
				x(31, false, 0),
			],
		),
		(0xf8e3_0024, 8, vec![x(1, false, 5), x(3, false, 16), x(4, true, 0)]),
		(0x3820_803f, 1, vec![x(1, false, 5), x(0, false, 16), x(31, true, 0)]),
	] {
		let i = decode_one(word, 0, "lse").unwrap();
		assert!(matches!(i.kind, InstructionKind::LseAtomic { .. }));
		assert_eq!((i.memory, i.memory_size, i.uses), (MemoryAccess::Write, size, uses));
	}
	for word in [0xf8bf_c020, 0xf83f_d020, 0x4821_7c82, 0x0820_7c83] {
		assert!(decode_one(word, 0, "not LSE").is_err(), "{word:#x}");
	}
}

/// LDURSW's offset of -4 fills LDAPR's fixed field, and PRFM's offset may be extended or scaled.
#[test]
fn neighbours_of_ldapr_and_prefetch_keep_their_own_kinds() {
	for word in [0x389f_c020, 0x789f_c020, 0xb89f_c020] {
		let i = decode_one(word, 0x1000, "ldurs").unwrap();
		assert_eq!(
			(i.kind, i.memory),
			(InstructionKind::IntegerLoadStore, MemoryAccess::Read)
		);
	}
	for word in [0xf8a2_7820, 0xf8a2_4820, 0xf8a2_c820, 0xf8a2_f820] {
		let i = decode_one(word, 0x1000, "prfm").unwrap();
		assert_eq!((i.kind, i.memory), (InstructionKind::Prefetch, MemoryAccess::None));
	}
}

#[test]
fn decoder_classifies_prefetch_structure_and_clrex() {
	assert!(matches!(
		decode_one(0xf880_0000, 0x1000, "prfum").unwrap().kind,
		InstructionKind::Prefetch
	));
	assert!(matches!(
		decode_one(0xf8a0_6800, 0x1000, "prfm_reg").unwrap().kind,
		InstructionKind::Prefetch
	));
	assert!(matches!(
		decode_one(0x0c00_0000, 0x1000, "ld1").unwrap().kind,
		InstructionKind::NeonLoadStore
	));
	assert_eq!(decode_one(0x4c40_7000, 0x1000, "ld1").unwrap().memory_size, 16);
	assert_eq!(decode_one(0x4c40_8000, 0x1000, "ld2").unwrap().memory_size, 32);
	assert!(matches!(
		decode_one(0xd503_305f, 0x1000, "clrex").unwrap().kind,
		InstructionKind::Clrex
	));
}

#[test]
fn translation_has_shared_metadata_and_typed_exit() {
	let words = [0x9100_0040u32, 0xd400_0001];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x1000, 0x4000_0000, "svc_fixture").unwrap();
	assert_eq!(translation.blocks[0].instrs, 2);
	assert_eq!(translation.blocks[0].reads, 0);
	assert!(matches!(translation.exit, Some(DispatcherExit::Svc { immediate: 0 })));
	assert_eq!(translation.events[0].kind, Kind::Block);
	assert_eq!(translation.blocks[0].events, 0);
}

#[test]
fn far_literal_and_internal_link_relocations_use_the_correct_pc() {
	let literal = 0x9800_0000u32.to_le_bytes();
	let translation = translate_function(&literal, 0x1000, 0x4000_0000, "ldrsw").unwrap();
	assert!(translation.code.iter().any(|word| word & 0xffc0_0000 == 0xb980_0000));

	let words = [0x9400_0002u32, 0xd503_201f, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let cache = 0x4000_0000;
	let translation = translate_function(&bytes, 0x1000, cache, "bl").unwrap();
	assert!(
		translation
			.code
			.windows(4)
			.any(|window| window == mov_imm(16, 0x1004).as_slice())
	);
	assert!(translation.code.contains(&str_x(16, 28, GUEST_X30)));
}

#[test]
fn seeded_relocation_families_preserve_their_targets() {
	let pc: u64 = 0x4000_0000;
	for (delta, condition) in [(-0x1000_i64, 0), (-4, 1), (0x100, 7), (0x4000, 13)] {
		let target = pc.wrapping_add_signed(delta);
		let word = 0x5400_0000 | u32::from(condition);
		let relocated = relocate_conditional(word, pc, target, condition).unwrap();
		let decoded = decode_one(relocated[0], pc, "conditional_property").unwrap();
		assert!(matches!(decoded.kind, InstructionKind::ConditionalBranch { target: got, .. } if got == target));
	}
	for delta in [-0x1000_i64, -4, 0x100, 0x4000] {
		let target = pc.wrapping_add_signed(delta);
		let compare = relocate_compare_branch(0x3400_0000, pc, target).unwrap();
		let test = relocate_test_branch(0x3600_0000, pc, target).unwrap();
		let compare_target = decode_one(compare[0], pc, "compare_property").unwrap();
		let test_target = decode_one(test[0], pc, "test_property").unwrap();
		assert!(matches!(compare_target.kind, InstructionKind::CompareBranch { target: got, .. } if got == target));
		assert!(matches!(test_target.kind, InstructionKind::TestBranch { target: got, .. } if got == target));
	}
	for (page, delta) in [(false, 0x1000_i64), (true, 0x20_000_i64)] {
		let target = pc.wrapping_add_signed(delta);
		let word = if page { 0x9000_0000 } else { 0x1000_0000 };
		let relocated = relocate_adr(word, pc, target, page).unwrap();
		let decoded = decode_one(relocated[0], pc, "adr_property").unwrap();
		assert!(matches!(decoded.kind, InstructionKind::Adr { target: got, .. } if got == target));
	}
	let literal_target = pc + 0x400;
	let literal = relocate_literal(0x9c00_0000, pc, literal_target, true, false, "literal_property", pc).unwrap();
	let decoded = decode_one(literal[0], pc, "literal_property").unwrap();
	assert!(
		matches!(decoded.kind, InstructionKind::LiteralLoad { target, vector: true, .. } if target == literal_target)
	);
}

#[test]
fn far_relocation_expansions_and_internal_bl_target_the_right_word() {
	let pc: u64 = 0x4000_0000;
	let far = pc + (1 << 21);
	let conditional = relocate_conditional(0x5400_0000, pc, far, 0).unwrap();
	assert!(conditional.len() > 1);
	let compare = relocate_compare_branch(0x3400_0000, pc, far).unwrap();
	assert!(compare.len() > 1);
	let test = relocate_test_branch(0x3600_0000, pc, far).unwrap();
	assert!(test.len() > 1);
	let adrp = relocate_adr(0x9000_0000, pc, pc + (1 << 32), true).unwrap();
	assert!(adrp.len() > 1);
	let literal = relocate_literal(0x9c00_0000, pc, far, true, false, "far", pc).unwrap();
	assert!(literal.len() > 1);

	let words = [0x9400_0002u32, 0xd503_201f, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x1000, pc, "internal_bl").unwrap();
	let target_block = translation
		.blocks
		.iter()
		.position(|block| block.addr == 0x1008)
		.unwrap();
	let target = pc + translation.block_offsets[target_block] as u64 * 4;
	assert!(translation.code.iter().enumerate().any(|(index, word)| {
		if word & 0xfc00_0000 != 0x1400_0000 {
			return false;
		}
		let delta = sign_extend_word(word & 0x03ff_ffff, 26) * 4;
		pc.wrapping_add_signed(index as i64 * 4 + delta) == target
	}));
}

#[test]
fn translation_collects_every_typed_exit() {
	let words = [0xd400_0001u32, 0xd420_0000, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x1000, 0x4000_0000, "exits").unwrap();
	let typed: Vec<_> = translation
		.exits
		.iter()
		.filter(|site| !matches!(site.kind, DispatcherExit::Flush { .. }))
		.collect();
	assert_eq!(typed.len(), 3);
	assert!(matches!(typed[0].kind, DispatcherExit::Svc { .. }));
	assert!(matches!(typed[1].kind, DispatcherExit::Break { .. }));
	assert!(matches!(typed[2].kind, DispatcherExit::Indirect { return_: true, .. }));
}

#[test]
fn final_nonterminal_instruction_has_a_typed_fallthrough_exit() {
	let translation = translate_function(&0x9100_0040u32.to_le_bytes(), 0x1000, 0x4000_0000, "fallthrough").unwrap();
	assert!(matches!(
		translation.exit,
		Some(DispatcherExit::Fallthrough { target: 0x1004 })
	));
	assert_eq!(
		translation
			.exits
			.iter()
			.filter(|site| !matches!(site.kind, DispatcherExit::Flush { .. }))
			.count(),
		1
	);
}

#[test]
fn client_request_retains_all_five_guest_instructions() {
	let words = [0x93cc_0d8cu32, 0x93cc_358c, 0x93cc_cd8c, 0x93cc_f58c, 0xaa0a_014a];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x1000, 0x4000_0000, "client").unwrap();
	assert_eq!(translation.instructions.len(), 1);
	assert_eq!(translation.instructions[0].instruction_count, 5);
	assert_eq!(translation.blocks[0].instrs, 5);
	assert_eq!(translation.blocks[0].last, 0x1010);
	assert_eq!(
		translation
			.exits
			.iter()
			.find(|exit| matches!(exit.kind, DispatcherExit::ClientRequest))
			.unwrap()
			.next_pc,
		0x1014
	);
}

#[test]
fn flush_and_fallthrough_exit_ids_are_unique() {
	let translation = translate_function(&0x9100_0040u32.to_le_bytes(), 0x1000, 0x4000_0000, "ids").unwrap();
	let mut ids: Vec<_> = translation.exits.iter().map(|exit| exit.id).collect();
	ids.sort_unstable();
	ids.dedup();
	assert_eq!(ids.len(), translation.exits.len());
}

#[test]
fn rebasing_metadata_updates_emitted_block_markers() {
	let bytes = 0x9100_0040u32.to_le_bytes();
	let mut translation = translate_function(&bytes, 0x1000, 0x4000_0000, "rebase").unwrap();
	translation.rebase_metadata(3, 5);
	assert_eq!(translation.blocks[0].first_event, 5);
	let marker = mov_imm(16, 5);
	assert!(translation.code.windows(marker.len()).any(|window| window == marker));
	assert_eq!(translation.events[0].block, 3);
}

#[test]
fn rebasing_records_out_of_line_clrex_block_marker() {
	let words = [0x885f_fc20u32, 0x3400_0041, 0xd503_305f, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut translation = translate_function(&bytes, 0x1300, 0x4000_0000, "clrex_marker").unwrap();
	translation.rebase_metadata(9, 11);
	assert!(translation.marker_offsets.iter().all(Option::is_some));
}

#[test]
fn system_exit_retains_the_encoded_operand_register() {
	let bytes = 0xd53b_d040u32.to_le_bytes();
	let translation = translate_function(&bytes, 0x1000, 0x4000_0000, "mrs").unwrap();
	assert!(matches!(
		translation.exit,
		Some(DispatcherExit::System {
			write: false,
			operand: 0,
			..
		})
	));
}

#[test]
fn blr_materializes_the_guest_return_address_before_dispatch() {
	let word = 0xd63f_0000u32.to_le_bytes();
	let translation = translate_function(&word, 0x1000, 0x4000_0000, "blr").unwrap();
	assert!(
		translation
			.code
			.windows(4)
			.any(|window| window == mov_imm(16, 0x1004).as_slice())
	);
	let x30 = translate_function(&0xd63f_03c0u32.to_le_bytes(), 0x1000, 0x4000_0000, "blr_x30").unwrap();
	assert!(
		!x30.code
			.windows(4)
			.any(|window| window == mov_imm(30, 0x1004).as_slice())
	);
	assert!(matches!(
		x30.exit,
		Some(DispatcherExit::Indirect {
			register: 30,
			return_address: Some(0x1004),
			..
		})
	));
}

#[test]
fn exclusive_monitor_window_has_no_instrumentation_stores_and_counts_all_instructions() {
	let words = [
		0x885f_fc41u32,
		0x1100_0421,
		0x8803_fc41,
		0xd503_201f,
		0x2a01_03e0,
		0xd65f_03c0,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x6000_0000, 0x4000_0000, "exclusive_retry").unwrap();
	assert_eq!(translation.blocks[0].instrs, 6);
	let load = translation.code.iter().position(|word| *word == 0x885f_fc41).unwrap();
	let store = translation.code.iter().position(|word| *word == 0x8803_fc41).unwrap();
	assert!(
		translation.code[load..store]
			.iter()
			.all(|word| word & 0xff00_0000 != 0xf900_0000)
	);
}

#[test]
fn exclusive_monitor_stays_store_free_across_an_early_branch() {
	let words = [
		0x885f_fc41u32, // ldaxr w1, [x2]
		0x3400_0041,    // cbz w1, +8
		0x1100_0463,    // add w3, w3, #1
		0x8803_fc41,    // stlxr w3, w1, [x2]
		0xd65f_03c0,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let error = translate_function(&bytes, 0x7000_0000, 0x4000_0000, "exclusive_branch").unwrap_err();
	assert_eq!(error.function, "exclusive_branch");
	assert!(error.reason.contains("targets inside"));
}

#[test]
fn multiple_monitor_terminators_fail_closed_with_function_name() {
	let words = [
		0xc87f_9840u32, // ldaxp x0, x6, [x2]
		0x3400_0089u32, // cbz w9, fail
		0xc82a_8440u32, // stlxp w10, x0, x1, [x2]
		0x35ff_ff8au32, // cbnz w10, 0b
		0x1400_0003u32, // b done
		0xc82a_8440u32, // fail: stlxp w10, x0, x1, [x2]
		0x35ff_ff4au32, // cbnz w10, 0b
		0xd65f_03c0u32, // done: ret
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let error = translate_function(&bytes, 0x7100_0000, 0x4000_0000, "two_terminators").unwrap_err();
	assert_eq!(error.function, "two_terminators");
	assert!(error.reason.contains("multiple monitor terminators"));
}

#[test]
fn sequential_monitor_windows_remain_independent() {
	let words = [
		0x885f_fc20u32,
		0x6b02_001fu32,
		0x5400_0061u32,
		0x8803_fc24u32,
		0x35ff_ff83u32,
		0x885f_fcc5u32,
		0x6b07_00bfu32,
		0x5400_0061u32,
		0x8808_fcc9u32,
		0x35ff_ff83u32,
		0xd65f_03c0u32,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x7200_0000, 0x4000_0000, "sequential_cas").unwrap();
	assert!(translation.marker_offsets.iter().all(Option::is_some));
}

#[test]
fn monitor_branch_target_inside_window_fails_closed() {
	let words = [0x885f_fc20u32, 0x3400_0021, 0x8803_fc24, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let error = translate_function(&bytes, 0x7300_0000, 0x4000_0000, "internal_monitor_edge").unwrap_err();
	assert_eq!(error.function, "internal_monitor_edge");
	assert!(error.reason.contains("targets inside"));
}

#[test]
fn multiple_monitor_conditionals_fail_closed_with_function_name() {
	let words = [
		0xc87f_a408u32, // ldaxp x8, x9, [x0]
		0xeb02_011fu32, // cmp x8, x2
		0x5400_00a1u32, // b.ne 1f
		0xeb03_013fu32, // cmp x9, x3
		0x5400_0061u32, // b.ne 1f
		0xc82a_9404u32, // stlxp w10, x4, x5, [x0]
		0x35ff_ff4au32, // cbnz w10, 0b
		0xd65f_03c0u32, // 1: ret
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let error = translate_function(&bytes, 0x7400_0000, 0x4000_0000, "multi_conditional").unwrap_err();
	assert_eq!(error.function, "multi_conditional");
	assert!(error.reason.contains("multiple conditional branches"));
}

#[test]
fn call_return_blocks_emit_stack_events_for_shared_shadow_matching() {
	let words = [0x9400_0002u32, 0xd503_201f, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let translation = translate_function(&bytes, 0x8000, 0x4000_0000, "stack_events").unwrap();
	assert!(
		translation
			.events
			.iter()
			.filter(|event| event.kind == Kind::StackLink)
			.count() >= 2
	);
	// A return is no indirect branch, to the predictor or the counts.
	assert!(translation.events.iter().all(|event| event.kind != Kind::Indirect));
	assert!(translation.blocks.iter().all(|block| block.indirects == 0));
}

/// The test of a traced CBZ or TBZ skips the zero it would otherwise run into, to the word past it.
#[test]
fn traced_compare_and_test_branches_skip_the_whole_zero() {
	for word in [
		0x3400_0041u32, // cbz w1, +8
		0xb500_0041,    // cbnz x1, +8
		0x3618_0041,    // tbz w1, #3, +8
		0xb7f8_0041,    // tbnz x1, #63, +8
		0xb400_005c,    // cbz x28, +8
		0x3700_005e,    // tbnz w30, #0, +8
	] {
		let branch = decode_one(word, 0x1000, "branch").unwrap();
		for swap in [None, Some(11)] {
			let code = conditional_value(&branch, 9, 10, swap);
			let zero = mov_imm(9, 0);
			let at = code.len() - zero.len() - 1;
			assert_eq!(code[at + 1..], zero, "{word:#x}");
			let end = code.len() as u64 * WORD_SIZE;
			let copy = decode_one(code[at], at as u64 * WORD_SIZE, "copy").unwrap();
			let expected = match branch.kind {
				InstructionKind::CompareBranch { nonzero, width, .. } => InstructionKind::CompareBranch {
					nonzero,
					register: 10,
					width,
					target: end,
				},
				InstructionKind::TestBranch {
					nonzero, bit, width, ..
				} => InstructionKind::TestBranch {
					nonzero,
					register: 10,
					bit,
					width,
					target: end,
				},
				_ => unreachable!(),
			};
			assert_eq!(copy.kind, expected, "{word:#x}");
		}
	}
}

#[test]
fn a_structure_post_index_register_is_an_operand() {
	for (word, name) in [
		(0x4cde_7380u32, "ld1 {v0.16b}, [x28], x30"),
		(0x0d9e_0380, "st1 {v0.b}[0], [x28], x30"),
	] {
		let uses = decode_one(word, 0x1000, name).unwrap().uses;
		assert!(uses.contains(&RegisterUse::general(30, false, 16)), "{name}");
		assert!(uses.contains(&RegisterUse::general(28, true, 5)), "{name}");
	}
	// ld1 {v0.16b}, [x28], #16 names no register, and neither does the form without writeback.
	for word in [0x4cdf_7380u32, 0x4c40_7380] {
		let uses = decode_one(word, 0x1000, "ld1").unwrap().uses;
		assert!(uses.iter().all(|usage| usage.shift != 16), "{word:#x}");
	}
}
