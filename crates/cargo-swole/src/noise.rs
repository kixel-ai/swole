//! Each benchmark's noise floor on this host: how far two counts of the same code differ, learned
//! by counting the working tree again, so a compare says how a change compares with it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::fingerprint::Fnv;
use crate::{Counts, Measure};

/// The measure a compare's headline count is, which its change is judged by.
pub const HEADLINE: &str = "instructions:u";

/// How many counts of the working tree one run's A/A group holds, its own among them, for a
/// benchmark with no floor yet: 28 pairs, enough that a count that repeated every time is exact.
const FIRST: usize = 8;

/// How many counts one run's group holds for a benchmark that has a floor: one more pair.
const AGAIN: usize = 2;

/// The pairs a floor needs before it stands, so a count that matched in fewer matched by luck.
const PAIRS: u64 = 5;

/// How many pairs of each measure a benchmark keeps, the newest groups' to at least so many: a
/// first group's alone, so later pairs of the same code add to it and older code's age out.
const WINDOW: u64 = 28;

/// The most a store file may hold, which a run reads whole: a save keeps the most recently counted
/// benchmarks that fit in half of it.
pub(crate) const LIMIT: usize = 1 << 24;

/// How far a change's mean may stray from a group's mean for the group to judge it: a spread
/// learned at one count says nothing of a count far larger, where more varies, or far smaller.
const SCALE: f64 = 2.0;

/// How many groups of different scales a measure keeps.
const GROUPS: usize = 6;

/// The format of a store file, which a change to what it holds bumps.
const VERSION: u64 = 1;

/// How far one group's counts of the same code differed: the most any two of them did, the least
/// and most of the means of the counts it holds, and how many pairs they made.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
	absolute: f64,
	low: f64,
	high: f64,
	pairs: u64,
}

impl Group {
	/// The spread of `counts`, of one benchmark's measure across the run's passes.
	fn new(counts: &[f64]) -> Option<Self> {
		let mean = counts.iter().map(|count| count.abs()).sum::<f64>() / counts.len() as f64;
		let mut group = Self {
			absolute: 0.0,
			low: mean,
			high: mean,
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

	/// Whether the group judges a change whose mean is `at`: counts of a scale within [`SCALE`] of
	/// every count it holds, or all zero beside a change from zero.
	fn covers(&self, at: f64) -> bool {
		let at = at.abs();
		if self.high == 0.0 || at == 0.0 {
			return self.high == 0.0 && at == 0.0;
		}
		self.high / SCALE <= at && at <= self.low * SCALE
	}

	/// Whether the means of all the counts of both stay within [`SCALE`] of one another, so one
	/// group could judge the scale of each.
	fn joins(&self, other: &Self) -> bool {
		let (low, high) = (self.low.min(other.low), self.high.max(other.high));
		(low == 0.0) == (high == 0.0) && (high == 0.0 || high <= low * SCALE)
	}

	/// Adds `other`'s counts, if they [join](Self::joins): the larger spread, the least and most of
	/// both means.
	fn merge(&mut self, other: Self) -> bool {
		if !self.joins(&other) {
			return false;
		}
		let (low, high) = (self.low.min(other.low), self.high.max(other.high));
		self.absolute = self.absolute.max(other.absolute);
		(self.low, self.high) = (low, high);
		self.pairs += other.pairs;
		true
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

/// Whether `measure` is a perf counter event, such as `cycles:u`, not a ratio derived from them:
/// the measures whose floors decide when a kept count recounts and which benchmarks print details,
/// since a time, switch, fault, or ratio flips between zero and nonzero with the host's load, and
/// no recount can calibrate it.
fn event(measure: &Measure) -> bool {
	measure.unit == "events" && measure.name.ends_with(":u")
}

/// What `side` reads for a recorded counter `other` has and it lacks: zero, when the benchmark ran
/// on `side`, since a counter registers at its first add.
pub fn zero(side: &[Measure], other: &Measure) -> Option<f64> {
	(other.unit == crate::recorded::UNIT && !side.is_empty()).then_some(0.0)
}

/// Each benchmark's measures as each count of the same code gave them.
type Draws = BTreeMap<String, Vec<Vec<Measure>>>;

/// The noise floors of one repository's benchmarks on one host fingerprint.
#[derive(Clone, Default)]
pub struct Floors {
	path: PathBuf,
	fingerprint: String,
	repo: String,
	run: u64,
	/// Each benchmark's floors, by its series: its name and the label its counts carry, which
	/// moves with what it reads of its environment.
	benchmarks: BTreeMap<String, Entry>,
	/// The series of each benchmark of the working tree this run counted.
	series: BTreeMap<String, String>,
}

impl Floors {
	/// The store of the repository `repo`, whose worktrees share it, on `fingerprint`,
	/// empty when no run has learned any: another repository's benchmark of the same name has its
	/// own noise.
	fn open(fingerprint: &str, repo: &str) -> Result<Self, String> {
		let path = store(&[&VERSION.to_string(), fingerprint, repo])?;
		let mut floors = Self {
			path,
			fingerprint: fingerprint.to_owned(),
			repo: repo.to_owned(),
			..Self::default()
		};
		if let Some(parsed) = load(&floors.path, &floors.header(), "the noise floors", parse)? {
			(floors.run, floors.benchmarks) = parsed;
		}
		Ok(floors)
	}

	/// Counts the working tree again, as `again` does for the benchmarks it is given, as often as
	/// each of the benchmarks `head` counted needs to learn how much two counts of the same code
	/// differ, records each measure's spread across its draws, and returns the floors of the
	/// repository `repo` on this host. A benchmark whose headline is sampled has its samples'
	/// spread as its own, and so does a measure sampled on any pass, so each learns none.
	pub(crate) fn learn(
		head: &Counts,
		repo: &str,
		again: impl FnMut(&BTreeSet<String>) -> Result<Counts, String>,
	) -> Result<Self, String> {
		let mut before = Self::open(&head.fingerprint, repo)?;
		before.series = head
			.counts
			.keys()
			.map(|name| (name.clone(), series(&head.label(name), name)))
			.collect();
		let Some(draws) = before.draw(head, again)? else {
			return Ok(before);
		};
		// Read again under a lock, since other runs of this repository learn while this one counts.
		let _lock = before.lock()?;
		let mut floors = Self::open(&head.fingerprint, repo)?;
		floors.series = before.series;
		floors.record(&draws);
		floors.save()?;
		Ok(floors)
	}

	/// The draws `learn` records, none when no benchmark needs one.
	fn draw(
		&self,
		head: &Counts,
		mut again: impl FnMut(&BTreeSet<String>) -> Result<Counts, String>,
	) -> Result<Option<Draws>, String> {
		let shown = head.shown();
		let exact: BTreeSet<String> = head
			.counts
			.keys()
			.filter(|name| !head.spread.contains_key(*name))
			.cloned()
			.collect();
		// Those with no floor at their count's scale for each measure they count exactly, which
		// count the most.
		let fresh: BTreeSet<String> = exact
			.iter()
			.filter(|name| !self.calibrated(name, &shown[*name]))
			.cloned()
			.collect();
		// A kept result with a floor for every measure counts no more: it is one of an earlier run's,
		// so a draw beside it would refine the floor by a pair whose first count is stale, and the
		// recount would spend what reusing it saved.
		let refine: BTreeSet<String> = exact
			.iter()
			.filter(|name| fresh.contains(*name) || !head.reused.contains(*name))
			.cloned()
			.collect();
		if refine.is_empty() {
			return Ok(None);
		}
		// A kept result that needs a floor is no draw of it, whose count may be of other code than
		// the draws beside it, so all of its draws are fresh.
		let mut draws: Draws = refine
			.iter()
			.map(|name| {
				let kept = head.reused.contains(name);
				(name.clone(), if kept { Vec::new() } else { vec![shown[name].clone()] })
			})
			.collect();
		loop {
			let names: BTreeSet<String> = refine
				.iter()
				.filter(|name| draws[*name].len() < if fresh.contains(*name) { FIRST } else { AGAIN })
				.cloned()
				.collect();
			if names.is_empty() {
				break;
			}
			let next = again(&names)?;
			if next.fingerprint != head.fingerprint {
				return Err(format!(
					"the working tree counted under fingerprint {} and then under {}: its counts do not compare",
					head.fingerprint, next.fingerprint
				));
			}
			// A recount that read another variable or host path counted other work, which no draw of
			// this series may hold.
			if let Some(name) = names.iter().find(|name| next.label(name) != head.label(name)) {
				return Err(format!(
					"{name} counted under series {} and then under {}: its counts do not compare, so no noise floor learns from them",
					head.label(name),
					next.label(name)
				));
			}
			if next.counts.keys().ne(names.iter()) {
				return Err(
					"the working tree counted other benchmarks the second time than the first: no noise floor learns from them"
						.to_owned(),
				);
			}
			let counted = next.shown();
			for name in &names {
				draws
					.get_mut(name)
					.expect("every name has a head draw")
					.push(counted[name].clone());
			}
		}
		Ok(Some(draws))
	}

	/// Holds the store's lock until the file it returns drops, so two runs, such as those of a
	/// repository's worktrees, never lose each other's groups.
	fn lock(&self) -> Result<std::fs::File, String> {
		lock(&self.path)
	}

	/// Gives `name` no floor, as a benchmark whose two sides counted in different series has none.
	pub fn ignore(&mut self, name: &str) {
		self.series.insert(name.to_owned(), String::new());
	}

	/// The entry of `name`'s series, when this run counted it.
	fn entry(&self, name: &str) -> Option<&Entry> {
		self.benchmarks.get(self.series.get(name).map_or(name, String::as_str))
	}

	/// Whether `name` has a floor that stands for each of its `measures` that counted exactly, at
	/// its value.
	fn calibrated(&self, name: &str, measures: &[Measure]) -> bool {
		measures
			.iter()
			.filter(|measure| measure.spread.is_none() && event(measure))
			.all(|measure| self.floor(name, &measure.name, measure.value).is_some())
	}

	/// Records each benchmark's measures' spread across its `draws`, each from one count of the
	/// same code.
	fn record(&mut self, draws: &Draws) {
		self.run += 1;
		for (name, passes) in draws {
			let key = self.series.get(name).cloned().unwrap_or_else(|| name.clone());
			let entry = self.benchmarks.entry(key).or_default();
			entry.last = self.run;
			// A recorded counter registers at its first add, so a count that never added to it lacks it.
			let mut names: BTreeMap<&str, &str> = BTreeMap::new();
			for measure in passes.iter().flatten() {
				names.insert(&measure.name, measure.unit);
			}
			for (measure, unit) in names {
				let counts: Option<Vec<f64>> = passes
					.iter()
					.map(|pass| match pass.iter().find(|found| found.name == measure) {
						Some(found) => Some(found)
							.filter(|found| found.spread.is_none())
							.map(|found| found.value),
						None => (unit == crate::recorded::UNIT).then_some(0.0),
					})
					.collect();
				let Some(group) = counts.as_deref().and_then(Group::new) else {
					continue;
				};
				let groups = entry.measures.entry(measure.to_owned()).or_default();
				// Pairs of one scale pile into the newest group until it holds a window's, so a
				// measure keeps few groups.
				match groups.iter().rposition(|last| last.joins(&group)) {
					Some(at) if groups[at].pairs < WINDOW && groups[at].merge(group) => {
						// The newest pairs make it the newest group, so the cap never evicts it first.
						let merged = groups.remove(at);
						groups.push(merged);
					}
					_ => groups.push(group),
				};
				let at = groups.len() - 1;
				// A scale keeps its newest window of pairs, and a measure its newest few scales, so a run
				// at one scale never forgets what another taught.
				let newest = groups[at];
				let mut pairs = 0;
				for index in (0..groups.len()).rev() {
					if groups[index].joins(&newest) {
						if pairs >= WINDOW {
							groups.remove(index);
						} else {
							pairs += groups[index].pairs;
						}
					}
				}
				if groups.len() > GROUPS {
					groups.drain(..groups.len() - GROUPS);
				}
			}
		}
	}

	/// Writes the store whole at its path, through a file of its own, so a run reading it never
	/// sees half of one.
	fn save(&self) -> Result<(), String> {
		save(&self.path, &self.encode(LIMIT / 2))
	}

	/// What this store is.
	fn header(&self) -> Header<'_> {
		Header {
			version: VERSION.into(),
			fingerprint: &self.fingerprint,
			repo: &self.repo,
		}
	}

	/// The store as JSON of at most about `limit` bytes, as [`encode`] keeps it.
	fn encode(&self, limit: usize) -> String {
		let entries = self
			.benchmarks
			.iter()
			.map(|(name, entry)| {
				let measures: Map<String, Value> = entry
					.measures
					.iter()
					.map(|(measure, groups)| {
						let groups: Vec<Value> = groups
							.iter()
							.map(|group| json!([group.absolute, group.low, group.high, group.pairs]))
							.collect();
						(measure.clone(), groups.into())
					})
					.collect();
				let value = json!({ "last": entry.last, "measures": measures });
				(name.as_str(), entry.last, value)
			})
			.collect();
		encode(&self.header(), self.run, entries, limit)
	}

	/// How far two counts of `measure` of the benchmark `name` differ when their mean is `at`: the
	/// most two counts of the same code differed by in the groups of that scale, none where they
	/// hold too few pairs to stand.
	pub fn floor(&self, name: &str, measure: &str, at: f64) -> Option<f64> {
		let groups = self.entry(name)?.measures.get(measure)?;
		let (mut floor, mut pairs) = (0.0f64, 0);
		for group in groups.iter().filter(|group| group.covers(at)) {
			floor = floor.max(group.absolute);
			pairs += group.pairs;
		}
		(pairs >= PAIRS).then_some(floor)
	}

	/// What a change of `measure` of `name` from `base` to `head` says against the floor at the
	/// mean of the two, so a change reads the same either way round, when there is one: a floor of
	/// zero, from a benchmark whose counts repeated exactly, flags any change.
	pub fn verdict(&self, name: &str, measure: &str, base: f64, head: f64) -> Option<Verdict> {
		let floor = self.floor(name, measure, (base.abs() + head.abs()) / 2.0)?;
		let delta = (head - base).abs();
		if delta == 0.0 {
			return Some(Verdict {
				moved: false,
				note: None,
			});
		}
		let (moved, note) = if floor == 0.0 {
			(true, "no noise observed".to_owned())
		} else if delta > floor {
			// Rounded up, so a change past its floor never reads as equal to it.
			(true, format!("{:.1}× noise", (delta / floor * 10.0).ceil() / 10.0))
		} else {
			(false, "within noise".to_owned())
		};
		Some(Verdict {
			moved,
			note: Some(note),
		})
	}

	/// The verdict of each measure either side has, where both are exact and the benchmark `name`
	/// has a floor for it. A recorded counter one side never added to counts as zero there, when
	/// both sides ran the benchmark.
	fn verdicts<'a>(
		&'a self,
		name: &'a str,
		base: &'a [Measure],
		head: &'a [Measure],
	) -> impl Iterator<Item = (&'a Measure, Verdict)> + 'a {
		let find = |side: &'a [Measure], measure: &Measure| {
			side.iter()
				.find(|found| found.name == measure.name && found.unit == measure.unit)
		};
		// Each measure of the head, then each only the base has.
		let only_base = base.iter().filter(move |measure| find(head, measure).is_none());
		head.iter().chain(only_base).filter_map(move |measure| {
			let (before, after) = (find(base, measure), find(head, measure));
			if before.is_some_and(|before| before.spread.is_some()) || after.is_some_and(|after| after.spread.is_some())
			{
				return None;
			}
			let (before, after) = match (before, after) {
				(Some(before), Some(after)) => (before.value, after.value),
				(None, Some(after)) => (zero(base, after)?, after.value),
				(Some(before), None) => (before.value, zero(head, before)?),
				(None, None) => return None,
			};
			Some((measure, self.verdict(name, &measure.name, before, after)?))
		})
	}

	/// Whether any perf counter event of `name` moved beyond its floor from `base` to `head`.
	pub fn moved(&self, name: &str, base: &[Measure], head: &[Measure]) -> bool {
		self.verdicts(name, base, head)
			.any(|(measure, verdict)| event(measure) && verdict.moved)
	}

	/// `head` with each measure that changed within its floor held at `base`'s value, so a likely
	/// cause is read only from what moved.
	pub fn settle(&self, name: &str, base: &[Measure], head: &[Measure]) -> Vec<Measure> {
		let held: Vec<(&str, f64)> = self
			.verdicts(name, base, head)
			.filter(|(_, verdict)| !verdict.moved)
			.filter_map(|(after, _)| {
				let before = base.iter().find(|before| before.name == after.name)?;
				Some((after.name.as_str(), before.value))
			})
			.collect();
		head.iter()
			.map(|after| {
				let mut after = after.clone();
				if let Some((_, value)) = held.iter().find(|(held, _)| *held == after.name) {
					after.value = *value;
				}
				after
			})
			.collect()
	}

	/// What a report records of the floors of the benchmark `name`: each measure's groups, each its
	/// most two counts of the same code differed by, the least and most of their means, and its pairs.
	pub fn report(&self, name: &str) -> Option<Value> {
		let measures: Map<String, Value> = self
			.entry(name)?
			.measures
			.iter()
			.filter(|(_, groups)| groups.iter().map(|group| group.pairs).sum::<u64>() >= PAIRS)
			.map(|(measure, groups)| {
				let groups: Vec<Value> = groups
					.iter()
					.map(|group| {
						json!({
							"absolute": crate::metrics::number(group.absolute),
							"mean_least": crate::metrics::number(group.low),
							"mean_most": crate::metrics::number(group.high),
							"pairs": group.pairs,
						})
					})
					.collect();
				(measure.clone(), groups.into())
			})
			.collect();
		(!measures.is_empty()).then_some(Value::Object(measures))
	}
}

/// Where a store of floors keyed by `keys`, such as its format, fingerprint, and repository, lives:
/// one file in `~/.cache/swole/noise` for each.
pub(crate) fn store(keys: &[&str]) -> Result<PathBuf, String> {
	let mut hash = Fnv::default();
	for key in keys {
		hash.write(key);
	}
	Ok(crate::cache()?.join("noise").join(format!("{:016x}.json", hash.0)))
}

/// What a store is: its format's version, and the host fingerprint and repository it learns for.
pub(crate) struct Header<'a> {
	pub version: Value,
	pub fingerprint: &'a str,
	pub repo: &'a str,
}

/// What `parse` reads of the store at `path`, none until a run writes one, failing on one of
/// another header or that `parse` finds malformed, with a note to delete it and learn `floors`
/// again.
pub(crate) fn load<T>(
	path: &Path,
	header: &Header<'_>,
	floors: &str,
	parse: impl FnOnce(&Value) -> Option<T>,
) -> Result<Option<T>, String> {
	let file = match std::fs::File::open(path) {
		Ok(file) => file,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
	};
	let fail = |why: &str| format!("{} is {why}: delete it to learn {floors} again", path.display());
	let size = file
		.metadata()
		.map_err(|e| format!("cannot read {}: {e}", path.display()))?
		.len();
	if size > LIMIT as u64 {
		return Err(fail("larger than any store swole writes"));
	}
	let value: Value = serde_json::from_reader(file).map_err(|e| fail(&format!("not a store ({e})")))?;
	if value["version"] != header.version || value["fingerprint"] != header.fingerprint || value["repo"] != header.repo
	{
		return Err(fail("another version's, fingerprint's, or repository's"));
	}
	parse(&value).map(Some).ok_or_else(|| fail("malformed"))
}

/// `header`'s store after `run` runs as JSON of at most about `limit` bytes of `entries`, each a
/// benchmark's name, the run that last added to it, and what it holds: the most recently added
/// kept first, so a host with more benchmarks than fit forgets the longest unseen.
pub(crate) fn encode(header: &Header<'_>, run: u64, mut entries: Vec<(&str, u64, Value)>, limit: usize) -> String {
	entries.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
	let mut size = 0;
	let kept: Map<String, Value> = entries
		.into_iter()
		.take_while(|(name, _, value)| {
			size += name.len() + value.to_string().len();
			size <= limit
		})
		.map(|(name, _, value)| (name.to_owned(), value))
		.collect();
	json!({
		"version": header.version,
		"fingerprint": header.fingerprint,
		"repo": header.repo,
		"run": run,
		"benchmarks": kept,
	})
	.to_string()
}

/// Holds the lock of the store at `path` until the file it returns drops, so two runs, such as
/// those of a repository's worktrees, never lose each other's floors.
pub(crate) fn lock(path: &Path) -> Result<std::fs::File, String> {
	let dir = path.parent().expect("a store lives in a directory");
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let path = path.with_extension("lock");
	let file = std::fs::File::create(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
	file.lock()
		.map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
	Ok(file)
}

/// Writes `text` whole at `path`, through a file of its own, so a run reading it never sees half
/// of one.
pub(crate) fn save(path: &Path, text: &str) -> Result<(), String> {
	let dir = path.parent().expect("a store lives in a directory");
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let partial = path.with_extension(format!("{}.partial", std::process::id()));
	std::fs::write(&partial, text).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
	std::fs::rename(&partial, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// What a benchmark's floors are kept under: its series label and its name.
fn series(label: &str, name: &str) -> String {
	format!("{label}\n{name}")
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
					let [absolute, low, high, pairs] = group.as_array()?.as_slice() else {
						return None;
					};
					Some(Group {
						absolute: absolute.as_f64().filter(|v| *v >= 0.0)?,
						low: low.as_f64().filter(|v| *v >= 0.0)?,
						high: high.as_f64().filter(|v| *v >= 0.0)?,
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

	fn pass(value: f64) -> Vec<Measure> {
		vec![Measure::new(HEADLINE, value, "events")]
	}

	fn draws(name: &str, counts: &[f64]) -> BTreeMap<String, Vec<Vec<Measure>>> {
		BTreeMap::from([(name.to_owned(), counts.iter().map(|count| pass(*count)).collect())])
	}

	fn floors(counts: &[f64]) -> Floors {
		let mut floors = Floors::default();
		floors.record(&draws("b", counts));
		floors
	}

	fn counted(measures: Vec<Measure>, reused: bool) -> Counts {
		let value = measures[0].value as u64;
		Counts {
			fingerprint: "f".to_owned(),
			environment: "f".to_owned(),
			host: String::new(),
			counts: BTreeMap::from([("b".to_owned(), value)]),
			spread: BTreeMap::new(),
			threaded: BTreeSet::new(),
			reused: if reused {
				BTreeSet::from(["b".to_owned()])
			} else {
				BTreeSet::new()
			},
			details: BTreeMap::from([("b".to_owned(), measures)]),
			functions: BTreeMap::new(),
			callers: BTreeMap::new(),
			sites: BTreeMap::new(),
			alloc_profiles: BTreeMap::new(),
			throughput: BTreeMap::new(),
			text: BTreeMap::new(),
			env: BTreeMap::new(),
			files: BTreeMap::new(),
			skipped: Default::default(),
		}
	}

	/// What `draw` records and how many recounts it asked for, when each recount counts `fresh`.
	fn drawn(floors: &Floors, head: &Counts, fresh: &[Measure]) -> Option<(Vec<Vec<Measure>>, usize)> {
		let mut asked = 0;
		let draws = floors
			.draw(head, |_| {
				asked += 1;
				Ok(counted(fresh.to_vec(), false))
			})
			.unwrap()?;
		Some((draws["b"].clone(), asked))
	}

	#[test]
	fn a_recorded_counter_a_count_never_added_to_is_zero() {
		let counter = |value: f64| Measure::new("alloc", value, crate::recorded::UNIT);
		let mut floors = Floors::default();
		let mut passes = vec![vec![counter(2.0)], vec![]];
		passes.extend(vec![vec![counter(2.0)]; 4]);
		floors.record(&BTreeMap::from([("b".to_owned(), passes)]));
		assert_eq!(floors.floor("b", "alloc", 2.0), Some(2.0));
		// Another measure missing from a count has no floor.
		let mut other = vec![vec![Measure::new("cycles:u", 2.0, "events")], vec![]];
		other.extend(vec![vec![Measure::new("cycles:u", 2.0, "events")]; 4]);
		floors.record(&BTreeMap::from([("b".to_owned(), other)]));
		assert_eq!(floors.floor("b", "cycles:u", 2.0), None);
	}

	#[test]
	fn alternating_scales_keep_the_floor_each_learned() {
		let mut floors = floors(&[1000.0; 8]);
		floors.record(&draws("b", &[3000.0; 8]));
		for _ in 0..GROUPS {
			floors.record(&draws("b", &[1000.0, 1000.0]));
			floors.record(&draws("b", &[3000.0, 3000.0]));
		}
		assert_eq!(floors.floor("b", HEADLINE, 1000.0), Some(0.0));
		assert_eq!(floors.floor("b", HEADLINE, 3000.0), Some(0.0));
	}

	#[test]
	fn a_group_a_new_calibration_merged_into_is_the_newest() {
		let mut floors = floors(&[10.0, 10.0]);
		for scale in 2..=GROUPS {
			floors.record(&draws("b", &[10f64.powi(scale as i32); 2]));
		}
		floors.record(&draws("b", &[10.0; 8]));
		floors.record(&draws("b", &[1e9; 2]));
		assert_eq!(floors.floor("b", HEADLINE, 10.0), Some(0.0));
	}

	#[test]
	fn a_recorded_counter_one_side_never_added_to_is_judged_against_zero() {
		let counter = |value: f64| vec![Measure::new("misses", value, crate::recorded::UNIT)];
		let mut floors = Floors::default();
		floors.record(&BTreeMap::from([("b".to_owned(), vec![counter(2.0); 8])]));
		floors.record(&BTreeMap::from([("b".to_owned(), vec![counter(0.0); 8])]));
		// The base never added to it, and the head did twice, within the floor of a head that always did.
		let (base, head) = (vec![Measure::new(HEADLINE, 1.0, "events")], counter(2.0));
		assert!(floors.verdicts("b", &base, &head).any(|(_, verdict)| verdict.moved));
		assert!(floors.verdicts("b", &head, &base).any(|(_, verdict)| verdict.moved));
		// A benchmark one side did not run is no change of the counter.
		assert!(floors.verdicts("b", &[], &head).next().is_none());
	}

	#[test]
	fn a_recount_that_read_another_host_path_is_no_draw_of_the_series() {
		let head = counted(pass(1000.0), false);
		let err = Floors::default()
			.draw(&head, |_| {
				let mut next = counted(pass(1000.0), false);
				let host = BTreeSet::from(["statx 0 /run/feed-ready".to_owned()]);
				next.env.insert(
					"b".to_owned(),
					crate::inputs::Env {
						host,
						..Default::default()
					},
				);
				Ok(next)
			})
			.unwrap_err();
		assert!(err.contains("do not compare"), "{err}");
	}

	#[test]
	fn a_kept_head_that_needs_a_floor_draws_all_eight_fresh() {
		// The kept count is of an earlier run's code, so it is no draw beside the recounts.
		let stale = [Measure::new(HEADLINE, 9000.0, "events")];
		let (draws, asked) = drawn(
			&Floors::default(),
			&counted(stale.to_vec(), true),
			&[Measure::new(HEADLINE, 1000.0, "events")],
		)
		.unwrap();
		assert_eq!((draws.len(), asked), (FIRST, FIRST));
		assert!(draws.iter().all(|draw| draw[0].value == 1000.0));
		// A measured head is the first of the eight.
		let (draws, asked) = drawn(
			&Floors::default(),
			&counted(stale.to_vec(), false),
			&[Measure::new(HEADLINE, 1000.0, "events")],
		)
		.unwrap();
		assert_eq!((draws.len(), asked, draws[0][0].value), (FIRST, FIRST - 1, 9000.0));
	}

	#[test]
	fn a_kept_head_counts_no_more_only_with_a_floor_for_each_measure() {
		let both = [
			Measure::new(HEADLINE, 1000.0, "events"),
			Measure::new("cycles:u", 2000.0, "events"),
		];
		let fresh = [
			Measure::new(HEADLINE, 1000.0, "events"),
			Measure::new("cycles:u", 2000.0, "events"),
		];
		let mut floors = Floors::default();
		floors.record(&BTreeMap::from([("b".to_owned(), vec![both.to_vec(); FIRST])]));
		assert!(drawn(&floors, &counted(both.to_vec(), true), &fresh).is_none());
		// A floor for the headline alone does not stand for another event.
		let mut headline = Floors::default();
		headline.record(&BTreeMap::from([(
			"b".to_owned(),
			vec![vec![Measure::new(HEADLINE, 1000.0, "events")]; FIRST],
		)]));
		let (draws, _) = drawn(&headline, &counted(both.to_vec(), true), &fresh).unwrap();
		assert_eq!(draws.len(), FIRST);
		// A time, which flips between zero and nonzero with the load, is no reason to recount.
		let time = [
			Measure::new(HEADLINE, 1000.0, "events"),
			Measure::new("user time", 0.0, "ns"),
		];
		assert!(drawn(&headline, &counted(time.to_vec(), true), &fresh).is_none());
	}

	#[test]
	fn a_ratio_of_events_is_no_event() {
		let ratio = |value: f64| Measure::new("branch miss rate:u", value, "%");
		let mut floors = Floors::default();
		floors.record(&BTreeMap::from([("b".to_owned(), vec![vec![ratio(1.0)]; FIRST])]));
		// A floor for the ratio alone moves no benchmark, and a kept head without one still skips.
		assert!(
			floors
				.verdicts("b", &[ratio(1.0)], &[ratio(2.0)])
				.any(|(_, verdict)| verdict.moved)
		);
		assert!(!floors.moved("b", &[ratio(1.0)], &[ratio(2.0)]));
		let headline = Measure::new(HEADLINE, 1000.0, "events");
		let mut held = Floors::default();
		held.record(&BTreeMap::from([("b".to_owned(), vec![vec![headline.clone()]; FIRST])]));
		let kept = counted(vec![headline.clone(), ratio(1.0)], true);
		assert!(drawn(&held, &kept, &[headline, ratio(1.0)]).is_none());
	}

	#[test]
	fn only_perf_counter_events_make_a_benchmark_move_beyond_its_floor() {
		let mut floors = Floors::default();
		let both = |value: f64| {
			vec![
				Measure::new("cycles:u", value, "events"),
				Measure::new("user time", value, "ns"),
			]
		};
		floors.record(&BTreeMap::from([("b".to_owned(), vec![both(1000.0); FIRST])]));
		let time = |value: f64| {
			vec![
				Measure::new("cycles:u", 1000.0, "events"),
				Measure::new("user time", value, "ns"),
			]
		};
		assert!(
			floors
				.verdicts("b", &time(1000.0), &time(1500.0))
				.any(|(_, verdict)| verdict.moved)
		);
		assert!(!floors.moved("b", &time(1000.0), &time(1500.0)));
		assert!(floors.moved("b", &both(1000.0), &both(1500.0)));
	}

	#[test]
	fn a_count_that_repeated_exactly_flags_any_change() {
		let floors = floors(&[4096.0; 8]);
		assert_eq!(floors.floor("b", HEADLINE, 4096.0), Some(0.0));
		let verdict = floors.verdict("b", HEADLINE, 4096.0, 4097.0).unwrap();
		assert!(verdict.moved);
		assert_eq!(verdict.note.as_deref(), Some("no noise observed"));
		let same = floors.verdict("b", HEADLINE, 4096.0, 4096.0).unwrap();
		assert_eq!((same.moved, same.note), (false, None));
	}

	#[test]
	fn a_noisy_count_judges_a_change_by_its_spread() {
		// No two differ by more than 8.
		let floors = floors(&[1000.0, 1001.0, 1002.0, 1003.0, 1004.0, 1005.0, 1006.0, 1008.0]);
		assert_eq!(floors.floor("b", HEADLINE, 1000.0), Some(8.0));
		let small = floors.verdict("b", HEADLINE, 1000.0, 1004.0).unwrap();
		assert_eq!((small.moved, small.note.as_deref()), (false, Some("within noise")));
		let big = floors.verdict("b", HEADLINE, 1000.0, 1032.0).unwrap();
		assert!(big.moved);
		assert_eq!(big.note.as_deref(), Some("4.0× noise"));
	}

	#[test]
	fn a_change_reads_the_same_either_way_round() {
		let floors = floors(&[10_000.0, 10_002.0, 10_000.0, 10_002.0, 10_000.0, 10_002.0]);
		for (base, head) in [(10_000.0, 10_002.0), (10_002.0, 10_000.0)] {
			let verdict = floors.verdict("b", HEADLINE, base, head).unwrap();
			assert_eq!((verdict.moved, verdict.note.as_deref()), (false, Some("within noise")));
		}
	}

	#[test]
	fn a_floor_needs_enough_pairs_and_ignores_sampled_measures() {
		assert_eq!(floors(&[1.0, 1.0]).floor("b", HEADLINE, 1.0), None);
		assert_eq!(floors(&[1.0, 1.0, 1.0]).floor("b", HEADLINE, 1.0), None);
		assert_eq!(floors(&[1.0; 4]).floor("b", HEADLINE, 1.0), Some(0.0));
		let mut sampled = Measure::new(HEADLINE, 1.0, "events");
		sampled.spread = Some((0.0, 2.0));
		let mut floors = Floors::default();
		floors.record(&BTreeMap::from([("b".to_owned(), vec![vec![sampled]; 8])]));
		assert_eq!(floors.floor("b", HEADLINE, 1.0), None);
	}

	#[test]
	fn a_group_judges_only_the_scale_it_learned() {
		// Mostly zero beside a rare two: no floor for changes between counts in the thousands, and
		// none for a rise from one to three, which it would double.
		let small = floors(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0]);
		assert_eq!(small.floor("b", HEADLINE, 0.0), None);
		assert_eq!(small.floor("b", HEADLINE, 5000.0), None);
		assert_eq!(small.verdict("b", HEADLINE, 1.0, 3.0), None);
		assert_eq!(small.floor("b", HEADLINE, 0.25), Some(2.0));
		// A group of all zeros judges a change between zeros only.
		let zeros = floors(&[0.0; 8]);
		assert_eq!(zeros.floor("b", HEADLINE, 0.0), Some(0.0));
		assert_eq!(zeros.floor("b", HEADLINE, 1.0), None);
		// Counts near 100 million cycles do not hold a change between one and three million.
		let large = floors(&[90e6, 110e6, 100e6, 95e6, 105e6]);
		assert_eq!(large.floor("b", HEADLINE, 100e6), Some(20e6));
		assert_eq!(large.verdict("b", HEADLINE, 1e6, 3e6), None);
		assert_eq!(large.floor("b", HEADLINE, 2e6), None);
	}

	#[test]
	fn a_merged_spread_stands_only_where_every_count_of_it_does() {
		let mut floors = Floors::default();
		// A pair at a thousand with a spread of 60, then steady pairs at six hundred.
		floors.record(&draws("b", &[1000.0, 1060.0, 1000.0, 1060.0, 1000.0]));
		for _ in 0..3 {
			floors.record(&draws("b", &[600.0, 600.0, 600.0]));
		}
		assert_eq!(floors.benchmarks["b"].measures[HEADLINE].len(), 1);
		assert_eq!(floors.floor("b", HEADLINE, 600.0), Some(60.0));
		assert_eq!(floors.floor("b", HEADLINE, 1000.0), Some(60.0));
		assert_eq!(floors.floor("b", HEADLINE, 400.0), None);
		assert_eq!(floors.floor("b", HEADLINE, 1300.0), None);
		// Counts of a scale more than twice from them stay a group of their own, which judges its own.
		for _ in 0..10 {
			floors.record(&draws("b", &[250.0, 250.0]));
		}
		assert_eq!(floors.floor("b", HEADLINE, 250.0), Some(0.0));
		assert_eq!(floors.floor("b", HEADLINE, 600.0), Some(60.0));
		assert_eq!(floors.benchmarks["b"].measures[HEADLINE].len(), 2);
	}

	#[test]
	fn keeps_a_few_groups_of_the_newest_pairs() {
		let mut floors = floors(&[1.0, 1000.0, 1.0, 1.0, 1.0]);
		assert_eq!(floors.floor("b", HEADLINE, 400.0), Some(999.0));
		// A pair at a time of the same scale piles into one group, which ages out its own scale's
		// older ones once they hold a window, and no other scale's.
		for _ in 0..WINDOW + 3 {
			floors.record(&draws("b", &[7.0, 7.0]));
		}
		assert_eq!(floors.floor("b", HEADLINE, 7.0), Some(0.0));
		assert!(floors.benchmarks["b"].measures[HEADLINE].len() <= 3);
		assert_eq!(floors.floor("b", HEADLINE, 400.0), Some(999.0));
		// A measure keeps its newest few scales.
		for scale in 0..GROUPS + 2 {
			let at = 10f64.powi(scale as i32 + 1);
			floors.record(&draws("b", &[at; 4]));
		}
		assert_eq!(floors.benchmarks["b"].measures[HEADLINE].len(), GROUPS);
		assert_eq!(floors.floor("b", HEADLINE, 7.0), None);
	}

	#[test]
	fn a_save_keeps_the_newest_benchmarks_that_fit() {
		let mut floors = Floors::default();
		for index in 0..20 {
			floors.record(&draws(&format!("b{index:02}"), &[7.0, 7.0]));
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
	fn a_series_keeps_its_own_floors() {
		let mut floors = Floors {
			series: BTreeMap::from([("b".to_owned(), series("x86_64-aaaa", "b"))]),
			..Floors::default()
		};
		floors.record(&draws("b", &[10.0, 12.0, 14.0, 16.0]));
		assert_eq!(floors.floor("b", HEADLINE, 13.0), Some(6.0));
		// The same benchmark under other variables is another series, with nothing learned.
		floors.series = BTreeMap::from([("b".to_owned(), series("x86_64-aaaa-ia32cap", "b"))]);
		assert_eq!(floors.floor("b", HEADLINE, 13.0), None);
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
		let report = stored.report("b").unwrap();
		assert_eq!(report[HEADLINE][0]["pairs"], 10);
		std::fs::remove_dir_all(dir).unwrap();
	}
}
