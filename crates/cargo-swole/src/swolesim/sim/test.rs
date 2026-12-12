use super::super::trace::{Event, Kind, Rw};
use super::*;

/// One block of one instruction recording `kind`, plus the sim that ran `entries` once.
fn run(kind: Kind, reps: u32, entries: &[u64]) -> Costs {
	let events = vec![
		Event {
			kind: Kind::Block,
			block: 0,
		},
		Event { kind, block: 0 },
	];
	let infos = vec![BlockInfo {
		addr: 0x1000,
		instrs: 1,
		reps,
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
	let trace: Vec<u64> = std::iter::once(0).chain(entries.iter().copied()).collect();
	sim.process(&trace, &events, &infos);
	let costs: Vec<_> = sim.block_costs(&infos).collect();
	let [(0, c)] = costs[..] else { panic!() };
	c
}

const MOVSB: Kind = Kind::Rep {
	size: 1,
	first: Rw::Read,
	second: Some(Rw::Write),
};

#[test]
fn rep_counts_an_instruction_and_an_access_per_iteration() {
	// 256 bytes from 0x10000 to 0x20000: four lines each way.
	let c = run(MOVSB, 1, &[0x10000, 0x10100, 0x20000, 0x20100]);
	assert_eq!(c.0[IR], 256);
	assert_eq!((c.0[DR], c.0[DW]), (256, 256));
	assert_eq!((c.0[D1MR], c.0[D1MW]), (4, 4));
	assert_eq!((c.0[DLMR], c.0[DLMW]), (4, 4));
}

#[test]
fn backward_rep_costs_the_lines_it_walked() {
	// DF=1 from 0x100ff down to 0x10000 reads the same four lines as forward.
	let c = run(MOVSB, 1, &[0x100ff, 0xffff, 0x200ff, 0x1ffff]);
	assert_eq!((c.0[IR], c.0[DR], c.0[DW]), (256, 256, 256));
	assert_eq!((c.0[D1MR], c.0[D1MW]), (4, 4));
	// Costed forward from the same start, a 64-byte copy would touch a second line.
	let c = run(MOVSB, 1, &[0x1003f, 0xffff, 0x2003f, 0x1ffff]);
	assert_eq!((c.0[DR], c.0[D1MR], c.0[D1MW]), (64, 1, 1));
}

#[test]
fn early_exit_counts_only_iterations_run() {
	// repne scasb over 4096 bytes that matched at index 100.
	let scas = Kind::Rep {
		size: 1,
		first: Rw::Read,
		second: None,
	};
	let c = run(scas, 1, &[0x10000, 0x10000 + 101]);
	assert_eq!((c.0[IR], c.0[DR], c.0[D1MR]), (101, 101, 2));
}

#[test]
fn rep_of_no_iterations_counts_its_instruction_alone() {
	let c = run(MOVSB, 1, &[0x10000, 0x10000, 0x20000, 0x20000]);
	assert_eq!((c.0[IR], c.0[DR], c.0[DW], c.0[D1MR], c.0[D1MW]), (1, 0, 0, 0, 0));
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
	let c = run(gather, 0, &[0x20000, 8 << 32, 24 << 32 | 16, 1 << 63, 0, 0, 1 << 63]);
	assert_eq!((c.0[IR], c.0[DR], c.0[D1MR]), (1, 2, 2));
}
