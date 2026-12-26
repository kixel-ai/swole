use super::*;

/// One block of `kinds` after its BLOCK event, as the translator lays them out.
fn block(kinds: &[Kind]) -> (Vec<Event>, Vec<BlockInfo>) {
	let events = std::iter::once(Kind::Block)
		.chain(kinds.iter().copied())
		.map(|kind| Event {
			kind,
			block: 0,
			instr: 0,
		})
		.collect();
	let info = BlockInfo {
		addr: 0x1000,
		instrs: 1,
		reps: 0,
		pcs: vec![0x1000],
		flow: crate::swolesim::jit::Flow::Other,
		empty_return: false,
		lines: Vec::new(),
		last: 0x1000,
		reads: 0,
		writes: 0,
		conds: 0,
		indirects: 0,
		events: kinds.len() as u32,
		first_event: 0,
	};
	(events, vec![info])
}

/// Everything [`walk`] passes on, in order.
#[derive(Debug, PartialEq)]
enum Seen {
	Block(u32),
	Access(Access),
	Cond(bool),
	Indirect(u64),
	Stack(u64),
	Record(Record),
}

impl Visit for Vec<Seen> {
	fn block(&mut self, block: u32) {
		self.push(Seen::Block(block));
	}
	fn access(&mut self, _: u32, access: Access) {
		self.push(Seen::Access(access));
	}
	fn cond(&mut self, _: u32, taken: bool) {
		self.push(Seen::Cond(taken));
	}
	fn indirect(&mut self, _: u32, target: u64) {
		self.push(Seen::Indirect(target));
	}
	fn stack(&mut self, rsp: u64) {
		self.push(Seen::Stack(rsp));
	}
	fn record(&mut self, _: u32, record: Record) {
		self.push(Seen::Record(record));
	}
}

fn seen(kinds: &[Kind], entries: &[u64]) -> Vec<Seen> {
	let (events, infos) = block(kinds);
	let trace: Vec<u64> = std::iter::once(0).chain(entries.iter().copied()).collect();
	let mut out = Vec::new();
	walk(&trace, &events, &infos, &mut out);
	assert_eq!(out.remove(0), Seen::Block(0));
	out
}

/// What one event that varies per execution decoded to.
fn records(kinds: &[Kind], entries: &[u64]) -> Vec<Record> {
	seen(kinds, entries)
		.into_iter()
		.map(|s| match s {
			Seen::Record(r) => r,
			s => panic!("{s:?}"),
		})
		.collect()
}

const MOVSQ: Kind = Kind::Rep {
	size: 8,
	first: Rw::Read,
	second: Some(Rw::Write),
};

#[test]
fn rep_counts_iterations_and_direction_from_the_addresses_it_stopped_at() {
	// rep movsq forward over 3 elements, then backward (DF=1) over 3 from the same start.
	let forward = records(&[MOVSQ], &[0x100, 0x118, 0x200, 0x218]);
	let backward = records(&[MOVSQ], &[0x100, 0xe8, 0x200, 0x1e8]);
	let [
		Record::Rep {
			count: 3,
			size: 8,
			first,
			second: Some(second),
		},
	] = forward.as_slice()
	else {
		panic!("{forward:?}")
	};
	assert_eq!((first.element(2), second.element(2)), (0x110, 0x210));
	assert_eq!(first.span(3), 0x100..0x118);
	let [
		Record::Rep {
			count: 3,
			first,
			second: Some(second),
			..
		},
	] = backward.as_slice()
	else {
		panic!("{backward:?}")
	};
	assert_eq!((first.element(1), second.element(2)), (0xf8, 0x1f0));
	// The elements at 0x100, 0xf8 and 0xf0.
	assert_eq!(first.span(3), 0xf0..0x108);
	assert_eq!(second.rw, Rw::Write);
}

#[test]
fn rep_that_runs_no_iteration_reads_nothing() {
	let scas = Kind::Rep {
		size: 1,
		first: Rw::Read,
		second: None,
	};
	let [Record::Rep { count: 0, first, .. }] = records(&[scas], &[0x40, 0x40])[..] else {
		panic!()
	};
	assert!(first.span(0).is_empty() || first.span(0) == (0x40..0x41));
}

#[test]
fn gather_reads_active_lanes_from_signed_indices() {
	let gather = Kind::Gather {
		size: 4,
		index: 4,
		scale: 4,
		index_bytes: 32,
		mask_bytes: 32,
	};
	let lanes: [i32; 8] = [0, -1, 2, 3, 4, 5, 6, 7];
	let mask: [u32; 8] = [0x8000_0000, 0xffff_ffff, 0x7fff_ffff, 0, 0, 0, 0, 0x8000_0000];
	let words = |b: Vec<u8>| -> Vec<u64> { b.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect() };
	let mut entries = vec![0x1000];
	entries.extend(words(lanes.iter().flat_map(|l| l.to_le_bytes()).collect()));
	entries.extend(words(mask.iter().flat_map(|m| m.to_le_bytes()).collect()));
	let [
		Record::Gather {
			size: 4,
			addrs,
			active: 3,
		},
	] = records(&[gather], &entries)[..]
	else {
		panic!()
	};
	assert_eq!(addrs[..3], [0x1000, 0xffc, 0x101c]);
}

#[test]
fn qword_gather_of_dwords_has_as_many_lanes_as_indices() {
	// vpgatherqd xmm, [vsib ymm], xmm: four qword indices, four dword lanes.
	let gather = Kind::Gather {
		size: 4,
		index: 8,
		scale: 1,
		index_bytes: 32,
		mask_bytes: 16,
	};
	let entries = [0, 1, 2, 3, 4, u64::MAX, u64::MAX];
	let [Record::Gather { addrs, active: 4, .. }] = records(&[gather], &entries)[..] else {
		panic!()
	};
	assert_eq!(addrs[..4], [1, 2, 3, 4]);
}

#[test]
fn masked_access_covers_its_active_lanes() {
	let masked = Kind::Masked {
		size: 4,
		rw: Rw::Write,
		mask_bytes: 16,
	};
	// Lanes 1 and 2 of 4.
	let found = records(&[masked], &[0x100, 0x8000_0000_0000_0000, 0x8000_0000]);
	assert_eq!(
		found,
		[Record::Access(Access {
			addr: 0x104,
			size: 8,
			rw: Rw::Write
		})]
	);
	assert_eq!(records(&[masked], &[0x100, 0, 0]), [Record::NoAccess]);
}

#[test]
fn events_consume_exactly_their_entries() {
	let kinds = [
		Kind::Read(8),
		MOVSQ,
		Kind::Masked {
			size: 1,
			rw: Rw::Write,
			mask_bytes: 16,
		},
		Kind::Cond,
		Kind::Stack,
	];
	let entries = [0x10, 0, 8, 0x20, 0x28, 0x30, 0, 0, 1, 0x7f00, 0x40];
	let found = seen(&[&kinds[..], &[Kind::Write(2)]].concat(), &entries);
	assert_eq!(found.len(), 6);
	assert_eq!(found[3], Seen::Cond(true));
	assert_eq!(found[4], Seen::Stack(0x7f00));
	assert_eq!(
		found[5],
		Seen::Access(Access {
			addr: 0x40,
			size: 2,
			rw: Rw::Write
		})
	);
	assert_eq!(kinds.iter().map(|k| k.entries()).sum::<usize>() + 1, entries.len());
}
