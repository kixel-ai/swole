//! How a benchmark's measures grow with its numeric argument: the complexity class each sweep of
//! `#[bench(args = [..])]` cases fits, and a change of it between a base and the working tree.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::Measure;

/// The fewest distinct sizes a sweep needs: two points fit any curve.
const SIZES: usize = 3;
/// How many times larger its largest size must be than its smallest, below which the classes'
/// curves are too close to tell apart.
const SPAN: f64 = 10.0;
/// How much simpler a class's fit may trail the best's, in BIC, before the best wins, so that the
/// simpler class wins ties: a difference under 2 is no evidence at all.
const MARGIN: f64 = 2.0;
/// The relative error of a fit below which a better fit is noise, for exact counts, and for
/// measures that vary between runs, which no fit can be more exact than.
const EXACT: f64 = 0.01;
const SAMPLED: f64 = 0.05;

/// What a sweep's measure grows as with its size `n`, from the least to the most, so a greater
/// class is a regression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
	Constant,
	Logarithmic,
	Linear,
	Linearithmic,
	Quadratic,
}

impl Class {
	const ALL: [Class; 5] = [
		Class::Constant,
		Class::Logarithmic,
		Class::Linear,
		Class::Linearithmic,
		Class::Quadratic,
	];

	/// The shape this class grows in, beyond its constant term.
	fn growth(self, n: f64) -> f64 {
		// One past, so a size under 1 grows from zero rather than below it.
		let log = (n + 1.0).ln();
		match self {
			Class::Constant => 0.0,
			Class::Logarithmic => log,
			Class::Linear => n,
			Class::Linearithmic => n * log,
			Class::Quadratic => n * n,
		}
	}

	fn name(self) -> &'static str {
		match self {
			Class::Constant => "O(1)",
			Class::Logarithmic => "O(log n)",
			Class::Linear => "O(n)",
			Class::Linearithmic => "O(n log n)",
			Class::Quadratic => "O(n²)",
		}
	}
}

/// The least class that fits `points`, each a size and the measure at it, as `a + b·growth(n)`
/// with neither term negative, or none when they are not a sweep: fewer than three distinct sizes,
/// less than a tenfold span of them, or a measure that is not positive. Fits relative error, so
/// the largest size does not decide it alone, and chooses by BIC, with errors under `floor` taken
/// as noise.
fn fit(points: &[(f64, f64)], floor: f64) -> Option<Class> {
	let (least, most) = points.iter().fold((f64::INFINITY, 0.0f64), |(least, most), &(n, _)| {
		(least.min(n), most.max(n))
	});
	let sizes = points.iter().map(|&(n, _)| n.to_bits()).collect::<BTreeSet<_>>();
	if sizes.len() < SIZES || most < least * SPAN || points.iter().any(|&(_, y)| !(y > 0.0 && y.is_finite())) {
		return None;
	}
	let m = points.len() as f64;
	let scores = Class::ALL.iter().filter_map(|&class| {
		// Weighted so each residual is relative to its measure: minimize Σ(1 − (a + b·g)/y)².
		let top = points.iter().map(|&(n, _)| class.growth(n)).fold(0.0, f64::max);
		let (mut su, mut sv, mut suu, mut suv, mut svv) = (0.0, 0.0, 0.0, 0.0, 0.0);
		for &(n, y) in points {
			let (u, v) = (1.0 / y, if top > 0.0 { class.growth(n) / top / y } else { 0.0 });
			(su, sv, suu, suv, svv) = (su + u, sv + v, suu + u * u, suv + u * v, svv + v * v);
		}
		let (a, b, free) = if class == Class::Constant {
			(su / suu, 0.0, 1.0)
		} else {
			let det = suu * svv - suv * suv;
			if det <= 1e-12 * suu * svv {
				return None;
			}
			let (a, b) = ((su * svv - sv * suv) / det, (suu * sv - suv * su) / det);
			if a < 0.0 { (0.0, sv / svv, 1.0) } else { (a, b, 2.0) }
		};
		// A shrinking curve is the constant's, or none of these.
		if class != Class::Constant && b <= 0.0 {
			return None;
		}
		let rss: f64 = points
			.iter()
			.map(|&(n, y)| {
				let v = if top > 0.0 { class.growth(n) / top } else { 0.0 };
				(1.0 - (a + b * v) / y).powi(2)
			})
			.sum();
		Some((class, m * (rss / m).max(floor * floor).ln() + free * m.ln()))
	});
	let scores: Vec<(Class, f64)> = scores.collect();
	let best = scores.iter().map(|&(_, bic)| bic).fold(f64::INFINITY, f64::min);
	// The simplest class within the margin of the best, since the classes run from the simplest.
	scores
		.into_iter()
		.find(|&(_, bic)| bic <= best + MARGIN)
		.map(|(class, _)| class)
}

/// The measures a sweep fits, as the name each is shown by and the names a benchmark may count
/// it as, the first found winning: native counters carry a ring, and only a sim run has cycles.
const FITTED: [(&str, &[&str]); 4] = [
	("instructions", &["instructions", "instructions:u"]),
	("estimated cycles", &[crate::callgrind::ESTIMATED]),
	("allocations", &["alloc_count"]),
	("time", &["time"]),
];

/// One fitted sweep: a benchmark's name, with its argument left off, beside the measure.
type Sweep<'a> = (&'a str, &'static str);

/// What one side measured of each sweep: each size, the measure at it, and whether it is sampled.
type Sides<'a> = BTreeMap<Sweep<'a>, BTreeMap<u64, (f64, bool)>>;

/// The benchmark `name` and its size, from `name[size]`, when the size is a positive number.
fn size(name: &str) -> Option<(&str, f64)> {
	let (base, rest) = name.strip_suffix(']')?.rsplit_once('[')?;
	let n: f64 = rest.parse().ok()?;
	(n > 0.0 && n.is_finite()).then_some((base, n))
}

fn sweeps<'a>(measures: &'a BTreeMap<String, Vec<Measure>>) -> Sides<'a> {
	let mut out = Sides::new();
	for (name, measures) in measures {
		let Some((base, n)) = size(name) else { continue };
		for (shown, names) in FITTED {
			let Some(found) = names.iter().find_map(|name| measures.iter().find(|m| m.name == *name)) else {
				continue;
			};
			// Wall-clock moves between runs, as a measure of several samples does.
			let sampled = found.spread.is_some() || shown == "time";
			out.entry((base, shown))
				.or_default()
				.insert(n.to_bits(), (found.value, sampled));
		}
	}
	out
}

/// The class of the sweep in `sides` at the sizes in `only`, or every one when none, and whether
/// it is sampled.
fn classify(sides: &BTreeMap<u64, (f64, bool)>, only: Option<&BTreeSet<u64>>) -> Option<(Class, bool)> {
	let kept: Vec<(&u64, &(f64, bool))> = sides
		.iter()
		.filter(|(n, _)| only.is_none_or(|only| only.contains(n)))
		.collect();
	let sampled = kept.iter().any(|(_, (_, sampled))| *sampled);
	let points: Vec<(f64, f64)> = kept.iter().map(|(n, (y, _))| (f64::from_bits(**n), *y)).collect();
	fit(&points, if sampled { SAMPLED } else { EXACT }).map(|class| (class, sampled))
}

fn shown((class, sampled): (Class, bool)) -> String {
	format!("{}{}", if sampled { crate::metrics::SAMPLED } else { "" }, class.name())
}

/// Each sweep of numeric `args` cases in `after`, with the class its measures fit, as a Markdown
/// table; with `before`, the base's, only those whose class changed, at the sizes both counted,
/// and a note of how many held theirs. Empty when no benchmark sweeps.
pub fn table(before: Option<&BTreeMap<String, Vec<Measure>>>, after: &BTreeMap<String, Vec<Measure>>) -> String {
	let head = sweeps(after);
	let Some(before) = before else {
		let mut rows = String::new();
		for ((name, measure), sides) in &head {
			if let Some(class) = classify(sides, None) {
				writeln!(
					rows,
					"| {} | {measure} | {} | {} |",
					name.replace('|', "\\|"),
					shown(class),
					sides.len()
				)
				.expect("a String takes every write");
			}
		}
		return if rows.is_empty() {
			rows
		} else {
			format!("\n| benchmark | measure | scaling | sizes |\n|---|---|---|---:|\n{rows}")
		};
	};
	let base = sweeps(before);
	let (mut rows, mut held) = (String::new(), 0usize);
	for ((name, measure), after) in &head {
		let Some(before) = base.get(&(*name, *measure)) else {
			continue;
		};
		// The sizes both ran, so a changed argument list does not change the class by itself.
		let common: BTreeSet<u64> = before.keys().filter(|n| after.contains_key(n)).copied().collect();
		let (Some(b), Some(a)) = (classify(before, Some(&common)), classify(after, Some(&common))) else {
			continue;
		};
		if a.0 == b.0 {
			held += 1;
			continue;
		}
		let verdict = if a.0 > b.0 { "regressed" } else { "improved" };
		writeln!(
			rows,
			"| {} | {measure} | {} → {} | {verdict} |",
			name.replace('|', "\\|"),
			shown(b),
			shown(a)
		)
		.expect("a String takes every write");
	}
	let mut out = String::new();
	if !rows.is_empty() {
		write!(out, "\n| benchmark | measure | scaling | |\n|---|---|---|---|\n{rows}")
			.expect("a String takes every write");
	}
	if held > 0 {
		let note = if held == 1 {
			"1 sweep"
		} else {
			&format!("{held} sweeps")
		};
		write!(out, "\n{note} of numeric args held their complexity class.\n").expect("a String takes every write");
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	const SIZES: [f64; 4] = [100.0, 1_000.0, 10_000.0, 100_000.0];

	fn series(class: Class, scale: f64, sizes: &[f64]) -> Vec<(f64, f64)> {
		// A constant setup cost beside the growth, as a benchmark's own has.
		sizes.iter().map(|&n| (n, 500.0 + scale * class.growth(n))).collect()
	}

	#[test]
	fn fits_each_class_at_three_sizes_and_more() {
		for sizes in [&SIZES[..3], &SIZES[..]] {
			for class in Class::ALL {
				for scale in [100.0, 750.0, 1e6] {
					let points = series(class, scale, sizes);
					assert_eq!(fit(&points, EXACT), Some(class), "{class:?} x{scale} at {sizes:?}");
				}
			}
		}
	}

	#[test]
	fn keeps_a_class_through_a_wobble_of_each_measure() {
		for class in [Class::Linear, Class::Linearithmic, Class::Quadratic] {
			let wobbled: Vec<(f64, f64)> = series(class, 3.0, &SIZES)
				.into_iter()
				.zip([1.004, 0.996, 1.003, 0.997])
				.map(|((n, y), wobble)| (n, y * wobble))
				.collect();
			assert_eq!(fit(&wobbled, SAMPLED), Some(class), "{class:?}");
		}
	}

	#[test]
	fn fits_a_vector_pushing_its_allocations_as_logarithmic() {
		// A Vec doubles its capacity, so n pushes allocate ⌈log₂ n⌉ + 1 times.
		let points: Vec<(f64, f64)> = [16.0f64, 64.0, 256.0, 1024.0, 4096.0]
			.iter()
			.map(|&n| (n, n.log2().ceil() + 1.0))
			.collect();
		assert_eq!(fit(&points, EXACT), Some(Class::Logarithmic));
	}

	#[test]
	fn names_no_class_for_what_is_no_sweep() {
		assert_eq!(fit(&series(Class::Linear, 1.0, &SIZES[..2]), EXACT), None, "two sizes");
		assert_eq!(
			fit(&series(Class::Linear, 1.0, &[100.0, 200.0, 400.0]), EXACT),
			None,
			"a narrow span"
		);
		assert_eq!(
			fit(&[(1.0, 5.0), (10.0, 0.0), (100.0, 5.0)], EXACT),
			None,
			"a measure of zero"
		);
		assert_eq!(
			fit(&[(1.0, 5.0), (1.0, 5.0), (100.0, 5.0)], EXACT),
			None,
			"two distinct sizes"
		);
	}

	#[test]
	fn prefers_the_simpler_class_for_a_flat_sweep_with_noise() {
		let flat = [(10.0, 1000.0), (100.0, 1004.0), (1000.0, 998.0), (10_000.0, 1001.0)];
		assert_eq!(fit(&flat, EXACT), Some(Class::Constant));
	}

	fn measures(cases: &[(&str, f64)], name: &str) -> BTreeMap<String, Vec<Measure>> {
		cases
			.iter()
			.map(|&(case, value)| (case.to_owned(), vec![Measure::new(name, value, "instructions")]))
			.collect()
	}

	fn sweep(base: &str, class: Class, name: &str) -> BTreeMap<String, Vec<Measure>> {
		let cases: Vec<(String, f64)> = [100.0, 1_000.0, 10_000.0]
			.iter()
			.map(|&n| (format!("{base}[{n}]"), 500.0 + class.growth(n)))
			.collect();
		measures(
			&cases.iter().map(|(case, y)| (case.as_str(), *y)).collect::<Vec<_>>(),
			name,
		)
	}

	#[test]
	fn flags_a_sweep_whose_class_worsened_and_counts_those_that_held() {
		let mut before = sweep("scan", Class::Linear, "instructions");
		let mut after = sweep("scan", Class::Quadratic, "instructions");
		before.extend(sweep("sort", Class::Linearithmic, "instructions"));
		after.extend(sweep("sort", Class::Linearithmic, "instructions"));
		// One size alone is no sweep, and a name that is no number is none.
		before.extend(measures(
			&[("lone[5]", 1.0), ("word[abc]", 1.0), ("plain", 1.0)],
			"instructions",
		));
		after.extend(measures(
			&[("lone[5]", 1.0), ("word[abc]", 1.0), ("plain", 1.0)],
			"instructions",
		));
		let out = table(Some(&before), &after);
		assert!(
			out.contains("| scan | instructions | O(n) → O(n²) | regressed |"),
			"{out}"
		);
		assert!(!out.contains("sort |"), "{out}");
		assert!(
			out.contains("1 sweep of numeric args held their complexity class."),
			"{out}"
		);
		let better = table(Some(&after), &before);
		assert!(
			better.contains("| scan | instructions | O(n²) → O(n) | improved |"),
			"{better}"
		);
	}

	#[test]
	fn compares_only_the_sizes_both_sides_ran() {
		// The head adds a size that is no cheaper per element, and drops none.
		let before = sweep("scan", Class::Linear, "instructions");
		let mut after = sweep("scan", Class::Linear, "instructions");
		after.extend(measures(&[("scan[100000]", 500.0 + 100_000.0)], "instructions"));
		assert_eq!(
			table(Some(&before), &after),
			"\n1 sweep of numeric args held their complexity class.\n"
		);
	}

	#[test]
	fn marks_a_sampled_class_and_lists_each_sweep_of_a_single_run() {
		let mut run = sweep("scan", Class::Linear, "instructions");
		for measures in run.values_mut() {
			measures[0].spread = Some((measures[0].value * 0.99, measures[0].value * 1.01));
		}
		run.extend(sweep("walk", Class::Quadratic, "time"));
		let out = table(None, &run);
		assert!(out.contains("| scan | instructions | ~O(n) | 3 |"), "{out}");
		// Wall-clock is sampled by its nature.
		assert!(out.contains("| walk | time | ~O(n²) | 3 |"), "{out}");
		assert_eq!(table(None, &BTreeMap::new()), "");
	}
}
