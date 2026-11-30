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
/// How many times `shared` narrows its search for a growth, each to two thirds of the range.
const SEARCH: usize = 100;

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

/// What each class scored on `points`, each a size and the measure at it, as `a + b·growth(n)`
/// with neither term negative: its BIC, and its growth, `b` scaled to the largest size, in the
/// measure's own units. A class whose best fit shrinks has no score, and a constant no growth.
/// None when they are not a sweep: fewer than three distinct sizes, less than a tenfold span of
/// them, or a measure that is not positive. Fits relative error, so the largest size does not
/// decide it alone, with errors under `floor` taken as noise.
fn scores(points: &[(f64, f64)], floor: f64) -> Option<Vec<(Class, f64, f64)>> {
	let (least, most) = points.iter().fold((f64::INFINITY, 0.0f64), |(least, most), &(n, _)| {
		(least.min(n), most.max(n))
	});
	let sizes = points.iter().map(|&(n, _)| n.to_bits()).collect::<BTreeSet<_>>();
	if sizes.len() < SIZES || most < least * SPAN || points.iter().any(|&(_, y)| !(y > 0.0 && y.is_finite())) {
		return None;
	}
	let m = points.len() as f64;
	Some(
		Class::ALL
			.iter()
			.filter_map(|&class| {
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
				Some((class, m * (rss / m).max(floor * floor).ln() + free * m.ln(), b))
			})
			.collect(),
	)
}

/// The least class that fits `points`, as `scores` says: the simplest within the margin of the
/// best, since the classes run from the simplest.
fn fit(points: &[(f64, f64)], floor: f64) -> Option<Class> {
	let scores = scores(points, floor)?;
	let best = scores.iter().map(|&(_, bic, _)| bic).fold(f64::INFINITY, f64::min);
	scores
		.into_iter()
		.find(|&(_, bic, _)| bic <= best + MARGIN)
		.map(|(class, _, _)| class)
}

/// Whether one curve of `class`, with a fixed cost of its own on each side, explains each sweep
/// within `floor` of relative error: the same per-size cost, so a change between their classes is a
/// fixed cost that grew or shrank, which moves a fit between the constant and a class by itself,
/// and no change of scaling. Neither fixed cost nor the growth may be negative. For a growth `b`
/// each side's best fixed cost is closed-form (its least squares, held at zero when that is
/// negative), and each side's error is then convex in `b`, as is the greater of the two, so a
/// bounded search over `b` finds the slope that serves both sweeps best, rather than the one that
/// serves their pooled error best, which can leave one sweep outside the noise.
fn shared(before: &[(f64, f64)], after: &[(f64, f64)], floor: f64, class: Class) -> bool {
	let top = before
		.iter()
		.chain(after)
		.map(|&(n, _)| class.growth(n))
		.fold(0.0, f64::max);
	if top <= 0.0 {
		return false;
	}
	let shape = |n: f64| class.growth(n) / top;
	// Each side's Σ(1/y)², Σ(shape/y)(1/y), Σ(1/y): the normal equations that solve its fixed cost.
	let sums = |points: &[(f64, f64)]| {
		points.iter().fold((0.0, 0.0, 0.0), |(uu, uv, u), &(n, y)| {
			let (iu, iv) = (1.0 / y, shape(n) / y);
			(uu + iu * iu, uv + iu * iv, u + iu)
		})
	};
	// The side's relative error at growth `b` with its best fixed cost.
	let error = |points: &[(f64, f64)], (s, t, r): (f64, f64, f64), b: f64| {
		let a = ((r - t * b) / s).max(0.0);
		let rss: f64 = points
			.iter()
			.map(|&(n, y)| (1.0 - (a + b * shape(n)) / y).powi(2))
			.sum();
		(rss / points.len() as f64).sqrt()
	};
	let (sb, sa) = (sums(before), sums(after));
	let worst = |b: f64| error(before, sb, b).max(error(after, sa, b));
	// A growth past twice the largest count misses its own largest size by far more than any floor.
	let (mut lo, mut hi) = (
		0.0,
		2.0 * before.iter().chain(after).map(|&(_, y)| y).fold(0.0, f64::max),
	);
	for _ in 0..SEARCH {
		let (x, y) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
		if worst(x) <= worst(y) {
			hi = y;
		} else {
			lo = x;
		}
	}
	worst((lo + hi) / 2.0) <= floor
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

/// The benchmark `name` and its size, from `name[size]`, when the size is a positive number, or
/// one with a byte unit, `32B` or `16KB`, which reads as the bytes it is.
fn size(name: &str) -> Option<(&str, f64)> {
	let (base, rest) = name.strip_suffix(']')?.rsplit_once('[')?;
	let (number, unit) = [
		("GiB", 1u64 << 30),
		("MiB", 1 << 20),
		("KiB", 1 << 10),
		("GB", 1 << 30),
		("MB", 1 << 20),
		("KB", 1 << 10),
		("B", 1),
	]
	.into_iter()
	.find_map(|(suffix, bytes)| Some((rest.strip_suffix(suffix)?, bytes as f64)))
	.unwrap_or((rest, 1.0));
	let n = number.parse::<f64>().ok()? * unit;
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

/// The points of the sweep in `sides` at the sizes in `only`, or every one when none, and
/// whether any is sampled.
fn points(sides: &BTreeMap<u64, (f64, bool)>, only: Option<&BTreeSet<u64>>) -> (Vec<(f64, f64)>, bool) {
	let kept: Vec<_> = sides
		.iter()
		.filter(|(n, _)| only.is_none_or(|only| only.contains(n)))
		.collect();
	let sampled = kept.iter().any(|(_, (_, sampled))| *sampled);
	(
		kept.iter().map(|(n, (y, _))| (f64::from_bits(**n), *y)).collect(),
		sampled,
	)
}

fn noise(sampled: bool) -> f64 {
	if sampled { SAMPLED } else { EXACT }
}

fn shown(class: Class, sampled: bool) -> String {
	format!("{}{}", if sampled { crate::metrics::SAMPLED } else { "" }, class.name())
}

/// Each sweep of numeric `args` cases in `after`, with the class its measures fit, as a Markdown
/// table; with `before`, the base's, only those whose class changed, at the sizes both counted,
/// both against the noise of the noisier, and a note of how many held theirs or share too few
/// sizes to compare. Every numeric argument reads as a size. Empty when no benchmark sweeps.
pub fn table(before: Option<&BTreeMap<String, Vec<Measure>>>, after: &BTreeMap<String, Vec<Measure>>) -> String {
	let head = sweeps(after);
	let Some(before) = before else {
		let mut rows = String::new();
		for ((name, measure), sides) in &head {
			let (points, sampled) = points(sides, None);
			if let Some(class) = fit(&points, noise(sampled)) {
				writeln!(
					rows,
					"| {} | {measure} | {} | {} |",
					name.replace('|', "\\|"),
					shown(class, sampled),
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
	let (mut rows, mut held, mut apart) = (String::new(), BTreeSet::new(), BTreeSet::new());
	let mut held_measures = 0usize;
	for ((name, measure), after) in &head {
		let Some(before) = base.get(&(*name, *measure)) else {
			continue;
		};
		// The sizes both ran, so a changed argument list does not change the class by itself.
		let common: BTreeSet<u64> = before.keys().filter(|n| after.contains_key(n)).copied().collect();
		let ((b_points, b_sampled), (a_points, a_sampled)) =
			(points(before, Some(&common)), points(after, Some(&common)));
		// One noise floor for both, so a side that turned exact or sampled is no change by itself.
		let sampled = b_sampled || a_sampled;
		let floor = noise(sampled);
		let (Some(b), Some(a)) = (fit(&b_points, floor), fit(&a_points, floor)) else {
			// Each fits alone, but their sizes no longer overlap enough to compare.
			let (alone_b, alone_a) = (points(before, None), points(after, None));
			if fit(&alone_b.0, noise(alone_b.1)).is_some() && fit(&alone_a.0, noise(alone_a.1)).is_some() {
				apart.insert(*name);
			}
			continue;
		};
		if a == b || shared(&b_points, &a_points, floor, a.max(b)) {
			held.insert(*name);
			held_measures += 1;
			continue;
		}
		let verdict = if a > b { "regressed" } else { "improved" };
		writeln!(
			rows,
			"| {} | {measure} | {} → {} | {verdict} |",
			name.replace('|', "\\|"),
			shown(b, sampled),
			shown(a, sampled)
		)
		.expect("a String takes every write");
	}
	let mut out = String::new();
	if !rows.is_empty() {
		write!(out, "\n| benchmark | measure | scaling | |\n|---|---|---|---|\n{rows}")
			.expect("a String takes every write");
	}
	let plural = |n: usize, one: &str| {
		if n == 1 {
			format!("{n} {one}")
		} else {
			format!("{n} {one}s")
		}
	};
	if held_measures > 0 {
		write!(
			out,
			"\n{} of {} of numeric args held their complexity class.\n",
			plural(held_measures, "measure"),
			plural(held.len(), "sweep"),
		)
		.expect("a String takes every write");
	}
	if !apart.is_empty() {
		write!(
			out,
			"\n{} share too few sizes with the base to compare.\n",
			plural(apart.len(), "sweep")
		)
		.expect("a String takes every write");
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
			out.contains("1 measure of 1 sweep of numeric args held their complexity class."),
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
			"\n1 measure of 1 sweep of numeric args held their complexity class.\n"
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

	/// A sweep of `base` at `sizes`, each `fixed` plus `slope` per size, as a benchmark with setup
	/// of its own has.
	fn line(base: &str, sizes: &[f64], fixed: f64, slope: f64) -> BTreeMap<String, Vec<Measure>> {
		let cases: Vec<(String, f64)> = sizes
			.iter()
			.map(|&n| (format!("{base}[{n}]"), fixed + slope * n))
			.collect();
		measures(
			&cases.iter().map(|(case, y)| (case.as_str(), *y)).collect::<Vec<_>>(),
			"instructions",
		)
	}

	#[test]
	fn a_fixed_cost_that_moved_is_no_class_change() {
		let sizes = [100.0, 1_000.0, 10_000.0];
		// Under the noise, the base's growth is a flat line, and without its setup the head's is not.
		let (heavy, light) = (line("scan", &sizes, 1e6, 1.0), line("scan", &sizes, 500.0, 1.0));
		assert_eq!(
			fit(
				&[
					(100.0, 1e6 + 100.0),
					(1_000.0, 1e6 + 1_000.0),
					(10_000.0, 1e6 + 10_000.0)
				],
				EXACT
			),
			Some(Class::Constant)
		);
		for (base, head) in [(&heavy, &light), (&light, &heavy)] {
			assert_eq!(
				table(Some(base), head),
				"\n1 measure of 1 sweep of numeric args held their complexity class.\n"
			);
		}
		// A curve that goes from flat to growing is one.
		let flat = line("scan", &sizes, 1e6, 0.0);
		let out = table(Some(&flat), &line("scan", &sizes, 500.0, 100.0));
		assert!(
			out.contains("| scan | instructions | O(1) → O(n) | regressed |"),
			"{out}"
		);
	}

	#[test]
	fn a_steeper_curve_is_a_change_though_it_costs_about_the_same_at_the_top() {
		// Linear at 100 instructions a size against quadratic from a small fixed cost: the same
		// count at the largest size, and no shared per-size cost to explain either.
		let sizes = [100.0, 1_000.0, 10_000.0];
		let linear = line("scan", &sizes, 0.0, 100.0);
		let cases: Vec<(String, f64)> = sizes
			.iter()
			.map(|&n| (format!("scan[{n}]"), 6.0 + n * n / 100.0))
			.collect();
		let quadratic = measures(
			&cases.iter().map(|(c, y)| (c.as_str(), *y)).collect::<Vec<_>>(),
			"instructions",
		);
		let out = table(Some(&linear), &quadratic);
		assert!(
			out.contains("| scan | instructions | O(n) → O(n²) | regressed |"),
			"{out}"
		);
	}

	#[test]
	fn a_fixed_cost_removed_whole_is_no_change() {
		// The head's count is below the sizes by one, so the shared fit needs no fixed cost on it.
		let sizes = [200.0, 2_000.0, 20_000.0];
		let (heavy, bare) = (line("scan", &sizes, 2e6, 1.0), line("scan", &sizes, -1.0, 1.0));
		assert_eq!(
			table(Some(&heavy), &bare),
			"\n1 measure of 1 sweep of numeric args held their complexity class.\n"
		);
	}

	#[test]
	fn a_sweep_one_curve_fits_only_by_pooling_both_is_a_change() {
		// Flat at 100,000, against 400,000 and a little more at each doubling: the base fits the
		// shared curve and the head does not, though the pooled error stays under the floor.
		let cases = |fixed: f64, step: f64| {
			let rows: Vec<(String, f64)> = (7..=14)
				.map(|k| (format!("scan[{}]", (1u32 << k) - 1), fixed + step * f64::from(k - 7)))
				.collect();
			measures(
				&rows.iter().map(|(c, y)| (c.as_str(), *y)).collect::<Vec<_>>(),
				"instructions",
			)
		};
		let out = table(Some(&cases(1e5, 0.0)), &cases(4e5, 2_400.0));
		assert!(
			out.contains("| scan | instructions | O(1) → O(log n) | regressed |"),
			"{out}"
		);
	}

	#[test]
	fn a_slope_between_what_each_sweep_takes_is_no_change() {
		// Flat at 100,000 against 122,300, 125,000, and 127,700 at sizes a logarithmic step apart: a
		// slope that is neither's own, and that the pooled fit would not pick, keeps both within 1%.
		let case = |sizes: [f64; 3], counts: [f64; 3]| {
			let rows: Vec<(String, f64)> = sizes
				.iter()
				.zip(counts)
				.map(|(n, y)| (format!("scan[{n}]"), y))
				.collect();
			measures(
				&rows.iter().map(|(c, y)| (c.as_str(), *y)).collect::<Vec<_>>(),
				"instructions",
			)
		};
		let sizes = [127.0, 4_095.0, 131_071.0];
		let (flat, grown) = (
			case(sizes, [100_000.0; 3]),
			case(sizes, [122_300.0, 125_000.0, 127_700.0]),
		);
		for (base, head) in [(&flat, &grown), (&grown, &flat)] {
			assert_eq!(
				table(Some(base), head),
				"\n1 measure of 1 sweep of numeric args held their complexity class.\n"
			);
		}
	}

	#[test]
	fn compares_against_the_noise_of_the_noisier_side() {
		// Counts a few percent apart are exact on one side and sampled on the other, with no change.
		let sizes = [100.0, 1_000.0, 10_000.0];
		let exact = line("scan", &sizes, 100.0, 0.001);
		let mut sampled = exact.clone();
		for measures in sampled.values_mut() {
			measures[0].spread = Some((measures[0].value * 0.9, measures[0].value * 1.1));
		}
		for (base, head) in [(&exact, &sampled), (&sampled, &exact)] {
			assert!(!table(Some(base), head).contains("regressed"));
			assert!(!table(Some(base), head).contains("improved"));
		}
	}

	#[test]
	fn says_when_a_sweep_shares_too_few_sizes_with_its_base() {
		let mut before = line("scan", &[100.0, 1_000.0, 10_000.0], 0.0, 1.0);
		let mut after = line("scan", &[128.0, 2_048.0, 16_384.0], 0.0, 1.0);
		// A benchmark's two measures are one sweep.
		for side in [&mut before, &mut after] {
			for measures in side.values_mut() {
				measures.push(Measure::new(
					crate::callgrind::ESTIMATED,
					5.0 * measures[0].value,
					"cycles",
				));
			}
		}
		assert_eq!(
			table(Some(&before), &after),
			"\n1 sweep share too few sizes with the base to compare.\n"
		);
	}

	#[test]
	fn reads_a_byte_unit_as_the_bytes_it_is() {
		assert_eq!(size("sha[32B]"), Some(("sha", 32.0)));
		assert_eq!(size("sha[16KB]"), Some(("sha", 16_384.0)));
		assert_eq!(size("sha[2MiB]"), Some(("sha", 2_097_152.0)));
		assert_eq!(size("sha[B]"), None);
		assert_eq!(size("sha[-3]"), None);
		assert_eq!(size("sha"), None);
	}
}
