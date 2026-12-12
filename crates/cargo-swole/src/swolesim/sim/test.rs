use super::*;
use crate::swolesim::jit::Flow;

/// A one-instruction block at `addr` in function `function`, leaving by `flow`.
struct Block {
	addr: u64,
	function: u32,
	entry: bool,
	skip: bool,
	flow: Flow,
}

fn block(addr: u64, function: u32, flow: Flow) -> Block {
	Block {
		addr,
		function,
		entry: false,
		skip: false,
		flow,
	}
}

/// Runs `trace`, by index into `blocks`, returning the simulator.
fn run(blocks: &[Block], trace: &[u64]) -> Sim {
	let infos: Vec<BlockInfo> = blocks
		.iter()
		.enumerate()
		.map(|(b, block)| BlockInfo {
			addr: block.addr,
			instrs: 1,
			pcs: vec![block.addr],
			flow: block.flow,
			lines: Vec::new(),
			last: block.addr,
			reads: 0,
			writes: 0,
			conds: 0,
			indirects: 0,
			events: 0,
			first_event: b as u32,
		})
		.collect();
	let events: Vec<Event> = (0..blocks.len())
		.map(|b| Event {
			kind: kind::BLOCK,
			size: 0,
			block: b as u32,
			instr: 0,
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
	sim.process(trace, &events, &infos);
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

#[test]
fn costs_each_call_inclusively_from_entry_to_return() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Call { ret: 0x205 }),
		block(0x300, G, Flow::Return),
		block(0x205, F, Flow::Return),
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3)), ((F, G), (1, 1))]);
	assert!(sim.frames.is_empty());
}

#[test]
fn counts_a_recursion_in_its_outer_call_alone() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Call { ret: 0x205 }),
		block(0x210, F, Flow::Return),
		block(0x205, F, Flow::Return),
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3, 4]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 3))]);
	assert!(sim.running.iter().all(|&n| n == 0));
}

#[test]
fn a_jump_to_another_functions_entry_is_a_tail_call_that_returns_with_its_caller() {
	let mut g = block(0x300, G, Flow::Return);
	g.entry = true;
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Jump),
		g,
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 2)), ((F, G), (1, 1))]);
	assert!(sim.frames.is_empty());
}

#[test]
fn a_jump_within_a_function_or_past_an_entry_is_no_call() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Jump),
		// G's code, but not its first instruction.
		block(0x310, G, Flow::Return),
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 2))]);
}

#[test]
fn a_call_through_a_plt_stub_is_a_call_of_its_target() {
	let mut plt = block(0x400, 3, Flow::Jump);
	plt.skip = true;
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		plt,
		block(0x300, G, Flow::Return),
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, G), (1, 1))]);
}

#[test]
fn a_return_past_abandoned_frames_closes_them_too() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Call { ret: 0x205 }),
		// G longjmps straight back to MAIN's frame.
		block(0x300, G, Flow::Return),
		block(0x105, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2, 3]);
	assert_eq!(calls(&sim), [((MAIN, F), (1, 2)), ((F, G), (1, 1))]);
	assert!(sim.frames.is_empty());
}

#[test]
fn a_return_to_no_frame_leaves_the_stack_alone() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Return),
		// Where F's return lands is no call's return address.
		block(0x900, MAIN, Flow::Other),
	];
	let sim = run(&blocks, &[0, 1, 2]);
	assert!(calls(&sim).is_empty());
	assert_eq!(sim.frames.len(), 1);
}

#[test]
fn names_the_stack_innermost_first_and_forgets_it_on_unwind() {
	let blocks = [
		block(0x100, MAIN, Flow::Call { ret: 0x105 }),
		block(0x200, F, Flow::Call { ret: 0x205 }),
		block(0x300, G, Flow::Other),
	];
	let mut sim = run(&blocks, &[0, 1, 2]);
	assert_eq!(sim.stack(), [G, F, MAIN]);
	sim.unwind();
	assert!(sim.stack().is_empty());
	assert!(sim.running.iter().all(|&n| n == 0));
}
