//! Cachegrind-style cache and branch simulation over the trace buffer, costed per block.
//!
//! What a block counts the same on every execution (instructions, accesses, branches) comes
//! from its static description times its executions; the trace drives the misses and what
//! varies per execution: a `REP` instruction's iterations and a gather's active lanes.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use serde::{Deserialize, Serialize};

use super::Place;
use super::trace::{self, Event, Record, RepKind, Rw};
use super::trace::{BlockInfo, Flow};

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

/// The events a [`Costs`] counts, each at its index below.
pub const EVENTS: usize = 13;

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

/// The estimated cycles' weights on top of the base cycles: a first-level miss's trip to the last
/// level, a last-level miss's to memory, and a mispredicted branch's flushed pipeline.
const L1_MISS: u64 = 10;
const LL_MISS: u64 = 100;
const MISPREDICT: u64 = 20;

/// The model [`Costs::cycles`] estimates with, as the fingerprint records it.
pub const CYCLES: &str = "non-REP Ir + REP (zero: 1; movs/stos: 20 + ceil(bytes/32); cmps/scas: 2/element; lods: 1/element) + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)";

/// What some guest code cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Costs {
	/// The count of each event, indexed by [`IR`] through [`BIM`].
	pub events: [u64; EVENTS],
	/// The cycles its instructions take before any miss or misprediction: one each, except a
	/// `REP`'s, whose cycles its bytes or elements set while its [`IR`] counts each iteration.
	pub base_cycles: u64,
}

impl Costs {
	/// The costs of code that ran no `REP`, whose every instruction takes one base cycle.
	pub const fn from_events(events: [u64; EVENTS]) -> Costs {
		Costs {
			events,
			base_cycles: events[IR],
		}
	}

	/// The instruction and base cycle counts of `n` instructions that are not `REP`s.
	pub const fn instructions(n: u64) -> Costs {
		let mut events = [0; EVENTS];
		events[IR] = n;
		Costs::from_events(events)
	}

	pub fn add(&mut self, o: &Costs) {
		for (a, b) in self.events.iter_mut().zip(o.events) {
			*a += b;
		}
		self.base_cycles += o.base_cycles;
	}

	/// What was counted since these running totals were `earlier`.
	fn since(&self, earlier: &Costs) -> Costs {
		Costs {
			events: std::array::from_fn(|i| self.events[i] - earlier.events[i]),
			base_cycles: self.base_cycles - earlier.base_cycles,
		}
	}

	pub fn is_zero(&self) -> bool {
		*self == Costs::default()
	}

	/// Instructions executed.
	pub fn ir(&self) -> u64 {
		self.events[IR]
	}

	/// First-level instruction cache misses.
	pub fn i1_misses(&self) -> u64 {
		self.events[I1MR]
	}

	/// The cycles a core like the simulated one would take, by [`CYCLES`]'s model.
	pub fn cycles(&self) -> u64 {
		let sum = |events: [usize; 3]| events.iter().map(|&event| self.events[event]).sum::<u64>();
		self.base_cycles
			+ L1_MISS * sum([I1MR, D1MR, D1MW])
			+ LL_MISS * sum([ILMR, DLMR, DLMW])
			+ MISPREDICT * (self.events[BCM] + self.events[BIM])
	}
}

impl BlockInfo {
	/// What `runs` executions count the same each time. A `REP`'s instructions and base cycles
	/// vary, so its record adds them.
	#[inline(always)]
	fn fixed(&self, runs: u64) -> Costs {
		let mut costs = Costs::instructions(runs * u64::from(self.instrs - self.reps));
		costs.events[DR] = runs * u64::from(self.reads);
		costs.events[DW] = runs * u64::from(self.writes);
		costs.events[BC] = runs * u64::from(self.conds);
		costs.events[BI] = runs * u64::from(self.indirects);
		costs
	}
}

/// One call on the shadow call stack.
struct Frame {
	/// The stack pointer just after the call pushed its return address, or for a tail call, that
	/// of the call it replaced.
	rsp: u64,
	/// AArch64's link register. x86-64 calls leave this absent and retain stack-only matching.
	link: Option<u64>,
	/// The benchmark itself has a frame for recursion and tail calls, but no counted caller.
	caller: Option<u32>,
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
	/// The link register paired with the most recent StackLink event.
	link: Option<u64>,
	/// The function a signal interrupted, once its handler jumps back to this chain, until the
	/// block it lands in.
	interrupted: Option<u32>,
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
	/// Per block: its executions.
	pub runs: Vec<u64>,
	/// Per block: what its executions counted beyond their static description, and its misses.
	costs: Vec<Costs>,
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
	/// For `swole inspect`, what each event counted beyond its static description, and the
	/// instruction-cache misses of each (block, line) by first-level and last-level miss.
	pub detail: Option<Detail>,
}

#[derive(Default)]
pub struct Detail {
	/// Each event's misses and mispredictions, and a `REP`'s or gather's instructions and accesses.
	pub events: HashMap<u32, Costs>,
	pub lines: HashMap<(u32, u16), [u64; 2]>,
}

impl Default for Sim {
	fn default() -> Self {
		Self::new()
	}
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
			.chain(self.shadow.frames.iter().rev().filter_map(|frame| frame.caller))
			.collect()
	}

	/// Forgets the call stack, as instrumentation starts or stops.
	pub fn unwind(&mut self) {
		for frame in self.shadow.frames.drain(..) {
			self.shadow.running[frame.callee as usize] -= 1;
		}
		self.shadow.prev = None;
		self.shadow.interrupted = None;
	}

	#[cfg(all(
		target_os = "linux",
		target_env = "gnu",
		any(target_arch = "aarch64", target_arch = "x86_64")
	))]
	pub(crate) fn benchmark_call(&mut self, sp: u64, ret: u64, function: u32) {
		debug_assert!(self.shadow.frames.is_empty());
		self.push(sp, cfg!(target_arch = "aarch64").then_some(ret), None, function);
	}

	pub fn benchmark(&mut self, rsp: u64, function: u32) {
		debug_assert!(self.shadow.frames.is_empty());
		self.push(rsp, None, None, function);
	}

	/// The outer ret has no next counted block to close tail calls. Only the initiating
	/// thread's call chain tells whether the function did any work.
	pub fn returned(&mut self, rsp: u64, infos: &[BlockInfo]) -> Option<u32> {
		let block = self.shadow.prev.filter(|&b| {
			let last = &infos[b as usize];
			last.flow == Flow::Return && last.reps == 0 && self.shadow.total.ir() == u64::from(last.instrs)
		});
		self.jump(rsp);
		debug_assert!(self.shadow.frames.is_empty());
		block
	}

	fn push(&mut self, rsp: u64, link: Option<u64>, caller: Option<u32>, callee: u32) {
		if self.shadow.running.len() <= callee as usize {
			self.shadow.running.resize(callee as usize + 1, 0);
		}
		self.shadow.running[callee as usize] += 1;
		self.shadow.frames.push(Frame {
			rsp,
			link,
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
		if *running == 0
			&& let Some(caller) = frame.caller
		{
			let call = self
				.calls
				.entry(u64::from(caller) << 32 | u64::from(frame.callee))
				.or_default();
			call.count += 1;
			call.costs.add(&self.shadow.total.since(&frame.enter));
		}
	}

	/// A return or nonlocal jump, which closes each call the stack pointer has risen past.
	pub fn jump(&mut self, rsp: u64) {
		self.shadow.prev = None;
		while self.shadow.frames.last().is_some_and(|frame| frame.rsp < rsp) {
			self.pop();
		}
		if let Some(link) = self.shadow.link.take() {
			while self
				.shadow
				.frames
				.last()
				.is_some_and(|frame| frame.rsp == rsp && frame.link == Some(link))
			{
				self.pop();
			}
		}
	}

	/// A jump to this chain out of the handler of a signal that interrupted it.
	pub fn jump_from_handler(&mut self, rsp: u64) {
		let interrupted = self.shadow.prev.map(|b| self.places[b as usize].function);
		self.jump(rsp);
		self.shadow.rsp = rsp;
		self.shadow.interrupted = interrupted;
	}

	/// An indirect jump into the body of `function`, as a `longjmp` or unwind ends. A call that
	/// leaves its return address in a register enters with its caller's stack pointer, so only
	/// its caller tells that the jump left it.
	fn resume(&mut self, function: u32) {
		let Shadow { frames, rsp, .. } = &self.shadow;
		let left = frames
			.iter()
			.rev()
			.take_while(|frame| frame.rsp == *rsp && frame.link.is_some())
			.position(|frame| frame.caller == Some(function));
		for _ in 0..left.map_or(0, |n| n + 1) {
			self.pop();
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
		if let Some(from) = self.shadow.interrupted.take()
			&& !place.entry
			&& place.function != from
		{
			self.resume(place.function);
		}
		if let Some(prev) = self.shadow.prev {
			let from = self.places[prev as usize].function;
			match infos[prev as usize].flow {
				Flow::Call => {
					let link = self.shadow.link.take();
					self.push(self.shadow.rsp, link, Some(from), place.function)
				}
				Flow::Return => self.jump(self.shadow.rsp),
				Flow::IndirectJump => {
					self.jump(self.shadow.rsp);
					if !place.entry && place.function != from {
						self.resume(place.function);
					}
				}
				Flow::Other => {}
			}
			let tail = !matches!(infos[prev as usize].flow, Flow::Call | Flow::Return);
			// With no frame to replace, a tail call's lifetime is unknown, so it opens none.
			if tail
				&& place.entry
				&& place.function != from
				&& let Some(&Frame { rsp, link, .. }) = self.shadow.frames.last()
			{
				self.push(rsp, link, Some(from), place.function);
			}
		}
		self.shadow.prev = Some(b);
	}

	#[inline(never)]
	fn mispredict(&mut self, block: usize, event: u32, which: usize) {
		self.count(block, event, which, 1);
	}

	/// Simulates one access of `size` (at least 1) bytes at `addr`.
	#[inline(always)]
	fn data(&mut self, block: usize, event: u32, addr: u64, size: u64, rw: Rw) {
		let (first, last) = (addr >> 6, (addr + size - 1) >> 6);
		if first == last {
			if self.d1.miss(first) {
				self.data_slow(block, event, first, None, rw);
			}
			return;
		}
		self.data_slow(block, event, first, Some(last), rw);
	}

	/// The misses of an access: of `first` alone, which already missed D1, or of every line
	/// through `last`.
	#[inline(never)]
	fn data_slow(&mut self, block: usize, event: u32, first: u64, last: Option<u64>, rw: Rw) {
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
		if !l1 {
			return;
		}
		let (l1_at, ll_at) = match rw {
			Rw::Write => (D1MW, DLMW),
			Rw::Read => (D1MR, DLMR),
		};
		self.count(block, event, l1_at, 1);
		self.count(block, event, ll_at, ll as u64);
	}

	/// Adds `n` to one count of `block` beyond its static description, and to the running total.
	fn count(&mut self, block: usize, event: u32, at: usize, n: u64) {
		self.costs[block].events[at] += n;
		self.shadow.total.events[at] += n;
		if let Some(detail) = &mut self.detail {
			detail.events.entry(event).or_default().events[at] += n;
		}
	}

	/// Adds base cycles as [`Self::count`] adds an event.
	fn base(&mut self, block: usize, event: u32, cycles: u64) {
		self.costs[block].base_cycles += cycles;
		self.shadow.total.base_cycles += cycles;
		if let Some(detail) = &mut self.detail {
			detail.events.entry(event).or_default().base_cycles += cycles;
		}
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
	fn record(&mut self, b: usize, event: u32, record: Record) {
		let at = |rw| if rw == Rw::Write { DW } else { DR };
		match record {
			Record::Access(a) => self.data(b, event, a.addr, a.size, a.rw),
			Record::NoAccess => {}
			Record::Rep {
				kind,
				count,
				size,
				first,
				second,
			} => {
				self.count(b, event, IR, count.max(1));
				let base = match (kind, count) {
					(_, 0) => 1,
					(RepKind::Movs | RepKind::Stos, count) => 20 + (count * size).div_ceil(32),
					(RepKind::Cmps | RepKind::Scas, count) => 2 * count,
					(RepKind::Lods, count) => count,
				};
				self.base(b, event, base);
				self.count(b, event, at(first.rw), count);
				if let Some(second) = second {
					self.count(b, event, at(second.rw), count);
				}
				for k in 0..count {
					self.data(b, event, first.element(k), size, first.rw);
					if let Some(second) = second {
						self.data(b, event, second.element(k), size, second.rw);
					}
				}
			}
			Record::Gather {
				size,
				addrs,
				active,
				rw,
			} => {
				self.count(b, event, at(rw), active as u64);
				for &addr in &addrs[..active] {
					self.data(b, event, addr, size, rw);
				}
			}
			Record::Masked { base, size, mask, rw } => {
				self.count(b, event, at(rw), mask.count_ones().into());
				for lane in trace::lanes(mask) {
					self.data(b, event, base.wrapping_add(lane * size), size, rw);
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
				c.add(&infos[b].fixed(n));
				(b, c)
			})
	}

	/// Empties the caches and forgets every branch, as a new simulation starts.
	pub fn reset_model(&mut self) {
		let fresh = Sim::new();
		self.i1 = fresh.i1;
		self.d1 = fresh.d1;
		self.ll = fresh.ll;
		self.cond = fresh.cond;
		self.history = fresh.history;
		self.btb = fresh.btb;
	}

	/// Zeroes every count, keeping the call stack, whose open calls count from here, and the
	/// caches and predictor, which work before the zero may have warmed.
	pub fn zero(&mut self) {
		self.costs.fill(Costs::default());
		self.runs.fill(0);
		self.shadow.zero();
		self.calls.clear();
		if let Some(detail) = &mut self.detail {
			*detail = Detail::default();
		}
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
		let info = &self.infos[b];
		self.b = b;
		sim.enter(block, self.infos);
		sim.runs[b] += 1;
		sim.shadow.total.add(&info.fixed(1));
		// The front end fetches the whole block before it executes.
		for (n, &(_, line)) in info.lines.iter().enumerate() {
			if sim.i1.miss(line) {
				let ll = sim.ll.miss(line) as u64;
				for c in [&mut sim.costs[b].events, &mut sim.shadow.total.events] {
					c[I1MR] += 1;
					c[ILMR] += ll;
				}
				if let Some(detail) = &mut sim.detail {
					let d = detail.lines.entry((block, n as u16)).or_default();
					d[0] += 1;
					d[1] += ll;
				}
			}
		}
	}

	#[inline(always)]
	fn access(&mut self, event: u32, a: trace::Access) {
		self.sim.data(self.b, event, a.addr, a.size, a.rw);
	}

	#[inline(always)]
	fn cond(&mut self, event: u32, taken: bool) {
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
		if predicted != taken {
			sim.mispredict(self.b, event, BCM);
		}
	}

	#[inline(always)]
	fn indirect(&mut self, event: u32, target: u64) {
		let sim = &mut *self.sim;
		let slot = &mut sim.btb[(self.infos[self.b].last as usize >> 2) & 511];
		let missed = *slot != target;
		*slot = target;
		if missed {
			sim.mispredict(self.b, event, BIM);
		}
	}

	#[inline(always)]
	fn stack(&mut self, rsp: u64) {
		self.sim.shadow.rsp = rsp;
		// A PLT stub passes its caller's link on, as the call it stands for.
		if !self.sim.places[self.b].skip {
			self.sim.shadow.link = None;
		}
	}

	#[inline(always)]
	fn stack_link(&mut self, rsp: u64, link: u64) {
		self.sim.shadow.rsp = rsp;
		self.sim.shadow.link = Some(link);
	}

	fn record(&mut self, event: u32, record: Record) {
		self.sim.record(self.b, event, record);
	}
}

#[cfg(test)]
mod test;
