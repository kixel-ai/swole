//! One paired `bench` suite split across runners: each shard times both sides of every
//! `total`th benchmark of the sorted suite, judged at the whole suite's significance, and
//! `--merge` checks the shards' reports cover the suite once and judges every pair again over it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Measure;
use crate::bench::{ALPHA, Estimate, Time, Timer, Times};
use crate::fingerprint::Fnv;
use crate::timing::Floor;

/// The key of a shard's report that names the working tree it timed, as a Git tree.
pub const HEAD_TREE: &str = "head_tree";

use crate::metrics::BENCH_SCHEMA_VERSION as SCHEMA;

/// Which slice of the suite a run times: the `index`th, from 1, of `total`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shard {
	pub index: usize,
	pub total: usize,
}

impl Shard {
	/// The shard `<index>/<total>` names.
	pub fn parse(text: &str) -> Result<Self, String> {
		let fail = || format!("--shard {text} is not <index>/<total> with 1 <= index <= total");
		let (index, total) = text.split_once('/').ok_or_else(fail)?;
		let index: usize = index.parse().map_err(|_| fail())?;
		let total: usize = total.parse().map_err(|_| fail())?;
		if index == 0 || index > total {
			return Err(fail());
		}
		Ok(Self { index, total })
	}

	/// Whether the benchmark at `position`, from 0, of the sorted suite is this shard's: one of
	/// every `total` in turn, so each shard takes a share of each parameterized family.
	pub fn takes(self, position: usize) -> bool {
		position % self.total == self.index - 1
	}
}

/// The suite a shard is of, as its report records it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suite {
	pub index: usize,
	pub total: usize,
	/// How many benchmarks of the whole suite both sides have, which split its significance.
	pub suite_compared: usize,
	/// The [`digest`] of the whole suite's names and sides.
	pub suite_names_hash: String,
	/// The [`args`] digest of the cargo bench args each side built with, which pick features and
	/// profiles names miss.
	pub cargo_args_hash: String,
}

/// A digest of each benchmark of a suite and which sides, the base's then the head's, have it.
pub fn digest<'a>(suite: impl IntoIterator<Item = (&'a str, [bool; 2])>) -> String {
	let mut hash = Fnv::default();
	for (name, [base, head]) in suite {
		hash.write(name);
		hash.write(match (base, head) {
			(true, true) => "both",
			(true, false) => "base",
			(false, true) => "head",
			(false, false) => "none",
		});
	}
	format!("{:016x}", hash.0)
}

/// A digest of cargo bench `args`, which a report keeps rather than the args, as they may hold a
/// credential, such as a proxy's in a `--config`.
pub fn args(args: &[String]) -> String {
	let mut hash = Fnv::default();
	for arg in args {
		hash.write(arg);
	}
	format!("{:016x}", hash.0)
}

/// One benchmark's times as a shard's report keeps them, exactly, for a merge to judge again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	base: Option<Side>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	head: Option<Side>,
	/// Its pairs, when both sides timed it by one timer.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	paired: Option<Paired>,
	/// Why its change has no profile, which fails the merge should it flag the change.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	unprofiled: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Side {
	nanos: f64,
	iterations: u64,
	timer: Timer,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Paired {
	/// The median ratio of head to base and its interval.
	ratio: [f64; 3],
	/// Each pair's ratio's logarithm.
	log_ratios: Vec<f64>,
	/// The A/A floor its verdict was judged against, where it has one.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	floor: Option<Floor>,
}

impl Entry {
	/// The entry of `times`, whose pairs' log ratios are `ratios` when both sides paired.
	pub fn of(times: &Times, ratios: Option<&Vec<f64>>, unprofiled: Option<&String>) -> Self {
		let side = |time: Option<Time>| {
			time.map(|time| Side {
				nanos: time.nanos,
				iterations: time.iterations,
				timer: time.timer,
			})
		};
		let paired = match times {
			Times::Both { ratio, judged, .. } => Some(Paired {
				ratio: [ratio.value, ratio.lower, ratio.upper],
				log_ratios: ratios.cloned().unwrap_or_default(),
				floor: judged.map(|(floor, _)| floor),
			}),
			_ => None,
		};
		Self {
			base: side(times.base()),
			head: side(times.head()),
			paired,
			unprofiled: unprofiled.cloned(),
		}
	}

	/// The sides that have it, the base's then the head's.
	fn sides(&self) -> [bool; 2] {
		[self.base.is_some(), self.head.is_some()]
	}

	/// Its times, judged against its floor at the significance `paired` pairs split, as a run
	/// of the whole suite judges them.
	fn times(&self, paired: usize) -> Result<Times, String> {
		let time = |side: Side| Time {
			nanos: side.nanos,
			timer: side.timer,
			iterations: side.iterations,
		};
		Ok(match (self.base, self.head, &self.paired) {
			(Some(base), Some(head), Some(pairs)) => {
				let [value, lower, upper] = pairs.ratio;
				let ratio = Estimate { value, lower, upper };
				let judged = pairs.floor.map(|floor| {
					let strict = Estimate::within(pairs.log_ratios.clone(), ALPHA / paired as f64)
						.map(|interval| interval.map(f64::exp));
					(floor, crate::timing::judge(ratio, strict, &floor, paired))
				});
				Times::Both {
					base: time(base),
					head: time(head),
					ratio,
					judged,
				}
			}
			(Some(base), Some(head), None) if base.timer != head.timer => Times::Unlike {
				base: time(base),
				head: time(head),
			},
			(Some(base), None, None) => Times::Base(time(base)),
			(None, Some(head), None) => Times::Head(time(head)),
			_ => return Err("its shard entry pairs no sides consistently".to_owned()),
		})
	}
}

/// One shard's report as a merge reads it.
struct Report {
	path: PathBuf,
	suite: Suite,
	value: Value,
}

/// Reads the shard report at `path`.
fn read(path: &Path) -> Result<Report, String> {
	let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
	let value: Value =
		serde_json::from_str(&text).map_err(|e| format!("{} is not a bench report: {e}", path.display()))?;
	parse(path, value)
}

fn parse(path: &Path, value: Value) -> Result<Report, String> {
	let fail = |why: &str| format!("{} {why}", path.display());
	if value["mode"] != "bench" || value["schema_version"] != SCHEMA {
		return Err(fail(&format!(
			"is not a bench report of schema {SCHEMA}: merge reports of one swole's runs"
		)));
	}
	let suite = serde_json::from_value(value["shard"].clone())
		.map_err(|_| fail("is not a shard's report: write each with swole bench <base> --shard <i>/<n> --report"))?;
	if !value[HEAD_TREE].is_string() || !value["base"].is_string() {
		return Err(fail("names no base commit or working tree"));
	}
	Ok(Report {
		path: path.to_owned(),
		suite,
		value,
	})
}

/// The suite's report and its times, merged from its shards'.
struct Merged {
	report: Value,
	times: BTreeMap<String, Times>,
	details: [BTreeMap<String, Vec<Measure>>; 2],
}

/// Merges the shard reports at `paths` into their suite's, printing its table, and writing it
/// to `out` when given.
pub fn merge(paths: &[PathBuf], out: Option<&Path>) -> Result<(), String> {
	let shards = paths.iter().map(|path| read(path)).collect::<Result<Vec<_>, _>>()?;
	let Merged { report, times, details } = merged(shards)?;
	let environment_changed = report.get("base_fingerprint").is_some();
	let (rendered, _) = crate::bench::table(&times, true, &details, environment_changed);
	print!("{rendered}");
	let [base_timed, head_timed] = crate::bench::swept(&times, &details);
	print!("{}", crate::scaling::table(Some(&base_timed), &head_timed));
	if let Some(out) = out {
		crate::metrics::write_report(out, &report)?;
		eprintln!("swole: wrote {}", out.display());
	}
	Ok(())
}

/// Checks `shards` are every shard of one suite, of one base, working tree, and pair of hosts,
/// once each, and covers the suite once, then judges every pair again over the whole suite.
fn merged(mut shards: Vec<Report>) -> Result<Merged, String> {
	shards.sort_by_key(|shard| shard.suite.index);
	let first = shards.first().ok_or("--merge takes the shard reports to merge")?;
	let total = first.suite.total;
	for pair in shards.windows(2) {
		if pair[0].suite.index == pair[1].suite.index {
			return Err(format!(
				"{} and {} are both shard {}/{total}",
				pair[0].path.display(),
				pair[1].path.display(),
				pair[0].suite.index
			));
		}
	}
	for shard in &shards[1..] {
		let differs = |what: &str| {
			format!(
				"{} and {} differ in {what}: merge the shards of one suite, timed on one class of host",
				first.path.display(),
				shard.path.display()
			)
		};
		if shard.suite.total != total {
			return Err(differs("how many shards split the suite"));
		}
		for key in ["base", HEAD_TREE, "fingerprint", "base_fingerprint"] {
			if shard.value.get(key) != first.value.get(key) {
				return Err(differs(key));
			}
		}
		if shard.suite.cargo_args_hash != first.suite.cargo_args_hash {
			return Err(differs("the cargo bench args they built with"));
		}
		if shard.suite.suite_compared != first.suite.suite_compared
			|| shard.suite.suite_names_hash != first.suite.suite_names_hash
		{
			return Err(differs("the suite they split"));
		}
	}
	// Sorted and distinct, so the first index past its place names the first one missing.
	for (position, shard) in shards.iter().enumerate() {
		match shard.suite.index {
			index if index == position + 1 && index <= total => {}
			index if index > position + 1 && index <= total => {
				return Err(format!("missing shard {}/{total}", position + 1));
			}
			index => {
				return Err(format!(
					"{} is shard {index}/{total}, not of 1 to {total}",
					shard.path.display()
				));
			}
		}
	}
	if shards.len() < total {
		return Err(format!("missing shard {}/{total}", shards.len() + 1));
	}
	// Every shard's benchmarks, each from the one shard that timed it.
	let mut benchmarks: BTreeMap<String, (Value, Entry)> = BTreeMap::new();
	for shard in &shards {
		let timed = shard.value["benchmarks"]
			.as_object()
			.ok_or_else(|| format!("{} has no benchmarks", shard.path.display()))?;
		for (name, reported) in timed {
			let entry: Entry = serde_json::from_value(reported["shard"].clone()).map_err(|e| {
				format!(
					"{}: {name} has no exact times, as a shard's report records: {e}",
					shard.path.display()
				)
			})?;
			if benchmarks.insert(name.clone(), (reported.clone(), entry)).is_some() {
				return Err(format!(
					"{name} is in more than one shard, the last {}",
					shard.path.display()
				));
			}
		}
	}
	let compared = benchmarks
		.values()
		.filter(|(_, entry)| entry.sides() == [true, true])
		.count();
	if digest(
		benchmarks
			.iter()
			.map(|(name, (_, entry))| (name.as_str(), entry.sides())),
	) != first.suite.suite_names_hash
		|| compared != first.suite.suite_compared
	{
		return Err(format!(
			"the {} shards' {} benchmarks are not the suite they split: a shard's report misses or adds one",
			shards.len(),
			benchmarks.len()
		));
	}
	// Again over the benchmarks that paired in every shard, as one run of the suite judges them.
	let paired = benchmarks.values().filter(|(_, entry)| entry.paired.is_some()).count();
	let mut units = BTreeSet::new();
	let mut times = BTreeMap::new();
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	let mut reported = serde_json::Map::new();
	for (name, (mut value, entry)) in benchmarks {
		let timed = entry.times(paired).map_err(|err| format!("{name}: {err}"))?;
		// As one run of the suite fails on a change its last pass flags but could not profile.
		if let Some(err) = entry.unprofiled.as_ref().filter(|_| timed.flagged()) {
			return Err(err.clone());
		}
		if let Times::Both {
			judged: Some((_, judged)),
			..
		} = &timed
		{
			crate::bench::verdict(&mut value["change"], judged);
		}
		for (i, side) in ["base", "head"].into_iter().enumerate() {
			if let Some(side) = value.get(side) {
				let measures = measures(side, &mut units);
				if !measures.is_empty() {
					details[i].insert(name.clone(), measures);
				}
			}
		}
		value.as_object_mut().expect("a benchmark is an object").remove("shard");
		times.insert(name.clone(), timed);
		reported.insert(name, value);
	}
	let mut report = first.value.clone();
	let object = report.as_object_mut().expect("a report is an object");
	object.remove("shard");
	object.insert("benchmarks".to_owned(), reported.into());
	let [base_timed, head_timed] = crate::bench::swept(&times, &details);
	match crate::scaling::report(Some(&base_timed), &head_timed) {
		Some(scaling) => object.insert("scaling".to_owned(), scaling),
		None => object.remove("scaling"),
	};
	Ok(Merged { report, times, details })
}

/// The measures of one side of a reported benchmark as its run measured them, with each unit from `units`, which keeps one copy of each for the run.
fn measures(side: &Value, units: &mut BTreeSet<&'static str>) -> Vec<Measure> {
	let Some(side) = side.as_object() else {
		return Vec::new();
	};
	side.iter()
		// Its time, which its times hold, and a churn the report alone derives.
		.filter(|(name, _)| !matches!(name.as_str(), "time" | "alloc_churn"))
		.filter_map(|(name, measure)| {
			let value = measure["value"].as_f64()?;
			let unit = measure["unit"].as_str()?;
			let unit = match units.get(unit) {
				Some(unit) => *unit,
				None => {
					// One per unit a merge reads, which lives as long as the run that reads it.
					let unit: &'static str = Box::leak(unit.to_owned().into_boxed_str());
					units.insert(unit);
					unit
				}
			};
			let spread = measure["lower"].as_f64().zip(measure["upper"].as_f64());
			Some(Measure {
				name: name.clone(),
				value,
				unit,
				spread,
			})
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn parses_a_shard_of_its_suite() {
		assert_eq!(Shard::parse("2/3"), Ok(Shard { index: 2, total: 3 }));
		for bad in ["0/3", "4/3", "1/0", "3", "a/3", "1/b", "", "/", "1/3/5"] {
			assert!(Shard::parse(bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn takes_every_benchmark_in_exactly_one_shard() {
		let total = 3;
		for position in 0..10 {
			let takers: Vec<usize> = (1..=total)
				.filter(|&index| Shard { index, total }.takes(position))
				.collect();
			assert_eq!(takers, [position % total + 1]);
		}
	}

	/// A self-timed benchmark of both sides, with `logs` its pairs' log ratios and a floor of `deviation`.
	fn both(logs: &[f64], deviation: f64) -> Entry {
		let side = Side {
			nanos: 1.0,
			iterations: 1,
			timer: Timer::Own,
		};
		let ratio = Estimate::median(logs.to_vec(), ALPHA).map(f64::exp);
		Entry {
			base: Some(side),
			head: Some(side),
			paired: Some(Paired {
				ratio: [ratio.value, ratio.lower, ratio.upper],
				log_ratios: logs.to_vec(),
				floor: Some(Floor { deviation, pairs: 8 }),
			}),
			unprofiled: None,
		}
	}

	fn one(base: bool) -> Entry {
		let side = Some(Side {
			nanos: 1.0,
			iterations: 1,
			timer: Timer::Wall,
		});
		Entry {
			base: if base { side } else { None },
			head: if base { None } else { side },
			paired: None,
			unprofiled: None,
		}
	}

	/// The suite `entries` are, split into `total` shard reports.
	fn shards(entries: &[(&str, Entry)], total: usize) -> Vec<Report> {
		let names = digest(entries.iter().map(|(name, entry)| (*name, entry.sides())));
		let compared = entries
			.iter()
			.filter(|(_, entry)| entry.sides() == [true, true])
			.count();
		(1..=total)
			.map(|index| {
				let shard = Shard { index, total };
				let benchmarks: serde_json::Map<String, Value> = entries
					.iter()
					.enumerate()
					.filter(|(position, _)| shard.takes(*position))
					.map(|(_, (name, entry))| {
						let mut value = json!({ "shard": entry });
						if entry.paired.is_some() {
							value["change"] = json!({ "unit": "head/base" });
						}
						((*name).to_owned(), value)
					})
					.collect();
				let suite = Suite {
					index,
					total,
					suite_compared: compared,
					suite_names_hash: names.clone(),
					cargo_args_hash: args(&["-p".to_owned(), "net".to_owned()]),
				};
				let value = json!({
					"schema_version": SCHEMA,
					"mode": "bench",
					"fingerprint": "host",
					"base": "abc",
					HEAD_TREE: "tree",
					"shard": suite,
					"benchmarks": benchmarks,
				});
				parse(Path::new(&format!("shard-{index}.json")), value).unwrap()
			})
			.collect()
	}

	/// Sorted, as a suite is, with every case a merge covers.
	fn suite() -> Vec<(&'static str, Entry)> {
		let mut suite = vec![("added", one(false)), ("removed", one(true))];
		for i in 0..8 {
			// Twenty-one pairs, each 3% slower but three: the interval at a third of the significance
			// leaves out no change, and at an eighth it holds it.
			let mut logs = vec![0.03_f64.ln_1p(); 18];
			logs.extend([-0.01; 3]);
			let name: &'static str = Box::leak(format!("slow{i}").into_boxed_str());
			suite.push((name, both(&logs, 0.001)));
		}
		suite
	}

	#[test]
	fn judges_a_merged_suite_at_its_whole_significance() {
		let entries = suite();
		let merged = merged(shards(&entries, 3)).unwrap();
		let paired = 8;
		assert_eq!(merged.times.len(), entries.len());
		for (name, entry) in &entries {
			let reported = &merged.report["benchmarks"][*name];
			assert!(reported.get("shard").is_none(), "{reported}");
			let Some(pairs) = &entry.paired else {
				assert!(reported.get("change").is_none(), "{reported}");
				continue;
			};
			// What one run of all eight judges, each at an eighth of the significance, where a shard
			// that judged its three alone would flag them all.
			let [value, lower, upper] = pairs.ratio;
			let ratio = Estimate { value, lower, upper };
			let judge = |compared: usize| {
				let strict =
					Estimate::within(pairs.log_ratios.clone(), ALPHA / compared as f64).map(|i| i.map(f64::exp));
				crate::timing::judge(ratio, strict, &pairs.floor.unwrap(), compared).verdict
			};
			assert_eq!(judge(paired), crate::timing::Verdict::Unchanged);
			assert_eq!(judge(3), crate::timing::Verdict::Slower);
			assert_eq!(reported["change"]["verdict"], "unchanged", "{reported}");
			assert!(matches!(
				merged.times[*name],
				Times::Both {
					judged: Some((
						_,
						crate::timing::Judged {
							verdict: crate::timing::Verdict::Unchanged,
							..
						}
					)),
					..
				}
			));
		}
		assert!(merged.report.get("shard").is_none());
		assert_eq!(merged.report[HEAD_TREE], "tree");
	}

	#[test]
	fn refuses_a_missing_shard() {
		let mut shards = shards(&suite(), 3);
		shards.remove(1);
		let err = merged(shards).err().unwrap();
		assert!(err.contains("missing shard 2/3"), "{err}");
	}

	#[test]
	fn refuses_shards_numbered_out_of_their_suite() {
		// Three shards that claim a total far past them: named without listing each one missing.
		let mut huge = shards(&suite(), 3);
		for shard in &mut huge {
			shard.suite.total = usize::MAX;
		}
		let err = merged(huge).err().unwrap();
		assert_eq!(err, format!("missing shard 4/{}", usize::MAX));
		let mut zero = shards(&suite(), 3);
		zero[0].suite.index = 0;
		let err = merged(zero).err().unwrap();
		assert!(err.contains("is shard 0/3, not of 1 to 3"), "{err}");
		// One more past the last, numbered in turn.
		let mut extra = shards(&suite(), 2);
		let mut third = parse(Path::new("shard-3.json"), extra[1].value.clone()).unwrap();
		third.suite.index = 3;
		extra.push(third);
		let err = merged(extra).err().unwrap();
		assert!(err.contains("is shard 3/2, not of 1 to 2"), "{err}");
	}

	#[test]
	fn refuses_shards_built_with_other_cargo_args() {
		let mut shards = shards(&suite(), 3);
		shards[2].suite.cargo_args_hash = args(&["--features=fast".to_owned()]);
		let err = merged(shards).err().unwrap();
		assert!(err.contains("differ in the cargo bench args"), "{err}");
	}

	#[test]
	fn fails_on_a_change_it_flags_that_a_shard_could_not_profile() {
		let flagged = |logs: Vec<f64>| {
			let mut entry = both(&logs, 0.001);
			entry.unprofiled = Some("x: no samples".to_owned());
			vec![("added", one(false)), ("x", entry)]
		};
		let err = merged(shards(&flagged(vec![0.03; 21]), 2)).err().unwrap();
		assert_eq!(err, "x: no samples");
		// One its verdict leaves unchanged keeps no profile, as one run's does.
		assert!(merged(shards(&flagged(vec![0.0; 21]), 2)).is_ok());
	}

	#[test]
	fn refuses_a_duplicate_shard() {
		let mut shards = shards(&suite(), 3);
		let again = parse(Path::new("again.json"), shards[0].value.clone()).unwrap();
		shards.push(again);
		let err = merged(shards).err().unwrap();
		assert!(err.contains("are both shard 1/3"), "{err}");
	}

	#[test]
	fn refuses_shards_of_another_working_tree() {
		let mut shards = shards(&suite(), 3);
		shards[2].value[HEAD_TREE] = "other".into();
		let err = merged(shards).err().unwrap();
		assert!(err.contains("differ in head_tree"), "{err}");
	}

	#[test]
	fn refuses_shards_timed_on_unlike_hosts() {
		for key in ["fingerprint", "base_fingerprint"] {
			let mut shards = shards(&suite(), 3);
			shards[1].value[key] = "other".into();
			let err = merged(shards).err().unwrap();
			assert!(err.contains(&format!("differ in {key}")), "{err}");
		}
	}

	#[test]
	fn refuses_shards_of_another_suite() {
		let mut shards = shards(&suite(), 3);
		shards[1].suite.suite_names_hash = "other".into();
		let err = merged(shards).err().unwrap();
		assert!(err.contains("differ in the suite they split"), "{err}");
	}

	#[test]
	fn refuses_shards_that_miss_or_repeat_a_benchmark() {
		let mut missing = shards(&suite(), 3);
		missing[0].value["benchmarks"].as_object_mut().unwrap().remove("added");
		let err = merged(missing).err().unwrap();
		assert!(err.contains("are not the suite they split"), "{err}");
		let mut repeated = shards(&suite(), 3);
		let added = repeated[0].value["benchmarks"]["added"].clone();
		repeated[1].value["benchmarks"]["added"] = added;
		let err = merged(repeated).err().unwrap();
		assert!(err.contains("added is in more than one shard"), "{err}");
	}

	#[test]
	fn refuses_a_report_no_shard_wrote() {
		let mut value = shards(&suite(), 1).remove(0).value;
		value.as_object_mut().unwrap().remove("shard");
		let err = parse(Path::new("whole.json"), value).err().unwrap();
		assert!(err.contains("is not a shard's report"), "{err}");
	}

	#[test]
	fn keeps_each_benchmark_exactly_through_its_report() {
		for (_, entry) in suite() {
			let text = serde_json::to_string(&entry).unwrap();
			assert_eq!(serde_json::from_str::<Entry>(&text).unwrap(), entry);
		}
	}
}
