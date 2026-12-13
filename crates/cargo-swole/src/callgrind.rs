//! Each benchmark's simulated costs, by the events and names Callgrind's profiles define, which
//! SwoleSim counts: its totals, each function's self cost and callers, the stacks its allocations
//! came from, and, for `swole inspect`, the cost of each source line and instruction.

use std::collections::BTreeMap;

use crate::sites::Stacks;

/// The estimated cycles' weights: a cycle an instruction, then a first-level miss's trip to
/// the last level, a last-level miss's to memory, and a mispredicted branch's flushed pipeline.
const L1_MISS: u64 = 10;
const LL_MISS: u64 = 100;
const MISPREDICT: u64 = 20;

/// The model [`Costs::cycles`] estimates with, as the fingerprint records it.
pub const CYCLES: &str = "Ir + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)";

/// Every event SwoleSim counts, by Callgrind's name, and the measure each reports as.
pub const EVENTS: [(&str, &str); 13] = [
	("Ir", "instructions"),
	("Dr", "data reads"),
	("Dw", "data writes"),
	("I1mr", "I1 misses"),
	("D1mr", "D1 read misses"),
	("D1mw", "D1 write misses"),
	("ILmr", "LL instruction misses"),
	("DLmr", "LL read misses"),
	("DLmw", "LL write misses"),
	("Bc", "conditional branches"),
	("Bcm", "conditional mispredicts"),
	("Bi", "indirect branches"),
	("Bim", "indirect mispredicts"),
];

/// The measure estimated cycles report as.
pub const ESTIMATED: &str = "estimated cycles";

/// One benchmark's count of each of [`EVENTS`], in its order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Costs(pub [u64; EVENTS.len()]);

impl Costs {
	/// The count of the event Callgrind names `event`.
	fn get(&self, event: &str) -> u64 {
		let index = EVENTS
			.iter()
			.position(|(name, _)| *name == event)
			.expect("every event asked for is one of EVENTS");
		self.0[index]
	}

	/// Instructions executed.
	pub fn ir(&self) -> u64 {
		self.get("Ir")
	}

	/// First-level instruction cache misses.
	pub fn i1_misses(&self) -> u64 {
		self.get("I1mr")
	}

	/// The cycles a core like the simulated one would take, by [`CYCLES`]'s model.
	pub fn cycles(&self) -> u64 {
		let sum = |events: &[&str]| events.iter().map(|event| self.get(event)).sum::<u64>();
		self.ir()
			+ L1_MISS * sum(&["I1mr", "D1mr", "D1mw"])
			+ LL_MISS * sum(&["ILmr", "DLmr", "DLmw"])
			+ MISPREDICT * sum(&["Bcm", "Bim"])
	}

	/// Adds `other`'s counts to these.
	pub fn add(&mut self, other: &Self) {
		for (count, other) in self.0.iter_mut().zip(other.0) {
			*count += other;
		}
	}

	/// Every measure's name, its count, and its unit: instructions, the estimated cycles, then
	/// each other event. Estimated cycles are linear in the events, so a function's add up to
	/// the benchmark's as each event's do.
	pub fn counts(&self) -> [(&'static str, u64, &'static str); EVENTS.len() + 1] {
		let mut counts = [("instructions", self.ir(), "instructions"); EVENTS.len() + 1];
		counts[1] = (ESTIMATED, self.cycles(), "cycles");
		for (i, ((_, name), &count)) in EVENTS.iter().zip(&self.0).enumerate().skip(1) {
			counts[i + 1] = (name, count, "events");
		}
		counts
	}

	/// Every measure: instructions, the estimated cycles, then each other event.
	pub fn measures(&self) -> Vec<crate::Measure> {
		self.counts()
			.into_iter()
			.map(|(name, count, unit)| crate::Measure::new(name, count as f64, unit))
			.collect()
	}
}

/// What a benchmark's part of one profile measured: its totals, the self cost of each
/// function that ran, by name, which add up to them, who called each, and the stacks its
/// allocations came from.
#[derive(Debug, PartialEq)]
pub struct Benchmark {
	pub name: String,
	pub costs: Costs,
	pub functions: Functions,
	pub callers: Callers,
	pub stacks: Stacks,
	/// Where inside each function that cost fell, when the profile was dumped by line and instruction.
	pub detail: Detail,
}

/// One function's self cost by instruction address and by source line.
#[derive(Debug, Default, PartialEq)]
pub struct Hot {
	/// Each executed instruction's address in its object, as the ELF file lays it out.
	pub instrs: BTreeMap<u64, Instr>,
	/// Each source line's file and line, `0` for code with no line.
	pub lines: BTreeMap<(String, u64), Costs>,
}

/// What an instruction cost, and the source line it came from.
#[derive(Debug, Default, PartialEq)]
pub struct Instr {
	pub costs: Costs,
	/// The file and line, as [`Hot::lines`] keys them.
	pub at: (String, u64),
}

/// The [`Hot`] of each function that ran.
pub type Detail = BTreeMap<Function, Hot>;

/// A function a profile names: its demangled name, and the object that defines it, so two
/// static functions of one name in different libraries stay apart.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Function {
	pub name: String,
	/// The object's file name, less the hash Cargo suffixes an executable's with, which another
	/// build of the same benchmark names differently.
	pub object: String,
}

/// Each function's self cost, with its recursion levels, which Callgrind writes as `name'2`, merged.
pub type Functions = BTreeMap<Function, Costs>;

/// What one function's calls of another cost: how many it made, and their inclusive cost, the
/// callee's own and all it called in turn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Call {
	pub count: u64,
	pub costs: Costs,
}

/// Each function's direct callers, by callee then caller, as [`Functions`] names them. A call of a
/// function already running further up the stack, which Callgrind names by its recursion level,
/// `name'2`, is left out, since the outer call's inclusive cost already counts it.
pub type Callers = BTreeMap<Function, BTreeMap<Function, Call>>;

/// What `path`'s object is called across builds: its file name without a trailing `-` and 16
/// hex digits.
pub(crate) fn object(path: &str) -> String {
	let file = path.rsplit('/').next().unwrap_or(path);
	match file.rsplit_once('-') {
		Some((stem, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => stem.to_owned(),
		_ => file.to_owned(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn estimates_cycles_and_reports_every_event() {
		let costs = Costs([1000, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);
		assert_eq!(
			costs.cycles(),
			1000 + 10 * (4 + 5 + 6) + 100 * (7 + 8 + 9) + 20 * (11 + 13)
		);
		let measures = costs.measures();
		assert_eq!(measures.len(), EVENTS.len() + 1);
		assert_eq!(
			measures[..3]
				.iter()
				.map(|m| (m.name.as_str(), m.value))
				.collect::<Vec<_>>(),
			[
				("instructions", 1000.0),
				(ESTIMATED, costs.cycles() as f64),
				("data reads", 2.0)
			]
		);
	}

	#[test]
	fn names_an_object_alike_across_builds() {
		assert_eq!(object("/t/release/deps/x-c40201029a1ad706"), "x");
		assert_eq!(object("/t/release/deps/my-bench-0123456789ABCDEF"), "my-bench");
		assert_eq!(object("/lib/libc.so.6"), "libc.so.6");
		assert_eq!(object("/lib/lib-deadbeef.so"), "lib-deadbeef.so");
	}
}
