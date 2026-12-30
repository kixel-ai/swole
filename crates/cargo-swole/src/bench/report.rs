//! Progress summaries, Markdown tables, metrics, and JSON reports.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Number;

use super::{Clock, Estimate, Time, Times, TimingWindow, UNIT, UnresolvedReason, Verdict};
use crate::fingerprint::Native;
use crate::{Measure, Mode, metrics, recorded};

impl Clock {
	fn limit(self) -> String {
		format!(
			"{} (one {} clock tick reaches 2% or {} clock-read overhead reaches 10% of a call)",
			duration(self.per_call_threshold_ns()),
			duration(self.resolution_ns),
			duration(self.overhead_ns)
		)
	}
}

impl Times {
	/// A line on what it took, for the progress log.
	pub(super) fn summary(&self) -> String {
		match self {
			Self::Both { ratio, verdict, .. } => {
				let Verdict::Unresolved(reason) = verdict else {
					return change(*ratio);
				};
				let why = match reason {
					UnresolvedReason::MixedWindow => "mixed timing window",
					UnresolvedReason::ShortPerCallWindow => "per-call window near clock resolution or overhead",
					UnresolvedReason::ThroughputChanged { .. } => "throughput changed",
					UnresolvedReason::TimerChanged => "timer changed",
				};
				format!("{} (unresolved: {why})", change(*ratio))
			}
			Self::Unlike { base, head } => {
				format!("{} → {} (timer changed)", duration(base.nanos), duration(head.nanos))
			}
			Self::Base(base) => format!("{} (base only)", duration(base.nanos)),
			Self::Head(head) => duration(head.nanos),
		}
	}
}

/// `nanos` in the unit that suits it.
fn duration(nanos: f64) -> String {
	let (value, unit) = match nanos {
		n if n < 1e3 => (n, "ns"),
		n if n < 1e6 => (n / 1e3, "µs"),
		n if n < 1e9 => (n / 1e6, "ms"),
		n => (n / 1e9, "s"),
	};
	let precision = match value {
		v if v >= 100.0 => 1,
		v if v >= 10.0 => 2,
		_ => 3,
	};
	format!("{value:.precision$} {unit}")
}

/// A ratio of times as the change it is, with its interval.
fn change(ratio: Estimate) -> String {
	let percent = |ratio: f64| format!("{:+.2}%", (ratio - 1.0) * 100.0);
	format!(
		"{} ({} to {})",
		percent(ratio.value),
		percent(ratio.lower),
		percent(ratio.upper)
	)
}

/// Each benchmark's time as a Markdown table, and with a base, the base's and the change: the
/// largest changes whose verdict flags them first, then unresolved, added, removed, or
/// timer-changed benchmarks, then the rest, with a likely cause beside each regression its
/// measures explain. And each benchmark in the table's order, with whether it did not hold.
pub(crate) fn table(
	times: &BTreeMap<String, Times>,
	paired: bool,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	environment_changed: bool,
) -> (String, Vec<(String, bool)>) {
	let cell = |time: Option<Time>| time.map_or_else(|| "-".to_owned(), |time| duration(time.nanos));
	if !paired {
		let mut out = String::from("| benchmark | time |\n|---|---:|\n");
		for (name, times) in times {
			let head = times.head().expect("an unpaired run times the working tree's alone");
			// A `|` in a name would split its cell.
			writeln!(out, "| {} | {} |", name.replace('|', "\\|"), duration(head.nanos))
				.expect("a String takes every write");
		}
		return (out, times.keys().map(|name| (name.clone(), false)).collect());
	}
	let percent = |ratio: f64| format!("{:+.2}%", (ratio - 1.0) * 100.0);
	let environment = if environment_changed {
		", environment changed"
	} else {
		""
	};
	let rows = times
		.iter()
		.map(|(name, times)| {
			let cells = |change: &str, interval: &str| {
				format!(
					"{} | {} | {change} | {interval}",
					cell(times.base()),
					cell(times.head())
				)
			};
			let status = |change: &str, rank| metrics::Row {
				name,
				cells: cells(change, ""),
				rank,
				impact: 0.0,
				cause: None,
			};
			match times {
				Times::Both { ratio, verdict, .. } => {
					let moved = times.flagged();
					let note = match verdict {
						Verdict::Faster | Verdict::Slower => "",
						Verdict::Unchanged => " (unchanged)",
						Verdict::Inconclusive => " (inconclusive)",
						Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. }) => {
							" (unresolved: throughput changed)"
						}
						Verdict::Unresolved(_) => " (unresolved)",
					};
					metrics::Row {
						name,
						cells: cells(
							&format!("{}{note}{environment}", percent(ratio.value)),
							&format!("{} to {}", percent(ratio.lower), percent(ratio.upper)),
						),
						rank: if moved {
							metrics::Rank::Moved
						} else if matches!(verdict, Verdict::Unresolved(_)) {
							metrics::Rank::OneSide
						} else {
							metrics::Rank::Held
						},
						impact: ratio.value.ln().abs(),
						cause: (moved && ratio.value > 1.0)
							.then(|| {
								crate::diagnose::cause(
									details[0].get(name)?,
									details[1].get(name)?,
									Some(ratio.value - 1.0),
								)
							})
							.flatten(),
					}
				}
				Times::Unlike { .. } => status(&format!("timer changed{environment}"), metrics::Rank::OneSide),
				Times::Base(_) => status("removed", metrics::Rank::OneSide),
				Times::Head(_) => status("added", metrics::Rank::OneSide),
			}
		})
		.collect();
	metrics::headline("base | head | change | 95% interval", "---:|---:|---:|---:", rows)
}

/// Explains why any paired rows in `times` were marked `unresolved`, printed below the headline
/// table.
pub(super) fn unresolved_note(times: &BTreeMap<String, Times>, clock: Clock) -> String {
	let mut out = String::new();
	let mut mixed = Vec::new();
	let mut short = Vec::new();
	for (name, timed) in times {
		if let Times::Unlike { base, head } = timed {
			writeln!(
				out,
				"\nUnresolved (timer changed) for {name} from base {} to head {}. Match `self_timed` on both sides.",
				base.window, head.window
			)
			.expect("a String takes every write");
			continue;
		}
		let Times::Both {
			base, head, verdict, ..
		} = timed
		else {
			continue;
		};
		match verdict {
			Verdict::Unresolved(UnresolvedReason::MixedWindow) => {
				mixed.push(format!("{name} (base: {}, head: {})", base.window, head.window));
			}
			Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow) => {
				let windows = if base.window == head.window {
					base.window.to_string()
				} else {
					format!("base: {}, head: {}", base.window, head.window)
				};
				short.push(format!("{name} ({windows})"));
			}
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged {
				base: before,
				head: after,
			}) => {
				let guidance = if base.window.is_own() {
					"Self-timed calls have no wall-clock rate."
				} else if after.scale(*before).is_some() {
					"See the normalized `throughput` row with `--all-details`."
				} else {
					"See separate bytes/s and items/s rows with `--all-details`."
				};
				let work = |value| match value {
					metrics::Throughput::Bytes(n) => format!("{n} bytes"),
					metrics::Throughput::Items(n) => format!("{n} items"),
				};
				writeln!(
					out,
					"\nUnresolved (throughput changed) for {name} from {} to {} per call. {guidance}",
					work(*before),
					work(*after)
				)
				.expect("a String takes every write");
			}
			_ => {}
		}
	}
	if !mixed.is_empty() {
		writeln!(
			out,
			"\nUnresolved (mixed timing window: per-call timing adds clock-read overhead that per-sample timing does \
			 not, so no directional verdict is emitted): {}.",
			mixed.join(", ")
		)
		.expect("a String takes every write");
	}
	if !short.is_empty() {
		writeln!(
			out,
			"\nUnresolved (per-call timing window at or below {}): {}.",
			clock.limit(),
			short.join(", ")
		)
		.expect("a String takes every write");
	}
	out
}

/// Standalone runs warn at the same limit as paired comparisons.
pub(super) fn short_per_call_note(times: &BTreeMap<String, Times>, clock: Clock) -> String {
	let threshold = clock.per_call_threshold_ns();
	let mut short = Vec::new();
	for (name, timed) in times {
		if let Times::Head(time) = timed
			&& matches!(time.window, TimingWindow::Call(_))
			&& time.nanos <= threshold
		{
			short.push(format!("{name} ({})", time.window));
		}
	}
	if short.is_empty() {
		return String::new();
	}
	format!(
		"\nPer-call median at or below {} for {}. Use `swole sim` for sub-microsecond work.\n",
		clock.limit(),
		short.join(", "),
	)
}

/// The times, allocations, and recorded counters as a `metrics.json`, under each side's fingerprint.
pub(super) fn file(
	times: &BTreeMap<String, Times>,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	hosts: [&str; 2],
	base: Option<&str>,
) -> Result<metrics::File, String> {
	let mut units = BTreeMap::new();
	let mut aggregations = BTreeMap::new();
	let mut values = |side: usize| -> Result<BTreeMap<String, BTreeMap<String, metrics::Point>>, String> {
		let host = hosts[side];
		let allocs_label = crate::heap::fingerprint(host, crate::Mode::Bench);
		let mut values = BTreeMap::new();
		for (name, times) in times {
			let Some(time) = [times.base(), times.head()][side] else {
				continue;
			};
			let measure = format!("{} ({host})", time.window.measure());
			units.insert(measure.clone(), UNIT);
			let mut measures = BTreeMap::from([(measure, number(time.nanos).into())]);
			let allocs = details[side].get(name).map(Vec::as_slice).unwrap_or_default();
			for (series, unit, found) in crate::heap::series(allocs, &allocs_label) {
				units.insert(series.clone(), unit);
				measures.insert(series, metrics::Point::of(found)?);
			}
			// Native estimates need not be whole.
			for (series, found) in recorded::series(allocs, host, &mut units, &mut aggregations)? {
				let point = metrics::Point {
					value: number(found.value),
					spread: found.spread.map(|(lower, upper)| (number(lower), number(upper))),
				};
				measures.insert(series, point);
			}
			values.insert(name.clone(), measures);
		}
		Ok(values)
	};
	let mut samples = Vec::new();
	if let Some(base) = base {
		samples.push(metrics::Sample {
			commit: Some(base.to_owned()),
			values: values(0)?,
		});
	}
	samples.push(metrics::Sample {
		commit: None,
		values: values(1)?,
	});
	Ok(metrics::File { units, samples })
}

/// Every measure of each benchmark, its time and the change's interval among them, as `--report`
/// writes it, the base's from the commit `base` when there is one.
pub(super) fn report(
	times: &BTreeMap<String, Times>,
	details: &[BTreeMap<String, Vec<Measure>>; 2],
	// The size of the code each benchmark's executable holds, by side.
	texts: &[BTreeMap<String, u64>; 2],
	// Whether another thread ran beside each benchmark, where that is known.
	seen: &BTreeMap<String, bool>,
	profiles: BenchProfiles<'_>,
	// Each side's fingerprint and the host that describes it.
	[(base_host, base_native), (head_host, head_native)]: [(&str, &Native); 2],
	base: Option<&str>,
) -> metrics::Report {
	let mut benchmarks = BTreeMap::new();
	for (name, timed) in times {
		let mut entry = serde_json::Map::new();
		let mut windows = serde_json::Map::new();
		for (i, (side, time)) in [("base", timed.base()), ("head", timed.head())].into_iter().enumerate() {
			let Some(time) = time else { continue };
			let mut measures = vec![Measure::new("time", time.nanos, UNIT)];
			measures.extend(details[i].get(name).cloned().unwrap_or_default());
			entry.insert(side.to_owned(), metrics::side(&measures));
			windows.insert(
				side.to_owned(),
				serde_json::to_value(time.window).expect("timing window serializes"),
			);
		}
		entry.insert("windows".to_owned(), windows.into());
		#[cfg(unix)]
		if let Some([base, head]) = profiles.executables.get(name) {
			entry.insert(
				"executable_blake3".to_owned(),
				serde_json::json!({ "base": base, "head": head }),
			);
		}
		if let Some(text) = metrics::text_bytes(texts[0].get(name), texts[1].get(name)) {
			entry.insert("text_bytes".to_owned(), text);
		}
		if let Some(&threaded) = seen.get(name) {
			entry.insert("threaded".to_owned(), threaded.into());
		}
		if let Some(found) = profiles.findings.get(name) {
			entry.insert(
				"findings".to_owned(),
				found.iter().map(crate::diagnose::Finding::report).collect(),
			);
		}
		if let Times::Both { ratio, verdict, .. } = timed {
			let mut change = serde_json::json!({
				"value": metrics::number(ratio.value),
				"lower": metrics::number(ratio.lower),
				"upper": metrics::number(ratio.upper),
				"unit": "head/base",
				"verdict": verdict.name(),
			});
			if let Verdict::Unresolved(reason) = verdict {
				change["reason"] = reason.name().into();
			}
			entry.insert("change".to_owned(), change);
		} else if matches!(timed, Times::Unlike { .. }) {
			entry.insert(
				"change".to_owned(),
				serde_json::json!({
					"verdict": "unresolved",
					"reason": UnresolvedReason::TimerChanged.name(),
				}),
			);
		}
		benchmarks.insert(name.clone(), entry);
	}
	let base_description = base.filter(|_| base_host != head_host).map(|_| base_native.describe());
	let base = base.map(|commit| metrics::ReportBase {
		commit,
		host: base_description.as_deref().map(|description| (base_host, description)),
	});
	let mut report = metrics::Report::new(Mode::Bench, (head_host, &head_native.describe()), base, benchmarks);
	report.clock_resolution_ns(profiles.clock.resolution_ns);
	report.clock_overhead_ns(profiles.clock.overhead_ns);
	report
}

pub(super) struct BenchProfiles<'a> {
	#[cfg(unix)]
	pub(super) executables: &'a BTreeMap<String, [String; 2]>,
	// Each benchmark's findings, of a standalone run alone.
	pub(super) findings: &'a BTreeMap<String, Vec<crate::diagnose::Finding>>,
	pub(super) clock: Clock,
}

/// What a standalone run flags of each timed benchmark, the likeliest first: from its `details`.
pub(super) fn findings(
	times: &BTreeMap<String, Times>,
	details: &BTreeMap<String, Vec<Measure>>,
) -> BTreeMap<String, Vec<crate::diagnose::Finding>> {
	times
		.keys()
		.map(|name| {
			let single = crate::diagnose::Single {
				measures: details.get(name).map_or(&[], Vec::as_slice),
				hot_code: None,
				cold: false,
			};
			(name.clone(), crate::diagnose::findings(&single))
		})
		.collect()
}

/// A time to five significant digits, more than load lets a run resolve.
fn number(time: f64) -> Number {
	let rounded: f64 = format!("{time:.4e}").parse().expect("a float reads back");
	Number::from_f64(rounded).expect("a time is finite")
}

#[cfg(test)]
mod test;
