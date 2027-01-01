//! The trace buffer's format: what each translated event appends, and the one decoder the
//! simulator and the host-input observer both read it through, so neither can drift.

/// How a translated block leaves, which the simulator's shadow call stack follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
	/// A direct or indirect call.
	Call,
	/// A return.
	Return,
	/// An indirect jump or tail call.
	IndirectJump,
	/// A direct jump, conditional branch, fall-through, or dispatcher exit.
	Other,
}

/// Static metadata shared by every same-ISA translator and the cache simulator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockInfo {
	pub addr: u64,
	pub instrs: u32,
	pub reps: u32,
	pub pcs: Vec<u64>,
	pub flow: Flow,
	pub lines: Vec<(u16, u64)>,
	pub last: u64,
	pub reads: u32,
	pub writes: u32,
	pub conds: u32,
	pub indirects: u32,
	pub events: u32,
	pub first_event: u32,
}

/// What a translated block records, in order: an entry naming the block's BLOCK event, then
/// [`Kind::entries`] for each of its later events. The events of a block are contiguous, so the
/// decoder walks them without ids in the trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
	pub kind: Kind,
	pub block: u32,
	/// The instruction of the block it belongs to, by index.
	pub instr: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	Block,
	/// A plain access of `size` bytes at the recorded address.
	Read(u32),
	Write(u32),
	/// A `REP` string instruction, `size` bytes per element: each operand records its address
	/// before and after the instruction, which give the iterations it ran (an early `cmps` or
	/// `scas` exit included) and their direction.
	Rep {
		kind: RepKind,
		size: u8,
		first: Rw,
		second: Option<Rw>,
	},
	/// An AVX2 gather: the base address (displacement and segment included), then the index and
	/// mask registers' bytes, read before the instruction clears the mask.
	Gather {
		size: u8,
		index: u8,
		scale: u8,
		index_bytes: u8,
		mask_bytes: u8,
	},
	/// A masked vector load or store: its address, then the mask register's bytes.
	Masked {
		size: u8,
		rw: Rw,
		mask_bytes: u8,
	},
	/// An EVEX gather or scatter. The base address, index vector, then the K-register's
	/// low 64 bits are recorded before the instruction updates the mask.
	EvexGather {
		size: u8,
		rw: Rw,
		index: u8,
		scale: u8,
		index_bytes: u8,
		lanes: u8,
	},
	/// An EVEX masked vector load or store. The base address and K-register are recorded before
	/// the instruction. A broadcast repeats one memory element for every active lane.
	EvexMasked {
		size: u8,
		rw: Rw,
		lanes: u8,
		layout: Layout,
	},
	/// A conditional branch; its entry is 1 when taken.
	Cond,
	/// An indirect jump or call; its entry is the target.
	Indirect,
	/// The guest's stack pointer after a call, return, or indirect jump; the entry is its value.
	Stack,
	/// The guest's stack pointer and link register after an AArch64 call/return transfer.
	/// The second entry is x30, allowing a dispatcher to match the link with the shadow frame.
	StackLink,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepKind {
	Movs,
	Stos,
	Lods,
	Cmps,
	Scas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rw {
	Read,
	Write,
}

/// How a writemask selects elements of a contiguous memory operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
	Lanes,
	/// Broadcast one memory operand when any destination lane is enabled.
	Broadcast,
	/// Compress and expand transfer a dense prefix, regardless of which lanes are set.
	Compact,
}

impl Kind {
	/// The trace entries one event of this kind appends.
	pub const fn entries(self) -> usize {
		match self {
			Kind::Block | Kind::Read(_) | Kind::Write(_) | Kind::Cond | Kind::Indirect | Kind::Stack => 1,
			Kind::StackLink => 2,
			Kind::Rep { second: None, .. } => 2,
			Kind::Rep { second: Some(_), .. } => 4,
			Kind::Gather {
				index_bytes,
				mask_bytes,
				..
			} => 1 + index_bytes as usize / 8 + mask_bytes as usize / 8,
			Kind::Masked { mask_bytes, .. } => 1 + mask_bytes as usize / 8,
			Kind::EvexGather { index_bytes, .. } => 2 + index_bytes as usize / 8,
			Kind::EvexMasked { .. } => 2,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
	pub addr: u64,
	pub size: u64,
	pub rw: Rw,
}

/// One operand of a `REP` string instruction: its first element's address and the signed
/// distance to each next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepOp {
	pub start: u64,
	pub step: i64,
	pub rw: Rw,
}

impl RepOp {
	pub fn element(&self, k: u64) -> u64 {
		self.start.wrapping_add((self.step as u64).wrapping_mul(k))
	}

	/// The bytes all `count` elements cover, for a range check.
	pub fn span(&self, count: u64) -> std::ops::Range<u64> {
		let size = self.step.unsigned_abs();
		let last = self.element(count.saturating_sub(1));
		let (lo, hi) = if self.step >= 0 {
			(self.start, last)
		} else {
			(last, self.start)
		};
		lo..hi.saturating_add(size)
	}
}

/// What an event that varies per execution decoded to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
	/// A masked access's active lanes, which hit at most two adjacent lines.
	Access(Access),
	/// A masked access with no active lane, which touches no memory.
	NoAccess,
	/// A `REP` string instruction that ran `count` iterations, each accessing every operand.
	Rep {
		kind: RepKind,
		count: u64,
		size: u64,
		first: RepOp,
		second: Option<RepOp>,
	},
	/// A gather or scatter's active addresses, in lane order.
	Gather {
		size: u64,
		addrs: [u64; 16],
		active: usize,
		rw: Rw,
	},
	/// Bit n names a memory element at base + n * size.
	Masked { base: u64, size: u64, mask: u64, rw: Rw },
}

/// Set bits in increasing order, including bit 63 of a byte mask.
pub fn lanes(mut mask: u64) -> impl Iterator<Item = u64> {
	std::iter::from_fn(move || {
		if mask == 0 {
			return None;
		}
		let lane = mask.trailing_zeros();
		mask &= mask - 1;
		Some(u64::from(lane))
	})
}

fn low_bits(n: u32) -> u64 {
	u64::MAX.checked_shr(64 - n).unwrap_or(0)
}

/// Each 64-bit trace entry holds two signed dword indices or one qword index.
/// VSIB arithmetic wraps at the guest address width, including a negative index.
fn indexed(e: &[u64], index: u8, scale: u8, size: u8, rw: Rw, mask: u64) -> Record {
	let mut addrs = [0; 16];
	for (slot, lane) in lanes(mask).enumerate() {
		let lane = lane as usize;
		let offset = if index == 4 {
			(e[1 + lane / 2] >> (32 * (lane % 2))) as i32 as u64
		} else {
			e[1 + lane]
		};
		addrs[slot] = e[0].wrapping_add(offset.wrapping_mul(scale.into()));
	}
	Record::Gather {
		size: size.into(),
		addrs,
		active: mask.count_ones() as usize,
		rw,
	}
}

/// The little-endian bytes of `entries`, as the translator stored a vector register.
fn bytes(entries: &[u64]) -> [u8; 32] {
	let mut out = [0; 32];
	for (chunk, e) in out.as_chunks_mut::<8>().0.iter_mut().zip(entries) {
		chunk.copy_from_slice(&e.to_le_bytes());
	}
	out
}

/// Whether element `lane` of `size` bytes has its mask's sign bit set.
fn active(mask: &[u8; 32], lane: usize, size: usize) -> bool {
	mask[(lane + 1) * size - 1] & 0x80 != 0
}

/// Decodes the kinds whose events vary per execution, out of the plain accesses' way.
#[inline(never)]
fn decode_vector(kind: Kind, e: &[u64]) -> Record {
	match kind {
		Kind::Rep {
			kind,
			size,
			first,
			second,
		} => {
			let size = u64::from(size);
			let op = |pre: u64, post: u64, rw| {
				let delta = post.wrapping_sub(pre) as i64;
				debug_assert_eq!(delta.unsigned_abs() % size, 0);
				(
					delta.unsigned_abs() / size,
					RepOp {
						start: pre,
						step: if delta < 0 { -(size as i64) } else { size as i64 },
						rw,
					},
				)
			};
			let (count, first) = op(e[0], e[1], first);
			let second = second.map(|rw| {
				let (n, op) = op(e[2], e[3], rw);
				debug_assert_eq!(n, count);
				op
			});
			Record::Rep {
				kind,
				count,
				size,
				first,
				second,
			}
		}
		Kind::Gather {
			size,
			index,
			scale,
			index_bytes,
			mask_bytes,
		} => {
			let mask = bytes(&e[1 + usize::from(index_bytes) / 8..]);
			let count = (index_bytes / index).min(mask_bytes / size);
			let bits = (0..count)
				.filter(|&lane| active(&mask, lane.into(), size.into()))
				.fold(0, |bits, lane| bits | (1 << lane));
			indexed(e, index, scale, size, Rw::Read, bits)
		}
		Kind::Masked { size, rw, mask_bytes } => {
			let size = usize::from(size);
			let mask = bytes(&e[1..]);
			let mut lanes = (0..usize::from(mask_bytes) / size).filter(|&lane| active(&mask, lane, size));
			match lanes.next() {
				None => Record::NoAccess,
				Some(first) => {
					let last = lanes.next_back().unwrap_or(first);
					Record::Access(Access {
						addr: e[0].wrapping_add((first * size) as u64),
						size: ((last + 1 - first) * size) as u64,
						rw,
					})
				}
			}
		}
		Kind::EvexGather {
			size,
			rw,
			index,
			scale,
			lanes,
			..
		} => {
			let mask = e[e.len() - 1] & low_bits(lanes.into());
			indexed(e, index, scale, size, rw, mask)
		}
		Kind::EvexMasked {
			size,
			rw,
			lanes,
			layout,
		} => {
			let bits = e[1] & low_bits(lanes.into());
			let mask = match layout {
				Layout::Lanes => bits,
				Layout::Broadcast => u64::from(bits != 0),
				Layout::Compact => low_bits(bits.count_ones()),
			};
			Record::Masked {
				base: e[0],
				size: size.into(),
				rw,
				mask,
			}
		}
		_ => unreachable!("{kind:?} decoded inline"),
	}
}

/// What [`walk`] decodes, record by record: plain accesses and branches stay inline in the
/// hot loop, and what varies per execution arrives as a [`Record`]. Each but a block names
/// its event by index.
pub trait Visit {
	/// Stop at the end of a block so the simulator can replay just that prefix for a refusal.
	fn done(&self) -> bool {
		false
	}
	fn block(&mut self, block: u32);
	fn access(&mut self, event: u32, access: Access);
	fn cond(&mut self, event: u32, taken: bool);
	fn indirect(&mut self, event: u32, target: u64);
	fn stack(&mut self, rsp: u64);
	fn stack_link(&mut self, rsp: u64, link: u64) {
		let _ = (rsp, link);
	}
	fn record(&mut self, event: u32, record: Record);
}

/// Decodes `trace` in order into `v`, returning the number of entries consumed.
#[inline(always)]
pub fn walk(trace: &[u64], events: &[Event], infos: &[BlockInfo], v: &mut impl Visit) -> usize {
	let mut i = 0;
	while i < trace.len() {
		let block = events[trace[i] as usize];
		debug_assert_eq!(block.kind, Kind::Block);
		i += 1;
		v.block(block.block);
		let info = &infos[block.block as usize];
		let first = info.first_event as usize + 1;
		for (id, ev) in (first as u32..).zip(&events[first..first + info.events as usize]) {
			let e = trace[i];
			match ev.kind {
				Kind::Read(size) => v.access(
					id,
					Access {
						addr: e,
						size: size.into(),
						rw: Rw::Read,
					},
				),
				Kind::Write(size) => v.access(
					id,
					Access {
						addr: e,
						size: size.into(),
						rw: Rw::Write,
					},
				),
				Kind::Cond => v.cond(id, e != 0),
				Kind::Indirect => v.indirect(id, e),
				Kind::Stack => v.stack(e),
				Kind::StackLink => {
					v.stack_link(e, trace[i + 1]);
					i += 1;
				}
				Kind::Block => unreachable!("a block event inside a block"),
				kind => {
					let n = kind.entries();
					v.record(id, decode_vector(kind, &trace[i..i + n]));
					i += n - 1;
				}
			}
			i += 1;
		}
		if v.done() {
			break;
		}
	}
	i
}

#[cfg(test)]
mod test;
