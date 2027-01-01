//! Where a benchmark's change happened: the functions whose own cost moved most, from the
//! per-function costs of the profiles SwoleSim already writes, and the sites whose
//! allocations moved its allocations most.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde_json::{Map, Value, json};

use crate::Counts;
use crate::profile::{Costs, Function, Functions};
use crate::sites::Site;

/// The most functions shown for one measure of one benchmark.
const MOST: usize = 5;

/// The fewest shown, when it has that many that moved with the benchmark, before the ones shown
/// explain the majority of its change.
const LEAST: usize = 3;

/// For each of `names`, in their order, that both sides counted and some measure of which
/// changed, the functions whose self cost moved that measure most, a Markdown table; empty when
/// no benchmark has any.
///
/// Self costs partition a benchmark's count, so the functions' changes add up to the benchmark's
/// exactly, which a function's inclusive cost, double-counting a recursion, would not. A
/// benchmark counted more than once is marked, since its functions' costs, from its first
/// run alone, may move with the scheduler against the median.
pub fn table(before: &Counts, after: &Counts, names: &[String]) -> String {
	let mut out = String::new();
	for name in names {
		let (Some(base), Some(head)) = (before.functions.get(name), after.functions.get(name)) else {
			continue;
		};
		let shown = name.replace('|', "\\|");
		// A benchmark counted more than once reports the median of its runs, but these functions
		// are the first run's, which the scheduler may have moved the other way.
		let shown = if before.spread.contains_key(name) || after.spread.contains_key(name) {
			format!("{shown} (first run)")
		} else {
			shown
		};
		for (measure, row) in moved_functions(base, head) {
			if out.is_empty() {
				out.push_str(
					"\nFunctions behind each change, by self cost, up to five for each measure:\n\n\
					 | benchmark | measure | function | base | head | change (of benchmark) |\n\
					 |---|---|---|---:|---:|---:|\n",
				);
			}
			writeln!(out, "| {shown} | {measure} | {row}").expect("a String takes every write");
		}
	}
	out
}

/// For each of `names`, in their order, that both sides found the allocation sites of and whose
/// allocations changed, the sites whose allocations moved them most, a Markdown table; empty when
/// no benchmark has any.
///
/// The sites partition a benchmark's allocations, as the allocation pass counted them for a call
/// no other thread ran beside. A sampled benchmark is marked, since its sites, from its first
/// run alone, may move with the scheduler against the median.
pub fn sites(before: &Counts, after: &Counts, names: &[String]) -> String {
	let mut out = String::new();
	for name in names {
		let (Some(base), Some(head)) = (before.sites.get(name), after.sites.get(name)) else {
			continue;
		};
		let shown = name.replace('|', "\\|");
		let shown = if allocations_sampled(before, name) || allocations_sampled(after, name) {
			format!("{shown} (first run)")
		} else {
			shown
		};
		for row in shifted(base, head, |&allocs| allocs) {
			if out.is_empty() {
				out.push_str(
					"\nSites behind each allocation change, each the first function on the allocation's stack in the \
					 workspace's own crates, else outside the allocator and Rust's standard library, and what it \
					 called, up to five for each benchmark:\n\n\
					 | benchmark | site | base | head | change (of benchmark) |\n\
					 |---|---|---:|---:|---:|\n",
				);
			}
			writeln!(out, "| {shown} | {row}").expect("a String takes every write");
		}
	}
	out
}

/// The same movers as the tables, with the original names and objects before Markdown escaping.
pub fn report(entry: &mut Map<String, Value>, before: &Counts, after: &Counts, name: &str) {
	if before.spread.contains_key(name)
		|| after.spread.contains_key(name)
		|| allocations_sampled(before, name)
		|| allocations_sampled(after, name)
	{
		entry.insert("first_run".to_owned(), true.into());
	}
	if let (Some(base), Some(head)) = (before.functions.get(name), after.functions.get(name)) {
		let moved = moved_functions(base, head)
			.map(|(measure, row)| {
				json!({
					"measure": measure, "name": row.key.name, "object": row.key.object,
					"base": row.before, "head": row.after, "delta": row.delta(),
				})
			})
			.collect();
		entry.insert("moved_functions".to_owned(), moved);
	}
	if let (Some(base), Some(head)) = (before.sites.get(name), after.sites.get(name)) {
		let moved = shifted(base, head, |&allocs| allocs)
			.into_iter()
			.map(|row| {
				json!({
					"function": row.key.function, "calling": row.key.calling,
					"base": row.before, "head": row.after, "delta": row.delta(),
				})
			})
			.collect();
		entry.insert("moved_sites".to_owned(), moved);
	}
}

fn moved_functions<'a>(
	base: &'a Functions,
	head: &'a Functions,
) -> impl Iterator<Item = (&'static str, Row<'a, Function>)> {
	Costs::default()
		.counts()
		.into_iter()
		.enumerate()
		.flat_map(move |(index, (measure, _, _))| {
			shifted(base, head, |costs| costs.counts()[index].1)
				.into_iter()
				.map(move |row| (measure, row))
		})
}

fn allocations_sampled(counts: &Counts, name: &str) -> bool {
	counts.details.get(name).is_some_and(|details| {
		details
			.iter()
			.any(|measure| measure.name == "alloc_count" && measure.spread.is_some())
	})
}

/// What a row of a table names, among every one either side has.
trait Label: Ord {
	/// Its name in Markdown, escaped for a cell.
	fn label(&self, all: &BTreeSet<&Self>) -> String;
}

impl Label for Function {
	/// Its name in backticks, with its object when another object defines the same name.
	fn label(&self, all: &BTreeSet<&Self>) -> String {
		let ambiguous = all
			.iter()
			.any(|other| other.name == self.name && other.object != self.object);
		let name = if ambiguous {
			format!("{} ({})", self.name, self.object)
		} else {
			self.name.clone()
		};
		format!("`{}`", name.replace('|', "\\|"))
	}
}

impl Label for Site {
	/// Its function, then what it called, each in backticks.
	fn label(&self, _: &BTreeSet<&Self>) -> String {
		format!(
			"`{}` → `{}`",
			self.function.replace('|', "\\|"),
			self.calling.replace('|', "\\|")
		)
	}
}

/// A mover's raw identity and its table label, marked when one side lacks it entirely.
struct Row<'a, K> {
	key: &'a K,
	label: String,
	before: u64,
	after: u64,
	/// The benchmark's total base cost, for the mover's share of it.
	was: u64,
}

impl<K> Row<'_, K> {
	fn delta(&self) -> i128 {
		self.after as i128 - self.before as i128
	}
}

impl<K> std::fmt::Display for Row<'_, K> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(
			f,
			"{} | {} | {} | {:+}",
			self.label,
			self.before,
			self.after,
			self.delta()
		)?;
		if self.was != 0 {
			write!(f, " ({:+.2}%)", self.delta() as f64 / self.was as f64 * 100.0)?;
		}
		write!(f, " |")
	}
}

/// The functions whose self cost moved the way the benchmark's did, base to head, largest first:
/// at least [`LEAST`] and at most [`MOST`], and past the least only until they explain the
/// majority of the benchmark's change. Empty when the benchmark's cost, its functions' added,
/// did not move.
fn shifted<'a, K: Label, V>(
	base: &'a BTreeMap<K, V>,
	head: &'a BTreeMap<K, V>,
	cost: impl Fn(&V) -> u64,
) -> Vec<Row<'a, K>> {
	let (was, now): (u64, u64) = (base.values().map(&cost).sum(), head.values().map(&cost).sum());
	if was == now {
		return Vec::new();
	}
	let names: BTreeSet<&K> = base.keys().chain(head.keys()).collect();
	let value = |functions: &BTreeMap<K, V>, function: &K| functions.get(function).map_or(0, &cost);
	let mut moved: Vec<(&K, u64, u64)> = names
		.iter()
		.map(|&function| (function, value(base, function), value(head, function)))
		// What moved with the benchmark; a function that moved against it only offset some.
		.filter(
			|(_, before, after)| {
				if now > was { after > before } else { after < before }
			},
		)
		.collect();
	moved.sort_by(|a, b| b.2.abs_diff(b.1).cmp(&a.2.abs_diff(a.1)).then(a.0.cmp(b.0)));
	let net = was.abs_diff(now);
	let mut explained = 0;
	let mut shown = Vec::new();
	for (function, before, after) in moved {
		if shown.len() >= MOST || (shown.len() >= LEAST && explained > net / 2) {
			break;
		}
		explained += before.abs_diff(after);
		// A function one side's profile lacks entirely, not merely idle there, may only have gone unseen.
		let kind = match (base.contains_key(function), head.contains_key(function)) {
			(false, _) => " (not in base)",
			(_, false) => " (not in head)",
			_ => "",
		};
		shown.push(Row {
			key: function,
			label: format!("{}{kind}", function.label(&names)),
			was,
			before,
			after,
		});
	}
	shown
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every benchmark the base profiled, in name order.
	fn every(before: &Counts) -> Vec<String> {
		before.functions.keys().cloned().collect()
	}

	/// A benchmark's functions, each its instructions, which cost a quarter as many data reads. A
	/// name `function@object` is in that object, else in `bin`.
	fn functions(costs: &[(&str, u64)]) -> Functions {
		costs
			.iter()
			.map(|(name, ir)| {
				let mut costs = Costs::default();
				costs.0[0] = *ir;
				costs.0[crate::profile::EVENTS.len()] = *ir;
				costs.0[1] = *ir / 4;
				let (name, object) = name.split_once('@').unwrap_or((name, "bin"));
				(
					Function {
						name: name.to_owned(),
						object: object.to_owned(),
					},
					costs,
				)
			})
			.collect()
	}

	fn sides(base: &[(&str, u64)], head: &[(&str, u64)]) -> (Counts, Counts) {
		let counter = |costs: &[(&str, u64)]| Counts {
			fingerprint: String::new(),
			environment: String::new(),
			host: String::new(),
			counts: BTreeMap::new(),
			spread: BTreeMap::new(),
			threaded: BTreeSet::new(),
			self_timed: BTreeSet::new(),
			details: BTreeMap::new(),
			throughput: BTreeMap::new(),
			text: BTreeMap::new(),
			env: BTreeMap::new(),
			files: BTreeMap::new(),
			functions: BTreeMap::from([("bench".to_owned(), functions(costs))]),
			callers: BTreeMap::new(),
			sites: BTreeMap::new(),
			skipped: Default::default(),
			foreign: Default::default(),
		};
		(counter(base), counter(head))
	}

	#[test]
	fn names_the_functions_behind_a_change_largest_first() {
		let (before, after) = sides(
			&[("decode", 1000), ("alloc", 500), ("main", 100), ("gone", 40)],
			&[("decode", 1400), ("alloc", 560), ("main", 100), ("new", 30)],
		);
		let table = table(&before, &after, &every(&before));
		let rows: Vec<&str> = table.lines().filter(|row| row.contains("instructions")).collect();
		// +400 and +60 and +30 and -40 make +450: decode alone is the majority.
		assert_eq!(rows.len(), 3, "{table}");
		assert!(rows[0].contains("`decode` | 1000 | 1400 | +400 (+24.39%)"), "{table}");
		assert!(rows[1].contains("`alloc` | 500 | 560 | +60"), "{table}");
		assert!(rows[2].contains("`new` (not in base) | 0 | 30 | +30"), "{table}");
		assert!(!table.contains("gone"), "{table}");
	}

	#[test]
	fn names_a_removed_function_when_the_benchmark_shrank_and_skips_an_unchanged_measure() {
		let (before, after) = sides(&[("a", 400), ("b", 100)], &[("a", 400)]);
		let table = table(&before, &after, &every(&before));
		assert!(
			table.contains("`b` (not in head) | 100 | 0 | -100 (-20.00%)"),
			"{table}"
		);
		assert!(!table.contains("`a`"), "{table}");
		// Identical sides print nothing.
		let (before, after) = sides(&[("a", 400)], &[("a", 400)]);
		assert_eq!(super::table(&before, &after, &every(&before)), "");
	}

	#[test]
	fn lists_more_than_the_biggest_until_the_majority_is_explained() {
		let spread: Vec<(String, u64)> = (0..8).map(|i| (format!("f{i}"), 100)).collect();
		let head: Vec<(String, u64)> = spread.iter().map(|(name, ir)| (name.clone(), ir + 10)).collect();
		fn as_refs(list: &[(String, u64)]) -> Vec<(&str, u64)> {
			list.iter().map(|(n, v)| (n.as_str(), *v)).collect()
		}
		let (before, after) = sides(&as_refs(&spread), &as_refs(&head));
		// Eight functions grew by the same amount: five show, since three do not make a majority.
		let table = table(&before, &after, &every(&before));
		assert_eq!(
			table.lines().filter(|row| row.contains("| instructions |")).count(),
			5,
			"{table}"
		);
	}

	#[test]
	fn shows_the_object_of_a_name_two_objects_define() {
		let (before, after) = sides(
			&[("decode@liba", 1000), ("decode@libb", 1000), ("main", 10)],
			&[("decode@liba", 1500), ("decode@libb", 950), ("main", 10)],
		);
		let table = table(&before, &after, &every(&before));
		// Merged by name alone, +500 and -50 would read as +450 of one function.
		assert!(table.contains("`decode (liba)` | 1000 | 1500 | +500"), "{table}");
		assert!(!table.contains("libb"), "{table}");
		assert!(!table.contains("`main"), "{table}");
	}

	#[test]
	fn is_empty_for_a_benchmark_one_side_lacks_and_marks_one_counted_more_than_once() {
		let (before, mut after) = sides(&[("a", 400)], &[("a", 500)]);
		after.functions.insert("other".to_owned(), functions(&[("a", 1)]));
		after.spread.insert("bench".to_owned(), (1, 2));
		let table = table(&before, &after, &every(&before));
		assert!(table.contains("| bench (first run) |"), "{table}");
		assert!(!table.contains("| other"), "{table}");
	}

	/// A benchmark's sites, each `function>calling` with its allocations.
	fn located(sites: &[(&str, u64)]) -> crate::sites::Sites {
		sites
			.iter()
			.map(|(site, allocations)| {
				let (function, calling) = site.split_once('>').unwrap();
				let site = Site {
					function: function.to_owned(),
					calling: calling.to_owned(),
				};
				(site, *allocations)
			})
			.collect()
	}

	#[test]
	fn names_the_sites_behind_an_allocation_change_and_marks_a_sampled_one() {
		let (mut before, mut after) = sides(&[("a", 1)], &[("a", 1)]);
		before
			.sites
			.insert("bench".to_owned(), located(&[("a::fill>push", 8), ("a::keep>new", 2)]));
		after.sites.insert(
			"bench".to_owned(),
			located(&[("a::fill>push", 8), ("a::keep>new", 5), ("a::copy>clone", 1)]),
		);
		let table = sites(&before, &after, &every(&before));
		assert!(
			table.contains("| bench | `a::keep` → `new` | 2 | 5 | +3 (+30.00%) |"),
			"{table}"
		);
		assert!(
			table.contains("| bench | `a::copy` → `clone` (not in base) | 0 | 1 | +1 (+10.00%) |"),
			"{table}"
		);
		assert!(!table.contains("a::fill"), "{table}");
		// The sites of a sampled benchmark's are its first run's.
		let mut sampled = crate::Measure::new("alloc_count", 10.0, "allocations");
		sampled.spread = Some((9.0, 11.0));
		after.details.insert("bench".to_owned(), vec![sampled]);
		assert!(sites(&before, &after, &every(&before)).contains("| bench (first run) |"));
		// Unchanged, or found on one side alone, prints nothing.
		assert_eq!(sites(&before, &before, &every(&before)), "");
		after.sites.clear();
		assert_eq!(sites(&before, &after, &every(&before)), "");
	}
}
