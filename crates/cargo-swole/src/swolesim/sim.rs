//! Cachegrind-style cache and branch simulation over the trace buffer, costed per block.
//!
//! What a block counts the same on every execution (instructions, accesses, branches) comes
//! from its static description times its executions; the trace drives the misses and what
//! varies per execution: a `REP` instruction's iterations and a gather's active lanes.

use super::jit::BlockInfo;
use super::trace::{self, Event, Record, Rw};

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
		Cache {
			tags: vec![u64::MAX; (sets as usize) * assoc],
			assoc,
			sets,
		}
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

/// The simulated caches' bytes and ways, which the guest's CPUID describes too.
pub const L1: (u32, u32) = (32 << 10, 8);
pub const LL: (u32, u32) = (8 << 20, 16);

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
	/// Per block: its executions.
	runs: Vec<u64>,
	/// Per block: what its executions counted beyond their static description, and its misses.
	costs: Vec<Costs>,
	cond: Vec<u8>,
	history: u64,
	btb: Vec<u64>,
	pub events: u64,
}

impl Sim {
	pub fn new() -> Sim {
		Sim {
			i1: Cache::new(L1.0.into(), L1.1 as usize),
			d1: Cache::new(L1.0.into(), L1.1 as usize),
			ll: Cache::new(LL.0.into(), LL.1 as usize),
			runs: Vec::new(),
			costs: Vec::new(),
			cond: vec![1; 1 << 14],
			history: 0,
			btb: vec![0; 512],
			events: 0,
		}
	}

	/// Simulates one access of `size` (at least 1) bytes at `addr`.
	#[inline(always)]
	fn data(&mut self, block: usize, addr: u64, size: u64, rw: Rw) {
		let (first, last) = (addr >> 6, (addr + size - 1) >> 6);
		if first == last {
			if self.d1.miss(first) {
				self.data_slow(block, first, None, rw);
			}
			return;
		}
		self.data_slow(block, first, Some(last), rw);
	}

	/// The misses of an access: of `first` alone, which already missed D1, or of every line
	/// through `last`.
	#[inline(never)]
	fn data_slow(&mut self, block: usize, first: u64, last: Option<u64>, rw: Rw) {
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
		match rw {
			Rw::Write => {
				c[D1MW] += l1 as u64;
				c[DLMW] += ll as u64;
			}
			Rw::Read => {
				c[D1MR] += l1 as u64;
				c[DLMR] += ll as u64;
			}
		}
	}

	fn count(&mut self, block: usize, rw: Rw, n: u64) {
		self.costs[block].0[if rw == Rw::Write { DW } else { DR }] += n;
	}

	pub fn process(&mut self, trace: &[u64], events: &[Event], infos: &[BlockInfo]) {
		if self.costs.len() < infos.len() {
			self.costs.resize(infos.len(), Costs::default());
			self.runs.resize(infos.len(), 0);
		}
		self.events += trace.len() as u64;
		trace::walk(trace, events, infos, &mut Walk { sim: self, infos, b: 0 });
	}

	/// One iteration per instruction, and one for a REP that runs none; each accesses its
	/// operands in order, as the hardware's loop would.
	#[inline(never)]
	fn record(&mut self, b: usize, record: Record) {
		match record {
			Record::Access(a) => self.data(b, a.addr, a.size, a.rw),
			Record::NoAccess => {}
			Record::Rep {
				count,
				size,
				first,
				second,
			} => {
				self.costs[b].0[IR] += count.max(1);
				self.count(b, first.rw, count);
				if let Some(second) = second {
					self.count(b, second.rw, count);
				}
				for k in 0..count {
					self.data(b, first.element(k), size, first.rw);
					if let Some(second) = second {
						self.data(b, second.element(k), size, second.rw);
					}
				}
			}
			Record::Gather { size, addrs, active } => {
				self.count(b, Rw::Read, active as u64);
				for &addr in &addrs[..active] {
					self.data(b, addr, size, Rw::Read);
				}
			}
		}
	}

	/// Each block's full costs: its static counts times its executions, plus its misses.
	pub fn block_costs<'a>(&'a self, infos: &'a [BlockInfo]) -> impl Iterator<Item = (usize, Costs)> + 'a {
		self.costs
			.iter()
			.zip(&self.runs)
			.enumerate()
			.filter(|(_, (c, n))| **n != 0 || !c.is_zero())
			.map(move |(b, (c, &n))| {
				let mut c = *c;
				let i = &infos[b];
				c.0[IR] += n * u64::from(i.instrs - i.reps);
				c.0[DR] += n * u64::from(i.reads);
				c.0[DW] += n * u64::from(i.writes);
				c.0[BC] = n * u64::from(i.conds);
				c.0[BI] = n * u64::from(i.indirects);
				(b, c)
			})
	}

	pub fn zero(&mut self) {
		self.costs.fill(Costs::default());
		self.runs.fill(0);
	}
}

/// The simulator walking one trace, the block it is in.
struct Walk<'a> {
	sim: &'a mut Sim,
	infos: &'a [BlockInfo],
	b: usize,
}

impl trace::Visit for Walk<'_> {
	#[inline(always)]
	fn block(&mut self, block: u32) {
		let (sim, b) = (&mut *self.sim, block as usize);
		self.b = b;
		sim.runs[b] += 1;
		// The front end fetches the whole block before it executes.
		for &(_, line) in &self.infos[b].lines {
			if sim.i1.miss(line) {
				let c = &mut sim.costs[b].0;
				c[I1MR] += 1;
				c[ILMR] += sim.ll.miss(line) as u64;
			}
		}
	}

	#[inline(always)]
	fn access(&mut self, a: trace::Access) {
		self.sim.data(self.b, a.addr, a.size, a.rw);
	}

	#[inline(always)]
	fn cond(&mut self, taken: bool) {
		let sim = &mut *self.sim;
		let idx = (self.infos[self.b].last ^ (sim.history << 2)) as usize & (sim.cond.len() - 1);
		let counter = &mut sim.cond[idx];
		let predicted = *counter >= 2;
		*counter = if taken {
			(*counter + 1).min(3)
		} else {
			counter.saturating_sub(1)
		};
		sim.history = ((sim.history << 1) | taken as u64) & 0xfff;
		sim.costs[self.b].0[BCM] += (predicted != taken) as u64;
	}

	#[inline(always)]
	fn indirect(&mut self, target: u64) {
		let sim = &mut *self.sim;
		let slot = &mut sim.btb[(self.infos[self.b].last as usize >> 2) & 511];
		sim.costs[self.b].0[BIM] += (*slot != target) as u64;
		*slot = target;
	}

	fn record(&mut self, record: Record) {
		self.sim.record(self.b, record);
	}
}

#[cfg(test)]
mod test;
