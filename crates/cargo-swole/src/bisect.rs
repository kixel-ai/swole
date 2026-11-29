//! The first commit that regressed a benchmark, found by binary search in compare's warm worktree.

use std::path::Path;
use std::time::Instant;

use crate::compare::{Checkout, git};
use crate::{Counter, Counts, Mode, Options, measure, metrics};

/// How a midpoint's count sorts between the good commit's and the bad one's.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Class {
	/// Within a quarter of the gap of the good count or below it.
	Good,
	/// Within a quarter of the gap of the bad count or above it.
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

/// Counts each commit between `good` and `bad`, as many as halving their span takes, and prints the
/// first that counts as `bad` does. Each builds in compare's cached worktree, so the caller's
/// working tree, index, and stash stay as they were and the build products of one step serve the next.
pub fn bisect(args: &[String]) -> Result<(), String> {
	let (good, bad, rest) = match args {
		[good, bad, rest @ ..] if !good.starts_with('-') && !bad.starts_with('-') => (good, bad, rest),
		_ => return Err(format!("bisect takes a good and a bad commit\n\n{}", crate::USAGE)),
	};
	let (mode, rest) = split(rest)?;
	let options = Options::parse(&rest, mode, true)?;
	if options.report.is_some() || options.all_details {
		return Err("bisect prints its own table: --report and --all-details are for a count of one tree".to_owned());
	}
	// Probed before anything builds, so a host that cannot count fails first.
	let counter = Counter::new(mode)?;
	let here = Path::new(".");
	let resolve = |rev: &str| git(here, &["rev-parse", "--verify", &format!("{rev}^{{commit}}")]);
	let (good_sha, bad_sha) = (resolve(good)?, resolve(bad)?);
	let chain = chain(&good_sha, &bad_sha, good, bad)?;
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
	let before = step(0, &options)?;
	let after = step(chain.len() - 1, &options)?;
	let name = tracked(&before, &after, good, bad)?;
	let (least, most) = (before.counts[&name] as f64, after.counts[&name] as f64);
	let mut measured = vec![(0, before.counts[&name]), (chain.len() - 1, after.counts[&name])];
	// Only the regressed benchmark builds and counts from here, so a step is as quick as one is.
	let mut only = options.clone();
	only.benchmarks = Some(std::iter::once(name.clone()).collect());
	let first = search(chain.len() - 1, |index| {
		let counts = step(index, &only)?;
		if counts.fingerprint != before.fingerprint {
			return Err(format!(
				"{} counted under fingerprint {} and {good} under {}: their counts do not compare",
				describe(&chain[index])?,
				counts.fingerprint,
				before.fingerprint
			));
		}
		let count = *counts
			.counts
			.get(&name)
			.ok_or_else(|| format!("{} counted no {name}", chain[index]))?;
		measured.push((index, count));
		classify(count as f64, least, most).ok_or_else(|| {
			format!(
				"{} counted {name} at {count}, between {good}'s {} and {bad}'s {}: the regression is spread over \
				 several commits, so no one is its first",
				describe(&chain[index]).unwrap_or_default(),
				before.counts[&name],
				after.counts[&name]
			)
		})
	})?;
	measured.sort_unstable();
	let mut out = format!("first bad commit {}\n\n", describe_full(&chain[first])?);
	out.push_str(&format!("{name}, counted as {}\n\n", mode.name()));
	out.push_str("| commit | subject | count | verdict |\n|---|---|---:|---|\n");
	for (index, count) in measured {
		let class = if index >= first { Class::Bad } else { Class::Good };
		let sha = &chain[index];
		let subject = git(here, &["show", "--no-patch", "--format=%s", sha])?.replace('|', "\\|");
		out.push_str(&format!(
			"| {} | {subject} | {count} | {} |\n",
			&sha[..12],
			class.name()
		));
	}
	print!("{out}");
	Ok(())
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

/// The whole `sha` and its subject.
fn describe_full(sha: &str) -> Result<String, String> {
	let subject = git(Path::new("."), &["show", "--no-patch", "--format=%s", sha])?;
	Ok(format!("{sha} {subject}"))
}

/// The benchmark `after` counts most above `before`, as a share, among those both count whose
/// counts moved past their spreads: the one a regression hunt is about.
fn tracked(before: &Counts, after: &Counts, good: &str, bad: &str) -> Result<String, String> {
	let mut best: Option<(f64, &String)> = None;
	let mut regressed = 0;
	for (name, &now) in &after.counts {
		let Some(&was) = before.counts.get(name) else {
			continue;
		};
		let spread = |counts: &Counts| counts.spread.get(name).map(|&(l, m)| (l as f64, m as f64));
		let shifted = spread(before)
			.zip(spread(after))
			.is_none_or(|(was, now)| !metrics::overlap(was, now));
		if now <= was || !shifted {
			continue;
		}
		regressed += 1;
		let share = if was == 0 {
			f64::INFINITY
		} else {
			(now - was) as f64 / was as f64
		};
		if best.is_none_or(|(most, _)| share > most) {
			best = Some((share, name));
		}
	}
	let (_, name) =
		best.ok_or_else(|| format!("no benchmark counted more at {bad} than at {good}: nothing regressed"))?;
	if regressed > 1 {
		eprintln!("swole: bisecting {name}, the one of {regressed} that regressed most");
	}
	Ok(name.clone())
}

/// Which side of the gap from `good` to `bad` a midpoint's `count` falls on, none within its
/// middle half, where one commit's change cannot be told from several's.
fn classify(count: f64, good: f64, bad: f64) -> Option<Class> {
	let share = (count - good) / (bad - good);
	if share <= 0.25 {
		Some(Class::Good)
	} else if share >= 0.75 {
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

	#[test]
	fn classifies_a_count_by_its_share_of_the_gap() {
		assert_eq!(classify(1000.0, 1000.0, 2000.0), Some(Class::Good));
		assert_eq!(classify(900.0, 1000.0, 2000.0), Some(Class::Good));
		assert_eq!(classify(1250.0, 1000.0, 2000.0), Some(Class::Good));
		assert_eq!(classify(1500.0, 1000.0, 2000.0), None);
		assert_eq!(classify(1750.0, 1000.0, 2000.0), Some(Class::Bad));
		assert_eq!(classify(2500.0, 1000.0, 2000.0), Some(Class::Bad));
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
