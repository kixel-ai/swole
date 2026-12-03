//! Counts a benchmark records itself with `swole::Counter`, which the harness prints a line each
//! and swole carries beside its own measures, in the unit [`UNIT`].

use std::collections::BTreeMap;

use crate::Measure;
use crate::bench::{ALPHA, Estimate};
use crate::metrics::{Paired, Throughput, WHOLE_LIMIT};

/// The unit of a recorded count, which no measure of swole's own takes.
pub const UNIT: &str = "count";

/// What a harness target prints before a recorded value, the counter's name, and the benchmark's.
pub const RECORDED: &str = "swole recorded ";

/// The names a counter could take of measures swole reports in some mode, or outside a benchmark's
/// measures, such as bench's time and the report's allocation churn, so a name one mode takes
/// fails in all of them: every other measure's name holds a character no counter's may.
const RESERVED: [&str; 4] = ["instructions", "time", "throughput", "alloc_churn"];

/// The value, counter, and benchmark a `swole recorded ` line holds after its prefix.
pub fn record(rest: &str) -> Result<(u64, &str, &str), String> {
	let malformed = || format!("a harness target printed {RECORDED}{rest}, which no harness prints");
	let mut fields = rest.splitn(3, ' ');
	let (Some(value), Some(counter), Some(name)) = (fields.next(), fields.next(), fields.next()) else {
		return Err(malformed());
	};
	let value = value.parse().map_err(|_| malformed())?;
	let named = !counter.is_empty() && counter.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
	if !named || name.is_empty() {
		return Err(malformed());
	}
	// Here as well as in `distinct`, so bench fails before it times a benchmark it would refuse.
	if reserved(counter) {
		return Err(taken(name, counter));
	}
	Ok((value, counter, name))
}

/// Whether `counter` is a name a measure of swole's takes in some mode.
fn reserved(counter: &str) -> bool {
	RESERVED.contains(&counter) || crate::heap::MEASURES.iter().any(|(name, _)| *name == counter)
}

/// Why the benchmark `name`'s counter `counter` fails.
fn taken(name: &str, counter: &str) -> String {
	format!("{name}: its swole::Counter {counter} takes the name of a measure swole reports: rename it")
}

/// Each benchmark's recorded counts as a counted harness target's `stdout` prints them, one
/// window's each, failing if a counter cannot be reported exactly or appears twice for a benchmark.
pub fn parse(stdout: &str) -> Result<BTreeMap<String, Vec<Measure>>, String> {
	let mut recorded: BTreeMap<String, Vec<Measure>> = BTreeMap::new();
	for rest in stdout.lines().filter_map(|line| line.strip_prefix(RECORDED)) {
		let (value, counter, name) = record(rest)?;
		if value >= WHOLE_LIMIT {
			return Err(format!(
				"{name}: its swole::Counter {counter} recorded {value}, but exact counts must be below {WHOLE_LIMIT}"
			));
		}
		let measures = recorded.entry(name.to_owned()).or_default();
		if measures.iter().any(|measure| measure.name == counter) {
			return Err(format!("{name} recorded its counter {counter} twice"));
		}
		measures.push(Measure::new(counter, value as f64, UNIT));
	}
	Ok(recorded)
}

/// One count of a benchmark from each of `runs`, processes counting the same call: each counter's
/// value, a run that lacks it read as zero, since a counter registers at its first add; exact
/// when every run agrees, else their median with their least and most.
pub fn runs(runs: &[Vec<Measure>]) -> Vec<Measure> {
	let mut names: Vec<&str> = runs.iter().flatten().map(|measure| measure.name.as_str()).collect();
	names.sort_unstable();
	names.dedup();
	names
		.into_iter()
		.map(|name| {
			let mut values: Vec<f64> = runs
				.iter()
				.map(|run| run.iter().find(|measure| measure.name == name).map_or(0.0, |m| m.value))
				.collect();
			values.sort_by(f64::total_cmp);
			let (least, most) = (values[0], values[values.len() - 1]);
			Measure {
				spread: (least != most).then_some((least, most)),
				..Measure::new(name, values[values.len() / 2], UNIT)
			}
		})
		.collect()
}

/// Fails on a counter of `name`'s that takes the name of another of its measures, or of one swole
/// reports elsewhere, so its series never merges with swole's own.
pub fn distinct(name: &str, measures: &[Measure]) -> Result<(), String> {
	for (i, measure) in measures.iter().enumerate() {
		if measure.unit != UNIT {
			continue;
		}
		let taken_here = reserved(&measure.name)
			|| measures
				.iter()
				.enumerate()
				.any(|(j, other)| i != j && other.name == measure.name);
		if taken_here {
			return Err(taken(name, &measure.name));
		}
	}
	Ok(())
}

/// The recorded counts among `measures`, each by the name `metrics.json` gives it under
/// `fingerprint`.
pub fn series<'a>(measures: &'a [Measure], fingerprint: &str) -> Vec<(String, &'a Measure)> {
	measures
		.iter()
		.filter(|measure| measure.unit == UNIT)
		.map(|measure| (format!("{} ({fingerprint})", measure.name), measure))
		.collect()
}

/// What one timed sample recorded: each counter's total over its calls.
pub type Totals = Vec<(String, u64)>;

/// Each counter's value a call in each of `samples`, each sample's total over its `iterations`, a
/// sample that lacks it read as zero.
fn per_call<'a>(samples: impl Iterator<Item = &'a Totals> + Clone, iterations: u64) -> BTreeMap<&'a str, Vec<f64>> {
	let mut names: Vec<&str> = samples.clone().flatten().map(|(name, _)| name.as_str()).collect();
	names.sort_unstable();
	names.dedup();
	names
		.into_iter()
		.map(|name| {
			let values = samples
				.clone()
				.map(|totals| {
					let total = totals.iter().find(|(of, _)| of == name).map_or(0, |&(_, total)| total);
					total as f64 / iterations as f64
				})
				.collect();
			(name, values)
		})
		.collect()
}

/// One side's recorded counts a call over its timed `samples`, each the median of the samples
/// with its interval at [`ALPHA`], since native counts can move.
pub fn side<'a>(samples: impl Iterator<Item = &'a Totals> + Clone, iterations: u64) -> Vec<Measure> {
	per_call(samples, iterations)
		.into_iter()
		.map(|(name, values)| {
			let estimate = Estimate::median(values, ALPHA);
			Measure {
				spread: Some((estimate.lower, estimate.upper)),
				..Measure::new(name, estimate.value, UNIT)
			}
		})
		.collect()
}

/// The change of each counter both sides recorded over `pairs`, the base's first, as times pair,
/// and, when each side's `throughput` declares the same unit, of its share of a byte or an item:
/// the median of each pair's head over base with its interval at [`ALPHA`], or, where a base sample counted
/// none, the change of the sides' medians, marked within or beyond their intervals.
pub fn paired(
	pairs: &[(&Totals, &Totals)],
	iterations: u64,
	throughput: [Option<Throughput>; 2],
) -> BTreeMap<String, Paired> {
	let base = per_call(pairs.iter().map(|(base, _)| *base), iterations);
	let head = per_call(pairs.iter().map(|(_, head)| *head), iterations);
	// What each side's call processes, when both count the same unit, as its derived rows name it.
	let per = match throughput {
		[Some(Throughput::Bytes(b)), Some(Throughput::Bytes(h))] => Some(("byte", b, h)),
		[Some(Throughput::Items(b)), Some(Throughput::Items(h))] => Some(("item", b, h)),
		_ => None,
	};
	let mut changes = BTreeMap::new();
	for (name, base) in base {
		let Some(head) = head.get(name) else { continue };
		changes.insert(name.to_owned(), change(&base, head));
		if let Some((per, b, h)) = per {
			let shares =
				|values: &[f64], amount: u64| -> Vec<f64> { values.iter().map(|v| v / amount as f64).collect() };
			changes.insert(format!("{name}/{per}"), change(&shares(&base, b), &shares(head, h)));
		}
	}
	changes
}

/// The paired change from `base` to `head`, a value each pair, as [`paired`] gives it.
fn change(base: &[f64], head: &[f64]) -> Paired {
	if base.iter().all(|&b| b > 0.0) {
		// In logs, so a pair twice as many weighs as one half as many.
		let ratios = base.iter().zip(head).map(|(b, h)| (h / b).ln()).collect();
		let ratio = Estimate::median(ratios, ALPHA).map(f64::exp);
		let percent = |ratio: f64| format!("{:+.2}%", (ratio - 1.0) * 100.0);
		return Paired {
			change: format!(
				"{} ({} to {})",
				percent(ratio.value),
				percent(ratio.lower),
				percent(ratio.upper)
			),
			held: ratio.lower <= 1.0 && 1.0 <= ratio.upper,
		};
	}
	// A ratio of none has no value, so the sides' medians compare, each within its interval.
	let (base, head) = (
		Estimate::median(base.to_vec(), ALPHA),
		Estimate::median(head.to_vec(), ALPHA),
	);
	let (b, h) = ((base.lower, base.upper), (head.lower, head.upper));
	Paired {
		change: crate::metrics::change((base.value, Some(b)), (head.value, Some(h))),
		held: crate::metrics::overlap(b, h),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_each_benchmarks_counters() {
		let out = "noise\nswole recorded 3 turns a b\nswole recorded 0 passes a b\nswole recorded 7 turns c\n";
		let recorded = parse(out).unwrap();
		assert_eq!(
			recorded["a b"],
			[Measure::new("turns", 3.0, UNIT), Measure::new("passes", 0.0, UNIT)]
		);
		assert_eq!(recorded["c"], [Measure::new("turns", 7.0, UNIT)]);
		assert!(
			parse("swole recorded 1 turns a\nswole recorded 2 turns a\n")
				.unwrap_err()
				.contains("twice")
		);
		for bad in ["x turns a", "1 Turns a", "1 turns", "1  a", "-1 turns a"] {
			assert!(parse(&format!("{RECORDED}{bad}\n")).is_err(), "{bad}");
		}
	}

	#[test]
	fn refuses_recorded_counts_outside_exact_range() {
		let limit = WHOLE_LIMIT;
		let recorded = parse(&format!("{RECORDED}{} turns a\n", limit - 1)).unwrap();
		assert_eq!(recorded["a"][0].value as u64, limit - 1);
		for value in [limit, (1u64 << 53) + 1, u64::MAX] {
			let err = parse(&format!("{RECORDED}{value} turns a\n")).unwrap_err();
			assert!(err.contains(&format!("swole::Counter turns recorded {value}")), "{err}");
		}
	}

	#[test]
	fn runs_read_a_missing_counter_as_zero_and_disagree_as_a_spread() {
		let run = |values: &[(&str, f64)]| -> Vec<Measure> {
			values
				.iter()
				.map(|&(name, value)| Measure::new(name, value, UNIT))
				.collect()
		};
		let measures = runs(&[
			run(&[("a", 2.0), ("b", 5.0)]),
			run(&[("a", 2.0)]),
			run(&[("a", 2.0), ("b", 4.0)]),
		]);
		assert_eq!(measures[0], Measure::new("a", 2.0, UNIT));
		assert_eq!(
			measures[1],
			Measure {
				spread: Some((0.0, 5.0)),
				..Measure::new("b", 4.0, UNIT)
			}
		);
	}

	#[test]
	fn a_counter_takes_no_name_swole_reports() {
		let ours = Measure::new("instructions", 1.0, "instructions");
		assert!(distinct("a", &[ours.clone(), Measure::new("turns", 1.0, UNIT)]).is_ok());
		let err = distinct("a", &[ours, Measure::new("instructions", 1.0, UNIT)]).unwrap_err();
		assert!(err.contains("swole::Counter instructions"), "{err}");
		// Taken in another mode, or outside the measures, though not among these.
		for name in ["time", "instructions", "alloc_count", "alloc_churn"] {
			assert!(distinct("a", &[Measure::new(name, 1.0, UNIT)]).is_err(), "{name}");
			// Refused as its line is read, before any measure is taken beside it.
			let err = parse(&format!("{RECORDED}1 {name} a\n")).unwrap_err();
			assert!(err.contains(&format!("swole::Counter {name} takes")), "{err}");
		}
	}

	#[test]
	fn pairs_each_counter_both_sides_recorded() {
		let totals = |values: &[(&str, u64)]| -> Totals {
			values.iter().map(|&(name, value)| (name.to_owned(), value)).collect()
		};
		// Ten pairs of two calls each: `turns` doubles in every pair, `steady` holds, `rare` counts
		// none in some base samples, and `new` is the head's alone.
		let base: Vec<Totals> = (0..10)
			.map(|i| totals(&[("turns", 10), ("steady", 4), ("rare", if i % 2 == 0 { 0 } else { 4 })]))
			.collect();
		let head: Vec<Totals> = (0..10)
			.map(|_| totals(&[("turns", 20), ("steady", 4), ("rare", 4), ("new", 2)]))
			.collect();
		let pairs: Vec<(&Totals, &Totals)> = base.iter().zip(&head).collect();
		let changes = paired(&pairs, 2, [Some(Throughput::Items(2)), Some(Throughput::Items(4))]);
		assert_eq!(changes["turns"].change, "+100.00% (+100.00% to +100.00%)");
		assert!(!changes["turns"].held);
		assert!(changes["steady"].held);
		// Medians of 1 per call on the base and 2 on the head, marked against their intervals; the
		// base's holds zero, so the change is absolute.
		assert_eq!(changes["rare"].change, "~+1 (+0 to +2) (within spread)");
		assert!(changes["rare"].held);
		// A share of an item pairs too: twice the turns over twice the items held.
		assert_eq!(changes["turns/item"].change, "+0.00% (+0.00% to +0.00%)");
		assert!(changes["turns/item"].held);
		assert!(!changes.contains_key("new"));

		let measures = side(head.iter(), 2);
		assert_eq!(
			measures.iter().find(|m| m.name == "turns").unwrap(),
			&Measure {
				spread: Some((10.0, 10.0)),
				..Measure::new("turns", 10.0, UNIT)
			}
		);
		// A sample that lacks a counter counts it as zero.
		let mixed = [totals(&[("late", 4)]), totals(&[])];
		let mixed: Vec<Totals> = (0..10).map(|i| mixed[i % 2].clone()).collect();
		let late = side(mixed.iter(), 1);
		assert_eq!(late[0].value, 2.0);
		assert_eq!(late[0].spread, Some((0.0, 4.0)));
	}
}
