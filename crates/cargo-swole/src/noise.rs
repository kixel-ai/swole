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

/// The most a store file may hold, which a run reads whole: a save keeps the most recently counted
/// benchmarks that fit in half of it.
const LIMIT: usize = 1 << 24;

/// How far a count may stray from the mean of the group that learned its floor before the floor
/// stops following it: a group's spread says how a count of that size varies, such as a few
/// interrupts' instructions, which a count of another size varies by as much, and a count of the
/// same size by the same fraction, so the floor scales with the count only within this factor.
const SCALE: f64 = 2.0;

/// The format of a store file, which a change to what it holds bumps.
const VERSION: u64 = 1;

/// How far one group's counts of the same code differed: the most any two of them did, the mean
/// of the counts, and how many pairs they made.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
	absolute: f64,
	mean: f64,
	pairs: u64,
}

impl Group {
	/// The spread of `counts`, of one benchmark's measure across the run's passes.
	fn new(counts: &[f64]) -> Option<Self> {
		let mut group = Self {
			absolute: 0.0,
			mean: counts.iter().map(|count| count.abs()).sum::<f64>() / counts.len() as f64,
			pairs: 0,
		};
		for (index, a) in counts.iter().enumerate() {
			for b in &counts[index + 1..] {
				group.absolute = group.absolute.max((a - b).abs());
				group.pairs += 1;
			}
		}
		(group.pairs > 0).then_some(group)
	}

	/// How far two counts differ when the first is `at`.
	fn floor(&self, at: f64) -> f64 {
		if self.mean == 0.0 || at == 0.0 {
			return self.absolute;
		}
		self.absolute * (at.abs() / self.mean).clamp(1.0 / SCALE, SCALE)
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

/// The noise floors of one repository's benchmarks on one host fingerprint.
#[derive(Clone, Default)]
pub struct Floors {
	path: PathBuf,
	fingerprint: String,
	repo: String,
	run: u64,
	benchmarks: BTreeMap<String, Entry>,
}

impl Floors {
	/// The store of the repository `repo`, whose clones and worktrees share it, on `fingerprint`,
	/// empty when no run has learned any: another repository's benchmark of the same name has its
	/// own noise.
	fn open(fingerprint: &str, repo: &str) -> Result<Self, String> {
		let mut hash = Fnv::default();
		hash.write(fingerprint);
		hash.write(repo);
		let path = crate::cache()?.join("noise").join(format!("{:016x}.json", hash.0));
		let mut floors = Self {
			path,
			fingerprint: fingerprint.to_owned(),
			repo: repo.to_owned(),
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
		if size > LIMIT as u64 {
			return Err(fail("larger than any store swole writes"));
		}
		let value: Value = serde_json::from_reader(file).map_err(|e| fail(&format!("not a store ({e})")))?;
		if value["version"] != VERSION || value["fingerprint"] != fingerprint || value["repo"] != repo {
			return Err(fail("another version's, fingerprint's, or repository's"));
		}
		let parsed = parse(&value).ok_or_else(|| fail("malformed"))?;
		(floors.run, floors.benchmarks) = parsed;
		Ok(floors)
	}

	/// Counts the working tree again, as `again` does, as often as the benchmarks `head` counted
	/// need to learn how much two counts of the same code differ, records each measure's spread
	/// across its draws, and returns the floors of the repository `repo` on this host. A measure
	/// sampled on any pass has its samples' spread as its own, so it learns none.
	pub(crate) fn learn(
		head: &Counts,
		repo: &str,
		mut again: impl FnMut() -> Result<Counts, String>,
	) -> Result<Self, String> {
		let before = Self::open(&head.fingerprint, repo)?;
		// A benchmark whose headline is sampled is judged by its samples' spread, which no floor beside it
		// would change.
		let exact: Vec<&String> = head
			.counts
			.keys()
			.filter(|name| !head.spread.contains_key(*name))
			.collect();
		if exact.is_empty() {
			return Ok(before);
		}
		let wanted = if exact.iter().all(|name| before.calibrated(name)) {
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
		let mut floors = Self::open(&head.fingerprint, repo)?;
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
	}

	/// Writes the store whole at its path, through a file of its own, so a run reading it never
	/// sees half of one.
	fn save(&self) -> Result<(), String> {
		let text = self.encode(LIMIT / 2);
		let dir = self.path.parent().expect("a store lives in a directory");
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		let partial = self.path.with_extension(format!("{}.partial", std::process::id()));
		std::fs::write(&partial, text).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
		std::fs::rename(&partial, &self.path).map_err(|e| format!("cannot write {}: {e}", self.path.display()))
	}

	/// The store as JSON of at most about `limit` bytes, the most recently counted benchmarks first
	/// kept, so a host that counts more benchmarks than fit forgets the longest unseen.
	fn encode(&self, limit: usize) -> String {
		let mut entries: Vec<(&String, &Entry, String)> = self
			.benchmarks
			.iter()
			.map(|(name, entry)| {
				let measures: Map<String, Value> = entry
					.measures
					.iter()
					.map(|(measure, groups)| {
						let groups: Vec<Value> = groups
							.iter()
							.map(|group| json!([group.absolute, group.mean, group.pairs]))
							.collect();
						(measure.clone(), groups.into())
					})
					.collect();
				let text = json!({ "last": entry.last, "measures": measures }).to_string();
				(name, entry, text)
			})
			.collect();
		entries.sort_by(|a, b| b.1.last.cmp(&a.1.last).then(a.0.cmp(b.0)));
		let mut size = 0;
		let kept: Map<String, Value> = entries
			.into_iter()
			.take_while(|(name, _, text)| {
				size += name.len() + text.len();
				size <= limit
			})
			.map(|(name, _, text)| (name.clone(), serde_json::from_str(&text).expect("it was just written")))
			.collect();
		json!({
			"version": VERSION,
			"fingerprint": self.fingerprint,
			"repo": self.repo,
			"run": self.run,
			"benchmarks": kept,
		})
		.to_string()
	}

	/// How far two counts of `measure` of the benchmark `name` differ when the first is `at`, the
	/// most two counts of the same code differed by: none where the benchmark has no floor that stands.
	pub fn floor(&self, name: &str, measure: &str, at: f64) -> Option<f64> {
		let groups = &self.benchmarks.get(name)?.measures.get(measure)?;
		if groups.iter().map(|group| group.pairs).sum::<u64>() < PAIRS {
			return None;
		}
		Some(groups.iter().fold(0.0, |floor: f64, group| floor.max(group.floor(at))))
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

	/// What a report records of the floors of the benchmark `name`: each measure's most two counts of
	/// the same code differed by, and the mean of the counts that did, the most any recent group saw.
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
						"absolute": crate::metrics::number(most(|g| g.absolute)),
						"mean": crate::metrics::number(most(|g| g.mean)),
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
					let [absolute, mean, pairs] = group.as_array()?.as_slice() else {
						return None;
					};
					Some(Group {
						absolute: absolute.as_f64().filter(|v| *v >= 0.0)?,
						mean: mean.as_f64().filter(|v| *v >= 0.0)?,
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
		assert!((floor - 2000.0 * 8.0 / 1004.0).abs() < 0.2, "{floor}");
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
	}

	#[test]
	fn a_save_keeps_the_newest_benchmarks_that_fit() {
		let mut floors = Floors::default();
		let pass = |name: &str| BTreeMap::from([(name.to_owned(), vec![Measure::new(HEADLINE, 7.0, "events")])]);
		for index in 0..20 {
			floors.record(&[pass(&format!("b{index:02}")), pass(&format!("b{index:02}"))]);
		}
		let whole: Value = serde_json::from_str(&floors.encode(usize::MAX)).unwrap();
		assert_eq!(whole["benchmarks"].as_object().unwrap().len(), 20);
		let small: Value = serde_json::from_str(&floors.encode(400)).unwrap();
		let names: Vec<&String> = small["benchmarks"].as_object().unwrap().keys().collect();
		assert!(names.len() > 1 && names.len() < 20, "{names:?}");
		// Each run counts one, and the newest are the last.
		assert!(names.contains(&&"b19".to_owned()) && !names.contains(&&"b00".to_owned()));
	}

	#[test]
	fn a_floor_follows_a_count_only_within_the_scale_it_learned() {
		// Mostly zero beside a rare two: its floor of two does not grow with a count in the thousands.
		let floors = floors(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0]);
		assert!(floors.floor("b", HEADLINE, 5000.0).unwrap() <= 4.0);
		assert!(floors.verdict("b", HEADLINE, 5000.0, 12000.0).unwrap().moved);
		// A count of a thousand with spread eight grows to twice that by a count of twice its size.
		let floors = self::floors(&[1000.0, 1008.0, 1000.0, 1000.0, 1000.0]);
		assert!((floors.floor("b", HEADLINE, 2000.0).unwrap() - 16.0).abs() < 0.2);
		assert!((floors.floor("b", HEADLINE, 100000.0).unwrap() - 16.0).abs() < 0.2);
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
