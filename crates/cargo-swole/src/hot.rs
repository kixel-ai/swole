//! Each benchmark's hottest functions by self cost, with the callers whose calls reached them, which
//! a standalone run prints and reports, so triaging a suite needs no `swole inspect` of each
//! benchmark. sim ranks the self costs of the Callgrind profiles it already reads by estimated
//! cycles.

use std::cmp::Reverse;
use std::fmt::Write;

use serde_json::{Map, Value, json};

use crate::Counts;
use crate::callgrind::{Call, Callers, Costs, Function, Functions};

/// How many of each benchmark's hottest functions `--report` writes.
const REPORTED: usize = 10;

/// How many of each hot function's callers `--report` writes, the costliest first.
const CALLERS: usize = 3;

/// How many of each benchmark's hottest functions a table shows in a small suite or with
/// `--all-details`; a larger suite's shows each one's hottest alone.
pub const SHOWN: usize = 3;

/// One of a benchmark's hottest functions.
struct Hot<'a> {
	function: &'a Function,
	costs: &'a Costs,
	/// Its share of the benchmark's estimated cycles.
	share: f64,
	/// Its costliest callers, by their calls' inclusive estimated cycles.
	callers: Vec<(&'a Function, &'a Call)>,
}

/// The `most` of `functions` with the most self estimated cycles, ties by name, each with its
/// costliest `callers`.
fn hottest<'a>(functions: &'a Functions, callers: Option<&'a Callers>, most: usize) -> Vec<Hot<'a>> {
	// Self costs partition the run's, so their sum is its total.
	let total: u64 = functions.values().map(Costs::cycles).sum();
	// Round each share down to an exact binary fraction so the reported shares sum to at most one.
	const SHARE_SCALE: u128 = 1 << 32;
	let mut ranked: Vec<(&Function, &Costs)> = functions.iter().filter(|(_, costs)| costs.cycles() > 0).collect();
	ranked.sort_by_key(|&(function, costs)| (Reverse(costs.cycles()), function));
	ranked.truncate(most);
	ranked
		.into_iter()
		.map(|(function, costs)| {
			let mut by: Vec<(&Function, &Call)> = callers
				.and_then(|callers| callers.get(function))
				.into_iter()
				.flatten()
				.collect();
			by.sort_by_key(|&(caller, call)| (Reverse(call.costs.cycles()), Reverse(call.count), caller));
			by.truncate(CALLERS);
			Hot {
				function,
				costs,
				share: (u128::from(costs.cycles()) * SHARE_SCALE / u128::from(total)) as f64 / SHARE_SCALE as f64,
				callers: by,
			}
		})
		.collect()
}

/// `name`'s hottest functions as `--report` writes them, when sim profiled it: each one's self
/// count of every measure, its share of the benchmark's estimated cycles, and its costliest direct
/// callers, each with how many calls it made and their inclusive cost.
pub fn report(counts: &Counts, name: &str) -> Option<Value> {
	let functions = counts.functions.get(name)?;
	let hot = hottest(functions, counts.callers.get(name), REPORTED);
	Some(
		hot.into_iter()
			.map(|hot| {
				let own: Map<String, Value> = hot
					.costs
					.counts()
					.into_iter()
					.map(|(measure, count, _)| (measure.to_owned(), count.into()))
					.collect();
				let callers: Vec<Value> = hot
					.callers
					.iter()
					.map(|(caller, call)| {
						json!({
							"function": caller.name,
							"object": caller.object,
							"calls": call.count,
							"inclusive": {
								"instructions": call.costs.ir(),
								crate::callgrind::ESTIMATED: call.costs.cycles(),
							},
						})
					})
					.collect();
				json!({
					"function": hot.function.name,
					"object": hot.function.object,
					"share": hot.share,
					"self": own,
					"callers": callers,
				})
			})
			.collect(),
	)
}

/// Each sim-profiled benchmark's hottest functions by self estimated cycles, each with its
/// costliest caller, as [`triage`] tables them. A benchmark counted more than once is marked,
/// since its functions' costs are its first run's.
pub fn table(counts: &Counts, all: bool) -> String {
	let benchmarks: Vec<(String, Vec<Line>)> = counts
		.functions
		.iter()
		.map(|(name, functions)| {
			let shown = if counts.spread.contains_key(name) {
				format!("{name} (first run)")
			} else {
				name.clone()
			};
			let lines = hottest(functions, counts.callers.get(name), SHOWN)
				.into_iter()
				.map(|hot| Line {
					function: hot.function.name.clone(),
					object: hot.function.object.clone(),
					cost: hot.costs.cycles().to_string(),
					share: hot.share,
					caller: hot.callers.first().map(|(caller, call)| {
						let calls = if call.count == 1 { "call" } else { "calls" };
						format!("{} ({} {calls})", caller.name, call.count)
					}),
				})
				.collect();
			(shown, lines)
		})
		.collect();
	triage(
		&format!(
			"Hottest functions by self estimated cycles, each with the direct caller whose calls cost most; --report \
			 writes up to {REPORTED} of each benchmark's, with up to {CALLERS} callers each:"
		),
		"self estimated cycles",
		&benchmarks,
		counts.counts.len(),
		all,
	)
}

/// One hot function as [`triage`] shows it.
pub struct Line {
	pub function: String,
	pub object: String,
	/// Its self cost, as the cost column shows it.
	pub cost: String,
	/// Its share of the benchmark's cost.
	pub share: f64,
	/// Its costliest caller, as shown.
	pub caller: Option<String>,
}

/// Each benchmark's hottest functions, `benchmarks` holding them hottest first, as a Markdown
/// table under `heading` whose cost column `cost` names: up to [`SHOWN`] of each in a `suite` of
/// at most [`crate::metrics::SMALL`] benchmarks or with `all`, else each one's hottest alone, so a
/// large suite takes a line a benchmark. Empty when none has any.
pub fn triage(heading: &str, cost: &str, benchmarks: &[(String, Vec<Line>)], suite: usize, all: bool) -> String {
	let each = if all || suite <= crate::metrics::SMALL {
		SHOWN
	} else {
		1
	};
	let mut rows = String::new();
	let mut left_out = false;
	for (name, lines) in benchmarks {
		left_out |= lines.len() > each;
		for line in lines.iter().take(each) {
			// A `|` in a name would split its cell.
			writeln!(
				rows,
				"| {} | {} | {} | {} ({:.2}%) | {} |",
				name.replace('|', "\\|"),
				line.function.replace('|', "\\|"),
				line.object.replace('|', "\\|"),
				line.cost,
				line.share * 100.0,
				line.caller.as_deref().unwrap_or("-").replace('|', "\\|"),
			)
			.expect("a String takes every write");
		}
	}
	if rows.is_empty() {
		return rows;
	}
	let mut out = format!(
		"\n{heading}\n\n| benchmark | function | object | {cost} (share) | top caller |\n|---|---|---|---:|---|\n{rows}"
	);
	if left_out && each == 1 {
		writeln!(
			out,
			"\nEach benchmark's hottest function alone shows: --all-details prints up to {SHOWN}."
		)
		.expect("a String takes every write");
	}
	out
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use super::*;

	fn function(name: &str) -> Function {
		Function {
			name: name.to_owned(),
			object: if name == "memcpy" { "libc.so.6" } else { "bench" }.to_owned(),
		}
	}

	/// Costs of `ir` instructions and `misses` first-level read misses, ten estimated cycles each.
	fn costs(ir: u64, misses: u64) -> Costs {
		let mut costs = Costs::default();
		costs.0[0] = ir;
		costs.0[4] = misses;
		costs
	}

	/// sim's counts of the benchmarks `names`, each with `main`, `helper`, and `memcpy` running,
	/// `memcpy` the hottest by estimated cycles though not by instructions.
	fn counts(names: &[&str]) -> Counts {
		let functions = Functions::from([
			(function("main"), costs(500, 0)),
			(function("helper"), costs(200, 20)),
			(function("memcpy"), costs(100, 60)),
			(function("idle"), costs(0, 0)),
		]);
		let call = |count: u64, ir: u64, misses: u64| Call {
			count,
			costs: costs(ir, misses),
		};
		let callers = Callers::from([
			(
				function("memcpy"),
				BTreeMap::from([
					(function("main"), call(1, 40, 20)),
					(function("helper"), call(9, 60, 40)),
				]),
			),
			(
				function("helper"),
				BTreeMap::from([(function("main"), call(1, 300, 50))]),
			),
		]);
		let mut counts = crate::Counts::none(&crate::Counter {
			kind: crate::CounterKind::Sim(Box::new(crate::Fingerprint::fixture())),
			fingerprint: String::new(),
			host: String::new(),
		});
		for name in names {
			counts.counts.insert((*name).to_owned(), 800);
			counts.functions.insert((*name).to_owned(), functions.clone());
			counts.callers.insert((*name).to_owned(), callers.clone());
		}
		counts
	}

	#[test]
	fn reports_each_hot_functions_self_cost_share_and_costliest_callers() {
		let counts = counts(&["a"]);
		let report = report(&counts, "a").unwrap();
		// 1600 estimated cycles in all: memcpy's 700, then main's 500 and helper's 400.
		let ranked: Vec<(&str, &Value)> = report
			.as_array()
			.unwrap()
			.iter()
			.map(|hot| (hot["function"].as_str().unwrap(), &hot["share"]))
			.collect();
		assert_eq!(
			ranked,
			[
				("memcpy", &json!(0.4375)),
				("main", &json!(0.3125)),
				("helper", &json!(0.25))
			]
		);
		let memcpy = &report[0];
		assert_eq!(memcpy["object"], "libc.so.6");
		assert_eq!(memcpy["self"]["instructions"], 100);
		assert_eq!(memcpy["self"][crate::callgrind::ESTIMATED], 700);
		assert_eq!(memcpy["self"]["D1 read misses"], 60);
		assert_eq!(
			memcpy["self"].as_object().unwrap().len(),
			crate::callgrind::EVENTS.len() + 1
		);
		assert_eq!(
			memcpy["callers"],
			json!([
				{ "function": "helper", "object": "bench", "calls": 9, "inclusive": { "instructions": 60, "estimated cycles": 460 } },
				{ "function": "main", "object": "bench", "calls": 1, "inclusive": { "instructions": 40, "estimated cycles": 240 } },
			])
		);
		assert_eq!(report[1]["callers"], json!([]));
		// quick profiles no function.
		assert_eq!(super::report(&counts, "b"), None);
	}

	#[test]
	fn reported_function_shares_do_not_exceed_the_whole_run() {
		let mut counts = counts(&["a"]);
		counts.functions.insert(
			"a".to_owned(),
			Functions::from([
				(function("first"), costs(697_878, 0)),
				(function("second"), costs(240_668, 0)),
				(function("third"), costs(36_117, 0)),
				(function("fourth"), costs(25_337, 0)),
			]),
		);
		let report = report(&counts, "a").unwrap();
		let sum: f64 = report
			.as_array()
			.unwrap()
			.iter()
			.map(|row| row["share"].as_f64().unwrap())
			.sum();
		assert!(sum <= 1.0, "{sum}: {report}");
	}

	#[test]
	fn tables_a_few_of_each_benchmark_and_only_the_hottest_of_a_large_suite() {
		let small = table(&counts(&["a"]), false);
		assert_eq!(
			small,
			"\nHottest functions by self estimated cycles, each with the direct caller whose calls cost most; --report \
			 writes up to 10 of each benchmark's, with up to 3 callers each:\n\n\
			 | benchmark | function | object | self estimated cycles (share) | top caller |\n|---|---|---|---:|---|\n\
			 | a | memcpy | libc.so.6 | 700 (43.75%) | helper (9 calls) |\n\
			 | a | main | bench | 500 (31.25%) | - |\n\
			 | a | helper | bench | 400 (25.00%) | main (1 call) |\n"
		);
		let names: Vec<String> = (0..11).map(|i| format!("b{i:02}")).collect();
		let names: Vec<&str> = names.iter().map(String::as_str).collect();
		let mut large = counts(&names);
		large.spread.insert("b00".to_owned(), (1, 2));
		let shown = table(&large, false);
		assert_eq!(
			shown
				.lines()
				.filter(|line| line.starts_with("| b0") || line.starts_with("| b1"))
				.count(),
			11,
			"{shown}"
		);
		assert!(shown.contains("| b00 (first run) | memcpy |"), "{shown}");
		assert!(shown.ends_with("\nEach benchmark's hottest function alone shows: --all-details prints up to 3.\n"));
		let all = table(&large, true);
		assert_eq!(
			all.lines()
				.filter(|line| line.starts_with("| b0") || line.starts_with("| b1"))
				.count(),
			33,
			"{all}"
		);
		assert!(!all.contains("alone shows"), "{all}");
		assert_eq!(table(&counts(&[]), false), "");
		// A suite is large by every benchmark it counted, profiled or not.
		let mut few = counts(&["a"]);
		few.counts.extend((0..10).map(|i| (format!("unprofiled{i}"), 1)));
		assert_eq!(
			table(&few, false)
				.lines()
				.filter(|line| line.starts_with("| a |"))
				.count(),
			1
		);
	}
}
