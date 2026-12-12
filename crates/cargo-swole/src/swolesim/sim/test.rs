use super::*;
use crate::swolesim::jit::Flow;

/// A one-instruction block in function `function`, leaving by `flow` with the stack pointer at
/// `rsp` for a call, return, or indirect jump.
struct Block {
	function: u32,
	entry: bool,
	skip: bool,
	flow: Flow,
	rsp: u64,
}

fn block(function: u32, flow: Flow, rsp: u64) -> Block {
	Block {
		function,
		entry: true,
		skip: false,
		flow,
		rsp,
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
	let infos: Vec<BlockInfo> = blocks
		.iter()
		.enumerate()
		.map(|(b, block)| BlockInfo {
			addr: 0x1000 * b as u64,
			instrs: 1,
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
	let events: Vec<Event> = (0..blocks.len())
		.flat_map(|b| {
			[kind::BLOCK, kind::STACK].map(|kind| Event {
				kind,
				size: 0,
				block: b as u32,
				instr: 0,
			})
		})
		.collect();
	let trace: Vec<u64> = order
		.iter()
		.flat_map(|&b| {
			let block = &blocks[b];
			std::iter::once(2 * b as u64).chain(stacked(block.flow).then_some(block.rsp))
		})
		.collect();
	let mut sim = Sim::new();
	sim.places = blocks
		.iter()
		.map(|block| Place {
			function: block.function,
			entry: block.entry,
			skip: block.skip,
		})
		.collect();
	sim.process(&trace, &events, &infos);
	sim
}

/// Each (caller, callee)'s calls and their inclusive instructions.
fn calls(sim: &Sim) -> Vec<((u32, u32), (u64, u64))> {
	let mut calls: Vec<_> = sim
		.calls
		.iter()
		.map(|(&edge, call)| (((edge >> 32) as u32, edge as u32), (call.count, call.costs.0[IR])))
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
