//! What a benchmark's counts say about why it runs as it does: ratios derived from the measures a
//! run took, and the likely cause of a regression between two sides.

use crate::Measure;
use crate::metrics::shown;

/// A measure's value, and the least and most it may be when sampled.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
	value: f64,
	least: f64,
	most: f64,
	sampled: bool,
}

impl Span {
	fn of(measure: &Measure) -> Self {
		let (least, most) = measure.spread.unwrap_or((measure.value, measure.value));
		Self {
			value: measure.value,
			least,
			most,
			sampled: measure.spread.is_some(),
		}
	}

	fn add(self, other: Self) -> Self {
		Self {
			value: self.value + other.value,
			least: self.least + other.least,
			most: self.most + other.most,
			sampled: self.sampled || other.sampled,
		}
	}

	/// `self` over `other`, times `scale`, its spread the widest the sides' allow; none where
	/// `other` may be zero.
	fn over(self, other: Self, scale: f64) -> Option<Self> {
		(other.least > 0.0).then(|| Self {
			value: scale * self.value / other.value,
			least: scale * self.least / other.most,
			most: scale * self.most / other.least,
			sampled: self.sampled || other.sampled,
		})
	}

	/// `self`'s share of itself and `other`, as a percentage, its spread the widest they allow.
	fn share(self, other: Self) -> Option<Self> {
		let share = |part: f64, rest: f64| 100.0 * part / (part + rest);
		(self.least + other.least > 0.0 && self.value + other.value > 0.0).then(|| Self {
			value: share(self.value, other.value),
			least: share(self.least, other.most),
			most: share(self.most, other.least),
			sampled: self.sampled || other.sampled,
		})
	}

	fn measure(self, name: &str, unit: &'static str) -> Measure {
		Measure {
			spread: self.sampled.then_some((self.least, self.most)),
			..Measure::new(name, self.value, unit)
		}
	}
}

/// The value of the measure `name` counts in, among `measures`: a count, not one derived per byte.
fn find(measures: &[Measure], name: &str) -> Option<Span> {
	measures
		.iter()
		.find(|measure| measure.name == name && matches!(measure.unit, "events" | "instructions" | "ns"))
		.map(Span::of)
}

/// The sum of the measures `names`, when every one is among `measures`.
fn sum(measures: &[Measure], names: &[&str]) -> Option<Span> {
	names
		.iter()
		.map(|name| find(measures, name))
		.reduce(|a, b| Some(a?.add(b?)))
		.flatten()
}

/// Each native cache or branch miss counter, and its misses per thousand instructions.
const NATIVE: [(&str, &str); 7] = [
	("L1-dcache-load-misses", "L1d MPKI"),
	("L1-icache-load-misses", "L1i MPKI"),
	("LLC-load-misses", "LLC MPKI"),
	// Windows' LLC misses, which count every request that missed it, not loads alone.
	("cache-misses", "LLC MPKI"),
	("dTLB-load-misses", "dTLB MPKI"),
	("iTLB-load-misses", "iTLB MPKI"),
	("branch-misses", "branch MPKI"),
];

/// Each of Callgrind's simulated misses, and its misses per thousand instructions.
const SIMULATED: [(&[&str], &str); 4] = [
	(&["I1 misses"], "L1i MPKI"),
	(&["D1 read misses", "D1 write misses"], "L1d MPKI"),
	(
		&["LL instruction misses", "LL read misses", "LL write misses"],
		"LL MPKI",
	),
	(&["conditional mispredicts", "indirect mispredicts"], "branch MPKI"),
];

/// The rings a native count names its events and ratios in: perf's user space and kernel, and
/// `uk`, both at once, as Windows' ETW session counts.
const RINGS: [&str; 3] = ["u", "k", "uk"];

/// The most of a call's least `instructions:uk` or `cycles:uk` that the edges' own work, which each
/// Windows count holds and which `edge instructions:uk` and `edge cycles:uk` measure, may be for a
/// diagnosis to read Windows' counts: past it, a short call's instructions a cycle, misses per
/// thousand instructions, and miss rates say more of the edges' kernel work than of the call.
pub const EDGES: f64 = 0.05;

/// The share of a call's Windows counts the edges' own work holds, the larger of its instructions'
/// and cycles', where it is past [`EDGES`].
pub fn edge_share(measures: &[Measure]) -> Option<f64> {
	let get = |name: &str| measures.iter().find(|measure| measure.name == name);
	["instructions", "cycles"]
		.into_iter()
		.filter_map(|name| {
			let edge = get(&format!("edge {name}:uk"))?.value;
			let least = Span::of(get(&format!("{name}:uk"))?).least;
			Some(if least > 0.0 { edge / least } else { f64::INFINITY })
		})
		.reduce(f64::max)
		.filter(|&share| share > EDGES)
}

/// `measures` as a diagnosis reads them: with `gated`, without Windows' `uk` counts and what
/// derives from them.
fn ungated(measures: &[Measure], gated: bool) -> std::borrow::Cow<'_, [Measure]> {
	if gated {
		measures
			.iter()
			.filter(|measure| !measure.name.contains(":uk"))
			.cloned()
			.collect()
	} else {
		measures.into()
	}
}

/// The ring that holds a native count's user-space work in `measures`: Windows' `uk`, which counts
/// it with the kernel's, where it counted that, else perf's `u`.
fn user(measures: &[Measure]) -> &'static str {
	if measures.iter().any(|measure| measure.name == "instructions:uk") {
		"uk"
	} else {
		"u"
	}
}

/// The ratios that derive from a benchmark's `measures`, each where the run took what it divides:
/// misses per thousand instructions and the branch miss rate, natively in each ring or as
/// Callgrind simulates them, and the kernel's share of the instructions; and when `timed`, as
/// `bench` is, the clock its cycles over its user time estimate where it counted no reference
/// cycles. A ratio of a sampled measure is sampled, its spread the widest its inputs'
/// allow.
pub fn derive(measures: &[Measure], timed: bool) -> Vec<Measure> {
	let mut out = Vec::new();
	let mut per_thousand = |misses: Option<Span>, instructions: Option<Span>, name: &str| {
		if let Some(mpki) = misses.zip(instructions).and_then(|(m, i)| m.over(i, 1000.0)) {
			out.push(mpki.measure(name, "MPKI"));
		}
	};
	for ring in RINGS {
		let instructions = find(measures, &format!("instructions:{ring}"));
		for (event, name) in NATIVE {
			per_thousand(
				find(measures, &format!("{event}:{ring}")),
				instructions,
				&format!("{name}:{ring}"),
			);
		}
	}
	let instructions = find(measures, "instructions");
	for (events, name) in SIMULATED {
		per_thousand(sum(measures, events), instructions, name);
	}
	let rate = |misses: Option<Span>, branches: Option<Span>, name: &str| {
		Some(misses?.over(branches?, 100.0)?.measure(name, "%"))
	};
	for ring in RINGS {
		out.extend(rate(
			find(measures, &format!("branch-misses:{ring}")),
			find(measures, &format!("branches:{ring}")),
			&format!("branch miss rate:{ring}"),
		));
	}
	out.extend(rate(
		sum(measures, &["conditional mispredicts", "indirect mispredicts"]),
		sum(measures, &["conditional branches", "indirect branches"]),
		"branch miss rate",
	));
	let share = |part: Option<Span>, rest: Option<Span>, name: &str| Some(part?.share(rest?)?.measure(name, "%"));
	out.extend(share(
		find(measures, "instructions:k"),
		find(measures, "instructions:u"),
		"kernel instruction share",
	));
	// Without reference cycles, user time is the only clock: it covers what a sample ran between
	// calls, and the timed process rather than the counted one, so it only estimates. Only user
	// space's cycles divide by it, so Windows' `uk` cycles estimate none.
	if timed && !measures.iter().any(|measure| measure.name == "cycles/ref-cycles:u") {
		out.extend(
			find(measures, "cycles:u")
				.zip(find(measures, "user time"))
				.and_then(|(cycles, user)| cycles.over(user, 1.0))
				.map(|clock| clock.measure("estimated clock:u", "GHz")),
		);
	}
	out
}

/// How busy the CPUs were over a benchmark's samples, each the CPU time its process used, user
/// and system, and the wall clock that covers: their total over their total, sampled within the
/// least and most one sample was, since the scheduler moves it. Under one, it waited off the CPU;
/// over one, it ran in parallel.
pub fn busy(samples: impl IntoIterator<Item = (u64, u128)>) -> Option<Measure> {
	let (mut cpu, mut wall) = (0u128, 0u128);
	let (mut least, mut most) = (f64::INFINITY, 0.0f64);
	for (cpu_ns, wall_ns) in samples.into_iter().filter(|&(_, wall_ns)| wall_ns > 0) {
		let busy = cpu_ns as f64 / wall_ns as f64;
		(cpu, wall) = (cpu + u128::from(cpu_ns), wall + wall_ns);
		(least, most) = (least.min(busy), most.max(busy));
	}
	(wall > 0).then(|| Measure {
		spread: Some((least, most)),
		..Measure::new("CPUs busy", cpu as f64 / wall as f64, "CPUs")
	})
}

/// The kernel's share of a timed benchmark's CPU time over its samples, each the user and system
/// time its process used: their totals' share, sampled within the least and most one sample's
/// own pair gave, since the tick splits a sample's CPU time between them. A count's rusage covers
/// one call, so only a timed run's many samples say how the kernel shares it.
pub fn kernel_share(samples: impl IntoIterator<Item = (u64, u64)>) -> Option<Measure> {
	let share = |user: f64, system: f64| 100.0 * system / (user + system);
	let (mut user, mut system) = (0.0, 0.0);
	let (mut least, mut most) = (f64::INFINITY, 0.0f64);
	for (user_ns, system_ns) in samples.into_iter().filter(|&(user, system)| user + system > 0) {
		let (u, s) = (user_ns as f64, system_ns as f64);
		(user, system) = (user + u, system + s);
		(least, most) = (least.min(share(u, s)), most.max(share(u, s)));
	}
	(user + system > 0.0).then(|| Measure {
		spread: Some((least, most)),
		..Measure::new("kernel time share", share(user, system), "%")
	})
}

/// How far a measure must move, by each rule, to say why a benchmark regressed: far past what a
/// rerun moves it, so a rule fires on a cause rather than on noise.
mod moved {
	/// Points a top-down share must gain.
	pub const TOPDOWN: f64 = 3.0;
	/// Points the kernel's share must gain.
	pub const KERNEL: f64 = 5.0;
	/// Points the branch miss rate must gain.
	pub const MISS_RATE: f64 = 0.5;
	/// The share misses per thousand instructions must grow by, and the least they must gain.
	pub const MPKI: (f64, f64) = (0.25, 0.1);
	/// The share instructions must grow by, past which more work explains a slower time.
	pub const INSTRUCTIONS: f64 = 0.01;
	/// The share cycles a reference cycle must fall by.
	pub const CLOCK: f64 = 0.02;
	/// What the CPUs busy must lose, and stay under, for a benchmark to wait off the CPU.
	pub const BUSY: (f64, f64) = (0.1, 0.9);
	/// The share of the off-CPU time a call gained that one kind of wait must hold to be named.
	pub const WAIT: f64 = 0.5;
	/// How little a count may move to be the same, and an MPKI.
	pub const SAME: f64 = 0.005;
	pub const SAME_MPKI: (f64, f64) = (0.1, 0.05);
	/// The time change a code-alignment shift moves a benchmark by, at most.
	pub const ALIGNMENT: (f64, f64) = (0.01, 0.03);
}

/// One measure on both sides.
struct Moved {
	name: String,
	unit: &'static str,
	base: Span,
	head: Span,
}

impl Moved {
	/// Whether the head is past the base rather than within their spreads, an unsampled side's
	/// spread its one value.
	fn beyond(&self) -> bool {
		self.head.least > self.base.most || self.head.most < self.base.least
	}

	fn delta(&self) -> f64 {
		self.head.value - self.base.value
	}

	/// The measure's two values, as a cause cites them.
	fn cited(&self) -> String {
		format!(
			"{} {} → {}",
			self.name,
			shown(self.base.value, self.unit),
			shown(self.head.value, self.unit)
		)
	}
}

/// The sides of a benchmark, which find each measure on both.
struct Sides<'a> {
	base: &'a [Measure],
	head: &'a [Measure],
}

impl Sides<'_> {
	fn get(&self, name: &str) -> Option<Moved> {
		let find = |side: &[Measure]| side.iter().find(|measure| measure.name == name).cloned();
		let (base, head) = (find(self.base)?, find(self.head)?);
		(base.unit == head.unit).then(|| Moved {
			name: name.to_owned(),
			unit: head.unit,
			base: Span::of(&base),
			head: Span::of(&head),
		})
	}

	/// The first of `names` that gained `points` percentage points or more.
	fn gained(&self, names: &[&str], points: f64) -> Option<String> {
		names.iter().find_map(|name| {
			let moved = self.get(name)?;
			(moved.beyond() && moved.delta() >= points).then(|| moved.cited())
		})
	}

	/// The first of `names` that grew by `share` of itself and by `least` or more.
	fn grew(&self, names: &[&str], (share, least): (f64, f64)) -> Option<String> {
		names.iter().find_map(|name| {
			let moved = self.get(name)?;
			let delta = moved.delta();
			(moved.beyond() && delta >= least && delta >= share * moved.base.value).then(|| moved.cited())
		})
	}

	/// The first of `names` that fell by `share` of itself or more.
	fn fell(&self, names: &[&str], share: f64) -> Option<String> {
		names.iter().find_map(|name| {
			let moved = self.get(name)?;
			(moved.beyond() && -moved.delta() >= share * moved.base.value).then(|| moved.cited())
		})
	}

	/// The narrowest kind of wait that holds half or more of the off-CPU time a call gained, as a
	/// trace splits it, and how it moved: a lock's wait lies inside a futex's, inside the time it
	/// blocked.
	fn waited(&self) -> Option<(&'static str, Moved)> {
		let gained = |name: &str| self.get(name).map_or(0.0, |moved| moved.delta());
		let off = gained("blocked time") + gained("runnable time");
		[
			("lock contention", "lock wait time"),
			("futex wait", "futex wait time"),
			("blocked", "blocked time"),
			("runnable", "runnable time"),
		]
		.into_iter()
		.find_map(|(label, name)| {
			let moved = self.get(name)?;
			(off > 0.0 && moved.beyond() && moved.delta() >= moved::WAIT * off).then_some((label, moved))
		})
	}

	/// Whether `name` held, within `share` of itself or `least`, on both sides.
	fn held(&self, name: &str, (share, least): (f64, f64)) -> bool {
		self.get(name)
			.is_some_and(|moved| moved.delta().abs() <= least.max(share * moved.base.value.abs()))
	}
}

/// Why a benchmark likely regressed from `base` to `head`, in a phrase or two citing the measures
/// that say so, or none when none says: with `timed`, the time's relative change, as `bench`
/// pairs it; without, a count's regression, whose headline is its instructions. A sampled measure
/// counts only past its spread.
pub fn cause(base: &[Measure], head: &[Measure], timed: Option<f64>) -> Option<String> {
	// Neither side's counts, where either's are mostly its edges'.
	let gated = edge_share(base).is_some() || edge_share(head).is_some();
	let (base, head) = (ungated(base, gated), ungated(head, gated));
	let (base, head) = (&*base, &*head);
	let sides = Sides { base, head };
	let ring = user(head);
	let at = |name: &str| format!("{name}:{ring}");
	let mut causes: Vec<String> = Vec::new();
	let mut add = |label: &str, evidence: Option<String>| {
		if let Some(evidence) = evidence {
			causes.push(format!("{label} ({evidence})"));
		}
	};
	if timed.is_some() {
		// Only a clock counted beside its reference: the estimate's user time is another process's,
		// and holds what a sample runs between calls, which a slower hook moves at the same clock.
		add("throttled", sides.fell(&[&at("cycles/ref-cycles")], moved::CLOCK));
		if let Some(busy) = sides.get("CPUs busy").filter(|busy| {
			let (lost, under) = moved::BUSY;
			busy.beyond() && -busy.delta() >= lost && busy.head.value < under
		}) {
			match sides.waited() {
				Some((label, wait)) => add(label, Some(format!("{}, {}", busy.cited(), wait.cited()))),
				None => add("off-CPU", Some(busy.cited())),
			}
		}
		add(
			"more instructions",
			sides.grew(&[&at("instructions")], (moved::INSTRUCTIONS, 0.0)),
		);
	}
	// Misses first, which say where the time went, then the breakdown's share, which says only how
	// much of it. A parent share names only its broad category: backend bound rises with core-bound
	// arithmetic too, and bad speculation with machine clears.
	let memory = sides
		.grew(
			&[
				&at("LLC MPKI"),
				"LL MPKI",
				&at("L1d MPKI"),
				"L1d MPKI",
				&at("dTLB MPKI"),
			],
			moved::MPKI,
		)
		.or_else(|| sides.gained(&["topdown memory bound"], moved::TOPDOWN));
	let backend = memory
		.is_none()
		.then(|| sides.gained(&["topdown backend bound"], moved::TOPDOWN))
		.flatten();
	add("memory-bound", memory);
	add("backend-bound", backend);
	let mispredicts = sides
		.gained(&[&at("branch miss rate"), "branch miss rate"], moved::MISS_RATE)
		.or_else(|| sides.grew(&[&at("branch MPKI"), "branch MPKI"], moved::MPKI))
		.or_else(|| sides.gained(&["topdown branch mispredicts"], moved::TOPDOWN));
	let speculation = mispredicts
		.is_none()
		.then(|| sides.gained(&["topdown bad speculation"], moved::TOPDOWN))
		.flatten();
	add("branch mispredicts", mispredicts);
	add("bad speculation", speculation);
	add(
		"frontend-bound",
		sides
			.grew(&[&at("L1i MPKI"), "L1i MPKI", &at("iTLB MPKI")], moved::MPKI)
			.or_else(|| sides.gained(&["topdown fetch latency", "topdown frontend bound"], moved::TOPDOWN)),
	);
	// The kernel's share last: it moves with the faults a larger input takes, beside the misses
	// that explain more.
	add(
		"kernel",
		sides.gained(&["kernel instruction share", "kernel time share"], moved::KERNEL),
	);
	// The same work, branches, and misses a little slower, the frontend busier where the PMU says:
	// code that moved to other addresses, as an unrelated change shifts it.
	if let Some(change) = timed
		&& causes.is_empty()
		&& (moved::ALIGNMENT.0..=moved::ALIGNMENT.1).contains(&change)
		&& ["instructions", "branches"]
			.iter()
			.all(|name| sides.held(&at(name), (moved::SAME, 0.0)))
		// The same misses, which says nothing unless both sides counted some.
		&& {
			let misses: Vec<String> = NATIVE
				.iter()
				.map(|(_, name)| at(name))
				.filter(|name| sides.get(name).is_some())
				.collect();
			!misses.is_empty() && misses.iter().all(|name| sides.held(name, moved::SAME_MPKI))
		} {
		let frontend = sides.get("topdown frontend bound");
		if frontend
			.as_ref()
			.is_none_or(|frontend| frontend.beyond() && frontend.delta() > 0.0)
		{
			let evidence = frontend.map_or(String::new(), |frontend| format!("; {}", frontend.cited()));
			causes.push(format!(
				"likely code alignment (same instructions, branches, and misses{evidence})"
			));
		}
	}
	(!causes.is_empty()).then(|| causes.into_iter().take(2).collect::<Vec<_>>().join("; "))
}

/// The thresholds past which a single run flags a measure for investigation: far enough from what
/// well-behaved code measures that a flag names a real opportunity, each a rule of thumb an agent
/// can check against the evidence a finding cites.
mod flag {
	/// Bytes allocated per byte of the most a call held at once: past it, the call allocates and
	/// frees the same memory over and over, where a reused buffer or an arena would do.
	pub const CHURN: f64 = 10.0;
	/// Allocations per thousand instructions: an allocation and its free cost some 50 to 100
	/// instructions, so past one the allocator takes a tenth of the call.
	pub const ALLOCS: f64 = 1.0;
	/// The share of allocations of 64 bytes or fewer, and the fewest such allocations, past which
	/// a `SmallVec`, the stack, or an arena would save most of them.
	pub const TINY: (f64, u64) = (50.0, 100);
	/// The reallocations that moved their block, past which a capacity reserved up front saves the
	/// copies.
	pub const MOVED: u64 = 16;
	/// Major page faults per call: one every hundred calls is a steady trip to the disk, where a
	/// run's one cold page-in, spread over its every call, is not.
	pub const MAJOR_FAULTS: f64 = 0.01;
	/// Minor page faults per call: steady state faults none, so one a call is memory the call maps
	/// and unmaps, as glibc does for each allocation over 128 KiB.
	pub const MINOR_FAULTS: f64 = 1.0;
	/// TLB misses per thousand instructions.
	pub const TLB_MPKI: f64 = 1.0;
	/// Last-level cache misses per thousand instructions, each a trip to memory.
	pub const LL_MPKI: f64 = 1.0;
	/// First-level data cache misses per thousand instructions.
	pub const L1D_MPKI: f64 = 20.0;
	/// First-level instruction cache misses per thousand instructions.
	pub const L1I_MPKI: f64 = 5.0;
	/// The branch miss rate, in percent, and misses per thousand instructions.
	pub const MISS_RATE: f64 = 5.0;
	pub const BRANCH_MPKI: f64 = 5.0;
	/// The kernel's share of the instructions or CPU time, in percent.
	pub const KERNEL: f64 = 20.0;
	/// The CPUs busy under which a call waits off the CPU.
	pub const BUSY: f64 = 0.9;
	/// Instructions per cycle under which the core stalls more than it retires.
	pub const IPC: f64 = 1.0;
	/// The fewest misses a single counted call must take for its misses per thousand instructions to
	/// flag: one call after one warm-up starts with caches and predictors that hold little of it, so
	/// a short call's first touches alone put it past every MPKI threshold. Ten thousand last-level
	/// misses are some 640 KiB the call brings in, worth a look however cold.
	pub const COLD_MISSES: f64 = 10_000.0;
	/// The fewest instructions a single counted call must run for its IPC to flag: a cold call's
	/// first touches cost some million cycles, which ten million instructions outweigh.
	pub const COLD_INSTRUCTIONS: f64 = 10_000_000.0;
	/// The share of a benchmark's first-level instruction misses one function must hold to name it.
	pub const HOT_CODE: f64 = 0.5;
	/// The impact of a finding with no threshold to be past: a fault that reads the disk, or growth
	/// that outruns any constant.
	pub const CATEGORICAL: f64 = 4.0;
	/// The impact at and past which a finding is high, and medium.
	pub const HIGH: f64 = 4.0;
	pub const MEDIUM: f64 = 2.0;
	/// The most impact a finding has, so one whose bound is zero still ranks.
	pub const MOST: f64 = 100.0;
}

/// A measure a finding cites, and the threshold it is past, which `above` it must exceed and
/// otherwise stay under.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
	pub measure: Measure,
	pub threshold: Option<(f64, bool)>,
}

/// One area a single run flags for investigation.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
	/// What it flags, as a stable kebab-case name.
	pub kind: &'static str,
	/// How far past its threshold its evidence is, its conservative bound over the threshold, or
	/// the reverse for a measure that must stay over it: what findings rank by.
	pub impact: f64,
	pub summary: String,
	pub evidence: Vec<Evidence>,
}

impl Finding {
	pub fn severity(&self) -> &'static str {
		if self.impact >= flag::HIGH {
			"high"
		} else if self.impact >= flag::MEDIUM {
			"medium"
		} else {
			"low"
		}
	}

	/// The finding as `--report` writes it.
	pub fn report(&self) -> serde_json::Value {
		let evidence: Vec<serde_json::Value> = self
			.evidence
			.iter()
			.map(|evidence| {
				let mut side = crate::metrics::side(std::slice::from_ref(&evidence.measure));
				let mut entry = side
					.as_object_mut()
					.and_then(|side| side.remove(&evidence.measure.name))
					.unwrap_or_default();
				entry["measure"] = evidence.measure.name.clone().into();
				if let Some((threshold, above)) = evidence.threshold {
					entry["threshold"] = crate::metrics::number(threshold);
					entry["direction"] = if above { "above" } else { "below" }.into();
				}
				entry
			})
			.collect();
		serde_json::json!({
			"kind": self.kind,
			"severity": self.severity(),
			"impact": crate::metrics::number(round(self.impact)),
			"summary": self.summary,
			"evidence": evidence,
		})
	}
}

/// `value` to three decimals, which ranks no differently.
fn round(value: f64) -> f64 {
	(value * 1000.0).round() / 1000.0
}

/// What a single run measured of one benchmark, beside its measures.
#[derive(Default)]
pub struct Single<'a> {
	pub measures: &'a [Measure],
	/// Its allocation pass's size buckets and resize counts.
	pub profile: Option<&'a crate::heap::Profile>,
	/// The measures whose sweep grows quadratically at this, its largest size.
	pub quadratic: &'a [&'static str],
	/// The function that holds the most of its first-level instruction misses, by sim's profile,
	/// with its share of them.
	pub hot_code: Option<(&'a str, f64)>,
	/// Whether its counts are of one call, as `sim` and `quick` count, rather than many warm ones.
	pub cold: bool,
	/// Whether counters every thread inherits counted it, which hold the kernel's work to start and
	/// stop them.
	pub inherited: bool,
}

/// The first of `names` among `single`'s measures, in misses per thousand instructions, that a
/// counted call took enough misses for, or any of them over many warm calls.
fn mpki<'a>(single: &Single<'a>, names: &[&str]) -> Option<&'a Measure> {
	let measure = named(single.measures, names)?;
	if !single.cold {
		return Some(measure);
	}
	// The misses the ratio divides, the least a sample took: each event's least, summed.
	let ring = user(single.measures);
	let native = NATIVE
		.iter()
		.find(|(_, name)| format!("{name}:{ring}") == measure.name)
		.and_then(|(event, _)| find(single.measures, &format!("{event}:{ring}")));
	let simulated = SIMULATED
		.iter()
		.find(|(_, name)| *name == measure.name)
		.and_then(|(events, _)| sum(single.measures, events));
	native
		.or(simulated)
		.is_some_and(|misses| misses.least >= flag::COLD_MISSES)
		.then_some(measure)
}

/// The kernel's share of `single`'s call past its threshold, the strongest of its CPU time's, which
/// covers a sample's setup too, and its instructions', unless inherited counters counted them,
/// which add the kernel's own work to start and stop counting each thread.
fn kernel(single: &Single<'_>) -> Option<(Evidence, f64)> {
	let instructions = named(single.measures, &["kernel instruction share"]).filter(|_| !single.inherited);
	[named(single.measures, &["kernel time share"]), instructions]
		.into_iter()
		.flatten()
		.filter_map(|share| past(share, flag::KERNEL, true))
		.max_by(|(_, a), (_, b)| a.total_cmp(b))
}

/// The first of `names` among `measures`, by any unit.
fn named<'a>(measures: &'a [Measure], names: &[&str]) -> Option<&'a Measure> {
	names
		.iter()
		.find_map(|name| measures.iter().find(|measure| measure.name == *name))
}

/// `measure` as a finding's evidence past `threshold`, and the impact of it, when its whole spread
/// is past: over it when `above`, else under it.
fn past(measure: &Measure, threshold: f64, above: bool) -> Option<(Evidence, f64)> {
	let span = Span::of(measure);
	let impact = if above {
		(span.least > threshold).then(|| span.least / threshold)?
	} else {
		(span.most < threshold).then(|| {
			if span.most > 0.0 {
				threshold / span.most
			} else {
				flag::MOST
			}
		})?
	};
	let evidence = Evidence {
		measure: measure.clone(),
		threshold: Some((threshold, above)),
	};
	Some((evidence, impact.min(flag::MOST)))
}

/// A finding of `kind` when the evidence `found` is past its threshold, its summary from `summary`
/// given the evidence as shown.
fn flagged(kind: &'static str, found: Option<(Evidence, f64)>, summary: &dyn Fn(&str) -> String) -> Option<Finding> {
	let (evidence, impact) = found?;
	let shown = format!(
		"{} {}",
		evidence.measure.name,
		shown(evidence.measure.value, evidence.measure.unit)
	);
	Some(Finding {
		kind,
		impact,
		summary: summary(&shown),
		evidence: vec![evidence],
	})
}

/// Each area a single run of one benchmark flags for investigation, the likeliest payoff first: by
/// how far past its threshold each one's evidence is, its sampled spread's bound nearest the
/// threshold, so noise never flags one. A net change to the heap flags nothing: a returned value
/// the harness drops after the call retains it, and a dropped input frees it, so only growth across
/// calls would say the call leaks, which one call cannot show.
pub fn findings(single: &Single<'_>) -> Vec<Finding> {
	let measures = ungated(single.measures, edge_share(single.measures).is_some());
	let single = &Single {
		measures: &measures,
		..*single
	};
	let measures = single.measures;
	// Native counts by the ring the run counted: user space alone, or on Windows, both rings.
	let ring = user(measures);
	let at = |name: &str| format!("{name}:{ring}");
	let mut out = Vec::new();
	let alloc = |name: &str| measures.iter().find(|measure| measure.name == name).map(Span::of);

	// Heap and allocations.
	let churn = alloc("alloc_bytes")
		.zip(alloc("peak_live_bytes"))
		.and_then(|(bytes, peak)| bytes.over(peak, 1.0))
		.map(|churn| churn.measure("alloc_churn", "bytes/peak byte"));
	out.extend(flagged(
		"alloc-churn",
		churn.as_ref().and_then(|churn| past(churn, flag::CHURN, true)),
		&|shown| format!("allocates many times what it holds at once ({shown}): reuse a buffer or an arena"),
	));
	let per_thousand = alloc("alloc_count")
		.zip(find(measures, "instructions").or_else(|| find(measures, &at("instructions"))))
		.and_then(|(count, instructions)| count.over(instructions, 1000.0))
		.map(|rate| rate.measure("allocations per 1000 instructions", "allocations"));
	out.extend(flagged(
		"alloc-count",
		per_thousand.as_ref().and_then(|rate| past(rate, flag::ALLOCS, true)),
		&|shown| format!("the allocator takes a large share of the call ({shown}): allocate less often"),
	));
	// A sampled profile is one window of several, whose shares the others may not share.
	if let Some(profile) = single.profile.filter(|profile| !profile.sampled()) {
		let (tiny, total) = (profile.tiny(), profile.total());
		if total > 0 && tiny >= flag::TINY.1 {
			let share = Measure::new(
				"allocations of 64 bytes or fewer",
				100.0 * tiny as f64 / total as f64,
				"%",
			);
			out.extend(flagged("tiny-allocs", past(&share, flag::TINY.0, true), &|shown| {
				format!(
					"most allocations are tiny ({shown}, {tiny} of {total}): use a SmallVec, the stack, or an arena"
				)
			}));
		}
		// The interposer counts a move on any resize that changed address, a shrink's too.
		let moved = Measure::new("realloc moved", profile.moved() as f64, "events");
		let growth = profile.growth();
		out.extend(flagged(
			"realloc-moves",
			past(&moved, flag::MOVED as f64, true),
			&|shown| {
				format!(
					"resized blocks move and copy their contents ({shown}, {growth} resizes grew): reserve capacity up front, as \
				 Vec::with_capacity, and shrink less often"
				)
			},
		));
	}

	// The OS and memory.
	// Usage covers a sample's setup beside its calls, so a fault may be either's.
	if let Some((evidence, _)) =
		named(measures, &["major faults"]).and_then(|major| past(major, flag::MAJOR_FAULTS, true))
	{
		out.push(Finding {
			kind: "major-faults",
			impact: flag::CATEGORICAL,
			summary: format!(
				"the call or its setup waits on the disk ({} {} a call): page in or read the input before timing",
				evidence.measure.name,
				shown(evidence.measure.value, evidence.measure.unit)
			),
			evidence: vec![evidence],
		});
	}
	out.extend(flagged(
		"minor-faults",
		named(measures, &["minor faults"]).and_then(|minor| past(minor, flag::MINOR_FAULTS, true)),
		&|shown| {
			format!(
				"the call or its setup maps fresh memory each time ({shown} a call): glibc maps each allocation over 128 \
				 KiB, so reuse large buffers"
			)
		},
	));
	for name in [at("dTLB MPKI"), at("iTLB MPKI")] {
		let kind = if name.starts_with('d') {
			"dtlb-misses"
		} else {
			"itlb-misses"
		};
		out.extend(flagged(
			kind,
			mpki(single, &[&name]).and_then(|mpki| past(mpki, flag::TLB_MPKI, true)),
			&|shown| format!("TLB misses ({shown}): touch fewer pages, or back hot data with huge pages"),
		));
	}

	// The CPU and its microarchitecture.
	out.extend(flagged(
		"ll-misses",
		mpki(single, &[&at("LLC MPKI"), "LL MPKI"]).and_then(|mpki| past(mpki, flag::LL_MPKI, true)),
		&|shown| format!("last-level cache misses go to memory ({shown}): shrink or reorder the data the call touches"),
	));
	out.extend(flagged(
		"l1d-misses",
		mpki(single, &[&at("L1d MPKI"), "L1d MPKI"]).and_then(|mpki| past(mpki, flag::L1D_MPKI, true)),
		&|shown| format!("first-level data cache misses ({shown}): pack hot fields and access memory in order"),
	));
	let l1i = mpki(single, &[&at("L1i MPKI"), "L1i MPKI"]).and_then(|mpki| past(mpki, flag::L1I_MPKI, true));
	if let Some((evidence, impact)) = &l1i
		&& let Some((function, share)) = single.hot_code.filter(|&(_, share)| share >= flag::HOT_CODE)
	{
		out.push(Finding {
			kind: "hot-code-bloat",
			impact: *impact,
			summary: format!(
				"{function} holds {:.0}% of the instruction cache misses ({} {}): split its cold paths out, or inline less into it",
				share * 100.0,
				evidence.measure.name,
				shown(evidence.measure.value, evidence.measure.unit)
			),
			evidence: vec![
				evidence.clone(),
				Evidence {
					measure: Measure::new("hot code share of I1 misses", share * 100.0, "%"),
					threshold: Some((flag::HOT_CODE * 100.0, true)),
				},
			],
		});
	} else {
		out.extend(flagged("l1i-misses", l1i, &|shown| {
			format!("instruction cache misses ({shown}): the hot loop's code is too large or too scattered")
		}));
	}
	// A cold call's predictor has learned little, so its miss rate counts only past the misses its
	// MPKI must take.
	let enough = !single.cold || mpki(single, &[&at("branch MPKI"), "branch MPKI"]).is_some();
	let branches = named(measures, &[&at("branch miss rate"), "branch miss rate"])
		.filter(|_| enough)
		.and_then(|rate| past(rate, flag::MISS_RATE, true))
		.or_else(|| {
			mpki(single, &[&at("branch MPKI"), "branch MPKI"]).and_then(|mpki| past(mpki, flag::BRANCH_MPKI, true))
		});
	out.extend(flagged("branch-misses", branches, &|shown| {
		format!("mispredicted branches ({shown}): make the hot branches predictable or branchless")
	}));
	out.extend(flagged("kernel", kernel(single), &|shown| {
		format!("the kernel runs much of the call ({shown}): batch or avoid its syscalls and faults")
	}));
	if let Some((evidence, impact)) = named(measures, &["CPUs busy"]).and_then(|busy| past(busy, flag::BUSY, false)) {
		let wait = waited(measures);
		let (kind, why) = match &wait {
			Some((label, _)) => (*label, format!("it waits on {}", label.replace('-', " "))),
			None => ("off-cpu", "it waits off the CPU".to_owned()),
		};
		let summary = format!(
			"{why} ({} {}): find what it blocks on",
			evidence.measure.name,
			shown(evidence.measure.value, evidence.measure.unit)
		);
		let mut cited = vec![evidence];
		cited.extend(wait.map(|(_, measure)| Evidence {
			measure: measure.clone(),
			threshold: None,
		}));
		out.push(Finding {
			kind,
			impact,
			summary,
			evidence: cited,
		});
	}
	// A cold call stalls on its first touches, which only a long one outweighs.
	let warm = !single.cold
		|| named(measures, &[&at("instructions"), "instructions"]).is_some_and(|i| i.value >= flag::COLD_INSTRUCTIONS);
	if let Some((evidence, impact)) = named(measures, &[&at("IPC")])
		.filter(|_| warm)
		.and_then(|ipc| past(ipc, flag::IPC, false))
	{
		let bucket = bound(measures);
		let (kind, why) = match &bucket {
			Some((kind, _)) => (*kind, format!("the core stalls, {}", kind.replace('-', " "))),
			None => ("low-ipc", "the core stalls more than it retires".to_owned()),
		};
		let summary = format!(
			"{why} ({} {}{})",
			evidence.measure.name,
			shown(evidence.measure.value, evidence.measure.unit),
			bucket.as_ref().map_or(String::new(), |(_, share)| format!(
				", {} {}",
				share.name,
				shown(share.value, share.unit)
			))
		);
		let mut cited = vec![evidence];
		cited.extend(bucket.map(|(_, share)| Evidence {
			measure: share.clone(),
			threshold: None,
		}));
		out.push(Finding {
			kind,
			impact,
			summary,
			evidence: cited,
		});
	}
	let instructions = at("instructions");
	let instructions = ["instructions", instructions.as_str()];
	for measure in single.quadratic {
		out.push(Finding {
			kind: "quadratic-scaling",
			impact: flag::CATEGORICAL,
			summary: format!("its {measure} fit O(n²) in its argument: look for a nested loop or a repeated scan"),
			// The measure at this, the sweep's largest size, by the name the sweep fits it under.
			evidence: named(
				measures,
				match *measure {
					"instructions" => &instructions,
					"allocations" => &["alloc_count"],
					_ => std::slice::from_ref(measure),
				},
			)
			.map(|measure| Evidence {
				measure: measure.clone(),
				threshold: None,
			})
			.into_iter()
			.collect(),
		});
	}
	// Stable, so equal impacts keep the order above: the heap first, whose fixes are the most local.
	out.sort_by(|a, b| b.impact.total_cmp(&a.impact));
	out
}

/// The narrowest wait that holds half or more of a call's time off the CPU, as a trace splits it,
/// named as a finding's kind.
fn waited(measures: &[Measure]) -> Option<(&'static str, &Measure)> {
	let value = |name: &str| named(measures, &[name]).map_or(0.0, |measure| measure.value);
	let off = value("blocked time") + value("runnable time");
	[
		("lock-contention", "lock wait time"),
		("futex-wait", "futex wait time"),
		("blocked", "blocked time"),
		("runnable", "runnable time"),
	]
	.into_iter()
	.find_map(|(label, name)| {
		let measure = named(measures, &[name])?;
		(off > 0.0 && measure.value >= moved::WAIT * off).then_some((label, measure))
	})
}

/// The top-down share that holds the most of a call's slots apart from retiring, named as a
/// finding's kind, and narrowed to its second level's larger half where the PMU splits it.
fn bound(measures: &[Measure]) -> Option<(&'static str, &Measure)> {
	let [_, speculation, frontend, backend] = crate::perf::LEVEL_ONE;
	let (name, share) = [speculation, frontend, backend]
		.into_iter()
		.filter_map(|name| Some((name, named(measures, &[name])?)))
		.max_by(|(_, a), (_, b)| a.value.total_cmp(&b.value))?;
	let narrower = |pair: [&'static str; 2], kinds: [&'static str; 2]| {
		let [a, b] = pair.map(|name| named(measures, &[name]));
		match (a, b) {
			(Some(a), Some(b)) if a.value >= b.value => Some((kinds[0], a)),
			(Some(_), Some(b)) => Some((kinds[1], b)),
			_ => None,
		}
	};
	let [_, mispredicts, fetch, memory] = crate::perf::LEVEL_TWO;
	let level_two = if name == backend {
		narrower(memory, ["memory-bound", "core-bound"])
	} else if name == speculation {
		narrower(mispredicts, ["branch-mispredicts", "machine-clears"])
	} else {
		narrower(fetch, ["fetch-latency", "fetch-bandwidth"])
	};
	level_two.or(Some((
		match name {
			n if n == backend => "backend-bound",
			n if n == speculation => "bad-speculation",
			_ => "frontend-bound",
		},
		share,
	)))
}

/// Each benchmark's `findings`, the likeliest first, as a Markdown table: every one of a suite of
/// at most [`crate::metrics::SMALL`] benchmarks or with `all`, else each one's likeliest alone.
/// Empty when none has any.
pub fn table(findings: &std::collections::BTreeMap<String, Vec<Finding>>, all: bool) -> String {
	use std::fmt::Write as _;
	let each = if all || findings.len() <= crate::metrics::SMALL {
		usize::MAX
	} else {
		1
	};
	let mut rows = String::new();
	let mut left_out = false;
	for (name, found) in findings {
		left_out |= found.len() > each;
		for finding in found.iter().take(each) {
			writeln!(
				rows,
				"| {} | {} | {} | {} |",
				name.replace('|', "\\|"),
				finding.severity(),
				finding.kind,
				finding.summary.replace('|', "\\|"),
			)
			.expect("a String takes every write");
		}
	}
	if rows.is_empty() {
		return rows;
	}
	let mut out = format!(
		"\nFindings to investigate, each benchmark's likeliest first; --report writes each with its evidence:\n\n\
		 | benchmark | severity | kind | finding |\n|---|---|---|---|\n{rows}"
	);
	if left_out {
		writeln!(
			out,
			"\nEach benchmark's likeliest finding alone shows: --all-details prints them all."
		)
		.expect("a String takes every write");
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sampled(name: &str, value: f64, spread: (f64, f64), unit: &'static str) -> Measure {
		Measure {
			spread: Some(spread),
			..Measure::new(name, value, unit)
		}
	}

	fn get<'a>(measures: &'a [Measure], name: &str) -> &'a Measure {
		measures
			.iter()
			.find(|measure| measure.name == name)
			.unwrap_or_else(|| panic!("no {name} in {measures:?}"))
	}

	#[test]
	fn derives_each_native_ratio_in_its_ring() {
		let measures = [
			Measure::new("instructions:u", 2000.0, "events"),
			Measure::new("instructions:k", 500.0, "events"),
			Measure::new("LLC-load-misses:u", 3.0, "events"),
			Measure::new("L1-dcache-load-misses:k", 5.0, "events"),
			Measure::new("branches:u", 400.0, "events"),
			Measure::new("branch-misses:u", 8.0, "events"),
			Measure::new("cycles:u", 1000.0, "events"),
			Measure::new("user time", 250.0, "ns"),
			Measure::new("system time", 750.0, "ns"),
			// A count per byte divides nothing.
			Measure::new("instructions:u/byte", 1.0, "events/byte"),
		];
		let derived = derive(&measures, true);
		let value = |name: &str| get(&derived, name).value;
		assert_eq!(value("LLC MPKI:u"), 1.5);
		assert_eq!(value("L1d MPKI:k"), 10.0);
		assert_eq!(value("branch MPKI:u"), 4.0);
		assert_eq!(value("branch miss rate:u"), 2.0);
		assert_eq!(value("kernel instruction share"), 20.0);
		assert_eq!(value("estimated clock:u"), 4.0);
		assert_eq!(get(&derived, "estimated clock:u").unit, "GHz");
		assert!(derived.iter().all(|measure| measure.spread.is_none()));
		// A count has no time to estimate a clock from, nor a run that counted reference cycles.
		assert!(derive(&measures, false).iter().all(|m| m.name != "estimated clock:u"));
		let referenced = [&measures[..], &[Measure::new("cycles/ref-cycles:u", 1.1, "ratio")]].concat();
		assert!(derive(&referenced, true).iter().all(|m| m.name != "estimated clock:u"));
		// User time that spans zero may be none at all, so no clock is estimated over it.
		let sub_tick = [
			Measure::new("cycles:u", 1000.0, "events"),
			sampled("user time", 100.0, (0.0, 250.0), "ns"),
		];
		assert!(derive(&sub_tick, true).iter().all(|m| m.name != "estimated clock:u"));
		// Nothing to divide by, nothing derived.
		assert!(derive(&[Measure::new("instructions:u", 0.0, "events")], true).is_empty());
	}

	#[test]
	fn derives_and_explains_windows_counts_of_both_rings() {
		let measures = [
			Measure::new("instructions:uk", 2000.0, "events"),
			Measure::new("cache-misses:uk", 4.0, "events"),
			Measure::new("branches:uk", 400.0, "events"),
			Measure::new("branch-misses:uk", 8.0, "events"),
			Measure::new("cycles:uk", 1000.0, "events"),
			Measure::new("user time", 250.0, "ns"),
		];
		let derived = derive(&measures, true);
		let value = |name: &str| get(&derived, name).value;
		assert_eq!(value("LLC MPKI:uk"), 2.0);
		assert_eq!(value("branch MPKI:uk"), 4.0);
		assert_eq!(value("branch miss rate:uk"), 2.0);
		assert!(derived.iter().all(|m| !m.name.starts_with("estimated clock")));
		let base = [Measure::new("instructions:uk", 1000.0, "events")];
		let head = [Measure::new("instructions:uk", 1200.0, "events")];
		assert_eq!(
			cause(&base, &head, Some(0.2)).unwrap(),
			"more instructions (instructions:uk 1000 → 1200)"
		);
	}

	#[test]
	fn derives_simulated_ratios_exactly() {
		let measures = [
			Measure::new("instructions", 10_000.0, "instructions"),
			Measure::new("I1 misses", 1.0, "events"),
			Measure::new("D1 read misses", 20.0, "events"),
			Measure::new("D1 write misses", 10.0, "events"),
			Measure::new("LL instruction misses", 1.0, "events"),
			Measure::new("LL read misses", 2.0, "events"),
			Measure::new("LL write misses", 2.0, "events"),
			Measure::new("conditional branches", 900.0, "events"),
			Measure::new("conditional mispredicts", 9.0, "events"),
			Measure::new("indirect branches", 100.0, "events"),
			Measure::new("indirect mispredicts", 1.0, "events"),
		];
		let derived = derive(&measures, false);
		let value = |name: &str| get(&derived, name).value;
		assert_eq!(value("L1i MPKI"), 0.1);
		assert_eq!(value("L1d MPKI"), 3.0);
		assert_eq!(value("LL MPKI"), 0.5);
		assert_eq!(value("branch MPKI"), 1.0);
		assert_eq!(value("branch miss rate"), 1.0);
		assert_eq!(derived.len(), 5);
	}

	#[test]
	fn a_ratio_of_a_sampled_measure_is_sampled_with_the_widest_spread() {
		let measures = [
			sampled("instructions:u", 1000.0, (900.0, 1100.0), "events"),
			Measure::new("L1-dcache-load-misses:u", 10.0, "events"),
			sampled("instructions:k", 100.0, (0.0, 200.0), "events"),
		];
		let derived = derive(&measures, false);
		let mpki = get(&derived, "L1d MPKI:u");
		assert_eq!(mpki.value, 10.0);
		let (least, most) = mpki.spread.unwrap();
		assert!(
			(least - 10.0 / 1.1).abs() < 1e-9 && (most - 10.0 / 0.9).abs() < 1e-9,
			"{mpki:?}"
		);
		let share = get(&derived, "kernel instruction share");
		assert_eq!(share.spread, Some((0.0, 100.0 * 200.0 / 1100.0)));
		// A sampled denominator that may be zero bounds nothing.
		assert!(
			derive(
				&[
					sampled("instructions:u", 10.0, (0.0, 20.0), "events"),
					Measure::new("LLC-load-misses:u", 1.0, "events"),
				],
				false
			)
			.is_empty()
		);
	}

	#[test]
	fn kernel_time_share_spans_each_samples_own_pair() {
		// One sample the tick charged only to user time, another only to system time.
		let share = kernel_share([(100, 0), (0, 100), (0, 0)]).unwrap();
		assert_eq!(share.value, 50.0);
		assert_eq!(share.spread, Some((0.0, 100.0)));
		let share = kernel_share([(300, 100), (100, 100)]).unwrap();
		assert_eq!(share.value, 100.0 * 200.0 / 600.0);
		assert_eq!(share.spread, Some((25.0, 50.0)));
		assert!(kernel_share([(0, 0)]).is_none());
	}

	/// A side of a timed benchmark with each measure named.
	fn side(measures: &[(&str, f64, &'static str)]) -> Vec<Measure> {
		measures
			.iter()
			.map(|&(name, value, unit)| Measure::new(name, value, unit))
			.collect()
	}

	#[test]
	fn names_the_cause_its_measures_show() {
		let base = side(&[
			("instructions:u", 1000.0, "events"),
			("branches:u", 100.0, "events"),
			("LLC MPKI:u", 0.8, "MPKI"),
			("branch miss rate:u", 1.0, "%"),
			("cycles/ref-cycles:u", 1.2, "ratio"),
			("CPUs busy", 0.98, "CPUs"),
			("topdown frontend bound", 10.0, "%"),
		]);
		let with = |name: &str, value: f64| {
			let mut head = base.clone();
			head.iter_mut().find(|measure| measure.name == name).unwrap().value = value;
			head
		};
		assert_eq!(cause(&base, &base, Some(0.1)), None);
		assert_eq!(
			cause(&base, &with("LLC MPKI:u", 2.1), Some(0.1)).unwrap(),
			"memory-bound (LLC MPKI:u 0.800 → 2.100)"
		);
		// Under a quarter more, or a tenth of a miss, is no cause.
		assert_eq!(cause(&base, &with("LLC MPKI:u", 0.95), Some(0.1)), None);
		assert_eq!(
			cause(&base, &with("branch miss rate:u", 3.4), Some(0.1)).unwrap(),
			"branch mispredicts (branch miss rate:u 1.00% → 3.40%)"
		);
		assert_eq!(
			cause(&base, &with("cycles/ref-cycles:u", 1.1), Some(0.05)).unwrap(),
			"throttled (cycles/ref-cycles:u 1.200 → 1.100)"
		);
		assert_eq!(
			cause(&base, &with("CPUs busy", 0.7), Some(0.3)).unwrap(),
			"off-CPU (CPUs busy 0.980 CPUs → 0.700 CPUs)"
		);
		assert_eq!(
			cause(&base, &with("instructions:u", 1200.0), Some(0.2)).unwrap(),
			"more instructions (instructions:u 1000 → 1200)"
		);
		// A trace names the wait the time off the CPU went to, the narrowest that holds most of it.
		let traced = [
			&base[..],
			&side(&[
				("blocked time", 1000.0, "ns"),
				("runnable time", 0.0, "ns"),
				("futex wait time", 800.0, "ns"),
				("lock wait time", 10.0, "ns"),
			]),
		]
		.concat();
		let waited = |waits: [f64; 4]| {
			let mut head = traced.clone();
			head.iter_mut().find(|m| m.name == "CPUs busy").unwrap().value = 0.7;
			for (name, value) in ["blocked time", "runnable time", "futex wait time", "lock wait time"]
				.into_iter()
				.zip(waits)
			{
				head.iter_mut().find(|m| m.name == name).unwrap().value = value;
			}
			cause(&traced, &head, Some(0.3)).unwrap()
		};
		assert_eq!(
			waited([3000.0, 0.0, 2800.0, 1900.0]),
			"lock contention (CPUs busy 0.980 CPUs → 0.700 CPUs, lock wait time 10 ns → 1900 ns)"
		);
		// Workers parked for work wait on a futex, but take no lock.
		assert_eq!(
			waited([3000.0, 0.0, 2800.0, 10.0]),
			"futex wait (CPUs busy 0.980 CPUs → 0.700 CPUs, futex wait time 800 ns → 2800 ns)"
		);
		assert_eq!(
			waited([3000.0, 0.0, 800.0, 10.0]),
			"blocked (CPUs busy 0.980 CPUs → 0.700 CPUs, blocked time 1000 ns → 3000 ns)"
		);
		assert_eq!(
			waited([1200.0, 1500.0, 800.0, 10.0]),
			"runnable (CPUs busy 0.980 CPUs → 0.700 CPUs, runnable time 0 ns → 1500 ns)"
		);
		// Waits that held name nothing narrower.
		assert_eq!(
			waited([1000.0, 0.0, 800.0, 10.0]),
			"off-CPU (CPUs busy 0.980 CPUs → 0.700 CPUs)"
		);
		// A count's headline is its instructions, which explain nothing more.
		assert_eq!(cause(&base, &with("instructions:u", 1200.0), None), None);
		// Two causes at most, the likelier first.
		let mut head = with("LLC MPKI:u", 2.1);
		head.iter_mut().find(|m| m.name == "cycles/ref-cycles:u").unwrap().value = 1.0;
		head.iter_mut().find(|m| m.name == "branch miss rate:u").unwrap().value = 3.0;
		assert_eq!(
			cause(&base, &head, Some(0.2)).unwrap(),
			"throttled (cycles/ref-cycles:u 1.200 → 1.000); memory-bound (LLC MPKI:u 0.800 → 2.100)"
		);
	}

	#[test]
	fn names_a_likely_code_alignment_shift() {
		let base = side(&[
			("instructions:u", 1000.0, "events"),
			("branches:u", 100.0, "events"),
			("L1d MPKI:u", 2.0, "MPKI"),
			("topdown frontend bound", 10.0, "%"),
		]);
		let mut head = base.clone();
		head[3].value = 12.0;
		assert_eq!(
			cause(&base, &head, Some(0.02)).unwrap(),
			"likely code alignment (same instructions, branches, and misses; topdown frontend bound 10.00% → 12.00%)"
		);
		// Past a few percent, or with more work or misses, or a frontend no busier, it is not one.
		assert_eq!(cause(&base, &head, Some(0.1)), None);
		assert_eq!(cause(&base, &base, Some(0.02)), None);
		let mut more = head.clone();
		more[0].value = 1007.0;
		assert_eq!(cause(&base, &more, Some(0.02)), None);
		let mut missed = head.clone();
		missed[2].value = 2.3;
		assert_eq!(cause(&base, &missed, Some(0.02)), None);
		// A PMU without the breakdown says only the counts held.
		assert_eq!(
			cause(&base[..3], &head[..3], Some(0.02)).unwrap(),
			"likely code alignment (same instructions, branches, and misses)"
		);
		// Nor without a miss counted on both sides to call the same.
		let unmissed = |side: &[Measure]| [side[0].clone(), side[1].clone()];
		assert_eq!(cause(&unmissed(&base), &unmissed(&head), Some(0.02)), None);
		// A count has no time to shift.
		assert_eq!(cause(&base, &head, None), None);
	}

	#[test]
	fn an_estimated_clock_alone_names_no_throttle() {
		let base = [Measure::new("estimated clock:u", 4.0, "GHz")];
		let head = [Measure::new("estimated clock:u", 3.0, "GHz")];
		assert_eq!(cause(&base, &head, Some(0.2)), None);
	}

	#[test]
	fn cpus_busy_spans_its_samples() {
		let busy = busy([(900, 1000), (500, 1000), (0, 0)]).unwrap();
		assert_eq!(busy.value, 0.7);
		assert_eq!(busy.spread, Some((0.5, 0.9)));
		assert!(super::busy([(1, 0)]).is_none());
	}

	#[test]
	fn a_sampled_measure_counts_only_past_its_spread() {
		let base = vec![sampled("LLC MPKI:u", 1.0, (0.5, 2.0), "MPKI")];
		let within = vec![sampled("LLC MPKI:u", 1.9, (1.5, 2.5), "MPKI")];
		let beyond = vec![sampled("LLC MPKI:u", 3.0, (2.5, 3.5), "MPKI")];
		assert_eq!(cause(&base, &within, Some(0.1)), None);
		assert!(cause(&base, &beyond, Some(0.1)).unwrap().starts_with("memory-bound"));
		assert!(cause(&base, &beyond, None).unwrap().starts_with("memory-bound"));
		// A side counted once, as before a benchmark gained a thread, is its one value.
		let once = vec![Measure::new("LLC MPKI:u", 1.0, "MPKI")];
		let wide = vec![sampled("LLC MPKI:u", 2.0, (0.8, 3.0), "MPKI")];
		assert_eq!(cause(&once, &wide, None), None);
		assert!(cause(&once, &beyond, None).unwrap().starts_with("memory-bound"));
	}

	#[test]
	fn a_parent_share_names_only_its_broad_category() {
		let side = |backend, memory, bad, mispredicts| {
			vec![
				Measure::new("topdown backend bound", backend, "%"),
				Measure::new("topdown memory bound", memory, "%"),
				Measure::new("topdown bad speculation", bad, "%"),
				Measure::new("topdown branch mispredicts", mispredicts, "%"),
			]
		};
		let base = side(30.0, 20.0, 5.0, 4.0);
		// Core-bound arithmetic and machine clears, the children that would be specific held.
		assert_eq!(
			cause(&base, &side(40.0, 20.0, 10.0, 4.0), None).unwrap(),
			"backend-bound (topdown backend bound 30.00% → 40.00%); \
			 bad speculation (topdown bad speculation 5.00% → 10.00%)"
		);
		assert_eq!(
			cause(&base, &side(40.0, 30.0, 10.0, 9.0), None).unwrap(),
			"memory-bound (topdown memory bound 20.00% → 30.00%); \
			 branch mispredicts (topdown branch mispredicts 4.00% → 9.00%)"
		);
	}

	/// The kinds a single run with `measures` alone flags, likeliest first.
	fn kinds(measures: &[Measure]) -> Vec<&'static str> {
		findings(&Single {
			measures,
			..Single::default()
		})
		.iter()
		.map(|finding| finding.kind)
		.collect()
	}

	#[test]
	fn flags_each_measure_past_its_threshold_and_none_short_of_it() {
		for (name, unit, short, past, kind) in [
			("LLC MPKI:u", "MPKI", 0.9, 1.5, "ll-misses"),
			("LL MPKI", "MPKI", 0.9, 1.5, "ll-misses"),
			("L1d MPKI:u", "MPKI", 19.0, 25.0, "l1d-misses"),
			("L1i MPKI", "MPKI", 4.0, 6.0, "l1i-misses"),
			("dTLB MPKI:u", "MPKI", 0.5, 2.0, "dtlb-misses"),
			("iTLB MPKI:u", "MPKI", 0.5, 2.0, "itlb-misses"),
			("branch miss rate:u", "%", 4.0, 8.0, "branch-misses"),
			("branch MPKI", "MPKI", 4.0, 8.0, "branch-misses"),
			("kernel time share", "%", 10.0, 30.0, "kernel"),
			("minor faults", "faults", 0.5, 3.0, "minor-faults"),
			("major faults", "faults", 0.005, 0.05, "major-faults"),
		] {
			assert!(kinds(&[Measure::new(name, short, unit)]).is_empty(), "{name} {short}");
			assert_eq!(kinds(&[Measure::new(name, past, unit)]), [kind], "{name} {past}");
		}
		// Under its threshold, for a measure that must stay over it.
		assert!(kinds(&[Measure::new("CPUs busy", 0.95, "CPUs")]).is_empty());
		assert_eq!(kinds(&[Measure::new("CPUs busy", 0.5, "CPUs")]), ["off-cpu"]);
		assert!(kinds(&[Measure::new("IPC:u", 1.5, "instructions/cycle")]).is_empty());
		assert_eq!(kinds(&[Measure::new("IPC:u", 0.5, "instructions/cycle")]), ["low-ipc"]);
	}

	#[test]
	fn flags_windows_counts_in_both_rings() {
		// Windows counts user space and the kernel together, which its instructions' ring says.
		let instructions = Measure::new("instructions:uk", 20_000.0, "events");
		for (name, unit, short, past, kind) in [
			("LLC MPKI:uk", "MPKI", 0.9, 1.5, "ll-misses"),
			("branch miss rate:uk", "%", 4.0, 8.0, "branch-misses"),
			("branch MPKI:uk", "MPKI", 4.0, 8.0, "branch-misses"),
		] {
			let at = |value| kinds(&[instructions.clone(), Measure::new(name, value, unit)]);
			assert!(at(short).is_empty(), "{name} {short}");
			assert_eq!(at(past), [kind], "{name} {past}");
		}
		let ipc = |value| {
			kinds(&[
				instructions.clone(),
				Measure::new("IPC:uk", value, "instructions/cycle"),
			])
		};
		assert!(ipc(1.5).is_empty());
		assert_eq!(ipc(0.5), ["low-ipc"]);
	}

	#[test]
	fn a_single_cold_call_flags_misses_only_past_a_floor() {
		// A call's ratios past each threshold, from `misses` of each kind, the least a sample took
		// `least`, split across the events each ratio sums.
		let call = |misses: f64, least: f64| {
			let half = |name: &str| sampled(name, misses / 2.0, (least / 2.0, misses / 2.0), "events");
			vec![
				Measure::new("LL MPKI", 10.0, "MPKI"),
				Measure::new("branch MPKI", 10.0, "MPKI"),
				Measure::new("branch miss rate", 20.0, "%"),
				half("LL read misses"),
				half("LL write misses"),
				Measure::new("LL instruction misses", 0.0, "events"),
				half("conditional mispredicts"),
				half("indirect mispredicts"),
			]
		};
		let cold = |measures: &[Measure]| {
			findings(&Single {
				measures,
				cold: true,
				..Single::default()
			})
			.into_iter()
			.map(|finding| finding.kind)
			.collect::<Vec<_>>()
		};
		// A short call's first touches: past each threshold, but some thousand misses.
		let short = call(1000.0, 1000.0);
		assert_eq!(kinds(&short), ["ll-misses", "branch-misses"]);
		assert!(cold(&short).is_empty());
		// Ten thousand misses or more in every sample flag however cold.
		assert_eq!(cold(&call(12_000.0, 10_000.0)), ["ll-misses", "branch-misses"]);
		assert!(cold(&call(12_000.0, 8_000.0)).is_empty());
		// Without the misses the ratio divides, a cold call flags none.
		assert!(cold(&short[..3]).is_empty());
		// A native ratio's own event, in its ring.
		let native = [
			Measure::new("LLC MPKI:u", 5.0, "MPKI"),
			Measure::new("LLC-load-misses:u", 20_000.0, "events"),
		];
		assert_eq!(cold(&native), ["ll-misses"]);
		assert!(cold(&native[..1]).is_empty());
		// Nor a low IPC, which a short cold call's first touches give it.
		let stalled = |instructions: f64| {
			vec![
				Measure::new("instructions:u", instructions, "events"),
				Measure::new("IPC:u", 0.5, "instructions/cycle"),
			]
		};
		assert!(cold(&stalled(1_000_000.0)).is_empty());
		assert_eq!(cold(&stalled(20_000_000.0)), ["low-ipc"]);
	}

	#[test]
	fn a_sampled_measure_flags_only_when_its_whole_spread_is_past() {
		// Above: the least must exceed it.
		assert!(kinds(&[sampled("LLC MPKI:u", 2.0, (0.8, 3.0), "MPKI")]).is_empty());
		assert_eq!(kinds(&[sampled("LLC MPKI:u", 2.0, (1.2, 3.0), "MPKI")]), ["ll-misses"]);
		// Below: the most must stay under it.
		assert!(kinds(&[sampled("CPUs busy", 0.5, (0.3, 0.95), "CPUs")]).is_empty());
		assert_eq!(kinds(&[sampled("CPUs busy", 0.5, (0.3, 0.8), "CPUs")]), ["off-cpu"]);
		assert!(kinds(&[sampled("major faults", 1.0, (0.0, 2.0), "faults")]).is_empty());
		// The kernel's strongest share past its threshold, of the instructions only where no
		// inherited counter added its own work to them.
		let shares = [
			Measure::new("kernel instruction share", 30.0, "%"),
			Measure::new("kernel time share", 10.0, "%"),
		];
		let cited = |inherited: bool| {
			findings(&Single {
				measures: &shares,
				inherited,
				..Single::default()
			})
			.into_iter()
			.map(|finding| finding.evidence[0].measure.name.clone())
			.collect::<Vec<_>>()
		};
		assert_eq!(cited(false), ["kernel instruction share"]);
		assert!(cited(true).is_empty());
		// The impact is the bound nearest the threshold over it.
		let found = findings(&Single {
			measures: &[sampled("LLC MPKI:u", 3.0, (2.0, 5.0), "MPKI")],
			..Single::default()
		});
		assert_eq!(found[0].impact, 2.0);
		assert_eq!(found[0].severity(), "medium");
		let report = found[0].report();
		assert_eq!(report["evidence"][0]["measure"], "LLC MPKI:u");
		assert_eq!(report["evidence"][0]["lower"], 2);
		assert_eq!(report["evidence"][0]["threshold"], 1);
		assert_eq!(report["evidence"][0]["direction"], "above");
		assert_eq!(report["severity"], "medium");
	}

	#[test]
	fn flags_the_heap_from_its_measures_and_profile() {
		let heap = |count: f64, bytes: f64, peak: f64, retained: f64| {
			vec![
				Measure::new("instructions", 100_000.0, "instructions"),
				Measure::new("alloc_count", count, "allocations"),
				Measure::new("alloc_bytes", bytes, "bytes"),
				Measure::new("peak_live_bytes", peak, "bytes"),
				Measure::new("retained_bytes", retained, "bytes"),
			]
		};
		assert!(kinds(&heap(10.0, 4096.0, 1024.0, 0.0)).is_empty());
		assert_eq!(kinds(&heap(10.0, 40_960.0, 1024.0, 0.0)), ["alloc-churn"]);
		assert_eq!(kinds(&heap(1000.0, 4096.0, 1024.0, 0.0)), ["alloc-count"]);
		// A net change to the heap, either way, flags nothing.
		assert!(kinds(&heap(10.0, 4096.0, 4096.0, 4096.0)).is_empty());
		assert!(kinds(&heap(10.0, 0.0, 0.0, -1_000_000.0)).is_empty());
		let profile = |counts: [u64; 9]| -> crate::heap::Profile {
			serde_json::from_value(serde_json::json!({ "counts": counts, "sampled": false })).unwrap()
		};
		let found = |counts| {
			let profile = profile(counts);
			findings(&Single {
				profile: Some(&profile),
				..Single::default()
			})
			.into_iter()
			.map(|finding| (finding.kind, finding.summary))
			.collect::<Vec<_>>()
		};
		// Tiny: 64 bytes or fewer, most of a hundred or more.
		assert!(found([40, 30, 80, 0, 0, 0, 0, 0, 0]).is_empty());
		assert!(found([40, 50, 10, 0, 0, 0, 0, 0, 0]).is_empty());
		let tiny = found([100, 50, 10, 0, 0, 0, 0, 0, 0]);
		assert_eq!(tiny[0].0, "tiny-allocs");
		assert!(tiny[0].1.contains("150 of 160"), "{tiny:?}");
		let moved = found([0, 0, 0, 0, 0, 0, 0, 40, 20]);
		assert_eq!(moved[0].0, "realloc-moves");
		assert!(moved[0].1.contains("realloc moved 20, 40 resizes grew"), "{moved:?}");
		assert!(found([0, 0, 0, 0, 0, 0, 0, 40, 16]).is_empty());
		// One window of several says nothing of the others' shares.
		let sampled: crate::heap::Profile =
			serde_json::from_value(serde_json::json!({ "counts": [100, 50, 10, 0, 0, 0, 0, 40, 20], "sampled": true }))
				.unwrap();
		assert!(
			findings(&Single {
				profile: Some(&sampled),
				..Single::default()
			})
			.is_empty()
		);
	}

	#[test]
	fn names_what_a_call_waits_on_and_where_the_core_stalls() {
		let busy = Measure::new("CPUs busy", 0.4, "CPUs");
		let waits = |futex: f64, lock: f64| {
			vec![
				busy.clone(),
				Measure::new("blocked time", 1000.0, "ns"),
				Measure::new("runnable time", 0.0, "ns"),
				Measure::new("futex wait time", futex, "ns"),
				Measure::new("lock wait time", lock, "ns"),
			]
		};
		assert_eq!(kinds(&waits(900.0, 800.0)), ["lock-contention"]);
		assert_eq!(kinds(&waits(900.0, 10.0)), ["futex-wait"]);
		assert_eq!(kinds(&waits(100.0, 10.0)), ["blocked"]);
		let stalled = |backend: f64, memory: Option<f64>| {
			let mut measures = vec![
				Measure::new("IPC:u", 0.4, "instructions/cycle"),
				Measure::new("topdown retiring", 20.0, "%"),
				Measure::new("topdown bad speculation", 10.0, "%"),
				Measure::new("topdown frontend bound", 30.0, "%"),
				Measure::new("topdown backend bound", backend, "%"),
			];
			if let Some(memory) = memory {
				measures.push(Measure::new("topdown memory bound", memory, "%"));
				measures.push(Measure::new("topdown core bound", backend - memory, "%"));
			}
			measures
		};
		assert_eq!(kinds(&stalled(40.0, Some(30.0))), ["memory-bound"]);
		assert_eq!(kinds(&stalled(40.0, Some(10.0))), ["core-bound"]);
		assert_eq!(kinds(&stalled(40.0, None)), ["backend-bound"]);
		assert_eq!(kinds(&stalled(20.0, None)), ["frontend-bound"]);
		// A core that retires well flags no stall, whatever its breakdown.
		let mut retiring = stalled(40.0, Some(30.0));
		retiring[0].value = 2.5;
		assert!(kinds(&retiring).is_empty());
	}

	#[test]
	fn names_hot_code_and_quadratic_growth_and_ranks_by_impact() {
		let measures = [
			Measure::new("L1i MPKI", 10.0, "MPKI"),
			Measure::new("LL MPKI", 1.5, "MPKI"),
			Measure::new("L1d MPKI", 60.0, "MPKI"),
		];
		let found = |hot_code, quadratic: &[&'static str]| {
			findings(&Single {
				measures: &measures,
				quadratic,
				hot_code,
				..Single::default()
			})
		};
		let kinds = |found: Vec<Finding>| found.into_iter().map(|finding| finding.kind).collect::<Vec<_>>();
		// L1d 3x, L1i 2x, LL 1.5x past their thresholds.
		assert_eq!(kinds(found(None, &[])), ["l1d-misses", "l1i-misses", "ll-misses"]);
		assert_eq!(
			kinds(found(Some(("codec::decode", 0.3)), &[])),
			["l1d-misses", "l1i-misses", "ll-misses"]
		);
		let hot = found(Some(("codec::decode", 0.8)), &["instructions"]);
		assert_eq!(
			kinds(hot.clone()),
			["quadratic-scaling", "l1d-misses", "hot-code-bloat", "ll-misses"]
		);
		assert!(
			hot[2].summary.starts_with("codec::decode holds 80%"),
			"{}",
			hot[2].summary
		);
		assert_eq!(hot[0].severity(), "high");
		assert_eq!(hot[3].severity(), "low");
	}

	#[test]
	fn tables_each_benchmarks_findings_or_its_likeliest_in_a_large_suite() {
		let finding = |kind| Finding {
			kind,
			impact: 2.0,
			summary: "a | b".to_owned(),
			evidence: Vec::new(),
		};
		let small = std::collections::BTreeMap::from([("a".to_owned(), vec![finding("kernel"), finding("ll-misses")])]);
		let table = table(&small, false);
		assert!(table.contains("| a | medium | kernel | a \\| b |\n"), "{table}");
		assert!(table.contains("| a | medium | ll-misses |"), "{table}");
		let large: std::collections::BTreeMap<String, Vec<Finding>> = (0..=crate::metrics::SMALL)
			.map(|i| (format!("b{i}"), vec![finding("kernel"), finding("ll-misses")]))
			.collect();
		let table = super::table(&large, false);
		assert!(!table.contains("ll-misses"), "{table}");
		assert!(table.contains("--all-details prints them all"), "{table}");
		assert!(super::table(&large, true).contains("ll-misses"));
		assert!(super::table(&std::collections::BTreeMap::new(), false).is_empty());
	}

	/// A Windows count of a call whose own work is `own` instructions at IPC 3, beside the edges'
	/// 6,100 instructions and 9,100 cycles a call, the probe's on the maintainer's host.
	fn windows_call(own: f64, misses: f64) -> Vec<Measure> {
		let (instructions, cycles) = (own + 6100.0, own / 3.0 + 9100.0);
		derive_all(&[
			Measure::new("instructions:uk", instructions, "events"),
			Measure::new("cycles:uk", cycles, "events"),
			Measure::new("cache-misses:uk", misses, "events"),
			// As perf::measures derives it from the same pass.
			Measure::new("IPC:uk", instructions / cycles, "instructions/cycle"),
			Measure::new("edge instructions:uk", 6100.0, "events/call"),
			Measure::new("edge cycles:uk", 9100.0, "events/call"),
		])
	}

	fn derive_all(measures: &[Measure]) -> Vec<Measure> {
		let mut all = measures.to_vec();
		all.extend(derive(measures, true));
		all
	}

	#[test]
	fn reads_no_diagnosis_from_counts_mostly_the_edges() {
		// 2,000 instructions at IPC 3 count as IPC 0.63 beside the edges, which would read as low IPC.
		let short = windows_call(2000.0, 4.0);
		assert!(edge_share(&short).is_some_and(|share| share > 0.9));
		let single = Single {
			measures: &short,
			profile: None,
			quadratic: &[],
			hot_code: None,
			cold: false,
			inherited: false,
		};
		assert!(findings(&single).is_empty());
		// Read without its edges, as before the gate, the same count flags the call.
		let blind: Vec<Measure> = short
			.iter()
			.filter(|measure| !measure.name.starts_with("edge "))
			.cloned()
			.collect();
		let kinds: Vec<&str> = findings(&Single {
			measures: &blind,
			..single
		})
		.iter()
		.map(|finding| finding.kind)
		.collect();
		assert!(kinds.contains(&"low-ipc"), "{kinds:?}");
		// 500 to 520 instructions, slower: neither a cause from the counts nor code alignment.
		let (base, head) = (windows_call(500.0, 0.0), windows_call(520.0, 0.0));
		assert_eq!(cause(&base, &head, Some(0.03)), None);
		// A million instructions with LLC MPKI 1.5 still reads as missing to memory.
		let long = windows_call(1_000_000.0, 1500.0);
		assert_eq!(edge_share(&long), None);
		let single = Single {
			measures: &long,
			..single
		};
		let kinds: Vec<&str> = findings(&single).iter().map(|finding| finding.kind).collect();
		assert!(kinds.contains(&"ll-misses"), "{kinds:?}");
	}
}
