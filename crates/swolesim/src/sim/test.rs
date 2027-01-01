use super::super::trace::{Event, Kind, RepKind, Rw};
use super::*;
use crate::trace::Flow;

/// One block of one instruction recording `kind`, run once with `entries` after its BLOCK one.
fn one(kind: Kind, reps: u32, entries: &[u64]) -> Costs {
	let events = vec![
		Event {
			kind: Kind::Block,
			block: 0,
			instr: 0,
		},
		Event {
			kind,
			block: 0,
			instr: 0,
		},
	];
	let infos = vec![BlockInfo {
		addr: 0x1000,
		instrs: 1,
		reps,
		pcs: vec![0x1000],
		flow: Flow::Other,
		lines: vec![(0, 0x1000 >> 6)],
		last: 0x1000,
		reads: 0,
		writes: 0,
		conds: 0,
		indirects: 0,
		events: 1,
		first_event: 0,
	}];
	let mut sim = Sim::new();
	sim.places = vec![Place {
		function: 0,
		entry: true,
		skip: false,
	}];
	sim.detail = Some(Detail::default());
	let trace: Vec<u64> = std::iter::once(0).chain(entries.iter().copied()).collect();
	sim.process(&trace, &events, &infos);
	let costs: Vec<_> = sim.block_costs(&infos).collect();
	let [(0, c)] = costs[..] else { panic!() };
	// The running total, which inclusive call costs grow from, counts the same.
	assert_eq!(sim.shadow.total, c);
	// So does the event's detail with the block's static counts, which `swole inspect` sums.
	let d = sim.detail.as_ref().unwrap().events.get(&1).copied().unwrap_or_default();
	let mut fixed = Costs::instructions(u64::from(1 - reps));
	fixed.events[I1MR] = c.events[I1MR];
	fixed.events[ILMR] = c.events[ILMR];
	fixed.add(&d);
	assert_eq!(fixed, c);
	c
}

const MOVSB: Kind = Kind::Rep {
	kind: RepKind::Movs,
	size: 1,
	first: Rw::Read,
	second: Some(Rw::Write),
};

#[test]
fn rep_counts_an_instruction_and_an_access_per_iteration() {
	// 256 bytes from 0x10000 to 0x20000: four lines each way.
	let c = one(MOVSB, 1, &[0x10000, 0x10100, 0x20000, 0x20100]);
	assert_eq!(c.events[IR], 256);
	assert_eq!((c.events[DR], c.events[DW]), (256, 256));
	assert_eq!((c.events[D1MR], c.events[D1MW]), (4, 4));
	assert_eq!(c.base_cycles, 28);
	assert_eq!((c.events[DLMR], c.events[DLMW]), (4, 4));
	assert_eq!(c.base_cycles, 28);
}

#[test]
fn backward_rep_costs_the_lines_it_walked() {
	// DF=1 from 0x100ff down to 0x10000 reads the same four lines as forward.
	let c = one(MOVSB, 1, &[0x100ff, 0xffff, 0x200ff, 0x1ffff]);
	assert_eq!((c.events[IR], c.events[DR], c.events[DW]), (256, 256, 256));
	assert_eq!((c.events[D1MR], c.events[D1MW]), (4, 4));
	// Costed forward from the same start, a 64-byte copy would touch a second line.
	let c = one(MOVSB, 1, &[0x1003f, 0xffff, 0x2003f, 0x1ffff]);
	assert_eq!((c.events[DR], c.events[D1MR], c.events[D1MW]), (64, 1, 1));
}

#[test]
fn early_exit_counts_only_iterations_run() {
	// repne scasb over 4096 bytes that matched at index 100.
	let scas = Kind::Rep {
		kind: RepKind::Scas,
		size: 1,
		first: Rw::Read,
		second: None,
	};
	let c = one(scas, 1, &[0x10000, 0x10000 + 101]);
	assert_eq!((c.events[IR], c.events[DR], c.events[D1MR]), (101, 101, 2));
	assert_eq!(c.base_cycles, 202);
}

#[test]
fn rep_of_no_iterations_counts_its_instruction_alone() {
	let c = one(MOVSB, 1, &[0x10000, 0x10000, 0x20000, 0x20000]);
	assert_eq!(
		(c.events[IR], c.events[DR], c.events[DW], c.events[D1MR], c.events[D1MW]),
		(1, 0, 0, 0, 0)
	);
	assert_eq!(c.base_cycles, 1);
}

#[test]
fn each_rep_kind_uses_its_base_cycle_model() {
	let rep = |kind: RepKind, first: Rw, second: Option<Rw>, count: u64| {
		let mut entries = vec![0x10000, 0x10000 + 4 * count];
		if second.is_some() {
			entries.extend([0x20000, 0x20000 + 4 * count]);
		}
		one(
			Kind::Rep {
				kind,
				size: 4,
				first,
				second,
			},
			1,
			&entries,
		)
	};
	assert_eq!(rep(RepKind::Movs, Rw::Read, Some(Rw::Write), 8).base_cycles, 21);
	assert_eq!(rep(RepKind::Stos, Rw::Write, None, 8).base_cycles, 21);
	assert_eq!(rep(RepKind::Lods, Rw::Read, None, 8).base_cycles, 8);
	assert_eq!(rep(RepKind::Cmps, Rw::Read, Some(Rw::Read), 8).base_cycles, 16);
	assert_eq!(rep(RepKind::Scas, Rw::Read, None, 8).base_cycles, 16);
}

#[test]
fn gather_counts_its_active_lanes() {
	let gather = Kind::Gather {
		size: 8,
		index: 4,
		scale: 8,
		index_bytes: 16,
		mask_bytes: 32,
	};
	// Indices 0, 8, 16, 24 (each a line apart); lanes 0 and 3 active.
	let c = one(gather, 0, &[0x20000, 8 << 32, 24 << 32 | 16, 1 << 63, 0, 0, 1 << 63]);
	assert_eq!((c.events[IR], c.events[DR], c.events[D1MR]), (1, 2, 2));
}

#[test]
fn evex_sparse_masks_count_only_active_lanes() {
	let masked = Kind::EvexMasked {
		size: 4,
		rw: Rw::Read,
		lanes: 16,
		layout: trace::Layout::Lanes,
	};
	let c = one(masked, 0, &[0x1000, (1 << 1) | (1 << 14)]);
	assert_eq!((c.events[IR], c.events[DR]), (1, 2));
}

#[test]
fn evex_broadcast_reads_one_element() {
	let masked = Kind::EvexMasked {
		size: 8,
		rw: Rw::Read,
		lanes: 8,
		layout: trace::Layout::Broadcast,
	};
	let c = one(masked, 0, &[0x2000, 0b10101]);
	assert_eq!((c.events[IR], c.events[DR], c.events[D1MR]), (1, 1, 1));
}

#[derive(Clone, Copy)]
struct CorpusRng(u64);

impl CorpusRng {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
		self.0 ^ (self.0 >> 29)
	}

	fn range(&mut self, n: usize) -> usize {
		(self.next() as usize) % n
	}
}

#[test]
fn seeded_records_keep_process_costs_and_detail_in_sync() {
	let mut rng = CorpusRng(0x5349_4d5f_4f52_4143);
	for _ in 0..128 {
		match rng.range(3) {
			0 => {
				let size = [1u8, 2, 4, 8][rng.range(4)];
				let count = rng.range(9) as u64;
				let step = if rng.next() & 1 == 0 {
					i64::from(size)
				} else {
					-i64::from(size)
				};
				let first = rng.next();
				let second = rng.next();
				let second_kind = rng.next() & 1 != 0;
				let kind = match rng.next() % 5 {
					0 => RepKind::Movs,
					1 => RepKind::Stos,
					2 => RepKind::Lods,
					3 => RepKind::Cmps,
					_ => RepKind::Scas,
				};
				let end = |start: u64| start.wrapping_add_signed(step * count as i64);
				let mut entries = vec![first, end(first)];
				if second_kind {
					entries.extend([second, end(second)]);
				}
				one(
					Kind::Rep {
						kind,
						size,
						first: Rw::Read,
						second: second_kind.then_some(Rw::Write),
					},
					1,
					&entries,
				);
			}
			1 => {
				let size = [4u8, 8][rng.range(2)];
				let scale = [1u8, 2, 4, 8][rng.range(4)];
				let mut indices = [0u8; 16];
				let mut mask = [0u8; 16];
				for lane in 0..4 {
					indices[lane * 4..lane * 4 + 4].copy_from_slice(&(rng.next() as i32).to_le_bytes());
					if rng.next() & 1 != 0 && lane < 16 / usize::from(size) {
						mask[(lane + 1) * usize::from(size) - 1] = 0x80;
					}
				}
				let mut entries = vec![rng.next()];
				entries.extend(
					indices
						.as_chunks::<8>()
						.0
						.iter()
						.map(|chunk| u64::from_le_bytes(*chunk)),
				);
				entries.extend(mask.as_chunks::<8>().0.iter().map(|chunk| u64::from_le_bytes(*chunk)));
				one(
					Kind::Gather {
						size,
						index: 4,
						scale,
						index_bytes: 16,
						mask_bytes: 16,
					},
					0,
					&entries,
				);
			}
			_ => {
				let size = [1u8, 2, 4, 8][rng.range(4)];
				let mut mask = [0u8; 16];
				for lane in 0..(16 / usize::from(size)) {
					if rng.next() & 1 != 0 {
						mask[(lane + 1) * usize::from(size) - 1] = 0x80;
					}
				}
				let mut entries = vec![rng.next()];
				entries.extend(mask.as_chunks::<8>().0.iter().map(|chunk| u64::from_le_bytes(*chunk)));
				one(
					Kind::Masked {
						size,
						rw: if rng.next() & 1 == 0 { Rw::Read } else { Rw::Write },
						mask_bytes: 16,
					},
					0,
					&entries,
				);
			}
		}
	}
}

/// A one-instruction block in function `function`, leaving by `flow` with the stack pointer at
/// `rsp` for a call, return, or indirect jump.
struct Block {
	function: u32,
	entry: bool,
	skip: bool,
	flow: Flow,
	rsp: u64,
	/// The link register of an AArch64 call or return, whose stack pointer is its caller's.
	link: Option<u64>,
}

/// An AArch64 call that returns to `link`, or that return.
fn linked(link: u64, block: Block) -> Block {
	Block {
		link: Some(link),
		..block
	}
}

fn block(function: u32, flow: Flow, rsp: u64) -> Block {
	Block {
		function,
		entry: true,
		skip: false,
		flow,
		rsp,
		link: None,
	}
}

/// A block past its function's first instruction.
fn body(function: u32, flow: Flow, rsp: u64) -> Block {
	Block {
		entry: false,
		..block(function, flow, rsp)
	}
}

fn stacked(flow: Flow) -> bool {
	matches!(flow, Flow::Call | Flow::Return | Flow::IndirectJump)
}

/// Runs `order`, by index into `blocks`, returning the simulator.
fn run(blocks: &[Block], order: &[usize]) -> Sim {
	run_interrupted(blocks, order, None, &[])
}

/// Runs `before`, then `after` from where a signal handler jumped with the stack pointer `landing`.
fn run_interrupted(blocks: &[Block], before: &[usize], landing: Option<u64>, after: &[usize]) -> Sim {
	let infos: Vec<BlockInfo> = blocks
		.iter()
		.enumerate()
		.map(|(b, block)| BlockInfo {
			addr: 0x1000 * b as u64,
			instrs: 1,
			reps: 0,
			pcs: vec![0x1000 * b as u64],
			flow: block.flow,
			lines: Vec::new(),
			last: 0x1000 * b as u64,
			reads: 0,
			writes: 0,
			conds: 0,
			indirects: 0,
			events: u32::from(stacked(block.flow)),
			first_event: 2 * b as u32,
		})
		.collect();
	// Each block's BLOCK event, then its STACK one, whether or not it has one.
	let events: Vec<Event> = blocks
		.iter()
		.enumerate()
		.flat_map(|(b, block)| {
			let stack = block.link.map_or(Kind::Stack, |_| Kind::StackLink);
			[Kind::Block, stack].map(|kind| Event {
				kind,
				block: b as u32,
				instr: 0,
			})
		})
		.collect();
	let trace = |order: &[usize]| -> Vec<u64> {
		order
			.iter()
			.flat_map(|&b| {
				let block = &blocks[b];
				std::iter::once(2 * b as u64)
					.chain(stacked(block.flow).then_some(block.rsp))
					.chain(block.link)
			})
			.collect()
	};
	let mut sim = Sim::new();
	sim.places = blocks
		.iter()
		.map(|block| Place {
			function: block.function,
			entry: block.entry,
			skip: block.skip,
		})
		.collect();
	sim.process(&trace(before), &events, &infos);
	if let Some(rsp) = landing {
		sim.jump_from_handler(rsp);
	}
	sim.process(&trace(after), &events, &infos);
	sim
}

/// Each (caller, callee)'s calls and their inclusive instructions.
fn calls(sim: &Sim) -> Vec<((u32, u32), (u64, u64))> {
	let mut calls: Vec<_> = sim
		.calls
		.iter()
		.map(|(&edge, call)| (((edge >> 32) as u32, edge as u32), (call.count, call.costs.events[IR])))
		.collect();
	calls.sort_unstable();
	calls
}

const MAIN: u32 = 0;
const F: u32 = 1;
const G: u32 = 2;

// Stack pointers: MAIN's frame is the highest; each call pushes 8 below its caller's.
const CALL_F: u64 = 0x7f00;
const CALL_G: u64 = 0x7e00;
const IN_F: u64 = CALL_F + 8;
const IN_MAIN: u64 = 0x8000;

#[test]
fn costs_each_call_inclusively_from_entry_to_return() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Call, CALL_G),
		block(G, Flow::Return, CALL_G + 8),
		body(F, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3)), ((F, G), (1, 1))]);
	let edge = sim.calls.get(&((MAIN as u64) << 32 | F as u64)).unwrap();
	assert_eq!(edge.costs.base_cycles, 3);
	assert!(sim.shadow.frames.is_empty());
}

#[test]
fn counts_a_recursion_in_its_outer_call_alone() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Call, CALL_G),
		body(F, Flow::Return, CALL_G + 8),
		body(F, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3))]);
	assert!(sim.shadow.running.iter().all(|&n| n == 0));
}

#[test]
fn a_transfer_to_another_functions_entry_is_a_tail_call_that_returns_with_its_caller() {
	// A direct jump, a conditional branch, and an indirect jump each tail call G.
	for flow in [Flow::Other, Flow::IndirectJump] {
		let blocks = [
			block(MAIN, Flow::Call, CALL_F),
			block(F, flow, CALL_F),
			block(G, Flow::Return, IN_F),
			body(MAIN, Flow::Other, 0),
		];
		let sim = run(&blocks, &[0, 1, 2, 3]);
		assert_eq!(calls(&sim), [((MAIN, F), (1, 2)), ((F, G), (1, 1))], "{flow:?}");
		assert!(sim.shadow.frames.is_empty(), "{flow:?}");
	}
}

#[test]
fn a_jump_within_a_function_or_past_an_entry_is_no_call() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Other, 0),
		// G's code, but not its first instruction.
		body(G, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 2))]);
}

#[test]
fn a_tail_call_with_no_frame_to_replace_opens_none() {
	let blocks = [block(MAIN, Flow::Other, 0), block(G, Flow::Return, IN_MAIN)];
	let sim = run(&blocks, &[0, 1]);
	assert!(calls(&sim).is_empty());
	assert!(sim.shadow.frames.is_empty() && sim.shadow.running.iter().all(|&n| n == 0));
}

#[test]
fn a_call_through_a_plt_stub_is_a_call_of_its_target() {
	let mut plt = block(3, Flow::IndirectJump, CALL_F);
	plt.skip = true;
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		plt,
		block(G, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, G), (1, 1))]);
}

#[test]
fn a_longjmp_past_frames_closes_them_as_it_lands() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Call, CALL_G),
		// G jumps straight back into MAIN's frame, as longjmp and an unwind's landing do.
		body(G, Flow::IndirectJump, IN_MAIN),
		body(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4, 5]);
	// The second call of F is an outer call again, not a recursion of the abandoned one.
	assert_eq!(calls(&sim), [((MAIN, F), (2, 3)), ((F, G), (1, 1))]);
	assert!(sim.shadow.frames.is_empty());
}

/// As above where a call leaves the stack pointer alone, so the landing is level with the frame.
#[test]
fn a_longjmp_past_a_link_register_call_closes_it_as_it_lands() {
	let blocks = [
		linked(0x10, block(MAIN, Flow::Call, IN_MAIN)),
		linked(0x20, block(F, Flow::Call, IN_F)),
		body(G, Flow::IndirectJump, IN_MAIN),
		linked(0x30, body(MAIN, Flow::Call, IN_MAIN)),
		linked(0x30, block(F, Flow::Return, IN_MAIN)),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4, 5]);
	assert_eq!(calls(&sim), [((MAIN, F), (2, 3)), ((F, G), (1, 1))]);
	assert!(sim.shadow.frames.is_empty());
}

/// As above from the handler of a signal that interrupted the innermost call.
#[test]
fn a_siglongjmp_past_a_link_register_call_closes_it_as_it_lands() {
	let blocks = [
		linked(0x10, block(MAIN, Flow::Call, IN_MAIN)),
		block(F, Flow::Other, 0),
		linked(0x30, body(MAIN, Flow::Call, IN_MAIN)),
		linked(0x30, block(F, Flow::Return, IN_MAIN)),
		body(MAIN, Flow::Other, 0),
		body(F, Flow::Other, 0),
		linked(0x10, body(F, Flow::Return, IN_MAIN)),
	];
	let sim = run_interrupted(&blocks, &[0, 1], Some(IN_MAIN), &[2, 3, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (2, 2))]);
	assert!(sim.shadow.frames.is_empty());
	// A landing in the interrupted function itself leaves its call open.
	let sim = run_interrupted(&blocks, &[0, 1], Some(IN_MAIN), &[5, 6, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3))]);
	assert!(sim.shadow.frames.is_empty());
}

#[test]
fn a_link_register_call_returns_through_plt_stubs_jump_tables_and_tail_calls() {
	let mut plt = block(3, Flow::IndirectJump, IN_MAIN);
	plt.skip = true;
	let blocks = [
		linked(0x10, block(MAIN, Flow::Call, IN_MAIN)),
		plt,
		// A jump table in F before it grows its frame, then a tail call of G.
		block(F, Flow::IndirectJump, IN_MAIN),
		body(F, Flow::IndirectJump, IN_MAIN),
		linked(0x10, block(G, Flow::Return, IN_MAIN)),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4, 5]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3)), ((F, G), (1, 1))]);
	assert!(sim.shadow.frames.is_empty());
}

#[test]
fn an_indirect_jump_inside_a_frame_closes_nothing() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		// A jump table in F, its locals below the return address.
		block(F, Flow::IndirectJump, CALL_F - 32),
		body(F, Flow::Return, IN_F),
		body(MAIN, Flow::Other, 0),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 2))]);
}

#[test]
fn names_the_stack_innermost_first_and_forgets_it_on_unwind() {
	let blocks = [
		block(MAIN, Flow::Call, CALL_F),
		block(F, Flow::Call, CALL_G),
		block(G, Flow::Other, 0),
	];
	let mut sim = run(&blocks, &[0, 1, 2]);
	assert_eq!(sim.stack(), [G, F, MAIN]);
	sim.unwind();
	assert!(sim.stack().is_empty());
	assert!(sim.shadow.running.iter().all(|&n| n == 0));
}
