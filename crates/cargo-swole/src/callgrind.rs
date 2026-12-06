//! Each benchmark's simulated costs in a Callgrind profile.
//!
//! A benchmark's hooks zero Callgrind's counters and start instrumenting before it, then stop
//! and dump, naming the dump after the benchmark: a part whose `desc: Trigger:` line is
//! `Client Request: <name>` and whose `totals:` line holds its cost. CodSpeed's instrument
//! hooks also dump a `Metadata: ...` part, and Valgrind dumps once more as the program ends.
//! Each part also lists the cost of every function that ran, which attribute a change to where it
//! happened, by names Callgrind writes outright (`--compress-strings=no`): with debuginfo, some
//! orders it dumps functions in leave an abbreviated name's first mention unnamed. Each part also
//! lists the calls each function made, which name where its allocations came from and each
//! function's callers. A profile
//! dumped by line and instruction, as `swole inspect` asks, also costs each source line and
//! instruction address of each function.

use std::collections::{BTreeMap, BTreeSet};

use crate::sites::{self, Frame, Stacks};

/// What a `desc: Trigger:` line names a dump that measures nothing.
const TERMINATION: &str = "Program termination";

/// The prefix of a dump a client request asked for.
const REQUEST: &str = "Client Request: ";

/// The prefix of the dump CodSpeed's hooks write to name their integration, so reserved: a
/// benchmark cannot be told from it by name.
const METADATA: &str = "Metadata: ";

/// How Callgrind simulates each count's caches and branches: CodSpeed's geometry, a 32 KiB 8-way
/// L1 for instructions and one for data and an 8 MiB 16-way last level, all of 64-byte lines,
/// named outright so Valgrind never sizes them by the host's CPUID, and its branch predictor.
pub const SIMULATION: [&str; 5] = [
	"--cache-sim=yes",
	"--branch-sim=yes",
	"--I1=32768,8,64",
	"--D1=32768,8,64",
	"--LL=8388608,16,64",
];

/// The estimated cycles' weights: a cycle an instruction, then a first-level miss's trip to
/// the last level, a last-level miss's to memory, and a mispredicted branch's flushed pipeline.
const L1_MISS: u64 = 10;
const LL_MISS: u64 = 100;
const MISPREDICT: u64 = 20;

/// The model [`Costs::cycles`] estimates with, as the fingerprint records it.
pub const CYCLES: &str = "Ir + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)";

/// Every event [`SIMULATION`] counts, by Callgrind's name, and the measure each reports as.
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

/// `name` without the recursion level Callgrind suffixes it with, `name'2`.
fn level(name: &str) -> &str {
	match name.rsplit_once('\'') {
		Some((base, level)) if !level.is_empty() && level.bytes().all(|b| b.is_ascii_digit()) => base,
		_ => name,
	}
}

/// The function Callgrind's `name` is: an allocating function is a function of its own to
/// Callgrind for each of its callers' stacks, `malloc'caller'caller`, and any function one for
/// each recursion level, `name'2`.
fn merged(name: &str) -> &str {
	match name.split_once('\'') {
		Some((base, _)) if sites::ENTRIES.contains(&base) => base,
		_ => level(name),
	}
}

/// Whether Callgrind's `name` is a recursion level past the first, `name'2`, of a function
/// already running further up the stack.
fn recursed(name: &str) -> bool {
	match name.split_once('\'') {
		Some((base, _)) if sites::ENTRIES.contains(&base) => false,
		_ => level(name) != name,
	}
}

/// The callers, innermost first, Callgrind names a call by after its function, `fn'caller'caller`,
/// each as `known` names it, since a name may hold a `'` of its own, and without its recursion level.
fn callers<'a>(context: &'a str, known: &BTreeSet<&str>) -> Vec<&'a str> {
	let pieces: Vec<(usize, &str)> = context
		.split('\'')
		.scan(0, |at, piece| {
			let start = *at;
			*at += piece.len() + 1;
			Some((start, piece))
		})
		.collect();
	let mut callers = Vec::new();
	let mut i = 0;
	while i < pieces.len() {
		let start = pieces[i].0;
		// The most pieces that make a name Callgrind gave, else the one.
		let end = (i + 1..=pieces.len())
			.rev()
			.find(|&end| {
				let (last, piece) = pieces[end - 1];
				known.contains(&context[start..last + piece.len()])
			})
			.unwrap_or(i + 1);
		let (last, piece) = pieces[end - 1];
		callers.push(level(&context[start..last + piece.len()]));
		i = end;
	}
	callers
}

/// Reads a part's cost lines into the self cost of each function.
#[derive(Default)]
struct Reader {
	/// Every function Callgrind named, by its name with its callers.
	names: BTreeSet<String>,
	/// The object whose functions are being read.
	object: String,
	/// How many positions lead a cost line (`line`, or `instr line`), from `positions:`.
	positions: Option<usize>,
	/// Whether to cost each function's lines and instructions too.
	detail: bool,
	/// Which of a cost line's positions is the instruction address and which the line, from `positions:`.
	instr: Option<usize>,
	line: Option<usize>,
	/// The instruction address and line the last cost line gave, which the next one's `+n`, `-n`,
	/// and `*` are relative to.
	at: (u64, u64),
	/// The file of the function being read, and the file whose lines are, which differs inside code
	/// inlined from another.
	function_file: String,
	file: String,
	hot: Detail,
	/// For each count a cost line holds, which of [`EVENTS`] it is, from `events:`.
	columns: Vec<Option<usize>>,
	/// The function whose cost lines are being read.
	current: Option<Function>,
	/// Its name as Callgrind gave it, with its callers when an allocating function's.
	current_named: String,
	/// The function a call calls, how many times, and whether that call counts toward its
	/// callers, when the next cost line is its inclusive cost, which is not the caller's own.
	call: Option<(Function, u64, bool)>,
	/// The function the next call calls, as Callgrind names it.
	callee: Option<String>,
	/// The object of the function the next call calls, when not the caller's.
	callee_object: Option<String>,
	callers: Callers,
	/// The object of each function as Callgrind names it, its callers included.
	declared: BTreeMap<String, String>,
	/// How often each function calls a glibc allocation entry, including realloc's zero-size free.
	allocating: BTreeMap<(String, String), u64>,
	functions: Functions,
	/// Why the part's lines did not read, reported only if the part measures a benchmark, since
	/// the dump of a program's end is no concern of ours.
	failed: Option<String>,
}

impl Reader {
	/// Reads one line of a part, or notes why it cannot.
	fn line(&mut self, line: &str, what: &str) {
		if self.failed.is_none()
			&& let Err(err) = self.read(line, what)
		{
			self.failed = Some(err);
		}
	}

	fn read(&mut self, line: &str, what: &str) -> Result<(), String> {
		if let Some(list) = line.strip_prefix("positions:") {
			let list: Vec<&str> = list.split_whitespace().collect();
			self.positions = Some(list.len());
			self.instr = list.iter().position(|kind| *kind == "instr");
			self.line = list.iter().position(|kind| *kind == "line");
		} else if let Some(list) = line.strip_prefix("events:") {
			self.columns = list
				.split_whitespace()
				.map(|name| EVENTS.iter().position(|(event, _)| *event == name))
				.collect();
		} else if let Some(spec) = line.strip_prefix("ob=") {
			self.object = object(spec.trim_start());
		} else if let Some(spec) = line.strip_prefix("fn=") {
			let name = spec.trim_start().to_owned();
			self.names.insert(name.clone());
			self.declared.insert(name.clone(), self.object.clone());
			self.current = Some(Function {
				name: merged(&name).to_owned(),
				object: self.object.clone(),
			});
			self.current_named = name;
			// What a call named belongs to the function it was named in.
			self.callee_object = None;
			self.call = None;
			self.file.clone_from(&self.function_file);
		} else if let Some(spec) = line.strip_prefix("cob=") {
			self.callee_object = Some(object(spec.trim_start()));
		} else if let Some(spec) = line.strip_prefix("cfn=") {
			let name = spec.trim_start().to_owned();
			self.names.insert(name.clone());
			self.callee = Some(name);
		} else if let Some(spec) = line.strip_prefix("fl=") {
			// A function's file, named only when it differs from the last function's.
			if self.detail {
				self.function_file = spec.trim_start().to_owned();
				self.file.clone_from(&self.function_file);
			}
		} else if let Some(spec) = line.strip_prefix("fi=").or_else(|| line.strip_prefix("fe=")) {
			// Inside the function, the file code inlined from, or back to the function's own.
			if self.detail {
				self.file = spec.trim_start().to_owned();
			}
		} else if let Some(rest) = line.strip_prefix("calls=") {
			let callee = self
				.callee
				.take()
				.ok_or_else(|| format!("{what} has a call without a callee: {line}"))?;
			// Named only when the callee's object differs from the caller's.
			let object = self.callee_object.take().unwrap_or_else(|| self.object.clone());
			let Some(caller) = &self.current else {
				return Err(format!("{what} has a call before any function: {line}"));
			};
			let count = rest
				.split_whitespace()
				.next()
				.and_then(|count| count.parse::<u64>().ok())
				.ok_or_else(|| format!("{what}: {line} is not a call"))?;
			if sites::ENTRIES.contains(&callee.split('\'').next().unwrap_or_default()) {
				*self
					.allocating
					.entry((callee.clone(), caller.name.clone()))
					.or_default() += count;
			} else if sites::resize_free(&callee, &caller.name, &caller.object) {
				// The `realloc` that frees is named by its callers' stack, so its free is named by
				// that stack too, as Callgrind names an allocating function's calls.
				let named = format!("{callee}'{}", self.current_named);
				self.declared.insert(named.clone(), object.clone());
				*self.allocating.entry((named, caller.name.clone())).or_default() += count;
			}
			let counted = !recursed(&callee);
			let callee = Function {
				name: merged(&callee).to_owned(),
				object,
			};
			self.call = Some((callee, count, counted));
		} else if line.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '*')) {
			// A cost line is its positions, then a count of each event; Callgrind drops trailing zeros.
			let Some(positions) = self.positions else {
				return Err(format!("{what} has a cost before its positions: {line}"));
			};
			// A call's cost line is where the call is, so it moves the position even though it is
			// not the caller's own cost.
			let at = if self.detail {
				Some(self.locate(line, what)?)
			} else {
				None
			};
			let Some(function) = &self.current else {
				return Err(format!("{what} has a cost before any function: {line}"));
			};
			let mut costs = Costs::default();
			for (column, count) in self.columns.iter().zip(line.split_whitespace().skip(positions)) {
				let count = count
					.parse::<u64>()
					.map_err(|_| format!("{what}: {count} in {} is not a count", function.name))?;
				if let Some(column) = column {
					costs.0[*column] = count;
				}
			}
			if let Some((callee, count, counted)) = self.call.take() {
				if counted && callee != *function {
					let call = self
						.callers
						.entry(callee)
						.or_default()
						.entry(function.clone())
						.or_default();
					call.count += count;
					call.costs.add(&costs);
				}
				return Ok(());
			}
			self.functions.entry(function.clone()).or_default().add(&costs);
			if let Some((instr, source)) = at {
				let hot = self.hot.entry(function.clone()).or_default();
				hot.instrs
					.entry(instr)
					.or_insert_with(|| Instr {
						costs: Costs::default(),
						at: (self.file.clone(), source),
					})
					.costs
					.add(&costs);
				hot.lines.entry((self.file.clone(), source)).or_default().add(&costs);
			}
		}
		Ok(())
	}

	/// The instruction address and source line a cost line is at, decoding Callgrind's compression
	/// of each against the last: `*` is the same, `+n` and `-n` move it, and else it is absolute,
	/// in decimal or `0x` hex.
	fn locate(&mut self, line: &str, what: &str) -> Result<(u64, u64), String> {
		let (Some(instr), Some(source)) = (self.instr, self.line) else {
			return Err(format!(
				"{what} is not dumped by instruction and line, which swole inspect asks Callgrind for"
			));
		};
		let tokens: Vec<&str> = line.split_whitespace().collect();
		let position = |index: usize, last: u64| -> Result<u64, String> {
			let token = tokens.get(index).ok_or(format!("{what}: {line} has no position"))?;
			let bad = || format!("{what}: {token} is not a position");
			let number = |digits: &str| digits.parse::<u64>().map_err(|_| bad());
			match *token {
				"*" => Ok(last),
				_ if token.starts_with('+') => last.checked_add(number(&token[1..])?).ok_or_else(bad),
				_ if token.starts_with('-') => last.checked_sub(number(&token[1..])?).ok_or_else(bad),
				_ => match token.strip_prefix("0x") {
					Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| bad()),
					None => number(token),
				},
			}
		};
		let at = (position(instr, self.at.0)?, position(source, self.at.1)?);
		self.at = at;
		Ok(at)
	}
}

impl Reader {
	/// How many allocations each stack made, from the calls into glibc's allocating functions,
	/// each named by its callers.
	fn stacks(&self) -> Stacks {
		// A caller is never an allocating function's name with its own callers, which would
		// swallow theirs.
		let known: BTreeSet<&str> = self
			.names
			.iter()
			.map(String::as_str)
			.filter(|name| {
				name.split_once('\'')
					.is_none_or(|(base, _)| !sites::ENTRIES.contains(&base))
			})
			.collect();
		let objects: BTreeMap<&str, &str> = self
			.functions
			.keys()
			.map(|function| (function.name.as_str(), function.object.as_str()))
			.collect();
		let frame = |name: &str| Frame::new(name, objects.get(name).copied().unwrap_or_default());
		let mut stacks = Stacks::new();
		let mut zero_resizes = Stacks::new();
		for ((callee, caller), &calls) in &self.allocating {
			let (entry, context) = callee.split_once('\'').unwrap_or((callee, ""));
			let Some(object) = self.declared.get(callee) else {
				continue;
			};
			let mut stack = vec![Frame::new(entry, object)];
			// Without its callers' stack, its caller alone.
			if context.is_empty() {
				stack.push(frame(caller));
			} else {
				stack.extend(callers(context, &known).into_iter().map(frame));
			}
			if !sites::entry(entry, object) {
				if let Some(resize) = sites::zero_resize(&stack)
					&& resize.len() > 1
				{
					*zero_resizes.entry(resize.to_vec()).or_default() += calls;
				}
				continue;
			}
			// A call one allocating function makes to another, as through glibc's helpers between
			// them, is the outer call's allocation.
			if stack[1..]
				.iter()
				.take_while(|frame| frame.system)
				.any(|frame| sites::ENTRIES.contains(&frame.name.as_str()))
			{
				continue;
			}
			*stacks.entry(stack).or_default() += calls;
		}
		// In glibc realloc's zero-size branch, the direct free releases the block and
		// realloc returns NULL. Subtract only frees we can tie to the same caller stack.
		for (stack, freed) in zero_resizes {
			if let Some(calls) = stacks.get_mut(&stack)
				&& let Some(left) = calls.checked_sub(freed)
			{
				*calls = left;
			}
		}
		stacks.retain(|_, &mut calls| calls != 0);
		stacks
	}
}

/// Each benchmark one Callgrind profile measured, by name, with its count of each of [`EVENTS`]
/// and each function's share of them. `what` names the profile in errors.
pub fn parse(text: &str, what: &str) -> Result<Vec<Benchmark>, String> {
	read(text, what, false)
}

/// What [`parse`] reads, and for each function the cost of each of its source lines and
/// instructions too, from a profile dumped by both.
pub fn parse_detailed(text: &str, what: &str) -> Result<Vec<Benchmark>, String> {
	read(text, what, true)
}

fn read(text: &str, what: &str, detail: bool) -> Result<Vec<Benchmark>, String> {
	let mut lines = text.lines();
	if lines.next() != Some("# callgrind format") {
		return Err(format!("{what} is not a Callgrind profile"));
	}
	struct Part<'a> {
		trigger: Option<&'a str>,
		events: Option<&'a str>,
		totals: Option<&'a str>,
		reader: Reader,
	}
	let mut parts: Vec<Part> = Vec::new();
	// A profile may name its events and positions once, before its first part.
	let mut events = None;
	let mut header = Reader::default();
	// Only a part's header lines begin with these keys; its cost lines begin with numbers,
	// `(`, or a `key=` such as `fn=`.
	for line in lines {
		if line.starts_with("part:") {
			// Each part is read afresh, since a dump stands alone.
			parts.push(Part {
				trigger: None,
				events,
				totals: None,
				reader: Reader {
					positions: header.positions,
					instr: header.instr,
					line: header.line,
					detail,
					columns: header.columns.clone(),
					..Reader::default()
				},
			});
			continue;
		}
		let part = match parts.last_mut() {
			Some(part) => &mut part.reader,
			None => &mut header,
		};
		part.line(line, what);
		if let Some(list) = line.strip_prefix("events:") {
			events = Some(list);
			if let Some(part) = parts.last_mut() {
				part.events = events;
			}
		} else if let Some(part) = parts.last_mut() {
			if let Some(trigger) = line.strip_prefix("desc: Trigger: ") {
				part.trigger = Some(trigger);
			} else if let Some(totals) = line.strip_prefix("totals:") {
				part.totals.get_or_insert(totals);
			}
		}
	}
	if parts.is_empty() {
		return Err(format!("{what} holds no part"));
	}
	let mut measured = Vec::new();
	for part in parts {
		let Some(trigger) = part.trigger else {
			return Err(format!("{what} has a part without a trigger"));
		};
		if trigger == TERMINATION {
			continue;
		}
		let Some(name) = trigger.strip_prefix(REQUEST) else {
			return Err(format!("{what} has a dump by an unknown trigger: {trigger}"));
		};
		if name.starts_with(METADATA) {
			continue;
		}
		let Some(events) = part.events else {
			return Err(format!("{what}: {name} names no events"));
		};
		let events: Vec<&str> = events.split_whitespace().collect();
		let Some(totals) = part.totals else {
			return Err(format!("{what}: {name} has no totals"));
		};
		let totals = totals
			.split_whitespace()
			.map(str::parse::<u64>)
			.collect::<Result<Vec<_>, _>>()
			.map_err(|_| format!("{what}: {name}'s totals are not counts: {totals}"))?;
		let mut costs = Costs::default();
		for ((event, _), cost) in EVENTS.iter().zip(&mut costs.0) {
			let Some(index) = events.iter().position(|name| name == event) else {
				return Err(format!(
					"{what}: {name} counts no {event}, which Callgrind's cache and branch simulation does"
				));
			};
			// Callgrind drops a line's trailing zero costs.
			*cost = totals.get(index).copied().unwrap_or(0);
		}
		if costs.ir() == 0 {
			return Err(format!("{what}: {name} ran no instructions"));
		}
		if let Some(err) = part.reader.failed {
			return Err(err);
		}
		// What attributes a change to a function is only as good as its costs adding up to the count.
		let mut sum = Costs::default();
		for function in part.reader.functions.values() {
			sum.add(function);
		}
		if sum != costs {
			return Err(format!(
				"{what}: {name}'s functions cost {:?}, not its totals {:?}",
				sum.0, costs.0
			));
		}
		measured.push(Benchmark {
			name: name.to_owned(),
			costs,
			stacks: part.reader.stacks(),
			functions: part.reader.functions,
			callers: part.reader.callers,
			detail: part.reader.hot,
		});
	}
	Ok(measured)
}

#[cfg(test)]
mod tests {
	use super::*;

	const HEADER: &str = "# callgrind format\nversion: 1\ncreator: callgrind-3.27.1\npid: 7\ncmd: ./bench\n";

	/// The events line Callgrind writes under [`SIMULATION`].
	const EVENTS_LINE: &str = "events: Ir Dr Dw I1mr D1mr D1mw ILmr DLmr DLmw Bc Bcm Bi Bim";

	fn part(number: u32, trigger: &str, totals: &str) -> String {
		format!(
			"part: {number}\n\ndesc: I1 cache: 32768 B, 64 B, 8-way associative\ndesc: Timerange: Basic block 0 - 9\n\
			 desc: Trigger: {trigger}\n\npositions: line\n{EVENTS_LINE}\nsummary: 0\n\nob=/bench\nfl=???\n\
			 fn=main\n0 {totals}\n\ntotals: {totals}\n"
		)
	}

	fn profile(parts: &[String]) -> String {
		format!("{HEADER}{}", parts.concat())
	}

	fn ir(found: Vec<Benchmark>) -> Vec<(String, u64)> {
		found.into_iter().map(|b| (b.name, b.costs.ir())).collect()
	}

	#[test]
	fn reads_each_benchmark_and_skips_metadata_and_termination() {
		let text = profile(&[
			part(1, "Client Request: Metadata: codspeed-rust 6.0.0", "0"),
			part(2, "Client Request: benches/varint.rs::encode[1]", "12345 3"),
			part(3, "Client Request: benches/varint.rs::decode", "6789"),
			part(4, "Program termination", "0"),
		]);
		assert_eq!(
			ir(parse(&text, "p").unwrap()),
			[
				("benches/varint.rs::encode[1]".to_owned(), 12345),
				("benches/varint.rs::decode".to_owned(), 6789)
			]
		);
	}

	#[test]
	fn reads_every_event_by_name_and_estimates_cycles() {
		// Named in another order than Callgrind writes them, before the first part.
		let text = format!(
			"{HEADER}events: Bim Bi Bcm Bc DLmw DLmr ILmr D1mw D1mr I1mr Dw Dr Ir\npart: 1\n\
			 desc: Trigger: Client Request: a\npositions: line\nfn=f\n0 13 12 11 10 9 8 7 6 5 4 3 2 1000\n\ntotals: 13 12 11 10 9 8 7 6 5 4 3 2 1000\n"
		);
		let [Benchmark { name, costs, .. }] = parse(&text, "p").unwrap().try_into().unwrap();
		assert_eq!(name, "a");
		assert_eq!(costs.0, [1000, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);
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
	fn a_termination_dump_alone_measures_nothing() {
		assert_eq!(
			parse(&profile(&[part(1, "Program termination", "0")]), "p").unwrap(),
			[]
		);
	}

	#[test]
	fn refuses_an_unknown_trigger() {
		let err = parse(&profile(&[part(1, "Client Request", "5")]), "p").unwrap_err();
		assert!(err.contains("unknown trigger"), "{err}");
		let err = parse(&profile(&[part(1, "Interactive", "5")]), "p").unwrap_err();
		assert!(err.contains("unknown trigger"), "{err}");
	}

	#[test]
	fn refuses_zero_instructions_including_a_dropped_trailing_zero() {
		let err = parse(&profile(&[part(1, "Client Request: a", "0 4")]), "p").unwrap_err();
		assert!(err.contains("ran no instructions"), "{err}");
		let text = format!(
			"{HEADER}events: Dr Dw I1mr D1mr D1mw ILmr DLmr DLmw Bc Bcm Bi Bim Ir\npart: 1\n\
			 desc: Trigger: Client Request: a\ntotals: 4\n"
		);
		let err = parse(&text, "p").unwrap_err();
		assert!(err.contains("ran no instructions"), "{err}");
	}

	#[test]
	fn refuses_a_benchmark_without_totals_or_an_event() {
		let text = format!("{HEADER}{EVENTS_LINE}\npart: 1\ndesc: Trigger: Client Request: a\nsummary: 0\n");
		assert!(parse(&text, "p").unwrap_err().contains("no totals"));
		// Counted without the simulation.
		let text = format!("{HEADER}events: Ir\npart: 1\ndesc: Trigger: Client Request: a\ntotals: 4\n");
		let err = parse(&text, "p").unwrap_err();
		assert!(err.contains("counts no Dr"), "{err}");
		let text = format!("{HEADER}{EVENTS_LINE}\npart: 1\ndesc: Trigger: Client Request: a\ntotals: 4 x\n");
		assert!(parse(&text, "p").unwrap_err().contains("not counts"));
	}

	#[test]
	fn refuses_what_is_not_a_profile() {
		assert!(parse("", "p").unwrap_err().contains("not a Callgrind profile"));
		assert!(parse(HEADER, "p").unwrap_err().contains("no part"));
		let text = format!("{HEADER}part: 1\ntotals: 4\n");
		assert!(parse(&text, "p").unwrap_err().contains("without a trigger"));
	}

	/// A part's body of `fn`s and cost lines, then its totals.
	fn functions(body: &str, totals: &str) -> String {
		format!(
			"{HEADER}positions: line\n{EVENTS_LINE}\npart: 1\ndesc: Trigger: Client Request: a\n\n\
			 ob=/out/bench-0123456789abcdef\nfl=f.rs\n{body}\ntotals: {totals}\n"
		)
	}

	/// The names of the functions, in order, each beside its object.
	fn names(found: &Benchmark) -> Vec<(&str, &str)> {
		found
			.functions
			.keys()
			.map(|f| (f.name.as_str(), f.object.as_str()))
			.collect()
	}

	/// The instructions and data reads of the function `name` in `object`.
	fn self_of(found: &[Benchmark], object: &str, name: &str) -> [u64; 2] {
		let function = Function {
			name: name.to_owned(),
			object: object.to_owned(),
		};
		let costs = found[0].functions[&function];
		[costs.ir(), costs.0[1]]
	}

	#[test]
	fn reads_each_functions_self_cost_by_name_not_its_calls() {
		// `calls=`'s line is the callee's inclusive cost, which `main` does not own. `fi=` and
		// `fe=` switch files without changing function; `*`, `+1` and `-1` are compressed
		// positions.
		let text = functions(
			"fn=main\n0 10 1\ncfn=helper\ncalls=3 0\n0 600 60\n+1 5 1\nfi=inlined.rs\n-1 7\nfe=f.rs\n*\n\n\
			 fn=helper\n3 100 20\n\nfn=main\n4 1 0\n",
			"123 22",
		);
		let found = parse(&text, "p").unwrap();
		// `main`'s lines under its two mentions add; `*` repeats the position and has no cost.
		assert_eq!(self_of(&found, "bench", "main"), [23, 2]);
		assert_eq!(self_of(&found, "bench", "helper"), [100, 20]);
		assert_eq!(found[0].functions.len(), 2);
	}

	#[test]
	fn names_each_functions_callers_with_their_calls_inclusive_cost() {
		// `main` calls `helper` from two blocks, and libc's `memcpy`, whose object `cob=` names only
		// for that call; a call of a function already running, as `helper`'s of its own recursion
		// level and its mutual recursion's of `main`, is no caller, since the outer call counts it;
		// a `cob=` no call took is forgotten at the next function; and an allocating function's
		// stack merges into it as its self cost does.
		let text = functions(
			"fn=main\n0 10\ncfn=helper\ncalls=2 0\n0 600 60\ncob=/lib/libc.so.6\ncfn=memcpy\ncalls=1 0\n0 90\n\
			 fn=helper\n0 100\ncfn=helper'2\ncalls=1 0\n0 50\ncob=/lib/libc.so.6\ncfn=memcpy\ncalls=4 0\n0 40\n\
			 cob=/lib/libc.so.6\ncfn=malloc'helper'main\ncalls=1 0\n0 9\n\
			 fn=helper'2\n0 50\ncfn=main'2\ncalls=1 0\n0 5\n\nfn=main'2\n0 5\n\
			 cob=/lib/libc.so.6\nfn=main\n0 1\ncfn=helper\ncalls=1 0\n0 7\n\n\
			 ob=/lib/libc.so.6\nfn=memcpy\n0 130\nfn=malloc'helper'main\n0 9\n",
			"305",
		);
		let found = parse(&text, "p").unwrap();
		let function = |name: &str, object: &str| Function {
			name: name.to_owned(),
			object: object.to_owned(),
		};
		let call = |count: u64, ir: u64, dr: u64| {
			let mut costs = Costs::default();
			costs.0[0] = ir;
			costs.0[1] = dr;
			Call { count, costs }
		};
		assert_eq!(
			found[0].callers,
			Callers::from([
				(
					function("helper", "bench"),
					BTreeMap::from([(function("main", "bench"), call(3, 607, 60))])
				),
				(
					function("malloc", "libc.so.6"),
					BTreeMap::from([(function("helper", "bench"), call(1, 9, 0))])
				),
				(
					function("memcpy", "libc.so.6"),
					BTreeMap::from([
						(function("helper", "bench"), call(4, 40, 0)),
						(function("main", "bench"), call(1, 90, 0))
					])
				),
			])
		);
		let err = parse(&functions("fn=f\n0 4\ncfn=g\ncalls=x 0\n0 1\n", "4"), "p").unwrap_err();
		assert!(err.contains("is not a call"), "{err}");
	}

	#[test]
	fn merges_recursion_levels_and_skips_positions_beyond_line() {
		let text = functions("fn=f'2\n1 10\n\nfn=f\n1 5\n\nfn=g'x\n1 1\n", "16");
		let found = parse(&text, "p").unwrap();
		assert_eq!(names(&found[0]), [("f", "bench"), ("g'x", "bench")]);
		assert_eq!(self_of(&found, "bench", "f"), [15, 0]);
		// `positions: instr line`.
		let text = functions("fn=f\n0x1000 3 7 2\n", "7 2").replace("positions: line", "positions: instr line");
		assert_eq!(self_of(&parse(&text, "p").unwrap(), "bench", "f"), [7, 2]);
	}

	#[test]
	fn keeps_same_named_functions_of_different_objects_apart() {
		let text = functions(
			"fn=decode\n0 5\n\nob=/lib/libother.so.1\nfn=decode\n0 7\ncob=/lib/libc.so.6\ncfn=memcpy\ncalls=1 0\n0 90\n\nob=/lib/libc.so.6\nfn=memcpy\n0 4\n",
			"16",
		);
		let found = parse(&text, "p").unwrap();
		assert_eq!(
			names(&found[0]),
			[
				("decode", "bench"),
				("decode", "libother.so.1"),
				("memcpy", "libc.so.6")
			]
		);
		assert_eq!(self_of(&found, "libother.so.1", "decode")[0], 7);
	}

	#[test]
	fn names_an_object_alike_across_builds() {
		assert_eq!(object("/t/release/deps/x-c40201029a1ad706"), "x");
		assert_eq!(object("/t/release/deps/my-bench-0123456789ABCDEF"), "my-bench");
		assert_eq!(object("/lib/libc.so.6"), "libc.so.6");
		assert_eq!(object("/lib/lib-deadbeef.so"), "lib-deadbeef.so");
	}

	#[test]
	fn reads_each_part_alone_and_ignores_a_terminations_oddities() {
		let one = |number: u32, trigger: &str, body: &str, totals: &str| {
			format!(
				"part: {number}\ndesc: Trigger: {trigger}\npositions: line\n{EVENTS_LINE}\n{body}\ntotals: {totals}\n"
			)
		};
		let text = profile(&[
			one(1, "Client Request: a", "fn=a\n0 4\n", "4"),
			one(2, "Client Request: b", "fn=b\n0 5\n", "5"),
			// A cost before any function, which only a benchmark's part cares to read.
			one(3, "Program termination", "0 5\n", "5"),
		]);
		let found = parse(&text, "p").unwrap();
		assert_eq!(names(&found[0]), [("a", "")]);
		assert_eq!(names(&found[1]), [("b", "")]);
	}

	#[test]
	fn names_each_allocating_calls_stack_by_its_callers() {
		// glibc's `malloc` and `realloc`, each a function of its own for each stack of callers, one
		// caller's name holding a `'` and one a recursion level; and a `malloc` that `realloc` makes,
		// which is `realloc`'s allocation.
		let text = functions(
			"fn=a::fill\n0 10\ncob=/lib/libc.so.6\ncfn=malloc'__rustc::__rust_alloc'a::fill\ncalls=2 0\n0 50\n\
			 cob=/lib/libc.so.6\ncfn=realloc'<&'_ a::X as a::T>::f'a::rec'2'a::rec\ncalls=1 0\n0 30\n\
			 fn=<&'_ a::X as a::T>::f\n0 1\nfn=a::rec'2\n0 1\nfn=a::rec\n0 1\nfn=__rustc::__rust_alloc\n0 1\n\
			 ob=/lib/libc.so.6\nfn=malloc'__rustc::__rust_alloc'a::fill\n0 40\nfn=realloc'<&'_ a::X as a::T>::f'a::rec'2'a::rec\n0 20\n\
			 cfn=malloc'realloc'<&'_ a::X as a::T>::f'a::rec'2'a::rec\ncalls=1 0\n0 10\n\
			 fn=malloc'realloc'<&'_ a::X as a::T>::f'a::rec'2'a::rec\n0 10\n",
			"84",
		);
		let found = parse(&text, "p").unwrap();
		let stack = |frames: &[(&str, &str)]| -> Vec<Frame> {
			frames.iter().map(|(name, object)| Frame::new(name, object)).collect()
		};
		assert_eq!(
			found[0].stacks,
			Stacks::from([
				(
					stack(&[
						("malloc", "libc.so.6"),
						("__rustc::__rust_alloc", "bench"),
						("a::fill", "bench")
					]),
					2
				),
				(
					stack(&[
						("realloc", "libc.so.6"),
						("<&'_ a::X as a::T>::f", "bench"),
						("a::rec", "bench"),
						("a::rec", "bench")
					]),
					1
				),
			])
		);
		// Each allocating function's stacks merge into it, as recursion levels do.
		assert_eq!(self_of(&found, "libc.so.6", "malloc"), [50, 0]);
		assert_eq!(self_of(&found, "libc.so.6", "realloc"), [20, 0]);
		assert_eq!(self_of(&found, "bench", "a::rec"), [2, 0]);
		// A `malloc` named in the benchmark's own object is not glibc's.
		let text = functions("fn=f\n0 1\ncfn=malloc'f\ncalls=1 0\n0 3\nfn=malloc'f\n0 3\n", "4");
		assert!(parse(&text, "p").unwrap()[0].stacks.is_empty());
	}

	#[test]
	fn leaves_out_a_resize_to_zero() {
		// One of `a::shrink`'s two `realloc`s frees its block, a resize to zero, as one through
		// `reallocarray` does `a::g`'s only one: each frees through glibc's `free`, named once.
		let text = functions(
			"fn=a::shrink\n0 1\ncob=/lib/libc.so.6\ncfn=realloc'a::shrink\ncalls=2 0\n0 20\n\
			 fn=a::g\n0 1\ncob=/lib/libc.so.6\ncfn=reallocarray'a::g\ncalls=1 0\n0 12\n\
			 ob=/lib/libc.so.6\nfn=realloc'a::shrink\n0 15\ncfn=free\ncalls=1 0\n0 5\n\
			 fn=reallocarray'a::g\n0 2\ncfn=realloc'reallocarray'a::g\ncalls=1 0\n0 10\n\
			 fn=realloc'reallocarray'a::g\n0 7\ncfn=free\ncalls=1 0\n0 3\nfn=free\n0 8\n",
			"34",
		);
		let found = parse(&text, "p").unwrap();
		assert_eq!(
			found[0].stacks,
			Stacks::from([(
				vec![Frame::new("realloc", "libc.so.6"), Frame::new("a::shrink", "bench")],
				1
			)])
		);
	}

	#[test]
	fn keeps_a_name_that_starts_with_a_parenthesis() {
		let text = functions("fn=(anonymous namespace)::f\n0 4\n", "4");
		assert_eq!(
			names(&parse(&text, "p").unwrap()[0]),
			[("(anonymous namespace)::f", "bench")]
		);
	}

	#[test]
	fn refuses_functions_that_do_not_add_up_to_the_totals() {
		let err = parse(&functions("fn=f\n0 3\n", "4"), "p").unwrap_err();
		assert!(err.contains("functions cost"), "{err}");
		let err = parse(&functions("0 4\n", "4"), "p").unwrap_err();
		assert!(err.contains("before any function"), "{err}");
		let err = parse(&functions("fn=f\n0 x\n", "4"), "p").unwrap_err();
		assert!(err.contains("not a count"), "{err}");
	}

	/// A part dumped by instruction and line, whose positions are compressed as Callgrind does.
	fn dumped(body: &str, totals: &str) -> String {
		format!(
			"{HEADER}{EVENTS_LINE}\npart: 1\ndesc: Trigger: Client Request: a\npositions: instr line\n\n\
			 ob=(1) /out/bench-0123456789abcdef\n{body}\ntotals: {totals}\n"
		)
	}

	fn hot(found: &[Benchmark]) -> &Hot {
		found[0].detail.values().next().expect("one function ran")
	}

	#[test]
	fn reads_each_instruction_and_line_through_callgrinds_position_compression() {
		// Absolute hex then decimal, `+n` and `-n`, `*` for the same; a call's cost line is
		// where the call is, which moves the position, and `fi=`/`fe=` switch file mid-function.
		let text = dumped(
			"fl=a.rs\nfn=f\n0x100 10 1\n+4 * 2\ncfn=g\ncalls=1 0x200 0\n* * 50\n+3 +2 4\n\
			 fi=b.rs\n-3 7 8\nfe=a.rs\n+1 -2 16\n",
			"31",
		);
		let found = parse_detailed(&text, "p").unwrap();
		let hot = hot(&found);
		let instrs: Vec<(u64, u64)> = hot.instrs.iter().map(|(at, instr)| (*at, instr.costs.ir())).collect();
		assert_eq!(instrs, [(0x100, 1), (0x104, 10), (0x105, 16), (0x107, 4)]);
		assert_eq!(hot.instrs[&0x104].at, ("a.rs".to_owned(), 10));
		let lines: Vec<((&str, u64), u64)> = hot
			.lines
			.iter()
			.map(|((file, line), costs)| ((file.as_str(), *line), costs.ir()))
			.collect();
		assert_eq!(
			lines,
			[
				(("a.rs", 5), 16),
				(("a.rs", 10), 3),
				(("a.rs", 12), 4),
				(("b.rs", 7), 8)
			]
		);
	}

	#[test]
	fn goes_back_to_a_functions_own_file_after_code_inlined_from_another() {
		// The second function names no file, so it is in the first's own, not the one inlined into it.
		let text = dumped("fl=a.rs\nfn=f\n0x100 1 1\nfi=b.rs\n+1 2 1\n\nfn=g\n0x200 3 1\n", "3");
		let found = parse_detailed(&text, "p").unwrap();
		let files: Vec<&str> = found[0]
			.detail
			.values()
			.flat_map(|hot| hot.lines.keys().map(|(file, _)| file.as_str()))
			.collect();
		assert_eq!(files, ["a.rs", "b.rs", "a.rs"]);
	}

	#[test]
	fn a_function_level_read_leaves_its_lines_and_instructions_unread() {
		let text = dumped("fl=a.rs\nfn=f\n0x100 1 5\n", "5");
		assert!(parse(&text, "p").unwrap()[0].detail.is_empty());
	}

	#[test]
	fn refuses_a_detailed_read_of_a_profile_dumped_by_function_alone() {
		let text = functions("fn=f\n0 4\n", "4");
		let err = parse_detailed(&text, "p").unwrap_err();
		assert!(err.contains("not dumped by instruction and line"), "{err}");
		let text = dumped("fn=f\n0x100 x 4\n", "4");
		assert!(parse_detailed(&text, "p").unwrap_err().contains("not a position"));
		let text = dumped("fn=f\n0x100 1 4\n-999 * 1\n", "5");
		assert!(parse_detailed(&text, "p").unwrap_err().contains("not a position"));
	}
}
