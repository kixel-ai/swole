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
