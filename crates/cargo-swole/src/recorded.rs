//! Measures a benchmark records with `swole::Counter` or `swole::Peak`.

use std::collections::BTreeMap;

use crate::Measure;
use crate::bench::{ALPHA, Estimate};
use crate::metrics::{Paired, Throughput, WHOLE_LIMIT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregation {
	Sum,
	Max,
}

impl Aggregation {
	fn kind(self) -> &'static str {
		match self {
			Self::Sum => "swole::Counter",
			Self::Max => "swole::Peak",
		}
	}
}

impl std::fmt::Display for Aggregation {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Sum => "sum",
			Self::Max => "max",
		})
	}
}

/// The raw counter value. The timing pass alone knows how many iterations contributed.
#[derive(Debug, PartialEq)]
pub(crate) struct Reading<'a> {
	pub aggregation: Aggregation,
	pub unit: &'static str,
	pub value: u64,
	pub counter: &'a str,
}

/// Names a counter could take of measures reported in other passes or modes. Heap names come
/// from the pass itself. The protocol also reserves `peak_bytes` beside `peak_live_bytes`.
const RESERVED: [&str; 5] = ["instructions", "time", "throughput", "alloc_churn", "peak_bytes"];

impl Reading<'_> {
	/// A counted call (`None`) or a timed sample of `iterations` calls. Normalize only sums here,
	/// so paired changes and each side's estimates use exactly the same observations.
	pub fn measure(self, name: &str, iterations: Option<u64>) -> Result<Measure, String> {
		let Self {
			aggregation,
			unit,
			value,
			counter,
		} = self;
		if reserved(counter) {
			return Err(taken(name, counter, aggregation));
		}
		let value = match iterations {
			None if value >= WHOLE_LIMIT => {
				return Err(format!(
					"{name}: its {} {counter} recorded {value}, but exact counts must be below {WHOLE_LIMIT}",
					aggregation.kind()
				));
			}
			Some(n) if aggregation == Aggregation::Sum => value as f64 / n as f64,
			_ => value as f64,
		};
		Ok(Measure {
			recorded: Some(aggregation),
			..Measure::new(counter, value, unit)
		})
	}
}

/// Whether `counter` is a name a measure of swole's takes in some mode.
fn reserved(counter: &str) -> bool {
	RESERVED.contains(&counter) || crate::heap::MEASURES.iter().any(|(name, _)| *name == counter)
}

/// Why the benchmark `name`'s counter `counter` fails.
fn taken(name: &str, counter: &str, aggregation: Aggregation) -> String {
	format!(
		"{name}: its {} {counter} takes the name of a measure swole reports: rename it",
		aggregation.kind()
	)
}

/// Fails on a counter of `name`'s that takes the name of another of its measures, or of one swole
/// reports elsewhere, so its series never merges with swole's own.
pub fn distinct(name: &str, measures: &[Measure]) -> Result<(), String> {
	for (i, measure) in measures.iter().enumerate() {
		let Some(aggregation) = measure.recorded else { continue };
		let taken_here = reserved(&measure.name)
			|| measures
				.iter()
				.enumerate()
				.any(|(j, other)| i != j && other.name == measure.name);
		if taken_here {
			return Err(taken(name, &measure.name, aggregation));
		}
	}
	Ok(())
}

/// One counter must keep its meaning across samples and across the two sides of a comparison.
pub fn agree(first: &Measure, other: &Measure) -> Result<(), String> {
	if first.unit != other.unit {
		return Err(format!(
			"{} changed unit from {} to {}",
			first.name, first.unit, other.unit
		));
	}
	if first.recorded != other.recorded {
		return Err(format!("{} changed aggregation", first.name));
	}
	Ok(())
}

/// Every benchmark in a run must use a given counter name the same way, even in separate processes.
pub fn validate_suite(measures: &BTreeMap<String, Vec<Measure>>) -> Result<(), String> {
	let mut declared = BTreeMap::new();
	for (bench, rows) in measures {
		for row in rows {
			let Some(aggregation) = row.recorded else { continue };
			let name = &row.name;
			let (first, kind, unit) = *declared.entry(name).or_insert((bench, aggregation, row.unit));
			if (kind, unit) != (aggregation, row.unit) {
				return Err(format!(
					"counter {name} differs between {first} ({kind} {unit}) and {bench} ({aggregation} {})",
					row.unit
				));
			}
		}
	}
	Ok(())
}

/// A conflict confined to the base must not block a fix. Matched readings still have to agree.
pub fn compare(base: &BTreeMap<String, Vec<Measure>>, head: &BTreeMap<String, Vec<Measure>>) -> Result<(), String> {
	validate_suite(head)?;
	if let Err(err) = validate_suite(base) {
		eprintln!("swole: warning: base commit has conflicting counter declarations ({err})");
	}
	for (name, measures) in base {
		let Some(after) = head.get(name) else { continue };
		for first in measures.iter().filter(|m| m.recorded.is_some()) {
			if let Some(other) = after.iter().find(|m| m.name == first.name) {
				agree(first, other).map_err(|err| format!("{name}: {err}"))?;
			}
		}
	}
	Ok(())
}

/// A single metrics file can span both commits. Its series names encode neither unit nor aggregation.
pub fn series<'a>(
	measures: &'a [Measure],
	fingerprint: &str,
	units: &mut BTreeMap<String, &'static str>,
	aggregations: &mut BTreeMap<String, Aggregation>,
) -> Result<Vec<(String, &'a Measure)>, String> {
	let mut series = Vec::new();
	for measure in measures {
		let Some(aggregation) = measure.recorded else { continue };
		let key = format!("{} ({fingerprint})", measure.name);
		let unit = units.entry(key.clone()).or_insert(measure.unit);
		if *unit != measure.unit {
			return Err(format!(
				"metrics.json series {key} has two units: {unit} and {}",
				measure.unit
			));
		}
		let first = aggregations.entry(key.clone()).or_insert(aggregation);
		if *first != aggregation {
			return Err(format!(
				"metrics.json series {key} has two aggregations: {first} and {aggregation}; rerun without --out or record the head alone"
			));
		}
		series.push((key, measure));
	}
	Ok(series)
}

/// Each timed counter's declaration and observations in sample order. A sample in which the
/// benchmark never touched it contributes zero.
pub type Samples<'a> = BTreeMap<&'a str, (&'a Measure, Vec<f64>)>;

pub fn samples<'a>(samples: impl ExactSizeIterator<Item = &'a [Measure]>) -> Result<Samples<'a>, String> {
	let n = samples.len();
	let mut columns = Samples::new();
	for (i, sample) in samples.enumerate() {
		for measure in sample {
			let (first, values) = columns.entry(&measure.name).or_insert_with(|| (measure, vec![0.0; n]));
			agree(first, measure)?;
			values[i] = measure.value;
		}
	}
	Ok(columns)
}

/// Native observations can move. Report each side's median with its interval at [`ALPHA`].
pub fn side(samples: Samples<'_>) -> Vec<Measure> {
	samples
		.into_values()
		.map(|(first, values)| {
			let estimate = Estimate::median(values, ALPHA);
			Measure {
				value: estimate.value,
				spread: Some((estimate.lower, estimate.upper)),
				..first.clone()
			}
		})
		.collect()
}

/// Pair each counter as times pair. Only a sum has a share per byte or item.
pub fn paired(base: &Samples<'_>, head: &Samples<'_>, throughput: [Option<Throughput>; 2]) -> BTreeMap<String, Paired> {
	// What each side's call processes, when both count the same unit, as its derived rows name it.
	let per = match throughput {
		[Some(Throughput::Bytes(b)), Some(Throughput::Bytes(h))] => Some(("byte", b, h)),
		[Some(Throughput::Items(b)), Some(Throughput::Items(h))] => Some(("item", b, h)),
		_ => None,
	};
	let mut changes = BTreeMap::new();
	for (&name, (first, base)) in base {
		let Some((_, head)) = head.get(name) else { continue };
		changes.insert(name.to_owned(), change(base, head));
		if first.recorded == Some(Aggregation::Sum)
			&& let Some((per, b, h)) = per
		{
			let shares =
				|values: &[f64], amount: u64| -> Vec<f64> { values.iter().map(|v| v / amount as f64).collect() };
			changes.insert(format!("{name}/{per}"), change(&shares(base, b), &shares(head, h)));
		}
	}
	changes
}

/// The paired change from `base` to `head`, a value each pair, as [`paired`] gives it.
fn change(base: &[f64], head: &[f64]) -> Paired {
	if base.iter().all(|&b| b > 0.0) {
		let ratios = base.iter().zip(head).map(|(b, h)| h / b);
		let ratio = if head.contains(&0.0) {
			// In logs, a midpoint between zero and a positive ratio collapses to zero.
			Estimate::median(ratios.collect(), ALPHA)
		} else {
			// In logs, doubling and halving carry equal weight.
			Estimate::median(ratios.map(f64::ln).collect(), ALPHA).map(f64::exp)
		};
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
mod test;
