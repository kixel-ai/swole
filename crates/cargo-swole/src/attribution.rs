//! Where a benchmark's change happened: the functions whose own cost moved most, from the
//! per-function costs of the Callgrind profiles sim already reads, and the sites whose
//! allocations moved its allocations most.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde_json::{Map, Value, json};

use crate::Counts;
use crate::callgrind::{Costs, Function, Functions};
use crate::sites::{Site, Sites};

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
		let measures = Costs::default().counts().map(|(measure, _, _)| measure);
		for (index, measure) in measures.into_iter().enumerate() {
			let (base, head) = (function_costs(base, index), function_costs(head, index));
			let was: u64 = base.values().sum();
			for Row {
				function,
				before,
				after,
			} in shifted(&base, &head)
			{
				if out.is_empty() {
					out.push_str(
						"\nFunctions behind each change, by self cost, up to five for each measure:\n\n\
						 | benchmark | measure | function | base | head | change (of benchmark) |\n\
						 |---|---|---|---:|---:|---:|\n",
					);
				}
				let change = after as i128 - before as i128;
				// A measure the base never had has no share to speak of.
				let share = if was == 0 {
					String::new()
				} else {
					format!(" ({:+.2}%)", change as f64 / was as f64 * 100.0)
				};
				writeln!(
					out,
					"| {shown} | {measure} | {function} | {before} | {after} | {change:+}{share} |"
				)
				.expect("a String takes every write");
			}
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
		let (Some((base, base_sampled)), Some((head, head_sampled))) =
			(comparison_sites(before, name), comparison_sites(after, name))
		else {
			continue;
		};
		let shown = name.replace('|', "\\|");
		let shown = if base_sampled || head_sampled {
			format!("{shown} (first run)")
		} else {
			shown
		};
		let was: u64 = base.values().sum();
		for Row {
			function,
			before,
			after,
		} in shifted(base, head)
		{
			if out.is_empty() {
				out.push_str(
					"\nSites behind each allocation change, each the first function on the allocation's stack in the \
					 workspace's own crates, else outside the allocator and Rust's standard library, and what it \
					 called, up to five for each benchmark. Sampled rows show first-run allocation calls:\n\n\
					 | benchmark | site | base | head | change (of benchmark) |\n\
					 |---|---|---:|---:|---:|\n",
				);
			}
			let change = after as i128 - before as i128;
			let share = if was == 0 {
				String::new()
			} else {
				format!(" ({:+.2}%)", change as f64 / was as f64 * 100.0)
			};
			writeln!(out, "| {shown} | {function} | {before} | {after} | {change:+}{share} |")
				.expect("a String takes every write");
		}
	}
	out
}

/// The same changes as the tables, with their function and site identities as fields.
pub fn report(before: &Counts, after: &Counts, name: &str) -> Value {
	let mut report = Map::new();
	if let (Some(base), Some(head)) = (before.functions.get(name), after.functions.get(name)) {
		let mut rows = Vec::new();
		for (index, (measure, _, _)) in Costs::default().counts().into_iter().enumerate() {
			let (base, head) = (function_costs(base, index), function_costs(head, index));
			rows.extend(changes(&base, &head, |function, _, _, _| {
				json!({
					"measure": measure,
					"function": function.name,
					"object": function.object,
					"base": base.get(function),
					"head": head.get(function),
				})
			}));
		}
		report.insert(
			"functions".to_owned(),
			json!({
				"sampled": before.spread.contains_key(name) || after.spread.contains_key(name),
				"changes": rows,
			}),
		);
	}
	if let (Some((base, base_sampled)), Some((head, head_sampled))) =
		(comparison_sites(before, name), comparison_sites(after, name))
	{
		let rows = changes(base, head, |site, _, _, _| {
			json!({
				"function": site.function,
				"calling": site.calling,
				"base": base.get(site),
				"head": head.get(site),
			})
		});
		report.insert(
			"alloc_sites".to_owned(),
			json!({
				"sampled": base_sampled || head_sampled,
				"changes": rows,
			}),
		);
	}
	Value::Object(report)
}

fn function_costs(functions: &Functions, index: usize) -> BTreeMap<Function, u64> {
	functions
		.iter()
		.map(|(function, costs)| (function.clone(), costs.counts()[index].1))
		.collect()
}

/// The sites to compare: an exact partition, else a sampled call's first-run candidates.
fn comparison_sites<'a>(counts: &'a Counts, name: &str) -> Option<(&'a Sites, bool)> {
	if let Some(sites) = counts.sites.get(name) {
		return Some((sites, false));
	}
	counts
		.unmatched_sites
		.get(name)
		.filter(|unmatched| unmatched.sampled)
		.map(|unmatched| (&unmatched.sites, true))
}

/// What a row of a table names, among every one either side has.
pub trait Label: Ord {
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

/// A cost a function's row reports: sim's exact counts, or bench's sampled cycles a call.
pub trait Cost: Copy + PartialOrd + std::iter::Sum + std::ops::Add<Output = Self> {
	/// How far apart `self` and `other` are.
	fn gap(self, other: Self) -> Self;
}

impl Cost for u64 {
	fn gap(self, other: Self) -> Self {
		self.abs_diff(other)
	}
}

impl Cost for f64 {
	fn gap(self, other: Self) -> Self {
		(self - other).abs()
	}
}

/// A function or site behind a benchmark's change, as its table row names it, with its base and
/// head cost.
#[derive(Debug, PartialEq)]
pub struct Row<C> {
	/// Its [`Label`], marked when one side lacks it entirely.
	pub function: String,
	pub before: C,
	pub after: C,
}

/// The functions whose self cost moved the way the benchmark's did, base to head, largest first:
/// at least [`LEAST`] and at most [`MOST`], and past the least only until they explain the
/// majority of the benchmark's change. Empty when the benchmark's cost, its functions' added,
/// did not move.
pub fn shifted<K: Label, C: Cost>(base: &BTreeMap<K, C>, head: &BTreeMap<K, C>) -> Vec<Row<C>> {
	changes(base, head, |function, names, before, after| {
		// A function one side's profile lacks entirely, not merely idle there, may only have gone unseen.
		let kind = match (base.contains_key(function), head.contains_key(function)) {
			(false, _) => " (not in base)",
			(_, false) => " (not in head)",
			_ => "",
		};
		Row {
			function: format!("{}{kind}", function.label(names)),
			before,
			after,
		}
	})
}

fn changes<K: Ord, C: Cost, R>(
	base: &BTreeMap<K, C>,
	head: &BTreeMap<K, C>,
	mut row: impl FnMut(&K, &BTreeSet<&K>, C, C) -> R,
) -> Vec<R> {
	let (was, now): (C, C) = (base.values().copied().sum(), head.values().copied().sum());
	let names: BTreeSet<&K> = base.keys().chain(head.keys()).collect();
	let zero = was.gap(was);
	let value = |functions: &BTreeMap<K, C>, function: &K| functions.get(function).copied().unwrap_or(zero);
	let mut moved: Vec<(&K, C, C)> = names
		.iter()
		.map(|&function| (function, value(base, function), value(head, function)))
		// What moved with the benchmark; a function that moved against it only offset some.
		.filter(|(_, before, after)| {
			if now > was {
				after > before
			} else {
				now < was && after < before
			}
		})
		.collect();
	moved.sort_by(|a, b| {
		b.2.gap(b.1)
			.partial_cmp(&a.2.gap(a.1))
			.expect("costs are finite")
			.then(a.0.cmp(b.0))
	});
	let net = was.gap(now);
	let mut explained = zero;
	let mut shown = Vec::new();
	for (function, before, after) in moved {
		if shown.len() >= MOST || (shown.len() >= LEAST && explained + explained > net) {
			break;
		}
		explained = explained + before.gap(after);
		shown.push(row(function, &names, before, after));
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
			reused: BTreeSet::new(),
			details: BTreeMap::new(),
			throughput: BTreeMap::new(),
			text: BTreeMap::new(),
			env: BTreeMap::new(),
			files: BTreeMap::new(),
			functions: BTreeMap::from([("bench".to_owned(), functions(costs))]),
			sites: BTreeMap::new(),
			unmatched_sites: BTreeMap::new(),
			alloc_profiles: BTreeMap::new(),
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
		let sampled = crate::sites::Unmatched {
			sites: after.sites.remove("bench").unwrap(),
			callgrind_calls: 14,
			alloc_count: 10,
			sampled: true,
		};
		after.unmatched_sites.insert("bench".to_owned(), sampled);
		let table = sites(&before, &after, &every(&before));
		assert!(
			table.contains("| bench (first run) | `a::keep` → `new` | 2 | 5 |"),
			"{table}"
		);
		// Bisect's report compares the same sites and marks them sampled.
		let json = report(&before, &after, "bench");
		assert_eq!(json["alloc_sites"]["sampled"], true, "{json}");
		assert!(
			json["alloc_sites"]["changes"]
				.as_array()
				.unwrap()
				.iter()
				.any(|row| row["function"] == "a::keep" && row["base"] == 2 && row["head"] == 5),
			"{json}"
		);
		// Unchanged, or failed to reconcile on either side, prints nothing.
		assert_eq!(sites(&before, &before, &every(&before)), "");
		after.unmatched_sites.get_mut("bench").unwrap().sampled = false;
		assert_eq!(sites(&before, &after, &every(&before)), "");
		assert!(report(&before, &after, "bench").get("alloc_sites").is_none());
	}
}
