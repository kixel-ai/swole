//! The first commit that regressed a benchmark, found by binary search in compare's warm worktree.

use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use serde_json::json;

use crate::compare::{Checkout, git};
use crate::{Counter, Counts, Measure, Mode, Options, attribution, diagnose, measure, metrics};

/// How a midpoint's reading sorts between the good commit's and the bad one's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Class {
	/// Within a quarter of the gap of the good reading or below it, and clear of the bad.
	Good,
	/// Within a quarter of the gap of the bad reading or above it, and clear of the good.
	Bad,
}

impl Class {
	fn name(self) -> &'static str {
		match self {
			Self::Good => "good",
			Self::Bad => "bad",
		}
	}
}

/// What one benchmark's headline counted: its value, and the least and most of its samples, which
/// are the value alone for a count taken once.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct Reading {
	value: f64,
	#[serde(rename = "lower")]
	least: f64,
	#[serde(rename = "upper")]
	most: f64,
	/// Whether it took several samples, even all alike, or was counted again to confirm it.
	sampled: bool,
}

impl Reading {
	fn new(value: f64, spread: Option<(f64, f64)>) -> Self {
		let (least, most) = spread.unwrap_or((value, value));
		Self {
			value,
			least,
			most,
			sampled: spread.is_some(),
		}
	}

	/// This reading with another count of the same commit's samples in its range.
	fn widen(self, other: Self) -> Self {
		Self {
			least: self.least.min(other.least),
			most: self.most.max(other.most),
			sampled: true,
			..self
		}
	}

	fn show(self) -> String {
		if !self.sampled {
			format!("{:.0}", self.value)
		} else {
			format!(
				"{}{:.0} ({:.0} to {:.0})",
				metrics::SAMPLED,
				self.value,
				self.least,
				self.most
			)
		}
	}
}

/// Which headline of a benchmark a bisect follows: a regression of either is one, and a cache-layout
/// change can move sim's estimated cycles with the instructions held.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
	Instructions,
	Cycles,
}

impl Kind {
	fn label(self) -> &'static str {
		match self {
			Self::Instructions => "instructions",
			Self::Cycles => crate::callgrind::ESTIMATED,
		}
	}

	/// What `counts` holds of this headline of `bench`.
	fn read(self, counts: &Counts, bench: &str) -> Option<Reading> {
		match self {
			Self::Instructions => {
				let value = *counts.counts.get(bench)? as f64;
				let spread = counts
					.spread
					.get(bench)
					.map(|&(least, most)| (least as f64, most as f64));
				Some(Reading::new(value, spread))
			}
			Self::Cycles => counts
				.measures(bench)?
				.into_iter()
				.find(|measure| measure.name == crate::callgrind::ESTIMATED)
				.map(|measure| Reading::new(measure.value, measure.spread)),
		}
	}
}

/// A headline both endpoints counted.
#[derive(Debug, PartialEq)]
struct Candidate {
	bench: String,
	kind: Kind,
	good: Reading,
	bad: Reading,
}

/// One commit in the walk, with repeated observations of it folded into its reading.
#[derive(Serialize)]
struct Step<'a> {
	#[serde(skip)]
	index: usize,
	commit: &'a str,
	subject: String,
	reading: Reading,
	verdict: Class,
}

/// Counts each commit between `good` and `bad`, as many as halving their span takes, and prints the
/// first that counts as `bad` does. Each builds in compare's cached worktree, so the caller's
/// working tree, index, and stash stay as they were and the build products of one step serve the next.
/// It assumes the history crosses from good to bad once.
pub fn bisect(args: &[String]) -> Result<(), String> {
	let (good, bad, rest) = match args {
		[good, bad, rest @ ..] if !good.starts_with('-') && !bad.starts_with('-') => (good, bad, rest),
		_ => return Err(format!("bisect takes a good and a bad commit\n\n{}", crate::USAGE)),
	};
	let (mode, rest) = split(rest)?;
	let options = Options::parse(&rest, mode, true)?;
	if options.all_details {
		return Err("bisect prints its own table: --all-details is for quick, sim, or bench".to_owned());
	}
	// Probed before anything builds, so a host that cannot count fails first.
	let counter = Counter::new(mode)?;
	let here = Path::new(".");
	let resolve = |rev: &str| git(here, &["rev-parse", "--verify", &format!("{rev}^{{commit}}")]);
	let (good_sha, bad_sha) = (resolve(good)?, resolve(bad)?);
	let chain = chain(&good_sha, &bad_sha, good, bad)?;
	let last = chain.len() - 1;
	// Every step builds in the one worktree, so each pays only for what its commit changed.
	let step = |index: usize, options: &Options| -> Result<Counts, String> {
		let sha = &chain[index];
		let label = describe(sha)?;
		let started = Instant::now();
		let counts = Checkout::new(sha, options)
			.and_then(|checkout| measure(&checkout.dir, &checkout.options, &counter, true))
			.map_err(|e| format!("{label}: {e}"))?;
		eprintln!("swole: counted {label} in {:.1}s", started.elapsed().as_secs_f64());
		Ok(counts)
	};
	let mut before = step(0, &options)?;
	let mut after = step(last, &options)?;
	// The host's own fingerprint: a commit that changes the repository's rustflags is what a
	// bisect looks for, as it is what `compare` measures, so the rustflags a build was given
	// label the series without keeping two counts apart.
	if before.environment != after.environment {
		return Err(format!(
			"{} counted under fingerprint {} and {} under {}: their counts do not compare",
			describe(&chain[0])?,
			before.environment,
			describe(&chain[last])?,
			after.environment
		));
	}
	let Candidate {
		bench,
		kind,
		good: low,
		bad: high,
	} = pick(candidates(&before, &after))
		.ok_or_else(|| format!("no benchmark counted clearly more at {bad} than at {good}: nothing regressed"))?;
	// Only the regressed benchmark builds and counts from here, so a step is as quick as one is.
	let mut only = options.clone();
	only.benchmarks = Some(std::iter::once(bench.clone()).collect());
	let mut measured = vec![(0, low), (last, high)];
	let environment = before.environment.clone();
	let probe = |index: usize, options: &Options| -> Result<(Counts, Reading, Option<Class>), String> {
		let counts = step(index, options)?;
		if counts.environment != environment {
			let label = describe(&chain[index])?;
			return Err(format!(
				"{label} counted under fingerprint {} and {good} under {environment}: their counts do not compare",
				counts.environment
			));
		}
		let Some(reading) = kind.read(&counts, &bench) else {
			let label = describe(&chain[index])?;
			return Err(format!("{label} counted no {} of {bench}", kind.label()));
		};
		Ok((counts, reading, classify(reading, low, high)))
	};
	let first = search(last, |index| {
		let (counts, reading, class) = probe(index, &only)?;
		let Some(class) = class else {
			return Err(format!(
				"{} counted {} of {bench} between {good}'s {} and {bad}'s {}, or over a range that spans both: the \
				 regression is spread over several commits, or the counts are too noisy, so no one is its first",
				describe(&chain[index])?,
				kind.label(),
				low.show(),
				high.show()
			));
		};
		// Keep the profiles only for the two commits bounding the remaining search.
		match class {
			Class::Good => before = counts,
			Class::Bad => after = counts,
		}
		measured.push((index, reading));
		Ok(class)
	})?;
	let mut base = before.measures(&bench).expect("the predecessor counted the benchmark");
	let mut head = after.measures(&bench).expect("the culprit counted the benchmark");
	// A native count can move, so confirm the verdict with fresh counts on both sides.
	// A simulated count repeats exactly.
	if mode == Mode::Quick {
		only.no_cache = true;
		for (index, want, original, measures) in [
			(first - 1, Class::Good, &before, &mut base),
			(first, Class::Bad, &after, &mut head),
		] {
			let (confirmation, again, class) = probe(index, &only)?;
			let (original, confirmed) = (original.label(&bench), confirmation.label(&bench));
			if original != confirmed {
				return Err(format!(
					"{} counted {bench} under fingerprint {original}, then {confirmed}: its quick counts do not compare",
					describe(&chain[index])?
				));
			}
			if class != Some(want) {
				return Err(format!(
					"{} did not count {} of {bench} the same twice, so quick cannot name the first bad commit: rerun, or \
					 count as sim",
					describe(&chain[index])?,
					kind.label()
				));
			}
			// The table shows the variation the two counts saw.
			let seen = measured
				.iter_mut()
				.find(|(at, _)| *at == index)
				.expect("the search counted both sides of its verdict");
			seen.1 = seen.1.widen(again);
			widen_measures(
				measures,
				&confirmation
					.measures(&bench)
					.expect("the confirmation counted the benchmark"),
			);
		}
	}
	let steps = measured
		.into_iter()
		.map(|(index, reading)| {
			let commit = &chain[index];
			Ok(Step {
				index,
				commit,
				subject: git(here, &["show", "--no-patch", "--format=%s", commit])?,
				reading,
				verdict: if index < first { Class::Good } else { Class::Bad },
			})
		})
		.collect::<Result<Vec<_>, String>>()?;
	let mut ordered: Vec<_> = steps.iter().collect();
	ordered.sort_unstable_by_key(|step| step.index);
	let (predecessor, culprit) = ordered
		.iter()
		.position(|step| step.index == first)
		.map(|index| (ordered[index - 1], ordered[index]))
		.expect("the search counted both sides of its verdict");
	let mut out = format!("first bad commit {} {}\n\n", culprit.commit, culprit.subject);
	out.push_str(&format!("{bench}, {} counted as {}\n\n", kind.label(), mode.name()));
	out.push_str("| commit | subject | count | verdict |\n|---|---|---:|---|\n");
	for step in ordered {
		out.push_str(&format!(
			"| {} | {} | {} | {} |\n",
			&step.commit[..12],
			step.subject.replace('|', "\\|"),
			step.reading.show(),
			step.verdict.name()
		));
	}
	let measure = if mode == Mode::Quick {
		"instructions:u"
	} else {
		kind.label()
	};
	let cause = diagnose::cause(&base, &head, None);
	if let Some(cause) = &cause {
		out.push_str(&format!("\nLikely cause: {cause}\n"));
	}
	let names = std::slice::from_ref(&bench);
	out.push_str(&attribution::table(&before, &after, names));
	out.push_str(&attribution::sites(&before, &after, names));
	if let Some(path) = &options.report {
		metrics::write_report(
			path,
			&json!({
				"schema_version": 1,
				"mode": "bisect",
				"count_mode": mode.name(),
				"culprit": culprit.commit,
				"predecessor": predecessor.commit,
				"benchmark": bench,
				"measure": measure,
				"steps": steps,
				"base_fingerprint": before.label(&bench),
				"fingerprint": after.label(&bench),
				"base": metrics::side(&base),
				"head": metrics::side(&head),
				"cause": cause,
				"attribution": attribution::report(&before, &after, &bench),
				"text_bytes": metrics::text_bytes(before.text.get(&bench), after.text.get(&bench)),
			}),
		)?;
		eprintln!("swole: wrote {}", path.display());
	}
	print!("{out}");
	Ok(())
}

/// Retain only measures observed in both quick counts and include both in each range.
fn widen_measures(measures: &mut Vec<Measure>, confirmation: &[Measure]) {
	measures.retain_mut(|measure| {
		let Some(again) = confirmation
			.iter()
			.find(|again| again.name == measure.name && again.unit == measure.unit)
		else {
			return false;
		};
		let reading = Reading::new(measure.value, measure.spread).widen(Reading::new(again.value, again.spread));
		measure.spread = Some((reading.least, reading.most));
		true
	});
}

/// The mode a bisect counts as, `sim` unless `--mode` says `quick`, and the arguments left for the
/// options.
fn split(args: &[String]) -> Result<(Mode, Vec<String>), String> {
	let mut mode = Mode::Sim;
	let mut rest = Vec::new();
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"--mode" => {
				let name = args.next().ok_or("--mode takes a value: quick or sim")?;
				mode = match Mode::parse(name) {
					Some(mode @ (Mode::Quick | Mode::Sim)) => mode,
					_ => {
						return Err(format!(
							"bisect counts as quick or sim, not {name}: a wall clock is too noisy to halve a span by"
						));
					}
				};
			}
			"--" => {
				rest.push(arg.clone());
				rest.extend(args.by_ref().cloned());
			}
			_ => rest.push(arg.clone()),
		}
	}
	Ok((mode, rest))
}

/// `good`, then each commit on `bad`'s first-parent history after it, oldest first, ending at `bad`.
fn chain(good_sha: &str, bad_sha: &str, good: &str, bad: &str) -> Result<Vec<String>, String> {
	let here = Path::new(".");
	let after = git(
		here,
		&[
			"rev-list",
			"--first-parent",
			"--reverse",
			&format!("{good_sha}..{bad_sha}"),
		],
	)?;
	let mut chain = vec![good_sha.to_owned()];
	chain.extend(after.lines().map(str::to_owned));
	if chain.len() == 1 {
		return Err(format!("{bad} is not after {good}: there is no commit to bisect"));
	}
	// A merge's second parent is a history git bisect would walk too, but halving it needs an order
	// its commits only have along one parent.
	let first = git(here, &["rev-parse", &format!("{}^", chain[1])]).unwrap_or_default();
	if first != good_sha {
		return Err(format!(
			"{good} is not on {bad}'s first-parent history, the only one bisect halves"
		));
	}
	Ok(chain)
}

/// The abbreviated `sha` and its subject.
fn describe(sha: &str) -> Result<String, String> {
	let subject = git(Path::new("."), &["show", "--no-patch", "--format=%s", sha])?;
	Ok(format!("{} {subject}", &sha[..12.min(sha.len())]))
}

/// Each headline both endpoints counted.
fn candidates(before: &Counts, after: &Counts) -> Vec<Candidate> {
	let mut out = Vec::new();
	for kind in [Kind::Instructions, Kind::Cycles] {
		for bench in after.counts.keys() {
			if let (Some(good), Some(bad)) = (kind.read(before, bench), kind.read(after, bench)) {
				out.push(Candidate {
					bench: bench.clone(),
					kind,
					good,
					bad,
				});
			}
		}
	}
	out
}

/// The headline that rose most as a share past the spreads of both sides, the one a regression hunt
/// is about.
fn pick(candidates: Vec<Candidate>) -> Option<Candidate> {
	let regressed: Vec<Candidate> = candidates.into_iter().filter(|c| c.bad.least > c.good.most).collect();
	if regressed.len() > 1 {
		eprintln!(
			"swole: {} headlines regressed; bisecting the one that rose most",
			regressed.len()
		);
	}
	let share = |c: &Candidate| {
		if c.good.value == 0.0 {
			f64::INFINITY
		} else {
			(c.bad.value - c.good.value) / c.good.value
		}
	};
	regressed.into_iter().max_by(|a, b| share(a).total_cmp(&share(b)))
}

/// Which side of the gap between `good`'s samples and `bad`'s a midpoint's `probe` falls on, none in
/// the middle half of it, or where its samples reach into the other side's, where one commit's change
/// cannot be told from several's or from noise. The gap runs from the most `good` sampled to the
/// least `bad` did, so each endpoint's own samples fit its side.
fn classify(probe: Reading, good: Reading, bad: Reading) -> Option<Class> {
	let gap = bad.least - good.most;
	// Every sample must fall on the side's part of the gap, as one sample that does not could
	// have been the other side's.
	if probe.most <= good.most + gap / 4.0 {
		Some(Class::Good)
	} else if probe.least >= bad.least - gap / 4.0 {
		Some(Class::Bad)
	} else {
		None
	}
}

/// The index of the first commit `class` calls bad, given commit 0 is good and commit `last` is
/// bad, probing each midpoint of what is left.
fn search(last: usize, mut class: impl FnMut(usize) -> Result<Class, String>) -> Result<usize, String> {
	let (mut good, mut bad) = (0, last);
	while bad - good > 1 {
		let mid = good + (bad - good) / 2;
		match class(mid)? {
			Class::Good => good = mid,
			Class::Bad => bad = mid,
		}
	}
	Ok(bad)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finds_each_possible_first_bad_commit() {
		for last in 1..=40 {
			for first in 1..=last {
				let mut probes = 0;
				let found = search(last, |index| {
					probes += 1;
					Ok(if index >= first { Class::Bad } else { Class::Good })
				})
				.unwrap();
				assert_eq!(found, first, "{first} of {last}");
				assert!(probes <= last.ilog2() as usize + 1, "{probes} probes for {last}");
			}
		}
	}

	#[test]
	fn fails_with_the_probe_that_failed() {
		let err = search(8, |index| {
			if index == 4 {
				Err("no benchmark there".to_owned())
			} else {
				Ok(Class::Good)
			}
		})
		.unwrap_err();
		assert_eq!(err, "no benchmark there");
	}

	fn exact(value: f64) -> Reading {
		Reading::new(value, None)
	}

	fn sampled(value: f64, least: f64, most: f64) -> Reading {
		Reading::new(value, Some((least, most)))
	}

	#[test]
	fn classifies_a_reading_by_its_share_of_the_gap() {
		let (good, bad) = (exact(1000.0), exact(2000.0));
		assert_eq!(classify(exact(1000.0), good, bad), Some(Class::Good));
		assert_eq!(classify(exact(900.0), good, bad), Some(Class::Good));
		assert_eq!(classify(exact(1250.0), good, bad), Some(Class::Good));
		assert_eq!(classify(exact(1500.0), good, bad), None);
		assert_eq!(classify(exact(1750.0), good, bad), Some(Class::Bad));
		assert_eq!(classify(exact(2500.0), good, bad), Some(Class::Bad));
	}

	#[test]
	fn refuses_a_midpoint_whose_samples_span_both_sides() {
		let (good, bad) = (sampled(105.0, 100.0, 110.0), sampled(195.0, 190.0, 200.0));
		assert_eq!(classify(sampled(180.0, 100.0, 200.0), good, bad), None);
		assert_eq!(classify(sampled(190.0, 185.0, 200.0), good, bad), Some(Class::Bad));
		assert_eq!(classify(sampled(110.0, 100.0, 190.0), good, bad), None);
		// Two of five samples are the bad side's, so the median alone cannot call it good.
		let (good, bad) = (exact(100.0), exact(200.0));
		assert_eq!(classify(sampled(105.0, 100.0, 195.0), good, bad), None);
		assert_eq!(classify(sampled(105.0, 100.0, 120.0), good, bad), Some(Class::Good));
	}

	#[test]
	fn fits_each_endpoints_own_samples_to_its_side() {
		let (good, bad) = (sampled(100.0, 90.0, 130.0), sampled(200.0, 190.0, 210.0));
		assert_eq!(classify(good, good, bad), Some(Class::Good));
		assert_eq!(classify(bad, good, bad), Some(Class::Bad));
		// The same samples again, as a quick confirmation repeats them.
		assert_eq!(classify(sampled(101.0, 92.0, 129.0), good, bad), Some(Class::Good));
		assert_eq!(classify(sampled(160.0, 150.0, 170.0), good, bad), None);
	}

	#[test]
	fn shows_a_sampled_reading_even_when_its_samples_agree() {
		assert_eq!(exact(100.0).show(), "100");
		assert_eq!(sampled(100.0, 100.0, 100.0).show(), "~100 (100 to 100)");
		assert_eq!(exact(1000.0).widen(exact(1020.0)).show(), "~1000 (1000 to 1020)");
	}

	#[test]
	fn a_quick_diagnosis_accounts_for_both_counts() {
		let misses = |value| Measure::new("LLC MPKI:u", value, "MPKI");
		let mut base = vec![misses(1.0)];
		let mut head = vec![misses(2.5), Measure::new("L1d MPKI:u", 10.0, "MPKI")];
		assert!(diagnose::cause(&base, &head, None).unwrap().starts_with("memory-bound"));

		widen_measures(&mut base, &[misses(1.0)]);
		widen_measures(&mut head, &[misses(1.0)]);
		assert_eq!(
			head,
			[Measure {
				spread: Some((1.0, 2.5)),
				..misses(2.5)
			}]
		);
		assert_eq!(diagnose::cause(&base, &head, None), None);
	}

	fn candidate(bench: &str, kind: Kind, good: Reading, bad: Reading) -> Candidate {
		Candidate {
			bench: bench.to_owned(),
			kind,
			good,
			bad,
		}
	}

	#[test]
	fn follows_the_headline_that_rose_most_past_its_spread() {
		let picked = pick(vec![
			candidate("a", Kind::Instructions, exact(1000.0), exact(1000.0)),
			candidate("a", Kind::Cycles, exact(3000.0), exact(3600.0)),
			candidate("b", Kind::Instructions, exact(1000.0), exact(1100.0)),
			// Rose most, but within spreads that overlap.
			candidate(
				"c",
				Kind::Instructions,
				sampled(100.0, 50.0, 150.0),
				sampled(300.0, 120.0, 400.0),
			),
			// Fell.
			candidate("d", Kind::Instructions, exact(1000.0), exact(10.0)),
		])
		.unwrap();
		assert_eq!((picked.bench.as_str(), picked.kind), ("a", Kind::Cycles));
		assert!(pick(vec![candidate("a", Kind::Instructions, exact(5.0), exact(5.0))]).is_none());
		// A sampled count against an exact one inside its range is no regression.
		assert!(
			pick(vec![candidate(
				"a",
				Kind::Instructions,
				sampled(100.0, 90.0, 120.0),
				exact(110.0)
			)])
			.is_none()
		);
	}

	#[test]
	fn counts_as_quick_or_sim_only() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		assert_eq!(split(&args(&[])).unwrap().0, Mode::Sim);
		let (mode, rest) = split(&args(&["--mode", "quick", "--jobs", "2", "--", "--mode", "x"])).unwrap();
		assert_eq!(mode, Mode::Quick);
		assert_eq!(rest, args(&["--jobs", "2", "--", "--mode", "x"]));
		assert!(split(&args(&["--mode", "bench"])).is_err());
		assert!(split(&args(&["--mode"])).is_err());
	}
}
