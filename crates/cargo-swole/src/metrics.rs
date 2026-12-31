//! Measures as Kixel Quest's `metrics.json`, as a full report, and as tables to read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

use serde_json::{Map, Number, Value, json};

use crate::{Counter, Counts, Measure, Mode};

/// The most uncompressed bytes of `metrics.json` Kixel Quest can read from one run attempt
/// (8 MiB shared across a run attempt's `metrics.json` and `junit.xml` files; uploaded zip
/// archives also share a 1 MiB compressed limit).
const LIMIT: usize = 8 << 20;
/// The longest benchmark name Kixel Quest takes, in characters.
const NAME_LIMIT: usize = 1024;
/// The longest measure name Kixel Quest takes, in characters.
const MEASURE_LIMIT: usize = 64;
/// The exclusive magnitude limit for exact whole numbers in Kixel Quest's metrics and reports.
pub(crate) const WHOLE_LIMIT: u64 = 9_000_000_000_000_000;

/// The version of `sim`'s `--report` JSON, which changes only when a field changes meaning or
/// goes. Version 4 compares exact counts with spreads and distinguishes changes in scope
/// and declared work per call.
const SCHEMA_VERSION: u64 = 4;
/// Bench reports use dispatch samples per call for AMD IBS function profiles (2), drop
/// `alloc_profile`, `scaling`, `functions`, and each change's `cutoff` and `noise` (3), and add
/// top-level `clock_resolution_ns`, per-row `windows` with call reasons, and
/// `"verdict": "unresolved"` with structured `reason` on `change` (4). Version 5 drops `timers`
/// because `windows` already identifies self-timed benchmarks. Version 6 separates inconclusive
/// intervals from unchanged ones, reports timer and throughput changes, and probes clock overhead.
pub(crate) const BENCH_SCHEMA_VERSION: u64 = 6;

/// How far past no change a paired change's whole interval must lie for its verdict to flag it.
pub(crate) const PRACTICAL: f64 = 0.02;

/// What each call of a benchmark processes, as its `#[bench(bytes = ..)]` or `items` declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Throughput {
	Bytes(u64),
	Items(u64),
}

/// Which counts still compare when the scope or the work per call changed.
#[derive(Clone, Copy, Default)]
pub(crate) struct SimCompareGuard {
	pub scope_changed: bool,
	pub throughput_changed: Option<(Throughput, Throughput)>,
}

impl SimCompareGuard {
	pub fn new(base: &Counts, head: &Counts, name: &str) -> Self {
		// An added or removed benchmark has only one scope.
		if !base.counts.contains_key(name) || !head.counts.contains_key(name) {
			return Self::default();
		}
		Self {
			scope_changed: base.self_timed.contains(name) != head.self_timed.contains(name),
			throughput_changed: match (base.throughput.get(name), head.throughput.get(name)) {
				(Some(&b), Some(&h)) if b != h => Some((b, h)),
				_ => None,
			},
		}
	}

	pub fn comparable(self) -> bool {
		!self.scope_changed && self.throughput_changed.is_none()
	}

	/// A different scope invalidates even normalized measures. A different amount of
	/// work still compares per byte or item when the unit stayed the same.
	pub fn reason(self, measure: &str) -> Option<&'static str> {
		if self.scope_changed {
			return Some("scope_changed");
		}
		let (base, head) = self.throughput_changed?;
		let normalized = head.scale(base).is_some() && (measure.ends_with("/byte") || measure.ends_with("/item"));
		(!normalized).then_some("throughput_changed")
	}
}

impl Throughput {
	/// What the harness prints after `swole throughput `: `bytes` or `items`, then how many.
	pub(crate) fn parse(unit: &str, amount: &str) -> Option<Self> {
		let amount = amount.parse().ok().filter(|&n| n > 0)?;
		match unit {
			"bytes" => Some(Self::Bytes(amount)),
			"items" => Some(Self::Items(amount)),
			_ => None,
		}
	}

	/// Records `throughput` as `name`'s in `declared`, failing if it already holds another.
	pub fn agree(declared: &mut BTreeMap<String, Self>, name: &str, throughput: Self) -> Result<(), String> {
		match declared.insert(name.to_owned(), throughput) {
			Some(other) if other != throughput => {
				Err(format!("{name} declared two throughputs, {other:?} and {throughput:?}"))
			}
			_ => Ok(()),
		}
	}

	/// How many times what `base`'s calls each process this one's do, when both count the same
	/// unit.
	pub fn scale(self, base: Self) -> Option<f64> {
		match (self, base) {
			(Self::Bytes(_), Self::Bytes(_)) | (Self::Items(_), Self::Items(_)) => Some(self.amount() / base.amount()),
			_ => None,
		}
	}

	/// How many bytes or items each call processes.
	fn amount(self) -> f64 {
		match self {
			Self::Bytes(n) | Self::Items(n) => n as f64,
		}
	}

	/// What derives from a call's `measures`: each count's share of a byte or an item, its
	/// allocations' too, and from its native wall-clock `time`, how many it processes a second,
	/// each with the spread of what it derives from. A count or time the run did not measure
	/// derives nothing.
	pub fn measures(self, measures: &[Measure]) -> Vec<Measure> {
		let bytes = matches!(self, Self::Bytes(_));
		let (per, of) = if bytes {
			("byte", "bytes/s")
		} else {
			("item", "items/s")
		};
		let amount = self.amount();
		let mut out = Vec::new();
		for measure in measures {
			let unit = match (measure.name.as_str(), measure.unit, bytes) {
				("time", "ns", _) => {
					if measure.value > 0.0 && measure.spread.is_none_or(|(least, _)| least > 0.0) {
						let mut rate = Measure::new("throughput", amount * 1e9 / measure.value, of);
						rate.spread = measure
							.spread
							.map(|(least, most)| (amount * 1e9 / most, amount * 1e9 / least));
						out.push(rate);
					}
					continue;
				}
				(_, "instructions", true) => "instructions/byte",
				(_, "instructions", false) => "instructions/item",
				(_, "cycles", true) => "cycles/byte",
				(_, "cycles", false) => "cycles/item",
				(_, "events", true) => "events/byte",
				(_, "events", false) => "events/item",
				// A call's allocations sum over it as a count does; the most it held at once does not.
				("alloc_count", "allocations", true) => "allocations/byte",
				("alloc_count", "allocations", false) => "allocations/item",
				("alloc_bytes" | crate::heap::RETAINED_BYTES, "bytes", true) => "bytes/byte",
				("alloc_bytes" | crate::heap::RETAINED_BYTES, "bytes", false) => "bytes/item",
				(_, unit, _) if measure.recorded == Some(crate::recorded::Aggregation::Sum) => match (unit, bytes) {
					("count", true) => "count/byte",
					("count", false) => "count/item",
					("ns", true) => "ns/byte",
					("ns", false) => "ns/item",
					("bytes", true) => "bytes/byte",
					("bytes", false) => "bytes/item",
					_ => unreachable!("the harness declared a known counter unit"),
				},
				_ => continue,
			};
			let mut derived = Measure::new(&format!("{}/{per}", measure.name), measure.value / amount, unit);
			derived.spread = measure.spread.map(|(least, most)| (least / amount, most / amount));
			out.push(derived);
		}
		out
	}
}

/// A `metrics.json`: a few measures, each in its unit, of each sample's benchmarks.
pub struct File {
	/// Each measure's unit, by its name.
	pub units: BTreeMap<String, &'static str>,
	pub samples: Vec<Sample>,
}

/// One commit's values: the run's own, or another's, such as a paired comparison's base.
pub struct Sample {
	/// The commit's full ID, when it is not the run's.
	pub commit: Option<String>,
	/// Each benchmark's value of each measure, by the measure's name.
	pub values: BTreeMap<String, BTreeMap<String, Point>>,
}

/// One benchmark's value, and the least and most of its samples, when it took several.
pub struct Point {
	pub value: Number,
	pub spread: Option<(Number, Number)>,
}

impl Point {
	/// A count's point: its value, and the least and most of its samples when it took several.
	pub fn of(measure: &Measure) -> Result<Self, String> {
		Ok(Self {
			value: whole(measure.value)?,
			spread: measure
				.spread
				.map(|(least, most)| Ok::<_, String>((whole(least)?, whole(most)?)))
				.transpose()?,
		})
	}
}

impl From<Number> for Point {
	fn from(value: Number) -> Self {
		Self { value, spread: None }
	}
}

impl File {
	/// `counts` as one sample of the run's own commit: each series `counter` writes, of each
	/// benchmark, and its allocations, when it has them.
	pub fn counts(counts: &Counts, counter: &Counter) -> Result<Self, String> {
		let mut units = BTreeMap::new();
		let mut aggregations = BTreeMap::new();
		let allocs = crate::heap::fingerprint(&counts.fingerprint, crate::Mode::Sim);
		let mut values = BTreeMap::new();
		for (name, details) in &counts.details {
			// Each benchmark's series carry the hash of the variables it read beside the host's.
			let env = counts.env.get(name).cloned().unwrap_or_default();
			let series = counter.series(&env.label(&counts.fingerprint));
			units.extend(series.iter().map(|(_, measure, unit)| (measure.clone(), *unit)));
			let allocs = env.label(&allocs);
			let mut measures = BTreeMap::new();
			for (detail, measure, _) in &series {
				let found = details
					.iter()
					.find(|found| found.name == *detail)
					.ok_or_else(|| format!("{name} has no {detail}"))?;
				measures.insert(measure.clone(), Point::of(found)?);
			}
			for (series, unit, found) in crate::heap::series(details, &allocs) {
				units.insert(series.clone(), unit);
				measures.insert(series, Point::of(found)?);
			}
			for (series, found) in
				crate::recorded::series(details, &env.label(&counts.fingerprint), &mut units, &mut aggregations)?
			{
				measures.insert(series, Point::of(found)?);
			}
			values.insert(name.clone(), measures);
		}
		Ok(Self {
			units,
			samples: vec![Sample { commit: None, values }],
		})
	}

	/// The file's JSON, refusing what Kixel Quest would.
	pub fn json(&self) -> Result<String, String> {
		for measure in self.units.keys() {
			if measure.chars().count() > MEASURE_LIMIT {
				return Err(format!("the measure {measure} is longer than Kixel Quest takes"));
			}
		}
		let mut samples = Vec::new();
		for sample in &self.samples {
			let mut metrics = Map::new();
			for (name, points) in &sample.values {
				if name.is_empty() || name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
					return Err(format!("Kixel Quest takes no benchmark named {name:?}"));
				}
				let mut measures = Map::new();
				for (measure, point) in points {
					if !self.units.contains_key(measure) {
						return Err(format!("{name}'s measure {measure} has no unit"));
					}
					let mut value = json!({ "value": point.value });
					if let Some((lower, upper)) = &point.spread {
						value["lower_value"] = lower.clone().into();
						value["upper_value"] = upper.clone().into();
					}
					measures.insert(measure.clone(), value);
				}
				metrics.insert(name.clone(), Value::Object(measures));
			}
			if metrics.is_empty() {
				continue;
			}
			let mut sample_json = Map::new();
			if let Some(commit) = &sample.commit {
				sample_json.insert("commit".to_owned(), commit.clone().into());
			}
			sample_json.insert("metrics".to_owned(), Value::Object(metrics));
			samples.push(Value::Object(sample_json));
		}
		if samples.is_empty() {
			return Err("no benchmark to write".to_owned());
		}
		let file = json!({ "units": self.units, "samples": samples });
		let text = format!("{file}\n");
		if text.len() > LIMIT {
			return Err(format!(
				"metrics.json is {} bytes, over the {LIMIT} inflated bytes Kixel Quest reads",
				text.len()
			));
		}
		Ok(text)
	}

	/// Writes the file at `path`.
	pub fn write(&self, path: &Path) -> Result<(), String> {
		write(path, &self.json()?)
	}
}

/// A count, which is whole, as a JSON number: negative only for a net change, as
/// `retained_bytes` and `setup_bytes`.
fn whole(value: f64) -> Result<Number, String> {
	if value.fract() != 0.0 || value.abs() >= WHOLE_LIMIT as f64 {
		return Err(format!("{value} is not a count"));
	}
	Ok((value as i64).into())
}

/// Writes `text` at `path`, creating its directory.
fn write(path: &Path, text: &str) -> Result<(), String> {
	use std::io::Write as _;
	let failed = |e| format!("cannot write {}: {e}", path.display());
	let metadata = match std::fs::metadata(path) {
		Ok(meta) if !meta.is_file() => {
			// Streams and devices have no document to replace. Never rename over them.
			return std::fs::write(path, text).map_err(failed);
		}
		Ok(meta) => Some(meta),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
		Err(e) => return Err(failed(e)),
	};
	// Keep symlinks intact. For a dangling link there is no existing file to truncate.
	let target;
	let path = if path.is_symlink() {
		if metadata.is_none() {
			return std::fs::write(path, text).map_err(failed);
		}
		target = path.canonicalize().map_err(failed)?;
		target.as_path()
	} else {
		path
	};

	if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
		std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	}
	// Exclusive creation never truncates a sibling (or follows a symlink). Only a complete
	// document replaces the destination, in one rename on the same filesystem.
	let pid = std::process::id();
	for n in 0.. {
		let tmp = path.with_file_name(format!(".swole-{pid}-{n}.tmp"));
		if tmp == path {
			continue;
		}
		let mut options = std::fs::File::options();
		options.create_new(true).write(true);
		#[cfg(unix)]
		if let Some(meta) = &metadata {
			use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
			options.mode(meta.permissions().mode() & 0o777);
		}
		let mut file = match options.open(&tmp) {
			Ok(file) => file,
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
			Err(e) => return Err(failed(e)),
		};
		let scratch = crate::ScratchFile::new(&tmp);
		file.write_all(text.as_bytes()).map_err(failed)?;
		drop(file);
		std::fs::rename(&tmp, path).map_err(failed)?;
		scratch.disarm();
		return Ok(());
	}
	unreachable!("some name is free")
}

/// Every measure of every benchmark a run took, as JSON: what `--report` writes.
pub struct Report(Value);

/// The base commit in a comparison report, with its fingerprint and host when they differ.
pub struct ReportBase<'a> {
	pub commit: &'a str,
	pub host: Option<(&'a str, &'a str)>,
}

impl Report {
	/// A report of a `mode` run under `fingerprint`, whose host `describe`s itself so, against the
	/// commit `base` when it has one, of each benchmark's measures by side.
	pub fn new(
		mode: crate::Mode,
		(fingerprint, host): (&str, &str),
		base: Option<ReportBase<'_>>,
		benchmarks: BTreeMap<String, Map<String, Value>>,
	) -> Self {
		let mut report = json!({
			"schema_version": if mode == crate::Mode::Bench { BENCH_SCHEMA_VERSION } else { SCHEMA_VERSION },
			"mode": mode.name(),
			"fingerprint": fingerprint,
			"host": host.lines().collect::<Vec<_>>(),
			"benchmarks": benchmarks,
		});
		if let Some(base) = base {
			report["base"] = base.commit.into();
			if let Some((fingerprint, host)) = base.host {
				report["base_fingerprint"] = fingerprint.into();
				report["base_host"] = json!(host.lines().collect::<Vec<_>>());
			}
		}
		Self(report)
	}

	/// Records the host monotonic clock's tick resolution in nanoseconds.
	pub fn clock_resolution_ns(&mut self, ns: f64) {
		self.0["clock_resolution_ns"] = number(ns);
	}

	/// Records the median duration of an empty clock bracket in nanoseconds.
	pub fn clock_overhead_ns(&mut self, ns: f64) {
		self.0["clock_overhead_ns"] = number(ns);
	}

	/// Records what the host let the run do, as `swole doctor --json` prints it, or why that is unknown.
	pub fn capabilities(&mut self, checks: Result<Vec<crate::doctor::Check>, String>) {
		self.0["capabilities"] = match checks {
			Ok(checks) => crate::doctor::document(None, &checks),
			Err(why) => json!({ "schema_version": crate::doctor::SCHEMA_VERSION, "error": why }),
		};
	}

	/// Share the same bytes between the file and stdout. Finish any file before publishing stdout.
	pub fn write(&self, path: Option<&Path>, stdout: bool) -> Result<(), String> {
		let text = format!("{:#}\n", self.0);
		if let Some(path) = path {
			write(path, &text)?;
			eprintln!("swole: wrote {}", path.display());
		}
		if stdout {
			crate::write_stdout(&text)?;
		}
		Ok(())
	}
}

/// Each measure of `measures` as a report holds it: its value and unit by name, and the least and
/// most of its samples when it took several.
pub fn side(measures: &[Measure]) -> Value {
	let mut side = Map::new();
	for measure in measures {
		let value = match measure.spread {
			None => json!({ "value": number(measure.value), "unit": measure.unit }),
			Some((least, most)) => {
				// One rule for all three, which rounding keeps in order, so the bounds hold the median.
				let exact = [least, measure.value, most]
					.iter()
					.all(|v| v.fract() == 0.0 && v.abs() < WHOLE_LIMIT as f64);
				let number = |value: f64| if exact { number(value) } else { rounded(value) };
				json!({
					"value": number(measure.value),
					"unit": measure.unit,
					"lower": number(least),
					"upper": number(most),
				})
			}
		};
		side.insert(measure.name.clone(), value);
	}
	crate::heap::label(measures, &mut side);
	Value::Object(side)
}

/// The report of a `sim` count of the working tree, against `base`'s counts, from the commit
/// `sha`, when given.
pub fn report(counts: &Counts, base: Option<&Counts>, counter: &Counter, sha: Option<&str>) -> Report {
	let names: BTreeSet<&String> = counts
		.counts
		.keys()
		.chain(base.into_iter().flat_map(|base| base.counts.keys()))
		.collect();
	// A standalone run's own findings; a comparison's causes say why it moved instead.
	let mut findings = if base.is_none() {
		counts.findings()
	} else {
		BTreeMap::new()
	};
	let mut benchmarks = BTreeMap::new();
	for name in names {
		let mut entry = Map::new();
		if let Some(found) = findings.remove(name) {
			entry.insert(
				"findings".to_owned(),
				found.iter().map(crate::diagnose::Finding::report).collect(),
			);
		}
		let before = base.and_then(|base| base.measures(name));
		let after = counts.measures(name);
		if let Some(measures) = &before {
			entry.insert("base".to_owned(), side(measures));
		}
		if let Some(measures) = &after {
			entry.insert("head".to_owned(), side(measures));
		}
		let guard = base.map_or(SimCompareGuard::default(), |base| {
			SimCompareGuard::new(base, counts, name)
		});
		if let (Some(base), Some(before), Some(after)) = (base, before, after) {
			entry.insert("change".to_owned(), changes(&before, &after, guard));
			if guard.scope_changed {
				entry.insert(
					"scope_changed".to_owned(),
					json!({
						"base_self_timed": base.self_timed.contains(name),
						"head_self_timed": counts.self_timed.contains(name),
					}),
				);
			}
			if guard.comparable() {
				if let Some(cause) = crate::diagnose::sim_cause(&before, &after) {
					entry.insert("cause".to_owned(), json!(cause));
				}
				crate::attribution::report(&mut entry, base, counts, name);
			}
		} else if base.is_none()
			&& let Some(hot) = crate::hot::report(counts, name)
		{
			entry.insert("functions".to_owned(), hot);
		}
		let mut sites = Map::new();
		for (side, counts) in base.map(|base| ("base", base)).into_iter().chain([("head", counts)]) {
			if let Some(found) = counts.sites.get(name) {
				sites.insert(side.to_owned(), crate::sites::report(found));
			}
		}
		// Per-side profiles are measurements. Only the movers depend on comparability.
		if !sites.is_empty() {
			entry.insert("alloc_sites".to_owned(), Value::Object(sites));
		}
		inputs(&mut entry, counts, base, name);
		if let Some(text) = text_bytes(base.and_then(|base| base.text.get(name)), counts.text.get(name)) {
			entry.insert("text_bytes".to_owned(), text);
		}
		// A job repeats as a whole, even for a serial benchmark beside a threaded one.
		let threaded = counts.threaded.contains(name) || base.is_some_and(|base| base.threaded.contains(name));
		entry.insert("threaded".to_owned(), threaded.into());
		if !guard.scope_changed
			&& (counts.self_timed.contains(name) || base.is_some_and(|base| base.self_timed.contains(name)))
		{
			entry.insert("self_timed".to_owned(), true.into());
		}
		benchmarks.insert(name.clone(), entry);
	}
	let base_sha = sha.map(|commit| ReportBase {
		commit,
		host: base
			.filter(|base| base.fingerprint != counts.fingerprint)
			.map(|base| (base.fingerprint.as_str(), base.host.as_str())),
	});
	let mut report = Report::new(
		crate::Mode::Sim,
		(&counts.fingerprint, &counts.host),
		base_sha,
		benchmarks,
	);
	sim_hid(&mut report, counter, counts, base);
	report.capabilities(Ok(crate::doctor::counted(counter)));
	report
}

/// Compare like measures before rounding either side for display. A ratio compares the
/// reported medians, while a verdict compares the full spreads, including their endpoints.
fn changes(base: &[Measure], head: &[Measure], guard: SimCompareGuard) -> Value {
	let mut changes = Map::new();
	let mut add = |b: &Measure, h: &Measure, b_sampled: bool, h_sampled: bool| {
		// Two signed heap counts can each be exact but differ by more than an f64 can
		// represent as an integer.
		let delta = if [b.value, h.value]
			.iter()
			.all(|v| v.fract() == 0.0 && v.abs() < WHOLE_LIMIT as f64)
		{
			Value::from(h.value as i64 - b.value as i64)
		} else {
			number(h.value - b.value)
		};
		let mut change = json!({ "delta": delta, "unit": h.unit });
		let ratio = h.value / b.value;
		if ratio.is_finite() {
			change["ratio"] = ratio.into();
		}
		let sampled = b_sampled || h_sampled;
		if sampled {
			change["sampled"] = true.into();
		}
		if let Some(reason) = guard
			.reason(&h.name)
			.or_else(|| (sampled && b.spread.is_none() && h.spread.is_none()).then_some("no_spread"))
		{
			change["verdict"] = "unresolved".into();
			change["reason"] = reason.into();
		} else if sampled {
			change["verdict"] = if overlaps((b.value, b.spread), (h.value, h.spread)) {
				"within_spread"
			} else {
				"beyond_spread"
			}
			.into();
		}
		changes.insert(h.name.clone(), change);
	};
	for h in head {
		if let Some(b) = base.iter().find(|b| b.name == h.name && b.unit == h.unit) {
			add(b, h, b.spread.is_some(), h.spread.is_some());
		}
	}
	if let (Some((b, bs)), Some((h, hs))) = (crate::heap::churn(base), crate::heap::churn(head)) {
		add(&b, &h, bs, hs);
	}
	Value::Object(changes)
}

/// What SwoleSim hid from a `sim` run into its `report`: the host's CPU features its CPU lacks,
/// and the benchmarks either side lists natively alone, which no count has.
fn sim_hid(report: &mut Report, counter: &Counter, head: &Counts, base: Option<&Counts>) {
	let skipped: BTreeSet<&String> = head
		.skipped
		.iter()
		.chain(base.into_iter().flat_map(|base| &base.skipped))
		.collect();
	report.0["hidden_cpu_features"] = json!(counter.hidden_cpu_features());
	report.0["skipped_by_sim"] = json!(skipped);
}

/// The size in bytes of the `.text` of the executable a benchmark ran on each side, as a report
/// holds it, or none when neither side has one.
pub fn text_bytes(base: Option<&u64>, head: Option<&u64>) -> Option<Value> {
	let mut sides = Map::new();
	for (side, bytes) in [("base", base), ("head", head)] {
		if let Some(bytes) = bytes {
			sides.insert(side.to_owned(), (*bytes).into());
		}
	}
	(!sides.is_empty()).then_some(Value::Object(sides))
}

/// What `name` read of its host into its report `entry`: the head's, or the base's when the head
/// lacks it, with the base's hash beside when the two differ.
fn inputs(entry: &mut Map<String, Value>, head: &Counts, base: Option<&Counts>, name: &str) {
	let side = if head.counts.contains_key(name) {
		head
	} else {
		match base {
			Some(base) => base,
			None => return,
		}
	};
	let env = side.env.get(name).cloned().unwrap_or_default();
	entry.insert("env".to_owned(), env.hash().into());
	if let Some(base) = base.filter(|base| base.counts.contains_key(name) && !std::ptr::eq(*base, side)) {
		let before = base.env.get(name).cloned().unwrap_or_default();
		if before != env {
			entry.insert("base_env".to_owned(), before.hash().into());
		}
	}
	if !env.run.is_empty() {
		entry.insert(
			"variables".to_owned(),
			env.run.keys().cloned().collect::<Vec<_>>().into(),
		);
	}
	if !env.build.is_empty() {
		// Names alone: a value may be a secret.
		let names: BTreeSet<&str> = env
			.build
			.iter()
			.map(|line| line.split_once('=').map_or(line.as_str(), |(name, _)| name))
			.collect();
		entry.insert(
			"build_variables".to_owned(),
			names.into_iter().collect::<Vec<_>>().into(),
		);
	}
	if let Some(files) = side.files.get(name).filter(|files| !files.is_empty()) {
		entry.insert("files".to_owned(), files.clone().into());
	}
}

/// A measure's value as JSON: a whole number as one, else five significant digits, more than any
/// run resolves.
pub fn number(value: f64) -> Value {
	if value.fract() == 0.0 && value.abs() < WHOLE_LIMIT as f64 {
		return (value as i64).into();
	}
	rounded(value)
}

/// `value` to five significant digits, which keeps any values in order, whole or not.
fn rounded(value: f64) -> Value {
	let rounded: f64 = format!("{value:.4e}").parse().expect("a float reads back");
	Number::from_f64(rounded).map_or(Value::Null, Value::Number)
}

/// A standalone `sim`'s headline table: each benchmark's instructions and estimated cycles, in the
/// order of their names.
pub fn table(counts: &Counts) -> String {
	let shown = counts.shown();
	let rows = shown
		.iter()
		.map(|(name, measures)| Row {
			name,
			cells: format!(
				"{} | {}",
				cell(find(measures, "instructions", "instructions"), "instructions"),
				cell(find(measures, crate::profile::ESTIMATED, "cycles"), "cycles")
			),
			rank: Rank::Held,
			impact: 0.0,
			cause: None,
		})
		.collect();
	headline("instructions | estimated cycles", "---:|---:", rows).0
}

/// The measure of `side` named `name` in `unit`.
fn find<'a>(side: &'a [Measure], name: &str, unit: &str) -> Option<&'a Measure> {
	side.iter().find(|measure| measure.name == name && measure.unit == unit)
}

/// A table's cell of a measure in `unit`: marked [`SAMPLED`] with the least and most of its samples
/// when it took several, or `-` for none.
fn cell(found: Option<&Measure>, unit: &str) -> String {
	match found {
		Some(Measure {
			value,
			spread: Some((least, most)),
			..
		}) => format!(
			"{SAMPLED}{} ({} to {})",
			shown(*value, unit),
			shown(*least, unit),
			shown(*most, unit)
		),
		Some(found) => shown(found.value, unit),
		None => "-".to_owned(),
	}
}

/// What marks a value sampled, the median of counts another thread or the scheduler moves, rather
/// than one exact count.
pub const SAMPLED: &str = "~";

/// A change from `base` to `head`, each a value and the least and most of its samples when
/// sampled, as a table shows it: from an exact base of zero, the absolute change, and from a
/// sampled base whose spread holds zero, that and the least and most its spreads allow.
pub fn change(base: Reading, head: Reading) -> String {
	verdict(Mode::Sim, relative(base, head), base, head)
}

fn relative(base: Reading, head: Reading) -> String {
	if base.0 == 0.0 || base.1.is_some_and(|(least, most)| least <= 0.0 && 0.0 <= most) {
		return difference(base, head);
	}
	format!("{:+.2}%", (head.0 - base.0) / base.0 * 100.0)
}

/// A measure's value and optional sample range.
type Reading = (f64, Option<(f64, f64)>);

/// An exact value occupies just one point, including at either endpoint of a sampled range.
fn range((value, spread): Reading) -> (f64, f64) {
	spread.unwrap_or((value, value))
}

pub fn overlaps(base: Reading, head: Reading) -> bool {
	overlap(range(base), range(head))
}

/// The signed difference for a zero base or a measure that may be negative.
fn difference(base: Reading, head: Reading) -> String {
	let mut change = signed(head.0 - base.0);
	if base.1.is_some() || head.1.is_some() {
		let (base_least, base_most) = range(base);
		let (head_least, head_most) = range(head);
		change += &format!(
			" ({} to {})",
			signed(head_least - base_most),
			signed(head_most - base_least)
		);
	}
	change
}

/// A single native reading can still move, so only sim can compare it against a spread.
fn has_verdict(mode: Mode, base: Reading, head: Reading) -> bool {
	match mode {
		Mode::Sim => base.1.is_some() || head.1.is_some(),
		Mode::Bench => base.1.is_some() && head.1.is_some(),
	}
}

fn verdict(mode: Mode, change: String, base: Reading, head: Reading) -> String {
	if base.1.is_none() && head.1.is_none() {
		change
	} else if !has_verdict(mode, base, head) {
		format!("{SAMPLED}{change}")
	} else if overlaps(base, head) {
		format!("{SAMPLED}{change} (within spread)")
	} else {
		format!("{change} (beyond spread)")
	}
}

/// Whether two sampled values' spreads overlap, so neither tells them apart.
pub fn overlap((base_least, base_most): (f64, f64), (head_least, head_most): (f64, f64)) -> bool {
	head_least <= base_most && base_least <= head_most
}

/// A sampled change holds within the spread. An exact one holds when it displays as zero.
fn held(mode: Mode, base: &Measure, head: &Measure) -> bool {
	if has_verdict(mode, (base.value, base.spread), (head.value, head.spread)) {
		return overlaps((base.value, base.spread), (head.value, head.spread));
	}
	let delta = (head.value - base.value).abs();
	match head.unit {
		"%" => delta < 0.005,
		_ if base.value == 0.0 || crate::heap::signed(&head.name) => delta == 0.0,
		_ => delta / base.value.abs() < 0.00005,
	}
}

/// `value` with its sign, whole when it is, else to three decimals, or in scientific notation when
/// three decimals would show it as zero.
fn signed(value: f64) -> String {
	if value.fract() == 0.0 {
		format!("{value:+}")
	} else if value.abs() < 0.0005 {
		format!("{value:+.2e}")
	} else {
		format!("{value:+.3}")
	}
}

/// A measure's value as a table shows it, in its unit.
pub fn shown(value: f64, unit: &str) -> String {
	// A ratio reads alike whole or not.
	let ratio = matches!(unit, "ratio" | "MPKI" | "CPUs" | "instructions/cycle");
	let number = if ratio && value.abs() < 100.0 {
		format!("{value:.3}")
	} else if value.fract() == 0.0 {
		format!("{value}")
	} else if value.abs() >= 100.0 {
		format!("{value:.1}")
	} else if value != 0.0 && value.abs() < 0.001 {
		// A per-byte count of a large input, which fixed decimals would show as zero.
		format!("{value:.2e}")
	} else {
		format!("{value:.3}")
	};
	match unit {
		// A measure whose name says what it counts, such as `cache MPKI:u`.
		"events" | "instructions" | "cycles" | "instructions/cycle" | "ratio" | "MPKI" | "count" => number,
		"%" => format!("{value:.2}%"),
		"bytes/s" => rate(value, 1024.0, &["B/s", "KiB/s", "MiB/s", "GiB/s", "TiB/s"]),
		"items/s" => rate(
			value,
			1000.0,
			&["items/s", "K items/s", "M items/s", "G items/s", "T items/s"],
		),
		unit => format!("{number} {unit}"),
	}
}

/// A rate `value` in the largest of `units`, each `step` times the last, it reaches.
fn rate(mut value: f64, step: f64, units: &[&str]) -> String {
	let mut unit = 0;
	while value >= step && unit + 1 < units.len() {
		value /= step;
		unit += 1;
	}
	format!("{value:.2} {}", units[unit])
}

/// Where a headline table's row sorts: the moved first, then benchmarks that are one-sided,
/// timer-changed, or unresolved, then those that held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
	Moved,
	OneSide,
	Held,
}

/// A headline table's row: its benchmark, its cells after the name, where it sorts, how far it
/// moved, and why it likely regressed, when its measures say.
pub struct Row<'a> {
	pub name: &'a String,
	pub cells: String,
	pub rank: Rank,
	pub impact: f64,
	pub cause: Option<String>,
}

/// A headline table of `rows` under the cells `header` names and `align`s, the largest changes
/// first within each rank, with a `likely cause` column when any row has one; and each benchmark
/// in that order, with whether it did not hold.
pub fn headline(header: &str, align: &str, mut rows: Vec<Row>) -> (String, Vec<(String, bool)>) {
	rows.sort_by(|a, b| {
		a.rank
			.cmp(&b.rank)
			.then(b.impact.total_cmp(&a.impact))
			.then(a.name.cmp(b.name))
	});
	let causes = rows.iter().any(|row| row.cause.is_some());
	let mut out = format!("| benchmark | {header} |");
	out += &if causes {
		format!(" likely cause |\n|---|{align}|---|\n")
	} else {
		format!("\n|---|{align}|\n")
	};
	for row in &rows {
		// A `|` in a name would split its cell.
		write!(out, "| {} | {} |", row.name.replace('|', "\\|"), row.cells).expect("a String takes every write");
		if causes {
			write!(out, " {} |", row.cause.as_deref().unwrap_or_default()).expect("a String takes every write");
		}
		out.push('\n');
	}
	let order = rows
		.into_iter()
		.map(|row| (row.name.clone(), row.rank != Rank::Held))
		.collect();
	(out, order)
}

/// How many benchmarks a suite may hold for its details to print every one's: a larger one's
/// print only those whose headline moved.
pub(crate) const SMALL: usize = 10;

/// Which benchmarks a details table prints, in the order the headline's table shows them, and
/// whether every row of each or only those that moved.
pub struct Pick {
	names: Vec<String>,
	every_row: bool,
	/// How many benchmarks it leaves out, and why.
	left_out: (usize, &'static str),
}

impl Pick {
	/// The benchmarks it picks, in their table's order.
	pub fn names(&self) -> &[String] {
		&self.names
	}

	/// From each benchmark in the order a table shows it and whether its headline moved: with
	/// `all`, every one and every row; else every one in a suite of at most [`SMALL`], or the moved
	/// alone, each with only the rows that moved.
	pub fn new(order: Vec<(String, bool)>, all: bool, paired: bool) -> Self {
		let total = order.len();
		let every = all || total <= SMALL;
		let names: Vec<String> = order
			.into_iter()
			.filter(|(_, moved)| every || *moved)
			.map(|(name, _)| name)
			.collect();
		let why = if paired { " whose headline held" } else { "" };
		Self {
			left_out: (total - names.len(), why),
			names,
			every_row: all,
		}
	}
}

/// A paired timing or an unresolved comparison overriding a change of medians.
pub struct Paired {
	pub change: String,
	pub held: bool,
}

impl Paired {
	/// A throughput's point change from its paired timing, `rate` over one.
	pub fn point(rate: f64) -> Self {
		Self {
			change: format!("{:+.2}%", rate * 100.0),
			held: rate.abs() < 0.00005,
		}
	}

	/// A throughput's change and 95% interval from its paired timing, each rate over one.
	pub fn rate(value: f64, lower: f64, upper: f64) -> Self {
		let note = if lower >= 1.0 - PRACTICAL && upper <= 1.0 + PRACTICAL {
			" (unchanged)"
		} else if lower > 1.0 + PRACTICAL || upper < 1.0 - PRACTICAL {
			""
		} else {
			" (inconclusive)"
		};
		Self {
			change: format!(
				"{:+.2}% ({:+.2}% to {:+.2}%){note}",
				(value - 1.0) * 100.0,
				(lower - 1.0) * 100.0,
				(upper - 1.0) * 100.0,
			),
			held: note == " (unchanged)",
		}
	}
}

/// Each measure of the benchmarks `pick` names beyond its headline, a row each, as a Markdown
/// table: with `before`, the base's beside the head's, and the change, which for a measure of a
/// benchmark `paired` names is the one its paired timing gives, rather than from its sides'
/// medians, and a percentage's in points; empty when no benchmark has any. A measure whose unit
/// differs by side, as a rate in bytes on one and items on the other, takes a row a side. Unless
/// `pick` takes every row, one that held is left out, and a note says what else is.
pub fn details(
	mode: Mode,
	before: Option<&BTreeMap<String, Vec<Measure>>>,
	after: &BTreeMap<String, Vec<Measure>>,
	paired: &BTreeMap<String, BTreeMap<String, Paired>>,
	pick: &Pick,
) -> String {
	let (mut rows, mut held_rows) = (String::new(), 0usize);
	for name in &pick.names {
		// A `|` in a name would split its cell.
		let shown_name = name.replace('|', "\\|");
		let head = after.get(name).map(Vec::as_slice).unwrap_or_default();
		let base = before.and_then(|before| before.get(name)).map(Vec::as_slice);
		let mut measures: Vec<(&str, &'static str)> = Vec::new();
		for measure in head.iter().chain(base.unwrap_or_default()) {
			if !measures
				.iter()
				.any(|&(name, unit)| name == measure.name && unit == measure.unit)
			{
				measures.push((&measure.name, measure.unit));
			}
		}
		for (measure, unit) in measures {
			match base {
				Some(base) => {
					let paired = paired.get(name).and_then(|measures| measures.get(measure));
					let (found_base, found_head) = (find(base, measure, unit), find(head, measure, unit));
					let change = match (found_base, found_head) {
						(Some(b), Some(a)) => {
							let held = paired.map_or_else(|| held(mode, b, a), |paired| paired.held);
							if !pick.every_row && held {
								held_rows += 1;
								continue;
							}
							match paired {
								// A paired measure's change is the one its pairing gives.
								Some(paired) => paired.change.clone(),
								None => {
									let (base, head) = ((b.value, b.spread), (a.value, a.spread));
									let text = if unit == "%" {
										format!("{:+.2} pp", a.value - b.value)
									} else if crate::heap::signed(measure) {
										difference(base, head)
									} else {
										relative(base, head)
									};
									verdict(mode, text, base, head)
								}
							}
						}
						(None, Some(_)) => "added".to_owned(),
						(Some(_), None) => "removed".to_owned(),
						(None, None) => unreachable!("every measure comes from one side"),
					};
					writeln!(
						rows,
						"| {shown_name} | {measure} | {} | {} | {change} |",
						cell(found_base, unit),
						cell(found_head, unit)
					)
				}
				None if before.is_some() => {
					writeln!(
						rows,
						"| {shown_name} | {measure} | - | {} | added |",
						cell(find(head, measure, unit), unit)
					)
				}
				None => writeln!(
					rows,
					"| {shown_name} | {measure} | {} |",
					cell(find(head, measure, unit), unit)
				),
			}
			.expect("a String takes every write");
		}
	}
	let mut out = String::new();
	if !rows.is_empty() {
		out += match before {
			Some(_) => "\n| benchmark | measure | base | head | change |\n|---|---|---:|---:|---:|\n",
			None => "\n| benchmark | measure | value |\n|---|---|---:|\n",
		};
		out += &rows;
	}
	let (left_out, why) = pick.left_out;
	let measures = |n: usize| {
		if n == 1 {
			"1 measure".to_owned()
		} else {
			format!("{n} measures")
		}
	};
	let omitted = match (left_out, held_rows) {
		(0, 0) => None,
		(0, rows) => Some(format!("{} that held", measures(rows))),
		(benchmarks, 0) => Some(format!("The other measures of {benchmarks} benchmarks{why}")),
		(benchmarks, rows) => Some(format!(
			"The other measures of {benchmarks} benchmarks{why}, and {} that held,",
			measures(rows)
		)),
	};
	if let Some(omitted) = omitted {
		writeln!(
			out,
			"\n{omitted} {} left out: --all-details prints them, and --report writes them.",
			if (left_out, held_rows) == (0, 1) { "is" } else { "are" }
		)
		.expect("a String takes every write");
	}
	out
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;

	/// Sim's counts of each named benchmark: its instructions, and three times as many cycles.
	fn counts(names: &[(&str, u64)]) -> Counts {
		let details = |ir: u64| {
			vec![
				Measure::new("instructions", ir as f64, "instructions"),
				Measure::new(crate::profile::ESTIMATED, 3.0 * ir as f64, "cycles"),
				Measure::new("data reads", 1.0, "events"),
			]
		};
		Counts {
			fingerprint: "x86_64-0123456789ab".to_owned(),
			environment: "x86_64-0123456789ab".to_owned(),
			host: String::new(),
			counts: names.iter().map(|(name, ir)| ((*name).to_owned(), *ir)).collect(),
			spread: Default::default(),
			threaded: Default::default(),
			self_timed: Default::default(),
			details: names
				.iter()
				.map(|(name, ir)| ((*name).to_owned(), details(*ir)))
				.collect(),
			functions: Default::default(),
			callers: Default::default(),
			sites: Default::default(),
			throughput: Default::default(),
			text: Default::default(),
			env: Default::default(),
			files: Default::default(),
			skipped: Default::default(),
			foreign: Default::default(),
		}
	}

	#[test]
	fn standalone_prints_the_costliest_alone() {
		let names: Vec<String> = (0..=crate::TRIAGED + 1).map(|n| format!("bench{n:03}")).collect();
		let suite = || {
			let mut counts = counts(&names.iter().map(|name| (name.as_str(), 100)).collect::<Vec<_>>());
			// The cheapest two, and one threaded, whose caveat goes with it.
			for (name, ir) in [("bench000", 1), ("bench001", 2)] {
				counts.counts.insert(name.to_owned(), ir);
				let details = counts.details.get_mut(name).unwrap();
				details[0].value = ir as f64;
				details[1].value = 3.0 * ir as f64;
			}
			counts.threaded.insert("bench001".to_owned());
			counts
		};
		let out = crate::standalone(suite(), false);
		let rows = |out: &str| {
			names
				.iter()
				.filter(|name| out.contains(&format!("\n| {name} | ")))
				.count()
		};
		assert_eq!(rows(&out), crate::TRIAGED, "{out}");
		assert!(!out.contains("bench000") && !out.contains("bench001"), "{out}");
		assert!(
			out.contains(&format!(
				"\n2 more benchmarks, ranked below these {} by estimated cycles, are left out of every table here: \
				 --all-details prints them, and --report writes them.\n",
				crate::TRIAGED
			)),
			"{out}"
		);
		let all = crate::standalone(suite(), true);
		assert_eq!(rows(&all), names.len(), "{all}");
		assert!(
			all.contains("Other threads ran beside bench001") && !all.contains("more benchmark"),
			"{all}"
		);
	}

	#[test]
	fn standalone_heads_each_benchmarks_instructions_and_estimated_cycles() {
		// More than `SMALL`, so no details table repeats the cycles.
		let names: Vec<String> = (0..=SMALL).map(|n| format!("bench{n:02}")).collect();
		let mut counts = counts(&names.iter().map(|name| (name.as_str(), 100)).collect::<Vec<_>>());
		let sampled = counts.details.get_mut("bench01").unwrap();
		sampled[0].spread = Some((90.0, 110.0));
		sampled[1].spread = Some((280.0, 330.0));
		let out = crate::standalone(counts, false);
		assert!(
			out.starts_with(
				"fingerprint: x86_64-0123456789ab\n\n\
				 | benchmark | instructions | estimated cycles |\n|---|---:|---:|\n\
				 | bench00 | 100 | 300 |\n\
				 | bench01 | ~100 (90 to 110) | ~300 (280 to 330) |\n\
				 | bench02 | 100 | 300 |\n"
			),
			"{out}"
		);
	}

	#[test]
	fn costliest_keeps_the_most_estimated_cycles() {
		let mut counts = counts(&[("a", 10), ("b", 40), ("c", 20), ("d", 30), ("e", 30)]);
		// Fewer instructions but more cycles: cycles rank, not instructions.
		counts.details.insert(
			"a".to_owned(),
			vec![Measure::new(crate::profile::ESTIMATED, 1000.0, "cycles")],
		);
		// Cycles tie with d's: more instructions first.
		counts.counts.insert("e".to_owned(), 31);
		counts.spread.insert("c".to_owned(), (19, 21));
		counts.threaded.insert("c".to_owned());
		counts.self_timed.insert("b".to_owned());
		assert_eq!(counts.costliest(3), 2);
		assert_eq!(counts.counts.keys().collect::<Vec<_>>(), ["a", "b", "e"]);
		assert_eq!(counts.details.keys().collect::<Vec<_>>(), ["a", "b", "e"]);
		// A left-out benchmark's caveats go with it.
		assert!(counts.spread.is_empty() && counts.threaded.is_empty());
		assert_eq!(counts.self_timed.iter().collect::<Vec<_>>(), ["b"]);
		assert_eq!(counts.costliest(3), 0);
	}

	/// Every row of each of `names`, in their order.
	fn every(names: &[&str]) -> Pick {
		Pick::new(
			names.iter().map(|name| ((*name).to_owned(), true)).collect(),
			true,
			true,
		)
	}

	#[test]
	fn prints_only_what_moved_in_a_large_suite() {
		let side = |cycles: f64, percent: f64| {
			vec![
				Measure::new("cycles:u", cycles, "events"),
				Measure::new("user time", 1.5, "ns"),
				Measure::new("kernel time share", percent, "%"),
			]
		};
		let names: Vec<String> = (0..12).map(|i| format!("b{i:02}")).collect();
		let base: BTreeMap<String, Vec<Measure>> = names.iter().map(|name| (name.clone(), side(100.0, 40.0))).collect();
		let mut head = base.clone();
		head.insert("b07".to_owned(), side(150.0, 42.5));
		// The table's order, the moved first; a large suite prints the moved alone, each row that held
		// left out, and a percentage's change in points.
		let order = |moved: &str| {
			std::iter::once((moved.to_owned(), true))
				.chain(
					names
						.iter()
						.filter(|name| *name != moved)
						.map(|name| (name.clone(), false)),
				)
				.collect::<Vec<_>>()
		};
		assert_eq!(
			details(
				Mode::Sim,
				Some(&base),
				&head,
				&BTreeMap::new(),
				&Pick::new(order("b07"), false, true)
			),
			"\n| benchmark | measure | base | head | change |\n|---|---|---:|---:|---:|\n\
			 | b07 | cycles:u | 100 | 150 | +50.00% |\n| b07 | kernel time share | 40.00% | 42.50% | +2.50 pp |\n\
			 \nThe other measures of 11 benchmarks whose headline held, and 1 measure that held, are left out: \
			 --all-details prints them, and --report writes them.\n"
		);
		// Every row of every one with --all-details.
		let all = details(
			Mode::Sim,
			Some(&base),
			&head,
			&BTreeMap::new(),
			&Pick::new(order("b07"), true, true),
		);
		assert_eq!(all.lines().count(), 3 + 12 * 3, "{all}");
		assert!(!all.contains("left out"), "{all}");
		// A small suite prints every benchmark, but still only the rows that moved.
		let few: BTreeMap<String, Vec<Measure>> = base.iter().take(3).map(|(k, v)| (k.clone(), v.clone())).collect();
		let mut moved = few.clone();
		moved.insert("b01".to_owned(), side(100.0, 41.0));
		let order = few.keys().map(|name| (name.clone(), false)).collect();
		assert_eq!(
			details(
				Mode::Sim,
				Some(&few),
				&moved,
				&BTreeMap::new(),
				&Pick::new(order, false, true)
			),
			"\n| benchmark | measure | base | head | change |\n|---|---|---:|---:|---:|\n\
			 | b01 | kernel time share | 40.00% | 41.00% | +1.00 pp |\n\
			 \n8 measures that held are left out: --all-details prints them, and --report writes them.\n"
		);
		// Without a base, a large suite prints no details, and says so.
		let order = names.iter().map(|name| (name.clone(), false)).collect();
		assert_eq!(
			details(
				Mode::Sim,
				None,
				&head,
				&BTreeMap::new(),
				&Pick::new(order, false, false)
			),
			"\nThe other measures of 12 benchmarks are left out: --all-details prints them, and --report writes them.\n"
		);
	}

	fn sim() -> Counter {
		Counter {
			probe: Box::new(crate::Fingerprint::fixture()),
			fingerprint: String::new(),
			host: String::new(),
		}
	}

	#[test]
	fn writes_one_sample_of_each_series_with_the_fingerprint_in_the_measure() {
		let mut counts = counts(&[("b::two", 20), ("a::one", 10)]);
		let two = counts.details.get_mut("b::two").unwrap();
		two[0].spread = Some((18.0, 25.0));
		two[1].spread = Some((54.0, 75.0));
		let text = File::counts(&counts, &sim()).unwrap().json().unwrap();
		assert_eq!(
			text,
			"{\"samples\":[{\"metrics\":{\"a::one\":{\"estimated cycles (x86_64-0123456789ab)\":{\"value\":30},\
			 \"instructions (x86_64-0123456789ab)\":{\"value\":10}},\
			 \"b::two\":{\"estimated cycles (x86_64-0123456789ab)\":{\"lower_value\":54,\"upper_value\":75,\"value\":60},\
			 \"instructions (x86_64-0123456789ab)\":{\"lower_value\":18,\"upper_value\":25,\"value\":20}}}}],\
			 \"units\":{\"estimated cycles (x86_64-0123456789ab)\":\"cycles\",\
			 \"instructions (x86_64-0123456789ab)\":\"instructions\"}}\n"
		);
	}

	#[test]
	fn reports_and_tables_each_measures_spread() {
		let mut counts = counts(&[("a", 10)]);
		counts.details.get_mut("a").unwrap()[1].spread = Some((27.0, 33.0));
		assert_eq!(
			details(Mode::Sim, None, &counts.details, &BTreeMap::new(), &every(&["a"])),
			"\n| benchmark | measure | value |\n|---|---|---:|\n| a | instructions | 10 |\n\
			 | a | estimated cycles | ~30 (27 to 33) |\n| a | data reads | 1 |\n"
		);
		let report = report(&counts, None, &sim(), None);
		assert_eq!(
			report.0["benchmarks"]["a"]["head"]["estimated cycles"],
			json!({ "value": 30, "unit": "cycles", "lower": 27, "upper": 33 })
		);
		assert_eq!(
			report.0["benchmarks"]["a"]["head"]["data reads"],
			json!({ "value": 1, "unit": "events" })
		);
	}

	#[test]
	fn tables_every_measure_beside_the_base() {
		let side = |cycles: f64| {
			vec![
				Measure::new("cycles:u", cycles, "events"),
				Measure::new("user time", 1.5, "ns"),
			]
		};
		let base = BTreeMap::from([("a".to_owned(), side(100.0)), ("gone".to_owned(), side(1.0))]);
		let head = BTreeMap::from([("a".to_owned(), side(150.0))]);
		assert_eq!(
			details(Mode::Sim, Some(&base), &head, &BTreeMap::new(), &every(&["a", "gone"])),
			"\n| benchmark | measure | base | head | change |\n|---|---|---:|---:|---:|\n\
			 | a | cycles:u | 100 | 150 | +50.00% |\n| a | user time | 1.500 ns | 1.500 ns | +0.00% |\n\
			 | gone | cycles:u | 1 | - | removed |\n| gone | user time | 1.500 ns | - | removed |\n"
		);
		assert_eq!(
			details(Mode::Sim, None, &BTreeMap::new(), &BTreeMap::new(), &every(&[])),
			""
		);
		// A rate in bytes on one side and items on the other takes a row each, with no change; a
		// paired rate's change is the one its pairing gives.
		let rate = |unit| vec![Measure::new("throughput", 10.0, unit)];
		let base = BTreeMap::from([("a".to_owned(), rate("items/s")), ("b".to_owned(), rate("bytes/s"))]);
		let head = BTreeMap::from([("a".to_owned(), rate("bytes/s")), ("b".to_owned(), rate("bytes/s"))]);
		assert_eq!(
			details(
				Mode::Sim,
				Some(&base),
				&head,
				&BTreeMap::from([(
					"b".to_owned(),
					BTreeMap::from([("throughput".to_owned(), Paired::point(0.25))])
				)]),
				&every(&["a", "b"])
			),
			"\n| benchmark | measure | base | head | change |\n|---|---|---:|---:|---:|\n\
			 | a | throughput | - | 10.00 B/s | added |\n| a | throughput | 10.00 items/s | - | removed |\n\
			 | b | throughput | 10.00 B/s | 10.00 B/s | +25.00% |\n"
		);

		// An exact side compares as a single point in the other side's spread.
		let sampled = |value: f64, spread: Option<(f64, f64)>| {
			let mut measure = Measure::new("alloc_count", value, "allocations");
			measure.spread = spread;
			BTreeMap::from([("a".to_owned(), vec![measure])])
		};
		let change = |base, head| {
			details(Mode::Sim, Some(&base), &head, &BTreeMap::new(), &every(&["a"]))
				.lines()
				.last()
				.unwrap()
				.to_owned()
		};
		assert_eq!(
			change(sampled(10.0, Some((8.0, 12.0))), sampled(11.0, Some((11.0, 13.0)))),
			"| a | alloc_count | ~10 allocations (8 allocations to 12 allocations) | ~11 allocations (11 allocations to \
			 13 allocations) | ~+10.00% (within spread) |"
		);
		assert!(
			change(sampled(10.0, Some((8.0, 12.0))), sampled(20.0, Some((19.0, 21.0))))
				.ends_with("| +100.00% (beyond spread) |")
		);
		assert!(
			change(sampled(10.0, None), sampled(20.0, Some((19.0, 21.0)))).ends_with("| +100.00% (beyond spread) |")
		);
		assert!(change(sampled(10.0, None), sampled(20.0, None)).ends_with("| +100.00% |"));

		// Retained bytes, which may be negative, change by their signed difference in bytes,
		// never a percentage, which across or below zero reads backwards.
		let retained = |value: f64, spread: Option<(f64, f64)>| {
			let mut measure = Measure::new("retained_bytes", value, "bytes");
			measure.spread = spread;
			BTreeMap::from([("a".to_owned(), vec![measure])])
		};
		assert_eq!(
			change(retained(-1024.0, None), retained(-512.0, None)),
			"| a | retained_bytes | -1024 bytes | -512 bytes | +512 |"
		);
		assert!(change(retained(-100.0, None), retained(100.0, None)).ends_with("| +200 |"));
		assert!(change(retained(1000.0, None), retained(1001.0, None)).ends_with("| +1 |"));
		// A per-item change too small for three decimals still shows.
		let per_item = |value: f64| {
			BTreeMap::from([(
				"a".to_owned(),
				vec![Measure::new("retained_bytes/item", value, "bytes/item")],
			)])
		};
		assert!(change(per_item(0.0064), per_item(0.0068)).ends_with("| +4.00e-4 |"));
		assert!(
			change(retained(-8.0, Some((-16.0, 0.0))), retained(8.0, Some((4.0, 12.0))))
				.ends_with("| +16 (+4 to +28) (beyond spread) |")
		);
		// One that held is left out, but any byte it moved is not.
		let moved = |base, head| {
			let pick = Pick::new(vec![("a".to_owned(), true)], false, false);
			details(Mode::Sim, Some(&base), &head, &BTreeMap::new(), &pick).contains("retained_bytes")
		};
		assert!(moved(retained(1e6, None), retained(1e6 + 1.0, None)));
		assert!(!moved(retained(-1e6, None), retained(-1e6, None)));
	}

	#[test]
	fn derives_each_measured_count_per_byte_and_the_rate_from_native_time() {
		let measures = [
			Measure::new("time", 500.0, "ns"),
			Measure::new("user time", 400.0, "ns"),
			Measure::new("instructions:u", 4096.0, "events"),
			Measure::new("IPC:u", 2.0, "instructions/cycle"),
			Measure::new("max RSS", 1.0, "bytes"),
		];
		assert_eq!(
			Throughput::Bytes(1024).measures(&measures),
			[
				Measure::new("throughput", 2048e6, "bytes/s"),
				Measure::new("instructions:u/byte", 4.0, "events/byte"),
			]
		);
		// sim's counts have no time, so no rate.
		let counted = [
			Measure::new("instructions", 300.0, "instructions"),
			Measure::new("estimated cycles", 600.0, "cycles"),
		];
		assert_eq!(
			Throughput::Items(3).measures(&counted),
			[
				Measure::new("instructions/item", 100.0, "instructions/item"),
				Measure::new("estimated cycles/item", 200.0, "cycles/item"),
			]
		);
		// A call's allocations derive as its counts do, each with its samples' spread; the most it
		// held at once derives nothing.
		let mut allocs = Measure::new("alloc_count", 8.0, "allocations");
		allocs.spread = Some((4.0, 12.0));
		let mut expected = Measure::new("alloc_count/item", 2.0, "allocations/item");
		expected.spread = Some((1.0, 3.0));
		assert_eq!(
			Throughput::Items(4).measures(&[
				allocs,
				Measure::new("peak_live_bytes", 64.0, "bytes"),
				Measure::new("retained_bytes", -64.0, "bytes"),
			]),
			[expected, Measure::new("retained_bytes/item", -16.0, "bytes/item")]
		);
		assert_eq!(Throughput::parse("bytes", "0"), None);
		assert_eq!(Throughput::parse("items", "7"), Some(Throughput::Items(7)));
		assert_eq!(shown(2048e6, "bytes/s"), "1.91 GiB/s");
		assert_eq!(shown(12.0, "bytes/s"), "12.00 B/s");
		assert_eq!(shown(1.5e6, "items/s"), "1.50 M items/s");
		assert_eq!(shown(4.0, "events/byte"), "4 events/byte");
		assert_eq!(shown(1.0 / 16384.0, "allocations/byte"), "6.10e-5 allocations/byte");
		assert_eq!(shown(0.0, "allocations/byte"), "0 allocations/byte");
	}

	#[test]
	fn reports_its_schema_version_and_each_derived_measure() {
		let mut counts = counts(&[("a", 300), ("b", 10)]);
		counts.throughput.insert("a".to_owned(), Throughput::Bytes(3));
		let counter = sim();
		let Report(report) = report(&counts, None, &counter, None);
		assert_eq!(report["schema_version"], 4);
		assert_eq!(
			report["benchmarks"]["a"]["head"]["instructions/byte"],
			json!({ "value": 100, "unit": "instructions/byte" })
		);
		assert!(report["benchmarks"]["b"]["head"].get("instructions/byte").is_none());
		assert!(report["benchmarks"]["a"]["head"]["estimated cycles/byte"].is_object());
		assert!(report["benchmarks"]["a"]["head"]["data reads/byte"].is_object());
	}

	#[test]
	fn writes_allocations_beside_the_headline_where_a_benchmark_has_them() {
		let mut counts = counts(&[("a", 10), ("b", 20)]);
		let mut peak = Measure::new("peak_live_bytes", 64.0, "bytes");
		peak.spread = Some((32.0, 64.0));
		counts
			.details
			.get_mut("a")
			.unwrap()
			.extend([Measure::new("alloc_count", 2.0, "allocations"), peak]);
		let json: Value = serde_json::from_str(&File::counts(&counts, &sim()).unwrap().json().unwrap()).unwrap();
		let fp = crate::heap::fingerprint("x86_64-0123456789ab", crate::Mode::Sim);
		assert_eq!(json["units"][format!("alloc_count ({fp})")], "allocations");
		assert_eq!(json["units"][format!("peak_live_bytes ({fp})")], "bytes");
		assert!(json["units"].get(format!("alloc_bytes ({fp})")).is_none());
		let a = &json["samples"][0]["metrics"]["a"];
		assert_eq!(a[format!("alloc_count ({fp})")], json!({ "value": 2 }));
		assert_eq!(
			a[format!("peak_live_bytes ({fp})")],
			json!({ "value": 64, "lower_value": 32, "upper_value": 64 })
		);
		assert_eq!(json["samples"][0]["metrics"]["b"].as_object().unwrap().len(), 2);
	}

	#[test]
	fn names_a_recorded_count_as_the_headline_beside_it() {
		let mut counts = counts(&[("a", 10)]);
		let name = "x".repeat(28);
		counts.details.get_mut("a").unwrap().push(Measure {
			recorded: Some(crate::recorded::Aggregation::Sum),
			..Measure::new(&name, 3.0, "count")
		});
		// A benchmark that read a variable, on the longest architecture's fingerprint.
		counts.fingerprint = "aarch64-0123456789ab".to_owned();
		let env = crate::inputs::Env {
			run: BTreeMap::from([("A".to_owned(), BTreeSet::from([None]))]),
			..Default::default()
		};
		let label = env.label(&counts.fingerprint);
		counts.env.insert("a".to_owned(), env);
		let json: Value = serde_json::from_str(&File::counts(&counts, &sim()).unwrap().json().unwrap()).unwrap();
		let series = format!("{name} ({label})");
		// The longest name a counter takes fits Kixel Quest's measure name.
		assert_eq!(series.chars().count(), MEASURE_LIMIT);
		assert_eq!(json["units"][&series], "count");
		assert_eq!(json["samples"][0]["metrics"]["a"][&series], json!({ "value": 3 }));
	}

	#[test]
	fn marks_a_sampled_value_and_compares_it_by_its_spread() {
		let mut sampled = counts(&[("a", 10), ("b", 200)]);
		sampled.spread.insert("b".to_owned(), (190, 210));
		assert_eq!(change((100.0, None), (150.0, None)), "+50.00%");
		assert_eq!(
			change((100.0, Some((90.0, 110.0))), (150.0, None)),
			"+50.00% (beyond spread)"
		);
		assert_eq!(
			change((100.0, Some((90.0, 110.0))), (105.0, Some((95.0, 115.0)))),
			"~+5.00% (within spread)"
		);
		assert_eq!(
			change((100.0, Some((90.0, 110.0))), (150.0, Some((140.0, 160.0)))),
			"+50.00% (beyond spread)"
		);
		assert_eq!(
			change((0.0, Some((0.0, 1.0))), (2.0, None)),
			"+2 (+1 to +2) (beyond spread)"
		);
		assert_eq!(
			change((0.0, Some((0.0, 1.0))), (2.0, Some((2.0, 3.0)))),
			"+2 (+1 to +3) (beyond spread)"
		);
		assert_eq!(change((0.0, None), (2.0, None)), "+2");
		assert_eq!(change((0.0, None), (0.5, None)), "+0.500");
		assert_eq!(
			change((1.0, Some((0.0, 2.0))), (2.0, Some((1.0, 3.0)))),
			"~+1 (-1 to +3) (within spread)"
		);
		// A table and a report give each measure's spread, or with none to hold it, the count's.
		sampled.details.remove("b");
		assert_eq!(
			table(&sampled),
			"| benchmark | instructions | estimated cycles |\n|---|---:|---:|\n\
			 | a | 10 | 30 |\n| b | ~200 (190 to 210) | - |\n"
		);
		let report = report(&sampled, None, &sim(), None);
		assert_eq!(
			report.0["benchmarks"]["b"]["head"]["instructions"],
			json!({ "value": 200, "unit": "instructions", "lower": 190, "upper": 210 })
		);
		// Rounded to five digits, by one rule, the bounds still hold the median.
		for (median, least, most) in [
			(408_648.5, 408_648.0, 408_649.0),
			(408_641.5, 408_641.0, 408_642.0),
			(408_649.0, 408_648.6, 408_649.6),
		] {
			let side = side(&[Measure {
				spread: Some((least, most)),
				..Measure::new("instructions:u", median, "events")
			}]);
			let [value, lower, upper] =
				["value", "lower", "upper"].map(|key| side["instructions:u"][key].as_f64().unwrap());
			assert!(lower <= value && value <= upper, "{side}");
		}
	}

	#[test]
	fn refuses_what_kixel_quest_would() {
		let json = |counts: &Counts| File::counts(counts, &sim())?.json();
		assert!(json(&counts(&[])).is_err());
		assert!(json(&counts(&[("a\nb", 1)])).is_err());
		assert!(json(&counts(&[("", 1)])).is_err());
		let long = "x".repeat(NAME_LIMIT + 1);
		assert!(json(&counts(&[(&long, 1)])).is_err());
		// Payloads over 1 MiB (Kixel Quest's compressed archive limit) succeed up to its 8 MiB
		// inflated limit, and fail past it.
		let entry_name = |i: usize| format!("{}:{i:05}", "b".repeat(894));
		let over_1mib_names: Vec<String> = (0..1_200).map(entry_name).collect();
		let over_1mib: Vec<(&str, u64)> = over_1mib_names.iter().map(|name| (name.as_str(), 1 << 50)).collect();
		let over_1mib_text = json(&counts(&over_1mib)).unwrap();
		assert!(over_1mib_text.len() > (1 << 20) && over_1mib_text.len() <= LIMIT);

		let prefix = "b".repeat(994);
		let mut file = File {
			units: BTreeMap::from([("m".to_owned(), "ns")]),
			samples: vec![Sample {
				commit: None,
				values: (0..8_216)
					.map(|i| {
						(
							format!("{prefix}:{i:05}"),
							BTreeMap::from([("m".to_owned(), Point::from(Number::from(1u64)))]),
						)
					})
					.collect(),
			}],
		};
		let base_len = file.json().unwrap().len();
		// Adding one entry adds `,"<name>":{"m":{"value":1}}` = 21 + name.len() bytes.
		let pad = LIMIT - base_len - 21;
		assert!((1..NAME_LIMIT).contains(&pad), "unexpected pad {pad}");
		file.samples[0].values.insert(
			"z".repeat(pad),
			BTreeMap::from([("m".to_owned(), Point::from(Number::from(1u64)))]),
		);
		let at_limit = file.json().unwrap();
		assert_eq!(at_limit.len(), LIMIT);

		file.samples[0].values.remove(&"z".repeat(pad));
		file.samples[0].values.insert(
			"z".repeat(pad + 1),
			BTreeMap::from([("m".to_owned(), Point::from(Number::from(1u64)))]),
		);
		assert_eq!(
			file.json().unwrap_err(),
			format!(
				"metrics.json is {} bytes, over the {LIMIT} inflated bytes Kixel Quest reads",
				LIMIT + 1
			)
		);
	}

	#[test]
	fn writes_another_commits_sample() {
		let measure = "time (aarch64-0123456789ab)";
		let value = |value: f64| BTreeMap::from([(measure.to_owned(), Number::from_f64(value).unwrap().into())]);
		let base = "a".repeat(40);
		let file = File {
			units: BTreeMap::from([(measure.to_owned(), "ns")]),
			samples: vec![
				Sample {
					commit: Some(base.clone()),
					values: BTreeMap::from([("a".to_owned(), value(2.5))]),
				},
				Sample {
					commit: None,
					values: BTreeMap::from([("a".to_owned(), value(2.0))]),
				},
				Sample {
					commit: Some("b".repeat(40)),
					values: BTreeMap::new(),
				},
			],
		};
		assert_eq!(
			file.json().unwrap(),
			format!(
				"{{\"samples\":[{{\"commit\":\"{base}\",\"metrics\":{{\"a\":{{\"time (aarch64-0123456789ab)\":\
				 {{\"value\":2.5}}}}}}}},\
				 {{\"metrics\":{{\"a\":{{\"time (aarch64-0123456789ab)\":{{\"value\":2.0}}}}}}}}],\
				 \"units\":{{\"time (aarch64-0123456789ab)\":\"ns\"}}}}\n"
			)
		);
	}
}
