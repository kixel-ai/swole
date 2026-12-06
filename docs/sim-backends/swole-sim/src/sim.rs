//! Cachegrind-style cache and branch simulation over the trace buffer, costed per block.
//!
//! What a block counts the same on every execution (instructions, accesses, branches) comes
//! from its static description times its executions; the trace only drives the misses.

use crate::jit::{BlockInfo, Event, kind};


/// A set-associative LRU cache of 64-byte lines, as Cachegrind's `cachesim_setref_is_miss`.
pub struct Cache {
	tags: Vec<u64>,
	assoc: usize,
	sets: u64,
}

impl Cache {
	pub fn new(size: u64, assoc: usize) -> Cache {
		let sets = size / 64 / assoc as u64;
		assert!(sets.is_power_of_two());
		Cache { tags: vec![u64::MAX; (sets as usize) * assoc], assoc, sets }
	}

	/// Accesses `line` (an address >> 6), returning whether it missed.
	#[inline(always)]
	pub fn miss(&mut self, line: u64) -> bool {
		let set = (line & (self.sets - 1)) as usize * self.assoc;
		// SAFETY: set + assoc <= tags.len() by construction.
		let tags = unsafe { self.tags.get_unchecked_mut(set..set + self.assoc) };
		if tags[0] == line {
			return false;
		}
		self.slow(set, line)
	}

	#[inline(never)]
	fn slow(&mut self, set: usize, line: u64) -> bool {
		let tags = &mut self.tags[set..set + self.assoc];
		for i in 1..tags.len() {
			if tags[i] == line {
				tags.copy_within(0..i, 1);
				tags[0] = line;
				return false;
			}
		}
		tags.copy_within(0..tags.len() - 1, 1);
		tags[0] = line;
		true
	}
}

/// Every event `sim` reports, by Callgrind's name.
pub const EVENTS: [&str; 13] =
	["Ir", "Dr", "Dw", "I1mr", "D1mr", "D1mw", "ILmr", "DLmr", "DLmw", "Bc", "Bcm", "Bi", "Bim"];

#[derive(Clone, Copy, Default)]
pub struct Costs(pub [u64; 13]);

const IR: usize = 0;
const DR: usize = 1;
const DW: usize = 2;
const I1MR: usize = 3;
const D1MR: usize = 4;
const D1MW: usize = 5;
const ILMR: usize = 6;
const DLMR: usize = 7;
const DLMW: usize = 8;
const BC: usize = 9;
const BCM: usize = 10;
const BI: usize = 11;
const BIM: usize = 12;

impl Costs {
	pub fn add(&mut self, o: &Costs) {
		for i in 0..13 {
			self.0[i] += o.0[i];
		}
	}
	pub fn is_zero(&self) -> bool {
		self.0.iter().all(|x| *x == 0)
	}
}

pub struct Sim {
	i1: Cache,
	d1: Cache,
	ll: Cache,
	/// Per block: executions in [IR], then its misses.
	pub costs: Vec<Costs>,
	cond: Vec<u8>,
	history: u64,
	btb: Vec<u64>,
	pub events: u64,
}

impl Sim {
	pub fn new() -> Sim {
		Sim {
			i1: Cache::new(32768, 8),
			d1: Cache::new(32768, 8),
			ll: Cache::new(8 << 20, 16),
			costs: Vec::new(),
			cond: vec![1; 1 << 14],
			history: 0,
			btb: vec![0; 512],
			events: 0,
		}
	}

	#[inline(always)]
	fn data(&mut self, block: usize, addr: u64, size: u64, write: bool) {
		let (first, last) = (addr >> 6, (addr + size.max(1) - 1) >> 6);
		if first == last {
			if self.d1.miss(first) {
				self.data_slow(block, first, None, write);
			}
			return;
		}
		self.data_slow(block, first, Some(last), write);
	}

	/// The misses of an access: of `first` alone, which already missed D1, or of every line
	/// through `last`.
	#[inline(never)]
	fn data_slow(&mut self, block: usize, first: u64, last: Option<u64>, write: bool) {
		let (mut l1, mut ll) = (false, false);
		if last.is_none() {
			l1 = true;
			ll = self.ll.miss(first);
		}
		for line in first..=last.unwrap_or(0) {
			if self.d1.miss(line) {
				l1 = true;
				ll |= self.ll.miss(line);
			}
		}
		let c = &mut self.costs[block].0;
		if write {
			c[D1MW] += l1 as u64;
			c[DLMW] += ll as u64;
		} else {
			c[D1MR] += l1 as u64;
			c[DLMR] += ll as u64;
		}
	}

	pub fn process(&mut self, trace: &[u64], events: &[Event], infos: &[BlockInfo]) {
		if self.costs.len() < infos.len() {
			self.costs.resize(infos.len(), Costs::default());
		}
		self.events += trace.len() as u64;
		let mut i = 0;
		while i < trace.len() {
			let block = events[trace[i] as usize];
			debug_assert_eq!(block.kind, kind::BLOCK);
			i += 1;
			let b = block.block as usize;
			let info = &infos[b];
			let c = &mut self.costs[b].0;
			c[IR] += 1;
			// The front end fetches the whole block before it executes.
			for &(_, line) in &info.lines {
				if self.i1.miss(line) {
					c[I1MR] += 1;
					c[ILMR] += self.ll.miss(line) as u64;
				}
			}
			let first = info.first_event as usize + 1;
			for ev in &events[first..first + info.events as usize] {
				let v = trace[i];
				i += 1;
				if ev.kind <= kind::WRITE {
					self.data(b, v, ev.size as u64, ev.kind == kind::WRITE);
					continue;
				}
				match ev.kind {
					kind::RANGE_READ | kind::RANGE_WRITE => {
						let count = trace[i];
						i += 1;
						self.data(b, v, ev.size as u64 * count, ev.kind == kind::RANGE_WRITE);
					}
					kind::COND => {
						let taken = v != 0;
						let idx = (info.last ^ (self.history << 2)) as usize & (self.cond.len() - 1);
						let counter = &mut self.cond[idx];
						let predicted = *counter >= 2;
						*counter = if taken { (*counter + 1).min(3) } else { counter.saturating_sub(1) };
						self.history = ((self.history << 1) | taken as u64) & 0xfff;
						self.costs[b].0[BCM] += (predicted != taken) as u64;
					}
					kind::INDIRECT => {
						let slot = &mut self.btb[(info.last as usize >> 2) & 511];
						self.costs[b].0[BIM] += (*slot != v) as u64;
						*slot = v;
					}
					_ => unreachable!(),
				}
			}
		}
	}

	/// Each block's full costs: its static counts times its executions, plus its misses.
	pub fn block_costs<'a>(&'a self, infos: &'a [BlockInfo]) -> impl Iterator<Item = (usize, Costs)> + 'a {
		self.costs.iter().enumerate().filter(|(_, c)| !c.is_zero()).map(move |(b, c)| {
			let mut c = *c;
			let (i, n) = (&infos[b], c.0[IR]);
			c.0[IR] = n * i.instrs as u64;
			c.0[DR] = n * i.reads as u64;
			c.0[DW] = n * i.writes as u64;
			c.0[BC] = n * i.conds as u64;
			c.0[BI] = n * i.indirects as u64;
			(b, c)
		})
	}

	pub fn zero(&mut self) {
		for c in &mut self.costs {
			*c = Costs::default();
		}
	}
}
