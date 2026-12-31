use iced_x86::{Decoder, DecoderOptions, InstructionInfoFactory};

use super::*;

/// Cycles per iteration of a loop body, with every access hitting unless `miss`.
fn cycles(code: &[u8], miss: u8) -> f64 {
	let mut factory = InstructionInfoFactory::new();
	let instrs: Vec<_> = Decoder::with_ip(64, code, 0x1000, DecoderOptions::NONE).iter().collect();
	let ops: Vec<Op> = (0..instrs.len())
		.map(|k| {
			assert!(!instrs[k].is_invalid());
			describe(&instrs[k], factory.info(&instrs[k]), k.checked_sub(1).map(|k| &instrs[k]))
		})
		.collect();
	let mut core = Core::new();
	let mut run = || {
		let mut total = 0;
		for n in 0..1000u64 {
			for (k, op) in ops.iter().enumerate() {
				if op.load {
					core.access(k as u16, n * 64, Rw::Read, miss);
				}
			}
			total += core.block(&ops);
		}
		total
	};
	run();
	run() as f64 / 1000.0
}

#[test]
fn dependencies_and_width_bound_the_core() {
	let near = |got: f64, want: f64| assert!((got - want).abs() < 0.2, "{got} is not {want}");
	// add rax, 1 (x4): a chain.
	near(cycles(&[0x48, 0x83, 0xc0, 1].repeat(4), 0), 4.0);
	// add rax/rcx/rdx/rbx/rsi/rdi, 1: independent.
	near(
		cycles(
			&[
				0x48, 0x83, 0xc0, 1, 0x48, 0x83, 0xc1, 1, 0x48, 0x83, 0xc2, 1, 0x48, 0x83, 0xc3, 1, 0x48, 0x83, 0xc6, 1, 0x48,
				0x83, 0xc7, 1,
			],
			0,
		),
		if P.width == 8 { 1.0 } else { 1.5 },
	);
	// imul rax, rax.
	near(cycles(&[0x48, 0x0f, 0xaf, 0xc0], 0), 3.0);
	// mov rax, [rax]: a chase that hits, then one that misses the first level.
	near(cycles(&[0x48, 0x8b, 0x00], 0), 4.0);
	near(cycles(&[0x48, 0x8b, 0x00], 1), 14.0);
	// mov rax, [rcx]: parallel misses share the fill buffers.
	near(cycles(&[0x48, 0x8b, 0x01], 2), 110.0 / P.fills as f64);
	// xor eax, eax; imul rax, rax: the idiom breaks the chain.
	near(cycles(&[0x31, 0xc0, 0x48, 0x0f, 0xaf, 0xc0], 0), if P.width == 8 { 0.33 } else { 1.0 });
	// aesenc xmm0, xmm1.
	near(cycles(&[0x66, 0x0f, 0x38, 0xdc, 0xc1], 0), 4.0);
}

/// Compares this table with another one: `SWOLE_SPIKE_LATENCIES` names a file of "aa bb ..." lines.
#[test]
fn prints_latencies() {
	let Ok(path) = std::env::var("SWOLE_SPIKE_LATENCIES") else { return };
	let mut factory = InstructionInfoFactory::new();
	for line in std::fs::read_to_string(path).unwrap().lines() {
		let bytes: Vec<u8> = line
			.split(',')
			.map(|b| u8::from_str_radix(b.trim_start_matches("0x"), 16).unwrap())
			.collect();
		let i = Decoder::with_ip(64, &bytes, 0x1000, DecoderOptions::NONE).decode();
		let op = describe(&i, factory.info(&i), None);
		let load = if op.load { L1_LATENCY + if op.vector { VECTOR_LOAD } else { 0 } } else { 0 };
		println!("LAT {} {:?} {} {}", u64::from(op.latency) + load, op.port, op.busy, op.uops);
	}
}

#[test]
fn vector_loads_have_half_the_units() {
	let near = |got: f64, want: f64| assert!((got - want).abs() < 0.2, "{got} is not {want}");
	// vmovdqu ymm0, [rcx] (x4): two loads a cycle, one on the narrow core.
	near(cycles(&[0xc5, 0xfe, 0x6f, 0x01].repeat(4), 0), if P.width == 8 { 2.0 } else { 4.0 });
}

#[test]
fn sequential_lines_stream() {
	let mut core = Core::new();
	core.fetch(100, false);
	core.fetch(101, false);
	core.fetch(300, true);
	assert_eq!(core.stall, L1_MISS + STREAMED + L1_MISS + LL_MISS);
}
