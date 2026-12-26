//! The trace buffer's format: what each translated event appends, and the one decoder the
//! simulator and the host-input observer both read it through, so neither can drift.

use super::jit::BlockInfo;

/// What a translated block records, in order: an entry naming the block's BLOCK event, then
/// [`Kind::entries`] for each of its later events. The events of a block are contiguous, so the
/// decoder walks them without ids in the trace.
#[derive(Clone, Copy)]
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
	/// A conditional branch; its entry is 1 when taken.
	Cond,
	/// An indirect jump or call; its entry is the target.
	Indirect,
	/// The guest's stack pointer after a call, return, or indirect jump; the entry is its value.
	Stack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rw {
	Read,
	Write,
}

impl Kind {
	/// The trace entries one event of this kind appends.
	pub const fn entries(self) -> usize {
		match self {
			Kind::Block | Kind::Read(_) | Kind::Write(_) | Kind::Cond | Kind::Indirect | Kind::Stack => 1,
			Kind::Rep { second: None, .. } => 2,
			Kind::Rep { second: Some(_), .. } => 4,
			Kind::Gather {
				index_bytes,
				mask_bytes,
				..
			} => 1 + index_bytes as usize / 8 + mask_bytes as usize / 8,
			Kind::Masked { mask_bytes, .. } => 1 + mask_bytes as usize / 8,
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
		count: u64,
		size: u64,
		first: RepOp,
		second: Option<RepOp>,
	},
	/// A gather's active lanes, `addrs[..active]`, in lane order.
	Gather { size: u64, addrs: [u64; 8], active: usize },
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
		Kind::Rep { size, first, second } => {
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
			let (size, index) = (usize::from(size), usize::from(index));
			let split = 1 + usize::from(index_bytes) / 8;
			let (indices, mask) = (bytes(&e[1..split]), bytes(&e[split..]));
			let lanes = (usize::from(index_bytes) / index).min(usize::from(mask_bytes) / size);
			let mut addrs = [0; 8];
			let mut n = 0;
			for lane in 0..lanes {
				if !active(&mask, lane, size) {
					continue;
				}
				let at = lane * index;
				let offset = if index == 4 {
					i64::from(i32::from_le_bytes(indices[at..at + 4].try_into().unwrap()))
				} else {
					i64::from_le_bytes(indices[at..at + 8].try_into().unwrap())
				};
				addrs[n] = e[0].wrapping_add((offset as u64).wrapping_mul(scale.into()));
				n += 1;
			}
			Record::Gather {
				size: size as u64,
				addrs,
				active: n,
			}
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
						addr: e[0] + (first * size) as u64,
						size: ((last + 1 - first) * size) as u64,
						rw,
					})
				}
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
