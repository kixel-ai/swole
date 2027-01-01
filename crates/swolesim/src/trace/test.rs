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
		flow: Flow::Other,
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
	kind: RepKind::Movs,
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
			kind: RepKind::Movs,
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
		kind: RepKind::Scas,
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
			rw: Rw::Read,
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
fn masked_access_wraps_near_u64_max() {
	let kind = Kind::Masked {
		size: 8,
		rw: Rw::Read,
		mask_bytes: 16,
	};
	assert_eq!(
		records(&[kind], &[u64::MAX - 3, 0, 0x8000_0000_0000_0000]),
		[Record::Access(Access {
			addr: 4,
			size: 8,
			rw: Rw::Read,
		})]
	);
}

#[test]
fn evex_masks_keep_sparse_lanes_and_broadcasts_exact() {
	for (layout, expected) in [(Layout::Lanes, 0x4002), (Layout::Compact, 3), (Layout::Broadcast, 1)] {
		let kind = Kind::EvexMasked {
			size: 4,
			rw: Rw::Read,
			lanes: 16,
			layout,
		};
		for (mask, wanted) in [(0, 0), (1 << 16, 0), (0x14002, expected)] {
			assert_eq!(
				records(&[kind], &[0x100, mask]),
				[Record::Masked {
					base: 0x100,
					size: 4,
					rw: Rw::Read,
					mask: wanted,
				}]
			);
		}
	}
	let kind = Kind::EvexMasked {
		size: 1,
		rw: Rw::Write,
		lanes: 64,
		layout: Layout::Lanes,
	};
	let [Record::Masked { mask, .. }] = records(&[kind], &[0, 1 << 63])[..] else {
		panic!()
	};
	assert_eq!(lanes(mask).collect::<Vec<_>>(), [63]);
}

#[test]
fn evex_gather_decodes_all_sixteen_masked_lanes() {
	let gather = Kind::EvexGather {
		size: 4,
		rw: Rw::Write,
		index: 4,
		scale: 4,
		index_bytes: 64,
		lanes: 16,
	};
	let indices: [i32; 16] = std::array::from_fn(|lane| lane as i32 - 8);
	let mut entries = vec![0x1000];
	entries.extend(
		indices
			.iter()
			.flat_map(|index| index.to_le_bytes())
			.collect::<Vec<_>>()
			.chunks(8)
			.map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap())),
	);
	entries.push(u16::MAX as u64);
	let [
		Record::Gather {
			size: 4,
			active: 16,
			addrs,
			rw: Rw::Write,
		},
	] = records(&[gather], &entries)[..]
	else {
		panic!()
	};
	assert_eq!(addrs[0], 0xfe0);
	assert_eq!(addrs[15], 0x101c);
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

#[derive(Clone, Copy)]
struct CorpusRng(u64);

impl CorpusRng {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}
	fn range(&mut self, n: usize) -> usize {
		(self.next() as usize) % n
	}
}

fn property_address(rng: &mut CorpusRng) -> u64 {
	if rng.range(8) == 0 {
		u64::MAX - (rng.next() & 0x3f)
	} else {
		rng.next()
	}
}

fn property_kind(rng: &mut CorpusRng) -> (Kind, Vec<u64>, Seen) {
	match rng.range(10) {
		0 => {
			let size = (rng.next() as u32 % 64).max(1);
			let addr = property_address(rng);
			(
				Kind::Read(size),
				vec![addr],
				Seen::Access(Access {
					addr,
					size: size.into(),
					rw: Rw::Read,
				}),
			)
		}
		1 => {
			let size = (rng.next() as u32 % 64).max(1);
			let addr = property_address(rng);
			(
				Kind::Write(size),
				vec![addr],
				Seen::Access(Access {
					addr,
					size: size.into(),
					rw: Rw::Write,
				}),
			)
		}
		2 => {
			let taken = rng.next() & 1 != 0;
			(Kind::Cond, vec![taken as u64], Seen::Cond(taken))
		}
		3 => {
			let target = rng.next();
			(Kind::Indirect, vec![target], Seen::Indirect(target))
		}
		4 => {
			let rsp = rng.next();
			(Kind::Stack, vec![rsp], Seen::Stack(rsp))
		}
		5 => {
			let size = [1, 2, 4, 8][rng.range(4)];
			let count = rng.next() % 5;
			let first = rng.next();
			let second = rng.next();
			let backward = rng.next() & 1 != 0;
			let step = if backward && count != 0 {
				-(u64::from(size) as i64)
			} else {
				i64::from(size)
			};
			let second_kind = rng.next() & 1 != 0;
			let kind = Kind::Rep {
				kind: if second_kind { RepKind::Movs } else { RepKind::Lods },
				size,
				first: Rw::Read,
				second: second_kind.then_some(Rw::Write),
			};
			let mut entries = vec![first, first.wrapping_add_signed(step * count as i64)];
			let second_op = RepOp {
				start: first,
				step,
				rw: Rw::Read,
			};
			if second_kind {
				entries.extend([second, second.wrapping_add_signed(step * count as i64)]);
			}
			(
				kind,
				entries,
				Seen::Record(Record::Rep {
					kind: if second_kind { RepKind::Movs } else { RepKind::Lods },
					count,
					size: u64::from(size),
					first: second_op,
					second: second_kind.then_some(RepOp {
						start: second,
						step,
						rw: Rw::Write,
					}),
				}),
			)
		}
		6 => {
			let size = [1u8, 2, 4, 8][rng.range(4)];
			let mask_bytes = 16u8;
			let mut mask_words = [0u64; 2];
			for lane in 0..(usize::from(mask_bytes) / usize::from(size)) {
				if rng.next() & 1 != 0 {
					mask_words[(lane * usize::from(size)) / 8] |=
						0x80u64 << ((lane * usize::from(size) + usize::from(size) - 1) % 8 * 8);
				}
			}
			let addr = property_address(rng);
			let mut active = (0..(usize::from(mask_bytes) / usize::from(size))).filter(|&lane| {
				(mask_words[(lane * usize::from(size)) / 8]
					>> ((lane * usize::from(size) + usize::from(size) - 1) % 8 * 8))
					& 0x80 != 0
			});
			let record = match active.next() {
				None => Record::NoAccess,
				Some(first) => {
					let last = active.next_back().unwrap_or(first);
					Record::Access(Access {
						addr: addr.wrapping_add((first * usize::from(size)) as u64),
						size: ((last + 1 - first) * usize::from(size)) as u64,
						rw: Rw::Write,
					})
				}
			};
			(
				Kind::Masked {
					size,
					rw: Rw::Write,
					mask_bytes,
				},
				vec![addr, mask_words[0], mask_words[1]],
				Seen::Record(record),
			)
		}
		7 => {
			let indices: [i32; 4] = std::array::from_fn(|_| rng.next() as i32);
			let masks: [u32; 4] = std::array::from_fn(|_| if rng.next() & 1 == 0 { 0 } else { u32::MAX });
			let base = property_address(rng);
			let mut entries = vec![base];
			entries.extend(
				indices
					.iter()
					.flat_map(|v| v.to_le_bytes())
					.collect::<Vec<_>>()
					.chunks(8)
					.map(|v| u64::from_le_bytes(v.try_into().unwrap())),
			);
			entries.extend(
				masks
					.iter()
					.flat_map(|v| v.to_le_bytes())
					.collect::<Vec<_>>()
					.chunks(8)
					.map(|v| u64::from_le_bytes(v.try_into().unwrap())),
			);
			let mut addrs = [0; 16];
			let mut active = 0;
			for lane in 0..4 {
				if masks[lane] >> 31 != 0 {
					addrs[active] = base.wrapping_add((i64::from(indices[lane]) as u64).wrapping_mul(4));
					active += 1;
				}
			}
			(
				Kind::Gather {
					size: 4,
					index: 4,
					scale: 4,
					index_bytes: 16,
					mask_bytes: 16,
				},
				entries,
				Seen::Record(Record::Gather {
					size: 4,
					addrs,
					active,
					rw: Rw::Read,
				}),
			)
		}
		8 => {
			let lanes = 4u8;
			let indices: [i32; 4] = std::array::from_fn(|_| rng.next() as i32);
			let base = property_address(rng);
			let mask = rng.next() & 0xf;
			let mut entries = vec![base];
			entries.extend(
				indices
					.iter()
					.flat_map(|v| v.to_le_bytes())
					.collect::<Vec<_>>()
					.chunks(8)
					.map(|v| u64::from_le_bytes(v.try_into().unwrap())),
			);
			entries.push(mask);
			let mut addrs = [0; 16];
			let mut active = 0;
			for (lane, index) in indices.into_iter().enumerate() {
				if mask & (1 << lane) != 0 {
					addrs[active] = base.wrapping_add((i64::from(index) as u64).wrapping_mul(4));
					active += 1;
				}
			}
			(
				Kind::EvexGather {
					size: 4,
					rw: Rw::Read,
					index: 4,
					scale: 4,
					index_bytes: 16,
					lanes,
				},
				entries,
				Seen::Record(Record::Gather {
					size: 4,
					addrs,
					active,
					rw: Rw::Read,
				}),
			)
		}
		_ => {
			let lanes = 8u8;
			let mask = rng.next() & 0xff;
			let base = property_address(rng);
			(
				Kind::EvexMasked {
					size: 8,
					rw: Rw::Write,
					lanes,
					layout: Layout::Lanes,
				},
				vec![base, mask],
				Seen::Record(Record::Masked {
					base,
					size: 8,
					mask,
					rw: Rw::Write,
				}),
			)
		}
	}
}

#[test]
fn seeded_trace_corpus_consumes_exact_event_entries() {
	let mut rng = CorpusRng(0x5452_4143_455f_4f52);
	for _ in 0..256 {
		let count = 1 + rng.range(8);
		let mut kinds = Vec::with_capacity(count);
		let mut entries = Vec::new();
		let mut expected_seen = Vec::with_capacity(count);
		for _ in 0..count {
			let (kind, mut values, expected) = property_kind(&mut rng);
			kinds.push(kind);
			entries.append(&mut values);
			expected_seen.push(expected);
		}
		let expected = kinds.iter().map(|kind| kind.entries()).sum::<usize>() + 1;
		let (events, infos) = block(&kinds);
		let trace: Vec<u64> = std::iter::once(0).chain(entries).collect();
		assert_eq!(trace.len(), expected);
		let mut seen = Vec::new();
		let consumed = walk(&trace, &events, &infos, &mut seen);
		assert_eq!(consumed, trace.len(), "trace walk stopped early for {kinds:?}");
		let mut expected = vec![Seen::Block(0)];
		expected.extend(expected_seen);
		assert_eq!(seen, expected);
	}
}
