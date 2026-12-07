//! Hardware counts on Windows, from an elevated ETW session that attaches the CPU's performance
//! counters to every context switch (`TracePmcEventListInfo`). The counters run per CPU, so a
//! thread's count is the sum of each of its stretches on a CPU: its value at the switch out less
//! its value at the switch in. A counted call runs between two edges the harness marks, each a
//! wait that switches its thread out and back in, so its count runs from the switch in after the
//! opening edge to the switch out at the closing one, holding the edges' own kernel work, which
//! [`session::probe`] measures and the run reports.
//!
//! What here reads a trace is pure, so its failures are tested on every host; [`session`] runs one.

use std::collections::{BTreeMap, BTreeSet};

#[cfg(windows)]
pub mod broker;

/// What the probe measured an empty window's edges at, which each count of this run holds, by
/// event: the median, and the least and most, once probed.
#[cfg(windows)]
static EDGES: std::sync::OnceLock<Vec<(String, [u64; 3])>> = std::sync::OnceLock::new();

/// Keeps what the probe measured the first pass's `events`' edges at, with their `spread`.
#[cfg(windows)]
pub fn measured(events: &[(String, u32)], edges: &[u64], spread: &[(u64, u64)]) {
	let _ = EDGES.set(
		events
			.iter()
			.zip(edges.iter().zip(spread))
			.map(|((name, _), (&count, &(least, most)))| (name.clone(), [count, least, most]))
			.collect(),
	);
}

/// A call's edges' own instructions and cycles, which each of its counts holds, as measures beside
/// them (`edge instructions:uk`), for a diagnosis to weigh: none before a probe. Sampled, since
/// the edges' work moves with the kernel's.
#[cfg(windows)]
pub(crate) fn edges() -> Vec<crate::Measure> {
	EDGES
		.get()
		.into_iter()
		.flatten()
		.filter(|(name, ..)| ["instructions", "cycles"].contains(&name.as_str()))
		.map(|(name, [count, least, most])| {
			let mut measure = crate::Measure::new(&format!("edge {name}:uk"), *count as f64, "events/call");
			measure.spread = Some((*least as f64, *most as f64));
			measure
		})
		.collect()
}

#[cfg(windows)]
pub mod session;

/// The counters swole asks ETW for, by the name perf gives each, in the order passes pack them:
/// each with the PMC sources that count it, the first of them Windows lists winning. The clock's events
/// lead, so a pass counts them together and their ratios hold.
#[cfg(windows)]
pub const EVENTS: [(&str, &[&str]); 7] = [
	("instructions", &["InstructionRetired", "InstructionsRetiredFixed"]),
	(
		"cycles",
		&["UnhaltedCoreCycles", "TotalCycles", "UnhaltedCoreCyclesFixed"],
	),
	(
		"ref-cycles",
		&["UnhaltedReferenceCycles", "UnhaltedReferenceCyclesFixed"],
	),
	("branches", &["BranchInstructionRetired", "BranchInstructions"]),
	("branch-misses", &["BranchMispredictsRetired", "BranchMispredictions"]),
	("cache-references", &["LLCReference"]),
	("cache-misses", &["LLCMisses"]),
];

/// The tag ETW owns the counters of its sessions under, `Etwp`, in `TracePmcCounterOwners`.
pub const TAG: u32 = u32::from_le_bytes(*b"Etwp");

/// `ETW_PMC_COUNTER_OWNER_TYPE`'s value for a counter ETW programmed with a source.
pub const OWNED_WITH_SOURCE: i32 = 3;

/// One record of a trace.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
	/// A CPU switched from thread `old` to `new`, its counters reading `values` then.
	Switch {
		at: i64,
		cpu: u32,
		old: u32,
		new: u32,
		values: Vec<u64>,
	},
	/// `thread` started in `process`, or was there as the session started.
	Started { at: i64, process: u32, thread: u32 },
	/// `thread` ended: its last switch out follows.
	Ended { at: i64, thread: u32 },
}

impl Record {
	fn at(&self) -> i64 {
		match *self {
			Self::Switch { at, .. } | Self::Started { at, .. } | Self::Ended { at, .. } => at,
		}
	}
}

/// What a session recorded: its records, and how many events and buffers it lost.
#[derive(Debug, Default)]
pub struct Trace {
	pub records: Vec<Record>,
	pub lost_events: u64,
	pub lost_buffers: u64,
}

/// One counted call's clock reads, as the harness took them on the performance counter ETW stamps
/// its events with: before and after its opening edge, then before and after its closing one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
	pub before: i64,
	pub opened: i64,
	pub closed: i64,
	pub after: i64,
}

/// Which of the process's other threads the harness's TLS callback was told started: only those
/// mark a counted call threaded where they run inside it, as for the harness's own look, since the
/// loader starts its own workers without telling, and runs them whenever it is starved of CPU.
#[derive(Debug, PartialEq)]
pub enum Told {
	/// Too many started for the harness to keep, so every thread counts.
	Every,
	Only(BTreeSet<u32>),
}

impl Told {
	fn of(&self, thread: u32) -> bool {
		match self {
			Self::Every => true,
			Self::Only(ids) => ids.contains(&thread),
		}
	}
}

/// The values of a record from a harness before the told-thread list, the thread and then the
/// windows' clock reads, in [`windows`]'s layout: too many told to keep, so every thread counts.
pub fn untold(mut values: Vec<u64>) -> Vec<u64> {
	values.insert(1.min(values.len()), EVERY);
	values
}

/// The told-thread count of a harness that kept too many to list, or of one too old to list them.
const EVERY: u64 = u64::MAX;

/// What a harness's `swole windows-told` values say: the thread that called the benchmark, the threads
/// it was told started, and each counted call's window.
pub fn windows(values: &[u64]) -> Result<(u32, Told, Vec<Window>), String> {
	let malformed = || format!("the harness marked counted calls as {values:?}, which no harness prints");
	let [thread, count, rest @ ..] = values else {
		return Err(malformed());
	};
	let thread = u32::try_from(*thread).map_err(|_| malformed())?;
	let (told, reads) = if *count == EVERY {
		(Told::Every, rest)
	} else {
		let count = usize::try_from(*count)
			.ok()
			.filter(|&count| count <= rest.len())
			.ok_or_else(malformed)?;
		let (ids, reads) = rest.split_at(count);
		let ids = ids
			.iter()
			.map(|&id| u32::try_from(id).ok().filter(|&id| id != 0))
			.collect::<Option<BTreeSet<_>>>()
			.ok_or_else(malformed)?;
		(Told::Only(ids), reads)
	};
	if reads.is_empty() || reads.len() % 4 != 0 {
		return Err(malformed());
	}
	let windows = reads
		.as_chunks::<4>()
		.0
		.iter()
		.map(|reads| {
			let [before, opened, closed, after] = reads.map(|read| read as i64);
			(before <= opened && opened <= closed && closed <= after).then_some(Window {
				before,
				opened,
				closed,
				after,
			})
		})
		.collect::<Option<Vec<_>>>()
		.ok_or_else(malformed)?;
	Ok((thread, told, windows))
}

/// What one pass counted over a benchmark's calls.
#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Count {
	/// Each counter's sum over the windows, in the pass's order.
	pub values: Vec<u64>,
	/// Whether another thread of the process ran during a window.
	pub threaded: bool,
}

/// One stretch of a thread on one CPU, and what its counters counted over it.
#[derive(Debug)]
struct Stretch {
	thread: u32,
	start: i64,
	end: i64,
	counted: Vec<u64>,
}

/// Where the trace missed a switch of a thread: from `start` to `end`, it cannot say what the
/// thread ran, as for a switch in it saw no switch out of, or the reverse.
#[derive(Debug)]
struct Gap {
	thread: u32,
	start: i64,
	end: i64,
}

/// Sums what `counters` counters counted over `windows`, each of `thread` in `process`: its own
/// stretches on a CPU, and when `every_thread`, those of the process's other threads that overlap
/// a window too, each the share of its stretch that ran beside the call where it ran across an
/// edge. Of those, only a thread in `told` marks the count threaded. Fails where the trace cannot
/// bound a window: it lost events, missed the switch at one of its edges, or missed a switch of a
/// thread it sums inside it.
pub fn count(
	trace: &Trace,
	process: u32,
	thread: u32,
	told: &Told,
	windows: &[Window],
	counters: usize,
	every_thread: bool,
) -> Result<Count, String> {
	if trace.lost_events > 0 || trace.lost_buffers > 0 {
		return Err(format!(
			"the ETW session lost {} events and {} buffers, which could hold a counted call's edges or context \
			 switches: the disk kept up too slowly, or the pass outran the trace's size bound",
			trace.lost_events, trace.lost_buffers
		));
	}
	if windows.is_empty() {
		return Err("the harness marked no counted call".to_owned());
	}
	let (stretches, gaps) = stretches(trace, process, counters)?;
	let mut values = vec![0u64; counters];
	let mut threaded = false;
	for (i, window) in windows.iter().enumerate() {
		let n = i + 1;
		let missed = || {
			format!("the trace missed a context switch of the thread that called the benchmark inside counted call {n}")
		};
		let start = match span(&stretches, &gaps, thread, window.opened) {
			Some(Span::Known(stretch)) if stretch.start >= window.before => stretch.start,
			Some(Span::Open(start)) if start >= window.before => start,
			Some(Span::Unknown) => return Err(missed()),
			_ => {
				return Err(format!(
					"the trace missed counted call {n}'s opening edge: its thread was not switched back in after the \
					 edge's wait"
				));
			}
		};
		let end = match span(&stretches, &gaps, thread, window.closed) {
			Some(Span::Known(stretch)) if stretch.end <= window.after => stretch.end,
			Some(Span::Unknown) => return Err(missed()),
			_ => {
				return Err(format!(
					"the trace missed counted call {n}'s closing edge: its thread was not switched out at the edge's \
					 wait"
				));
			}
		};
		if gaps
			.iter()
			.any(|gap| gap.thread == thread && gap.start <= end && gap.end >= start)
		{
			return Err(missed());
		}
		for stretch in &stretches {
			if stretch.thread == thread {
				if stretch.start >= start && stretch.end <= end {
					for (value, counted) in values.iter_mut().zip(&stretch.counted) {
						*value += counted;
					}
				}
				continue;
			}
			// What of another thread's stretch ran while the call did, from its thread's switch in
			// to its switch out: all of one inside, or of one that ran across either, its share by
			// time, since the counters say nothing finer. Windows never overlap, so no stretch adds
			// more than it counted.
			let (from, to) = (stretch.start.max(start), stretch.end.min(end));
			if to <= from {
				continue;
			}
			threaded |= told.of(stretch.thread);
			if !every_thread {
				continue;
			}
			let (share, of) = ((to - from) as u128, (stretch.end - stretch.start) as u128);
			for (value, counted) in values.iter_mut().zip(&stretch.counted) {
				*value += (u128::from(*counted) * share / of) as u64;
			}
		}
		for gap in &gaps {
			if gap.thread != thread && gap.start <= window.closed && gap.end >= window.opened {
				if every_thread {
					return Err(format!(
						"the trace missed a context switch of thread {} beside counted call {n}, whose count it would \
						 sum",
						gap.thread
					));
				}
				threaded |= told.of(gap.thread);
			}
		}
	}
	Ok(Count { values, threaded })
}

/// What a trace says `thread` ran at one moment.
enum Span<'a> {
	Known(&'a Stretch),
	/// A stretch from this switch in that had not ended as the trace did.
	Open(i64),
	/// A gap the trace cannot say what the thread ran over.
	Unknown,
}

fn span<'a>(stretches: &'a [Stretch], gaps: &[Gap], thread: u32, at: i64) -> Option<Span<'a>> {
	let within = |start: i64, end: i64| start <= at && at <= end;
	if let Some(stretch) = stretches
		.iter()
		.find(|stretch| stretch.thread == thread && within(stretch.start, stretch.end))
	{
		return Some(Span::Known(stretch));
	}
	gaps.iter()
		.find(|gap| gap.thread == thread && within(gap.start, gap.end))
		.map(|gap| {
			if gap.end == i64::MAX {
				Span::Open(gap.start)
			} else {
				Span::Unknown
			}
		})
}

/// Every stretch on a CPU of `process`'s threads, in the order each ended, and each gap, from
/// `trace`'s records in time order. A thread switched to itself, as one whose wait ended before
/// the switch took it off its CPU, ends one stretch and starts the next there.
fn stretches(trace: &Trace, process: u32, counters: usize) -> Result<(Vec<Stretch>, Vec<Gap>), String> {
	let mut records: Vec<&Record> = trace.records.iter().collect();
	records.sort_by_key(|record| record.at());
	// Whose each thread is, while it lives, and each of the process's threads' switch in.
	let mut owner: BTreeMap<u32, u32> = BTreeMap::new();
	let mut ending: BTreeSet<u32> = BTreeSet::new();
	let mut on: BTreeMap<u32, (i64, u32, &[u64])> = BTreeMap::new();
	let mut stretches = Vec::new();
	let mut gaps = Vec::new();
	for record in records {
		match record {
			&Record::Started {
				process: of, thread, ..
			} => {
				owner.insert(thread, of);
				ending.remove(&thread);
			}
			&Record::Ended { at, thread } => {
				// A thread logs its own end while it runs, so its switch out follows; one that is not
				// on a CPU has none to come.
				if owner.get(&thread) == Some(&process) && !on.contains_key(&thread) {
					gaps.push(Gap {
						thread,
						start: at,
						end: at,
					});
				}
				if on.contains_key(&thread) {
					ending.insert(thread);
				} else {
					owner.remove(&thread);
				}
			}
			Record::Switch {
				at,
				cpu,
				old,
				new,
				values,
			} => {
				let (at, cpu) = (*at, *cpu);
				let ours = |thread| owner.get(thread) == Some(&process);
				if (ours(old) || ours(new)) && values.len() != counters {
					return Err(format!(
						"a context switch on CPU {cpu} carried {} counter values, not the {counters} the session counts",
						values.len()
					));
				}
				if owner.get(old) == Some(&process) {
					match on.remove(old) {
						Some((start, from, before)) if from == cpu => {
							let counted = before
								.iter()
								.zip(values)
								.map(|(before, after)| after.checked_sub(*before))
								.collect::<Option<Vec<u64>>>()
								.ok_or_else(|| {
									format!(
										"a counter of CPU {cpu} fell while thread {old} ran on it, as when another tool \
										 reprograms the PMU"
									)
								})?;
							stretches.push(Stretch {
								thread: *old,
								start,
								end: at,
								counted,
							});
						}
						// Switched in on another CPU, or never seen switched in.
						Some((start, ..)) => gaps.push(Gap {
							thread: *old,
							start,
							end: at,
						}),
						None => gaps.push(Gap {
							thread: *old,
							start: at,
							end: at,
						}),
					}
					if ending.remove(old) {
						owner.remove(old);
					}
				}
				if owner.get(new) == Some(&process)
					&& let Some((start, ..)) = on.insert(*new, (at, cpu, values))
				{
					gaps.push(Gap {
						thread: *new,
						start,
						end: at,
					});
				}
			}
		}
	}
	// Still on a CPU as the trace ended.
	gaps.extend(on.into_iter().map(|(thread, (start, ..))| Gap {
		thread,
		start,
		end: i64::MAX,
	}));
	Ok((stretches, gaps))
}

/// One counter's owner on one CPU, as `TracePmcCounterOwners` lists it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Owner {
	pub kind: i32,
	pub source: u32,
	pub tag: u32,
}

/// Fails unless ETW still holds each of `sources` on each CPU of `owners`, so no other tool took a
/// counter over while the session counted with it.
pub fn held(owners: &[(u32, Vec<Owner>)], sources: &[(String, u32)]) -> Result<(), String> {
	for (cpu, owners) in owners {
		for (name, source) in sources {
			let held = owners
				.iter()
				.any(|owner| owner.kind == OWNED_WITH_SOURCE && owner.source == *source && owner.tag == TAG);
			if !held {
				return Err(format!(
					"ETW no longer held CPU {cpu}'s counter of {name} as the count ended: another tool took it over, \
					 so the count may hold its events"
				));
			}
		}
	}
	Ok(())
}

/// The median of each counter's values over `counts`, as the edges' own cost is reported.
pub fn median(counts: &[Vec<u64>]) -> Vec<u64> {
	let counters = counts.first().map_or(0, Vec::len);
	(0..counters)
		.map(|i| {
			let mut values: Vec<u64> = counts.iter().map(|count| count[i]).collect();
			values.sort_unstable();
			values[values.len() / 2]
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	const PROCESS: u32 = 7;
	const THREAD: u32 = 70;
	const WORKER: u32 = 71;
	const OTHER: u32 = 99;

	fn switch(at: i64, cpu: u32, old: u32, new: u32, value: u64) -> Record {
		Record::Switch {
			at,
			cpu,
			old,
			new,
			values: vec![value, value * 2],
		}
	}

	fn started(at: i64, thread: u32) -> Record {
		Record::Started {
			at,
			process: PROCESS,
			thread,
		}
	}

	fn trace(records: Vec<Record>) -> Trace {
		Trace {
			records,
			..Trace::default()
		}
	}

	/// A window whose edges the thread waits at from 10 to 20 and from 100 to 110.
	const WINDOW: Window = Window {
		before: 10,
		opened: 20,
		closed: 100,
		after: 110,
	};

	/// The calling thread switched in at 15 after the opening edge, and out at 105 at the closing.
	fn bounded() -> Vec<Record> {
		vec![
			started(0, THREAD),
			switch(1, 0, OTHER, THREAD, 0),
			switch(12, 0, THREAD, OTHER, 50),
			switch(15, 0, OTHER, THREAD, 1000),
			switch(105, 0, THREAD, OTHER, 1500),
		]
	}

	#[test]
	fn sums_a_threads_stretches_across_a_switch_and_a_migration() {
		let mut records = bounded();
		// Switched out mid-call, and back in on another CPU, whose counters run apart.
		records.truncate(4);
		records.extend([
			switch(40, 0, THREAD, OTHER, 1100),
			switch(50, 3, OTHER, THREAD, 9000),
			switch(105, 3, THREAD, OTHER, 9300),
		]);
		let count = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap();
		assert_eq!(
			count,
			Count {
				values: vec![400, 800],
				threaded: false
			}
		);
	}

	#[test]
	fn sums_windows_and_reports_a_worker_it_counts_only_for_every_thread() {
		let mut records = bounded();
		records.extend([
			switch(115, 0, OTHER, THREAD, 1600),
			switch(205, 0, THREAD, OTHER, 1700),
			// A worker the second call started and joined, on another CPU.
			started(130, WORKER),
			switch(140, 2, OTHER, WORKER, 10),
			switch(150, 2, WORKER, OTHER, 40),
			Record::Ended {
				at: 149,
				thread: WORKER,
			},
		]);
		let second = Window {
			before: 110,
			opened: 120,
			closed: 200,
			after: 210,
		};
		let windows = [WINDOW, second];
		let alone = count(
			&trace(records.clone()),
			PROCESS,
			THREAD,
			&Told::Every,
			&windows,
			2,
			false,
		)
		.unwrap();
		assert_eq!(
			alone,
			Count {
				values: vec![600, 1200],
				threaded: true
			}
		);
		let every = count(
			&trace(records.clone()),
			PROCESS,
			THREAD,
			&Told::Every,
			&windows,
			2,
			true,
		)
		.unwrap();
		assert_eq!(every.values, vec![630, 1260]);
		// Only a thread the harness was told started marks it: the loader starts its own untold.
		let told = Told::Only(BTreeSet::from([WORKER]));
		assert!(
			count(&trace(records.clone()), PROCESS, THREAD, &told, &windows, 2, false)
				.unwrap()
				.threaded
		);
		let untold = Told::Only(BTreeSet::new());
		let alone = count(&trace(records), PROCESS, THREAD, &untold, &windows, 2, false).unwrap();
		assert_eq!(
			alone,
			Count {
				values: vec![600, 1200],
				threaded: false
			}
		);
	}

	#[test]
	fn shares_a_worker_stretch_across_edges_by_time() {
		let second = Window {
			before: 110,
			opened: 120,
			closed: 200,
			after: 210,
		};
		let mut records = bounded();
		records.extend([
			switch(115, 0, OTHER, THREAD, 1600),
			switch(205, 0, THREAD, OTHER, 1700),
			// A worker spinning on its own CPU across both calls and the work between them, from 5 to
			// 205: 200 ticks counting 2000 and 4000, so 10 and 20 a tick.
			started(1, WORKER),
			switch(5, 2, OTHER, WORKER, 0),
			switch(205, 2, WORKER, OTHER, 2000),
		]);
		let windows = [WINDOW, second];
		// The calls ran from 15 to 105 and from 115 to 205: 90 ticks each, 180 in all.
		let every = count(
			&trace(records.clone()),
			PROCESS,
			THREAD,
			&Told::Every,
			&windows,
			2,
			true,
		)
		.unwrap();
		assert_eq!(
			every,
			Count {
				values: vec![600 + 1800, 1200 + 3600],
				threaded: true
			}
		);
		let alone = count(&trace(records), PROCESS, THREAD, &Told::Every, &windows, 2, false).unwrap();
		assert_eq!(
			alone,
			Count {
				values: vec![600, 1200],
				threaded: true
			}
		);
	}

	#[test]
	fn takes_a_switch_to_the_same_thread_for_an_edge() {
		// The opening edge's wait ended before the thread left its CPU.
		let records = vec![
			started(0, THREAD),
			switch(1, 0, OTHER, THREAD, 0),
			switch(15, 0, THREAD, THREAD, 1000),
			switch(105, 0, THREAD, OTHER, 1500),
		];
		let count = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap();
		assert_eq!(count.values, vec![500, 1000]);
	}

	#[test]
	fn fails_on_lost_events() {
		let lost = Trace {
			records: bounded(),
			lost_events: 1,
			lost_buffers: 0,
		};
		let err = count(&lost, PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("lost 1 events"), "{err}");
		let lost = Trace {
			records: bounded(),
			lost_events: 0,
			lost_buffers: 2,
		};
		let err = count(&lost, PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("2 buffers"), "{err}");
	}

	#[test]
	fn fails_on_an_unseen_opening_edge() {
		// Never switched out at the opening edge's wait: its stretch began before the edge.
		let mut records = bounded();
		records.remove(3);
		records.remove(2);
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("opening edge"), "{err}");
	}

	#[test]
	fn fails_on_an_unseen_closing_edge() {
		let mut records = bounded();
		records[4] = switch(115, 0, THREAD, OTHER, 1500);
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("closing edge"), "{err}");
		// The trace ended with the thread on its CPU.
		let mut records = bounded();
		records.pop();
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("closing edge"), "{err}");
	}

	#[test]
	fn fails_on_an_unseen_switch_inside_a_window() {
		// Switched in twice with no switch out between, so a stretch went unseen.
		let mut records = bounded();
		records.insert(4, switch(50, 1, OTHER, THREAD, 5000));
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("missed a context switch of the thread"), "{err}");
		// A worker whose switch in the trace missed fails a count of every thread, and marks one of
		// the calling thread alone threaded.
		let mut records = bounded();
		records.extend([started(30, WORKER), switch(60, 2, WORKER, OTHER, 10)]);
		let err = count(
			&trace(records.clone()),
			PROCESS,
			THREAD,
			&Told::Every,
			&[WINDOW],
			2,
			true,
		)
		.unwrap_err();
		assert!(err.contains(&format!("thread {WORKER}")), "{err}");
		let alone = count(
			&trace(records.clone()),
			PROCESS,
			THREAD,
			&Told::Every,
			&[WINDOW],
			2,
			false,
		)
		.unwrap();
		assert!(alone.threaded);
		let untold = Told::Only(BTreeSet::new());
		assert!(
			!count(&trace(records), PROCESS, THREAD, &untold, &[WINDOW], 2, false)
				.unwrap()
				.threaded
		);
	}

	#[test]
	fn fails_on_a_counter_that_fell() {
		let mut records = bounded();
		records[4] = switch(105, 0, THREAD, OTHER, 10);
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("fell"), "{err}");
	}

	#[test]
	fn fails_on_a_switch_without_the_sessions_counters() {
		let mut records = bounded();
		records[3] = Record::Switch {
			at: 15,
			cpu: 0,
			old: OTHER,
			new: THREAD,
			values: Vec::new(),
		};
		let err = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap_err();
		assert!(err.contains("carried 0 counter values"), "{err}");
	}

	#[test]
	fn ignores_another_process_reusing_a_thread_id() {
		let mut records = bounded();
		records.extend([
			Record::Ended {
				at: 104,
				thread: THREAD,
			},
			switch(107, 0, OTHER, OTHER + 1, 0),
			Record::Started {
				at: 120,
				process: PROCESS + 1,
				thread: THREAD,
			},
			switch(130, 1, OTHER, THREAD, 0),
		]);
		let count = count(&trace(records), PROCESS, THREAD, &Told::Every, &[WINDOW], 2, false).unwrap();
		assert_eq!(count.values, vec![500, 1000]);
	}

	#[test]
	fn reads_the_harness_windows() {
		assert_eq!(
			windows(&[THREAD as u64, 0, 10, 20, 100, 110]).unwrap(),
			(THREAD, Told::Only(BTreeSet::new()), vec![WINDOW])
		);
		assert_eq!(
			windows(&[THREAD as u64, 1, WORKER as u64, 10, 20, 100, 110]).unwrap(),
			(THREAD, Told::Only(BTreeSet::from([WORKER])), vec![WINDOW])
		);
		assert_eq!(
			windows(&[THREAD as u64, u64::MAX, 10, 20, 100, 110]).unwrap(),
			(THREAD, Told::Every, vec![WINDOW])
		);
		// An older harness's record lists no told threads, so every thread counts.
		assert_eq!(
			windows(&untold(vec![THREAD as u64, 10, 20, 100, 110])).unwrap(),
			(THREAD, Told::Every, vec![WINDOW])
		);
		assert!(windows(&untold(vec![THREAD as u64])).is_err());
		for malformed in [
			&[][..],
			&[1],
			&[1, 0, 2, 3],
			&[1, 0, 20, 10, 100, 110],
			&[1, 5, 10, 20, 100, 110],
			&[1, 1, 0, 10, 20, 100, 110],
		] {
			assert!(windows(malformed).is_err(), "{malformed:?}");
		}
	}

	#[test]
	fn fails_once_another_tool_takes_a_counter() {
		let ours = |source| Owner {
			kind: OWNED_WITH_SOURCE,
			source,
			tag: TAG,
		};
		let sources = [("instructions".to_owned(), 26), ("cycles".to_owned(), 25)];
		held(
			&[(0, vec![ours(26), ours(25)]), (4, vec![ours(25), ours(26)])],
			&sources,
		)
		.unwrap();
		let untagged = Owner {
			kind: 1,
			source: 0,
			tag: 0,
		};
		let err = held(
			&[(0, vec![ours(26), ours(25)]), (4, vec![ours(26), untagged])],
			&sources,
		)
		.unwrap_err();
		assert!(err.contains("CPU 4's counter of cycles"), "{err}");
	}

	#[test]
	fn medians_each_counter() {
		assert_eq!(median(&[vec![5, 50], vec![3, 90], vec![4, 10]]), vec![4, 50]);
	}
}
