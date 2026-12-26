use iced_x86::Encoder;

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
	let i = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE).decode();
	assert!(!i.is_invalid());
	let mut info = InstructionInfoFactory::new();
	plan(&i, info.info(&i))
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
			size: 1,
			first: Rw::Read,
			second: None
		}]
	);
	assert_eq!(
		kinds(&plan_bytes(&[0xf3, 0x48, 0xab])),
		[Kind::Rep {
			size: 8,
			first: Rw::Write,
			second: None
		}]
	);
	assert_eq!(
		kinds(&plan_bytes(&[0xf3, 0xa7])),
		[Kind::Rep {
			size: 4,
			first: Rw::Read,
			second: Some(Rw::Read)
		}]
	);
	// Without REP, a string instruction is a plain access.
	assert_eq!(kinds(&plan_bytes(&[0xa4])), [Kind::Write(1), Kind::Read(1)]);
}

#[test]
fn rep_with_a_32_bit_address_size_fails() {
	assert!(matches!(
		try_plan(&[0x67, 0xf3, 0xa4]),
		Err("REP string operation with a 32-bit address size")
	));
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
	let mut i = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM0,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::ZMM1, 4),
	)
	.unwrap();
	i.set_op_mask(Register::K1);
	let mut e = Encoder::new(64);
	e.encode(&i, 0x1000).unwrap();
	assert!(matches!(try_plan(&e.take_buffer()), Err("AVX-512 gather or scatter")));
	// maskmovq mm0, mm1.
	assert!(matches!(try_plan(&[0x0f, 0xf7, 0xc1]), Err("MMX masked store")));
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
			size: 1,
			first: Rw::Read,
			second: Some(Rw::Write),
		},
	] {
		assert!(2 + kind.entries() as u64 <= MAX_ENTRIES);
	}
}

/// Keep the first block buffered when its successor forces a cache flush. Both
/// translations must still describe the same trace after the storage is reused.
#[test]
fn exhaustion_keeps_buffered_events_and_repeats_the_count() {
	use crate::swolesim::{Cpuid, Dbt, process::Launch, sim::Costs};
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
		total.0
	};
	let baseline = run(false);
	assert_eq!(baseline[0], 6);
	assert_eq!(baseline, run(true));
}
