//! Each benchmark's noise floor on this host: how far two counts of the same code differ, learned
//! by counting the working tree again, so a compare says how a change compares with it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::fingerprint::Fnv;
use crate::{Counts, Measure};

/// The measure a compare's headline count is, which its change is judged by.
pub const HEADLINE: &str = "instructions:u";

/// How many counts of the working tree one run's A/A group holds, its own among them, when a
/// benchmark has no floor yet: 28 pairs, enough that a count that repeated every time is exact.
const FIRST: usize = 8;

/// How many counts one run's group holds once every benchmark has a floor: one more pair.
const AGAIN: usize = 2;

/// The pairs a floor needs before it stands, so a count that matched in fewer matched by luck.
const PAIRS: u64 = 5;

/// How many pairs of each measure a benchmark keeps, the newest groups' to at least so many: a
/// first group's alone, so later pairs of the same code add to it and older code's age out.
const WINDOW: u64 = 28;

/// How many benchmarks a host's store keeps, the least recently counted dropped first.
const BENCHMARKS: usize = 1 << 14;

/// The most a store file may hold, which a run reads whole.
const LIMIT: u64 = 1 << 26;

/// The format of a store file, which a change to what it holds bumps.
const VERSION: u64 = 1;

/// How far one group's counts of the same code differed: the most any two of them did, as a
/// fraction of the pair's mean and as a count, and how many pairs it had.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
	relative: f64,
	absolute: f64,
	pairs: u64,
}

impl Group {
	/// The spread of `counts`, of one benchmark's measure across the run's passes.
	fn new(counts: &[f64]) -> Option<Self> {
		let mut group = Self {
			relative: 0.0,
			absolute: 0.0,
			pairs: 0,
		};
		for (index, a) in counts.iter().enumerate() {
			for b in &counts[index + 1..] {
				let diff = (a - b).abs();
				let mean = (a.abs() + b.abs()) / 2.0;
				group.absolute = group.absolute.max(diff);
				group.relative = group.relative.max(if mean > 0.0 { diff / mean } else { 0.0 });
				group.pairs += 1;
			}
		}
		(group.pairs > 0).then_some(group)
	}
}

/// One benchmark's measures' groups, and when it was last counted.
#[derive(Clone, Default)]
struct Entry {
	last: u64,
	measures: BTreeMap<String, Vec<Group>>,
}

/// What a compare says of one measure's change, against the benchmark's floor.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
	/// Whether the change is beyond what two counts of the same code differ by.
	pub moved: bool,
	/// What the table says beside the change, none for no change.
	pub note: Option<String>,
}

/// The noise floors of one host fingerprint's benchmarks.
#[derive(Clone, Default)]
pub struct Floors {
	path: PathBuf,
	fingerprint: String,
	run: u64,
	benchmarks: BTreeMap<String, Entry>,
}

impl Floors {
	/// The store of `fingerprint`, empty when no run has learned any.
	fn open(fingerprint: &str) -> Result<Self, String> {
		let mut hash = Fnv::default();
		hash.write(fingerprint);
		let path = crate::cache()?.join("noise").join(format!("{:016x}.json", hash.0));
		let mut floors = Self {
			path,
			fingerprint: fingerprint.to_owned(),
			..Self::default()
		};
		let file = match std::fs::File::open(&floors.path) {
			Ok(file) => file,
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(floors),
			Err(e) => return Err(format!("cannot read {}: {e}", floors.path.display())),
		};
		let fail = |why: &str| {
			format!(
				"{} is {why}: delete it to learn the noise floors again",
				floors.path.display()
			)
		};
		let size = file
			.metadata()
			.map_err(|e| format!("cannot read {}: {e}", floors.path.display()))?
			.len();
		if size > LIMIT {
			return Err(fail("larger than any store swole writes"));
		}
		let value: Value = serde_json::from_reader(file).map_err(|e| fail(&format!("not a store ({e})")))?;
		if value["version"] != VERSION || value["fingerprint"] != fingerprint {
			return Err(fail("another version's or fingerprint's"));
		}
		let parsed = parse(&value).ok_or_else(|| fail("malformed"))?;
		(floors.run, floors.benchmarks) = parsed;
		Ok(floors)
	}

	/// Counts the working tree again, as `again` does, as often as the benchmarks `head` counted
	/// need to learn how much two counts of the same code differ, records each measure's spread
	/// across its draws, and returns the floors of this host. A measure sampled on any pass has its
	/// samples' spread as its own, so it learns none.
	pub(crate) fn learn(head: &Counts, mut again: impl FnMut() -> Result<Counts, String>) -> Result<Self, String> {
		let before = Self::open(&head.fingerprint)?;
		if head.counts.is_empty() {
			return Ok(before);
		}
		let wanted = if head.counts.keys().all(|name| before.calibrated(name)) {
			AGAIN
		} else {
			FIRST
		};
		let mut passes = vec![head.shown()];
		for _ in 1..wanted {
			let next = again()?;
			if next.fingerprint != head.fingerprint {
				return Err(format!(
					"the working tree counted under fingerprint {} and then under {}: its counts do not compare",
					head.fingerprint, next.fingerprint
				));
			}
			let shown = next.shown();
			if shown.keys().ne(passes[0].keys()) {
				return Err(
					"the working tree counted other benchmarks the second time than the first: no noise floor learns from them"
						.to_owned(),
				);
			}
			passes.push(shown);
		}
		// Read again now, since other runs of this host learn while this one counts.
		let mut floors = Self::open(&head.fingerprint)?;
		floors.record(&passes);
		floors.save()?;
		Ok(floors)
	}

	/// Whether `name` has a floor that stands.
	fn calibrated(&self, name: &str) -> bool {
		self.benchmarks.get(name).is_some_and(|entry| {
			entry
				.measures
				.get(HEADLINE)
				.is_some_and(|groups| groups.iter().map(|group| group.pairs).sum::<u64>() >= PAIRS)
		})
	}

	/// Records each benchmark's measures' spread across `passes`, each pass every benchmark's
	/// measures from one count of the same code.
	fn record(&mut self, passes: &[BTreeMap<String, Vec<Measure>>]) {
		self.run += 1;
		for name in passes[0].keys() {
			let entry = self.benchmarks.entry(name.clone()).or_default();
			entry.last = self.run;
			for measure in &passes[0][name] {
				let draws: Option<Vec<f64>> = passes
					.iter()
					.map(|pass| {
						pass[name]
							.iter()
							.find(|found| found.name == measure.name)
							.filter(|found| found.spread.is_none())
							.map(|found| found.value)
					})
					.collect();
				let Some(group) = draws.as_deref().and_then(Group::new) else {
					continue;
				};
				let groups = entry.measures.entry(measure.name.clone()).or_default();
				groups.push(group);
				while groups.len() > 1 && groups[1..].iter().map(|group| group.pairs).sum::<u64>() >= WINDOW {
					groups.remove(0);
				}
			}
		}
		if self.benchmarks.len() > BENCHMARKS {
			let mut lasts: Vec<u64> = self.benchmarks.values().map(|entry| entry.last).collect();
			lasts.sort_unstable();
			let cutoff = lasts[self.benchmarks.len() - BENCHMARKS];
			self.benchmarks.retain(|_, entry| entry.last >= cutoff);
		}
	}

	/// Writes the store whole at its path, through a file of its own, so a run reading it never
	/// sees half of one.
	fn save(&self) -> Result<(), String> {
		let benchmarks: Map<String, Value> = self
			.benchmarks
			.iter()
			.map(|(name, entry)| {
				let measures: Map<String, Value> = entry
					.measures
					.iter()
					.map(|(measure, groups)| {
						let groups: Vec<Value> = groups
							.iter()
							.map(|group| json!([group.relative, group.absolute, group.pairs]))
							.collect();
						(measure.clone(), groups.into())
					})
					.collect();
				(name.clone(), json!({ "last": entry.last, "measures": measures }))
			})
			.collect();
		let text = json!({
			"version": VERSION,
			"fingerprint": self.fingerprint,
			"run": self.run,
			"benchmarks": benchmarks,
		});
		let dir = self.path.parent().expect("a store lives in a directory");
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let partial = self.path.with_extension(format!("{}.partial", std::process::id()));
		std::fs::write(&partial, text.to_string()).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
		std::fs::rename(&partial, &self.path).map_err(|e| format!("cannot write {}: {e}", self.path.display()))
	}

	/// How far two counts of `measure` of the benchmark `name` differ when the first is `at`, the
	/// most two counts of the same code differed by: none where the benchmark has no floor that stands.
	pub fn floor(&self, name: &str, measure: &str, at: f64) -> Option<f64> {
		let groups = &self.benchmarks.get(name)?.measures.get(measure)?;
		if groups.iter().map(|group| group.pairs).sum::<u64>() < PAIRS {
			return None;
		}
		Some(groups.iter().fold(0.0, |floor: f64, group| {
			// A count of zero has no relative spread, only an absolute one.
			floor.max(if at == 0.0 {
				group.absolute
			} else {
				group.relative * at.abs()
			})
		}))
	}

	/// What a change of `measure` of `name` from `base` to `head` says against the floor, when
	/// there is one: a floor of zero, from a benchmark whose counts repeated exactly, flags any
	/// change.
	pub fn verdict(&self, name: &str, measure: &str, base: f64, head: f64) -> Option<Verdict> {
		let floor = self.floor(name, measure, base)?;
		let delta = (head - base).abs();
		if delta == 0.0 {
			return Some(Verdict {
				moved: false,
				note: None,
			});
		}
		let (moved, note) = if floor == 0.0 {
			(true, "exact".to_owned())
		} else if delta > floor {
			(true, format!("{:.1}× noise", delta / floor))
		} else {
			(false, "within noise".to_owned())
		};
		Some(Verdict {
			moved,
			note: Some(note),
		})
	}

	/// What a report records of the floors of the benchmark `name`: each measure's spread as a
	/// fraction of its count and as a count, the most any recent group saw.
	pub fn report(&self, name: &str) -> Option<Value> {
		let measures: Map<String, Value> = self
			.benchmarks
			.get(name)?
			.measures
			.iter()
			.filter(|(_, groups)| groups.iter().map(|group| group.pairs).sum::<u64>() >= PAIRS)
			.map(|(measure, groups)| {
				let most = |pick: fn(&Group) -> f64| groups.iter().map(pick).fold(0.0, f64::max);
				(
					measure.clone(),
					json!({
						"relative": crate::metrics::number(most(|g| g.relative)),
						"absolute": crate::metrics::number(most(|g| g.absolute)),
					}),
				)
			})
			.collect();
		(!measures.is_empty()).then_some(Value::Object(measures))
	}
}

/// A store's run and benchmarks from its JSON, none for a malformed one.
fn parse(value: &Value) -> Option<(u64, BTreeMap<String, Entry>)> {
	let mut benchmarks = BTreeMap::new();
	for (name, entry) in value["benchmarks"].as_object()? {
		let mut measures = BTreeMap::new();
		for (measure, groups) in entry["measures"].as_object()? {
			let groups = groups
				.as_array()?
				.iter()
				.map(|group| {
					let [relative, absolute, pairs] = group.as_array()?.as_slice() else {
						return None;
					};
					Some(Group {
						relative: relative.as_f64().filter(|v| *v >= 0.0)?,
						absolute: absolute.as_f64().filter(|v| *v >= 0.0)?,
						pairs: pairs.as_u64()?,
					})
				})
				.collect::<Option<Vec<_>>>()?;
			measures.insert(measure.clone(), groups);
		}
		benchmarks.insert(
			name.clone(),
			Entry {
				last: entry["last"].as_u64()?,
				measures,
			},
		);
	}
	Some((value["run"].as_u64()?, benchmarks))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn floors(counts: &[f64]) -> Floors {
		let mut floors = Floors::default();
		let pass = |value: f64| BTreeMap::from([("b".to_owned(), vec![Measure::new(HEADLINE, value, "events")])]);
		floors.record(&counts.iter().map(|count| pass(*count)).collect::<Vec<_>>());
		floors
	}

	#[test]
	fn a_count_that_repeated_exactly_flags_any_change() {
		let floors = floors(&[4096.0; 8]);
		assert_eq!(floors.floor("b", HEADLINE, 4096.0), Some(0.0));
		let verdict = floors.verdict("b", HEADLINE, 4096.0, 4097.0).unwrap();
		assert!(verdict.moved);
		assert_eq!(verdict.note.as_deref(), Some("exact"));
		let same = floors.verdict("b", HEADLINE, 4096.0, 4096.0).unwrap();
		assert_eq!((same.moved, same.note), (false, None));
	}

	#[test]
	fn a_noisy_count_judges_a_change_by_its_spread() {
		// No two differ by more than 8 of some 1000.
		let floors = floors(&[1000.0, 1001.0, 1002.0, 1003.0, 1004.0, 1005.0, 1006.0, 1008.0]);
		let floor = floors.floor("b", HEADLINE, 2000.0).unwrap();
		assert!((floor - 2000.0 * 8.0 / 1004.0).abs() < 0.1, "{floor}");
		let small = floors.verdict("b", HEADLINE, 2000.0, 2000.0 + floor / 2.0).unwrap();
		assert_eq!((small.moved, small.note.as_deref()), (false, Some("within noise")));
		let big = floors.verdict("b", HEADLINE, 2000.0, 2000.0 + floor * 4.2).unwrap();
		assert!(big.moved);
		assert!(big.note.unwrap().ends_with("× noise"));
	}

	#[test]
	fn a_floor_needs_enough_pairs_and_ignores_sampled_measures() {
		assert_eq!(floors(&[1.0, 1.0]).floor("b", HEADLINE, 1.0), None);
		assert_eq!(floors(&[1.0, 1.0, 1.0]).floor("b", HEADLINE, 1.0), None);
		assert_eq!(floors(&[1.0; 4]).floor("b", HEADLINE, 1.0), Some(0.0));
		let mut sampled = Measure::new(HEADLINE, 1.0, "events");
		sampled.spread = Some((0.0, 2.0));
		let mut floors = Floors::default();
		floors.record(&vec![BTreeMap::from([("b".to_owned(), vec![sampled])]); 8]);
		assert_eq!(floors.floor("b", HEADLINE, 1.0), None);
	}

	#[test]
	fn a_count_of_zero_has_only_an_absolute_floor() {
		let floors = floors(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0]);
		assert_eq!(floors.floor("b", HEADLINE, 0.0), Some(2.0));
		assert!(floors.floor("b", HEADLINE, 10.0).unwrap() > 0.0);
	}

	#[test]
	fn keeps_the_newest_groups_and_benchmarks() {
		let mut floors = floors(&[1.0, 1000.0, 1.0, 1.0, 1.0]);
		for _ in 0..5 {
			floors.record(&vec![
				BTreeMap::from([(
					"b".to_owned(),
					vec![Measure::new(HEADLINE, 7.0, "events")]
				)]);
				4
			]);
		}
		// The noisy group aged out.
		assert_eq!(floors.floor("b", HEADLINE, 7.0), Some(0.0));
		let pass = |name: &str| BTreeMap::from([(name.to_owned(), vec![Measure::new(HEADLINE, 7.0, "events")])]);
		for index in 0..BENCHMARKS + 1 {
			floors.record(&[pass(&index.to_string()), pass(&index.to_string())]);
		}
		assert_eq!(floors.benchmarks.len(), BENCHMARKS);
		assert!(!floors.benchmarks.contains_key("b"));
	}

	#[test]
	fn round_trips_through_its_file() {
		let dir = std::env::temp_dir().join(format!("swole-noise-{}", std::process::id()));
		let mut stored = floors(&[10.0, 11.0, 12.0, 13.0, 14.0]);
		stored.path = dir.join("noise").join("a.json");
		stored.fingerprint = "x".to_owned();
		stored.save().unwrap();
		let text = std::fs::read_to_string(&stored.path).unwrap();
		let value: Value = serde_json::from_str(&text).unwrap();
		let (run, benchmarks) = parse(&value).unwrap();
		assert_eq!(run, stored.run);
		assert_eq!(
			benchmarks["b"].measures[HEADLINE],
			stored.benchmarks["b"].measures[HEADLINE]
		);
		assert!(
			parse(&json!({ "run": 1, "benchmarks": { "b": { "last": 1, "measures": { "m": [[1, 2]] } } } })).is_none()
		);
		std::fs::remove_dir_all(dir).unwrap();
	}
}
