//! Cachegrind-style cache and branch simulation over the trace buffer, costed per block.
//!
//! What a block counts the same on every execution (instructions, accesses, branches) comes
//! from its static description times its executions; the trace only drives the misses.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use super::jit::{BlockInfo, Event, Flow, kind};
use super::symbols::Place;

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

#[derive(Clone, Copy, Default)]
pub struct Costs(pub [u64; 13]);

pub const IR: usize = 0;
pub const DR: usize = 1;
pub const DW: usize = 2;
pub const I1MR: usize = 3;
pub const D1MR: usize = 4;
pub const D1MW: usize = 5;
pub const ILMR: usize = 6;
pub const DLMR: usize = 7;
pub const DLMW: usize = 8;
pub const BC: usize = 9;
pub const BCM: usize = 10;
pub const BI: usize = 11;
pub const BIM: usize = 12;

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

/// One call on the shadow call stack.
struct Frame {
	/// The stack pointer just after the call pushed its return address, or for a tail call, that
	/// of the call it replaced: the frame is live while the guest's stack pointer is at or below.
	rsp: u64,
	caller: u32,
	callee: u32,
	/// The running total when it was entered.
	enter: Costs,
}

/// A hasher for the call edge map's packed (caller, callee) keys, which SipHash would make a
/// measurable share of a call-dense benchmark's simulation.
#[derive(Default)]
pub struct Mix(u64);

impl Hasher for Mix {
	fn finish(&self) -> u64 {
		self.0
	}
	fn write(&mut self, _: &[u8]) {
		unreachable!("call edges hash as one u64");
	}
	fn write_u64(&mut self, key: u64) {
		// The table indexes by the low bits, which alone hold only the callee before folding.
		let x = key.wrapping_mul(0x9e37_79b9_7f4a_7c15);
		self.0 = x ^ (x >> 32);
	}
}

/// What one function's calls of another cost, as Callgrind's call edges.
#[derive(Clone, Copy, Default)]
pub struct Call {
	pub count: u64,
	pub costs: Costs,
}

/// One uninterrupted call chain. Only work on this chain contributes to its inclusive costs.
#[derive(Default)]
pub struct Shadow {
	/// Everything counted since the last zero, which a call's inclusive cost is the growth of.
	total: Costs,
	/// The shadow call stack of calls made since instrumentation started.
	frames: Vec<Frame>,
	/// How many frames of each function are on it, so only a recursion's outer call counts.
	running: Vec<u32>,
	/// The last block that belongs to a function, whose exit the next block follows.
	prev: Option<u32>,
	/// The guest's stack pointer at the last call, return, or indirect jump.
	rsp: u64,
}

impl Shadow {
	pub fn zero(&mut self) {
		self.total = Costs::default();
		for frame in &mut self.frames {
			frame.enter = Costs::default();
		}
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
	/// Each instrumented block's function, which the dispatcher names as it translates it.
	pub places: Vec<Place>,
	pub shadow: Shadow,
	/// Each completed call's caller in the high 32 bits and callee in the low, with what its
	/// calls cost.
	pub calls: HashMap<u64, Call, BuildHasherDefault<Mix>>,
	/// For `swole inspect`, the misses of each event, and the instruction-cache misses of each
	/// (block, line), by first-level and last-level miss.
	pub detail: Option<Detail>,
}

#[derive(Default)]
pub struct Detail {
	pub events: HashMap<u32, [u64; 2]>,
	pub lines: HashMap<(u32, u16), [u64; 2]>,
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
			places: Vec::new(),
			shadow: Shadow::default(),
			calls: HashMap::default(),
			detail: None,
		}
	}

	/// The functions on the shadow call stack, innermost first: the one running, then each caller.
	pub fn stack(&self) -> Vec<u32> {
		let current = self.shadow.prev.map(|b| self.places[b as usize].function);
		current
			.into_iter()
			.chain(self.shadow.frames.iter().rev().map(|frame| frame.caller))
			.collect()
	}

	/// Forgets the call stack, as instrumentation starts or stops.
	pub fn unwind(&mut self) {
		for frame in self.shadow.frames.drain(..) {
			self.shadow.running[frame.callee as usize] -= 1;
		}
		self.shadow.prev = None;
	}

	fn push(&mut self, rsp: u64, caller: u32, callee: u32) {
		if self.shadow.running.len() <= callee as usize {
			self.shadow.running.resize(callee as usize + 1, 0);
		}
		self.shadow.running[callee as usize] += 1;
		self.shadow.frames.push(Frame {
			rsp,
			caller,
			callee,
			enter: self.shadow.total,
		});
	}

	fn pop(&mut self) {
		let frame = self.shadow.frames.pop().expect("a frame to pop");
		let running = &mut self.shadow.running[frame.callee as usize];
		*running -= 1;
		// A call of a function already running further up counts in the outer call's cost.
		if *running == 0 {
			let call = self
				.calls
				.entry(u64::from(frame.caller) << 32 | u64::from(frame.callee))
				.or_default();
			call.count += 1;
			for i in 0..13 {
				call.costs.0[i] += self.shadow.total.0[i] - frame.enter.0[i];
			}
		}
	}

	/// Follows the control transfer into block `b` from the last block that had a function, as
	/// Callgrind does: a call pushes a frame, a return or indirect jump pops every frame the stack
	/// pointer has risen past (a `longjmp` or unwind included), and any other transfer to another
	/// function's first instruction, a conditional one included, is a tail call.
	fn enter(&mut self, b: u32, infos: &[BlockInfo]) {
		let place = self.places[b as usize];
		if place.skip {
			return;
		}
		if let Some(prev) = self.shadow.prev {
			let from = self.places[prev as usize].function;
			match infos[prev as usize].flow {
				Flow::Call => self.push(self.shadow.rsp, from, place.function),
				Flow::Return | Flow::IndirectJump => {
					while self
						.shadow
						.frames
						.last()
						.is_some_and(|frame| frame.rsp < self.shadow.rsp)
					{
						self.pop();
					}
				}
				Flow::Other => {}
			}
			let tail = !matches!(infos[prev as usize].flow, Flow::Call | Flow::Return);
			// With no frame to replace, a tail call's lifetime is unknown, so it opens none.
			if tail
				&& place.entry
				&& place.function != from
				&& let Some(&Frame { rsp, .. }) = self.shadow.frames.last()
			{
				self.push(rsp, from, place.function);
			}
		}
		self.shadow.prev = Some(b);
	}

	#[inline(never)]
	fn mispredict(&mut self, block: usize, event: u32, which: usize) {
		self.costs[block].0[which] += 1;
		self.shadow.total.0[which] += 1;
		if let Some(detail) = &mut self.detail {
			detail.events.entry(event).or_default()[0] += 1;
		}
	}

	#[inline(always)]
	fn data(&mut self, block: usize, event: u32, addr: u64, size: u64, write: bool) {
		let (first, last) = (addr >> 6, (addr + size.max(1) - 1) >> 6);
		if first == last {
			if self.d1.miss(first) {
				self.data_slow(block, event, first, None, write);
			}
			return;
		}
		self.data_slow(block, event, first, Some(last), write);
	}

	/// The misses of an access: of `first` alone, which already missed D1, or of every line
	/// through `last`.
	#[inline(never)]
	fn data_slow(&mut self, block: usize, event: u32, first: u64, last: Option<u64>, write: bool) {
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
		let (l1_at, ll_at) = if write { (D1MW, DLMW) } else { (D1MR, DLMR) };
		for c in [&mut self.costs[block].0, &mut self.shadow.total.0] {
			c[l1_at] += l1 as u64;
			c[ll_at] += ll as u64;
		}
		if let Some(detail) = &mut self.detail
			&& l1
		{
			let d = detail.events.entry(event).or_default();
			d[0] += 1;
			d[1] += ll as u64;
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
			self.enter(b as u32, infos);
			let t = &mut self.shadow.total.0;
			t[IR] += info.instrs as u64;
			t[DR] += info.reads as u64;
			t[DW] += info.writes as u64;
			t[BC] += info.conds as u64;
			t[BI] += info.indirects as u64;
			let c = &mut self.costs[b].0;
			c[IR] += 1;
			// The front end fetches the whole block before it executes.
			for (n, &(_, line)) in info.lines.iter().enumerate() {
				if self.i1.miss(line) {
					let ll = self.ll.miss(line);
					c[I1MR] += 1;
					c[ILMR] += ll as u64;
					self.shadow.total.0[I1MR] += 1;
					self.shadow.total.0[ILMR] += ll as u64;
					if let Some(detail) = &mut self.detail {
						let d = detail.lines.entry((b as u32, n as u16)).or_default();
						d[0] += 1;
						d[1] += ll as u64;
					}
				}
			}
			let first = info.first_event as usize + 1;
			for (e, ev) in (first..).zip(&events[first..first + info.events as usize]) {
				let v = trace[i];
				i += 1;
				if ev.kind <= kind::WRITE {
					self.data(b, e as u32, v, ev.size as u64, ev.kind == kind::WRITE);
					continue;
				}
				match ev.kind {
					kind::RANGE_READ | kind::RANGE_WRITE => {
						let count = trace[i];
						i += 1;
						self.data(b, e as u32, v, ev.size as u64 * count, ev.kind == kind::RANGE_WRITE);
					}
					kind::COND => {
						let taken = v != 0;
						let idx = (info.last ^ (self.history << 2)) as usize & (self.cond.len() - 1);
						let counter = &mut self.cond[idx];
						let predicted = *counter >= 2;
						*counter = if taken {
							(*counter + 1).min(3)
						} else {
							counter.saturating_sub(1)
						};
						self.history = ((self.history << 1) | taken as u64) & 0xfff;
						if predicted != taken {
							self.mispredict(b, e as u32, BCM);
						}
					}
					kind::STACK => self.shadow.rsp = v,
					kind::INDIRECT => {
						let slot = &mut self.btb[(info.last as usize >> 2) & 511];
						let missed = *slot != v;
						*slot = v;
						if missed {
							self.mispredict(b, e as u32, BIM);
						}
					}
					_ => unreachable!(),
				}
			}
		}
	}

	/// Each block's full costs: its static counts times its executions, plus its misses.
	pub fn block_costs<'a>(&'a self, infos: &'a [BlockInfo]) -> impl Iterator<Item = (usize, Costs)> + 'a {
		self.costs
			.iter()
			.enumerate()
			.filter(|(_, c)| !c.is_zero())
			.map(move |(b, c)| {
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

	/// Zeroes every count, keeping the call stack, whose open calls count from here.
	pub fn zero(&mut self) {
		for c in &mut self.costs {
			*c = Costs::default();
		}
		self.shadow.zero();
		self.calls.clear();
		if let Some(detail) = &mut self.detail {
			*detail = Detail::default();
		}
	}
}

#[cfg(test)]
mod test;
