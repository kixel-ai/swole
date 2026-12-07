//! How a benchmark's measures grow with its numeric argument, and whether that growth fits a
//! supported complexity class on either side of a comparison.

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
/// Each observation must be within this factor of the curve in either direction. This leaves
/// room for cache-tier and allocation steps while rejecting sweeps with a different shape.
const MAX_RATIO: f64 = 1.5;
/// How many times a ternary search narrows its interval, each to two thirds of the range.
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

	/// The log of the class's shape, including at sizes whose square would overflow.
	fn log_shape(self, n: f64) -> f64 {
		match self {
			Class::Constant => 0.0,
			Class::Logarithmic => n.ln_1p().ln(),
			Class::Linear => n.ln(),
			Class::Linearithmic => n.ln() + n.ln_1p().ln(),
			Class::Quadratic => 2.0 * n.ln(),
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

/// The result for a sweep with enough valid observations to attempt a fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
	Class(Class),
	Unfitted,
}

/// The bracket where a monotone predicate flips from true to false.
fn bisect(mut lo: f64, mut hi: f64, in_left: impl Fn(f64) -> bool) -> (f64, f64) {
	for _ in 0..f64::MANTISSA_DIGITS {
		let mid = lo.midpoint(hi);
		if in_left(mid) {
			lo = mid;
		} else {
			hi = mid;
		}
	}
	(lo, hi)
}

/// The lowest value of a quasiconvex error over a closed interval.
fn minimize(mut lo: f64, mut hi: f64, error: impl Fn(f64) -> f64) -> f64 {
	for _ in 0..SEARCH {
		let (x, y) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
		if error(x) <= error(y) {
			hi = y;
		} else {
			lo = x;
		}
	}
	error(lo.midpoint(hi))
}

/// BIC of the best squared log error attainable within the ratio bound.
fn score(points: &[(f64, f64)], floor: f64, class: Class) -> Option<f64> {
	let logs: Vec<_> = points.iter().map(|&(n, y)| (class.log_shape(n), y.ln())).collect();
	// A ratio on the boundary can round outward when computed with logarithms.
	let limit = MAX_RATIO.ln() + f64::EPSILON.sqrt();
	let m = points.len() as f64;
	let bic = |rss: f64, free: f64| m * (rss / m).max(floor.ln_1p().powi(2)).ln() + free * m.ln();

	// Write the curve as scale · (setup + shape). In log space the scale is an additive shift.
	let residuals = |log_setup: Option<f64>| {
		logs.iter().map(move |&(shape, measure)| {
			let log_prediction =
				log_setup.map_or(shape, |setup| shape.max(setup) + (-(shape - setup).abs()).exp().ln_1p());
			log_prediction - measure
		})
	};
	let squared_error = |log_setup| {
		let (least, most, sum) = residuals(log_setup)
			.fold((f64::INFINITY, f64::NEG_INFINITY, 0.0), |(least, most, sum), r| {
				(least.min(r), most.max(r), sum + r)
			});
		// Subtract the mean residual, constrained by the scale that keeps each error in bounds.
		let center = (sum / m).max(most - limit).min(least + limit);
		residuals(log_setup).map(|r| (r - center).powi(2)).sum::<f64>()
	};
	let spread = |log_setup| {
		let (mut least, mut most) = (f64::INFINITY, f64::NEG_INFINITY);
		let (mut rise, mut fall) = (0.0f64, 0.0f64);
		for r in residuals(log_setup) {
			rise = rise.max(r - least);
			fall = fall.max(most - r);
			least = least.min(r);
			most = most.max(r);
		}
		(rise, fall)
	};

	let (rise, fall) = spread(None);
	let pure = (rise.max(fall) <= 2.0 * limit).then(|| bic(squared_error(None), 1.0));
	if class == Class::Constant {
		return pure;
	}

	// A scale fits when the log residuals span at most twice the bound. In size order,
	// adding setup reduces all rises and increases all falls, bracketing all feasible setups.
	let precision = -f64::EPSILON.ln();
	let lo = logs.first()?.0 - precision;
	let hi = logs.last()?.0 + precision;
	let too_much_rise = |setup| spread(Some(setup)).0 > 2.0 * limit;
	let too_much_fall = |setup| spread(Some(setup)).1 > 2.0 * limit;
	if too_much_fall(lo) || too_much_rise(hi) {
		return pure;
	}
	let lo = if too_much_rise(lo) {
		bisect(lo, hi, too_much_rise).1
	} else {
		lo
	};
	if too_much_fall(lo) {
		return pure;
	}
	let hi = if too_much_fall(hi) {
		bisect(lo, hi, |setup| !too_much_fall(setup)).0
	} else {
		hi
	};
	// Squared log error is convex in the prediction within the ratio bound. Interpolating
	// any two feasible curves stays feasible and spans their setup-to-growth ratios, so
	// the best error at each ratio is quasiconvex.
	let with_setup = bic(minimize(lo, hi, |setup| squared_error(Some(setup))), 2.0);
	Some(pure.map_or(with_setup, |pure| pure.min(with_setup)))
}

/// The simplest accepted class within the score margin, or unfitted. None means the observations
/// do not form a sweep: too few distinct sizes, too little span, or an invalid measure.
fn fit(points: &[(f64, f64)], floor: f64) -> Option<Fit> {
	let mut points = points.to_vec();
	points.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
	let sizes = 1 + points.windows(2).filter(|pair| pair[0].0 != pair[1].0).count();
	if sizes < SIZES
		|| points.last()?.0 < points.first()?.0 * SPAN
		|| points.iter().any(|&(_, y)| !(y > 0.0 && y.is_finite()))
	{
		return None;
	}
	let scores: Vec<_> = Class::ALL
		.into_iter()
		.filter_map(|class| Some((class, score(&points, floor, class)?)))
		.collect();
	let best = scores.iter().map(|&(_, bic)| bic).fold(f64::INFINITY, f64::min);
	Some(
		scores
			.into_iter()
			.find(|&(_, bic)| bic <= best + MARGIN)
			.map_or(Fit::Unfitted, |(class, _)| Fit::Class(class)),
	)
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
		.map(|&(n, _)| class.log_shape(n))
		.fold(f64::NEG_INFINITY, f64::max);
	let shape = |n: f64| (class.log_shape(n) - top).exp();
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
	let hi = 2.0 * before.iter().chain(after).map(|&(_, y)| y).fold(0.0, f64::max);
	minimize(0.0, hi, worst) <= floor
}

/// The measures a sweep fits, as the name each is shown by and the names a benchmark may count
/// it as, the first found winning: native counters carry a ring, and only a sim run has cycles.
const FITTED: [(&str, &[&str]); 4] = [
	("instructions", &["instructions", "instructions:u", "instructions:uk"]),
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
		// A size's Windows counts, where mostly the edges' own work, which no growth fits.
		let gated = crate::diagnose::edge_share(measures).is_some();
		for (shown, names) in FITTED {
			let Some(found) = names
				.iter()
				.filter(|name| !(gated && name.contains(":uk")))
				.find_map(|name| measures.iter().find(|m| m.name == *name))
			else {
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

fn name(fit: Fit) -> &'static str {
	match fit {
		Fit::Class(class) => class.name(),
		Fit::Unfitted => "unfitted",
	}
}

fn shown(fit: Fit, sampled: bool) -> String {
	format!("{}{}", if sampled { crate::metrics::SAMPLED } else { "" }, name(fit))
}

/// One side's fit of a sweep, over how many sizes.
#[derive(Clone, Copy, Debug)]
struct Side {
	fit: Fit,
	sizes: usize,
}

/// How a paired sweep's class moved between the base and the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
	Held,
	Regressed,
	Improved,
	/// Each side fits alone, but their sizes overlap too little to compare.
	Apart,
}

impl Change {
	fn name(self) -> &'static str {
		match self {
			Change::Held => "held",
			Change::Regressed => "regressed",
			Change::Improved => "improved",
			Change::Apart => "apart",
		}
	}
}

/// What one sweep fit on each side, whether its noise floor was a sampled one, and, where both
/// sides fit, how the class moved.
struct Assessed<'a> {
	sweep: Sweep<'a>,
	base: Option<Side>,
	head: Option<Side>,
	sampled: bool,
	change: Option<Change>,
}

/// The fit of one side's sweep alone, over each size it ran, and whether it is sampled.
fn alone(sides: &BTreeMap<u64, (f64, bool)>) -> (Option<Side>, bool) {
	let (points, sampled) = points(sides, None);
	let side = fit(&points, noise(sampled)).map(|fit| Side {
		fit,
		sizes: sides.len(),
	});
	(side, sampled)
}

/// Each sweep either side ran that fits. Paired sweeps fit at the sizes both counted, against the
/// noisier side's noise floor, and each side alone when those sizes overlap too little.
fn assess<'a>(
	before: Option<&'a BTreeMap<String, Vec<Measure>>>,
	after: &'a BTreeMap<String, Vec<Measure>>,
) -> Vec<Assessed<'a>> {
	let head = sweeps(after);
	let base = before.map(sweeps).unwrap_or_default();
	let keys: BTreeSet<Sweep<'a>> = head.keys().chain(base.keys()).copied().collect();
	let mut out = Vec::new();
	for sweep in keys {
		let (before, after) = (base.get(&sweep), head.get(&sweep));
		let paired = before.zip(after).and_then(|(before, after)| {
			// The sizes both ran, so a changed argument list does not change the class by itself.
			let common: BTreeSet<u64> = before.keys().filter(|n| after.contains_key(n)).copied().collect();
			let ((b_points, b_sampled), (a_points, a_sampled)) =
				(points(before, Some(&common)), points(after, Some(&common)));
			// One noise floor for both, so a side that turned exact or sampled is no change by itself.
			let sampled = b_sampled || a_sampled;
			let floor = noise(sampled);
			let (b, a) = (fit(&b_points, floor)?, fit(&a_points, floor)?);
			let change = match (b, a) {
				(Fit::Class(b), Fit::Class(a)) => Some(if a == b || shared(&b_points, &a_points, floor, a.max(b)) {
					Change::Held
				} else if a > b {
					Change::Regressed
				} else {
					Change::Improved
				}),
				_ => None,
			};
			let sizes = common.len();
			Some(Assessed {
				sweep,
				base: Some(Side { fit: b, sizes }),
				head: Some(Side { fit: a, sizes }),
				sampled,
				change,
			})
		});
		if let Some(paired) = paired {
			out.push(paired);
			continue;
		}
		let (b, b_sampled) = before.map_or((None, false), alone);
		let (a, a_sampled) = after.map_or((None, false), alone);
		if b.is_none() && a.is_none() {
			continue;
		}
		out.push(Assessed {
			sweep,
			base: b,
			head: a,
			// Only a side that fit sets the floor, so a sampled side too short to fit does not.
			sampled: (b.is_some() && b_sampled) || (a.is_some() && a_sampled),
			change: (b.is_some() && a.is_some()).then_some(Change::Apart),
		});
	}
	out
}

/// Each sweep of numeric `args` cases, as a Markdown table. Paired sweeps show class changes and
/// unfitted sides at the sizes both counted, against the noisier side's noise floor. Counts
/// summarize the sweeps that held a class or share too few sizes to compare.
pub fn table(before: Option<&BTreeMap<String, Vec<Measure>>>, after: &BTreeMap<String, Vec<Measure>>) -> String {
	let assessed = assess(before, after);
	if before.is_none() {
		let mut rows = String::new();
		for Assessed {
			sweep: (name, measure),
			head,
			sampled,
			..
		} in &assessed
		{
			let Some(head) = head else { continue };
			writeln!(
				rows,
				"| {} | {measure} | {} | {} |",
				name.replace('|', "\\|"),
				shown(head.fit, *sampled),
				head.sizes
			)
			.expect("a String takes every write");
		}
		return if rows.is_empty() {
			rows
		} else {
			format!("\n| benchmark | measure | scaling | sizes |\n|---|---|---|---:|\n{rows}")
		};
	}
	let (mut rows, mut held, mut apart) = (String::new(), BTreeSet::new(), BTreeSet::new());
	let mut held_measures = 0usize;
	for Assessed {
		sweep: (name, measure),
		base,
		head,
		sampled,
		change,
	} in &assessed
	{
		// A sweep only one side fits, such as one the head added, has nothing to compare.
		let (Some(base), Some(head)) = (base, head) else {
			continue;
		};
		let verdict = match change {
			Some(Change::Held) => {
				held.insert(*name);
				held_measures += 1;
				continue;
			}
			Some(Change::Apart) => {
				apart.insert(*name);
				continue;
			}
			Some(change) => change.name(),
			None => "",
		};
		writeln!(
			rows,
			"| {} | {measure} | {} → {} | {verdict} |",
			name.replace('|', "\\|"),
			shown(base.fit, *sampled),
			shown(head.fit, *sampled)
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

/// Each sweep's classes by benchmark and measure, as `--report` holds them, or none when no sweep
/// fits: each side's class, or `unfitted`, with how many sizes it was fitted over, whether its
/// noise floor was a sampled one, and, where both sides fit, how the class moved.
pub fn report(
	before: Option<&BTreeMap<String, Vec<Measure>>>,
	after: &BTreeMap<String, Vec<Measure>>,
) -> Option<serde_json::Value> {
	let mut out = serde_json::Map::new();
	for Assessed {
		sweep: (benchmark, measure),
		base,
		head,
		sampled,
		change,
	} in assess(before, after)
	{
		let mut entry = serde_json::Map::new();
		for (side, fitted) in [("base", base), ("head", head)] {
			if let Some(Side { fit, sizes }) = fitted {
				entry.insert(
					side.to_owned(),
					serde_json::json!({ "class": name(fit), "sizes": sizes }),
				);
			}
		}
		entry.insert("sampled".to_owned(), sampled.into());
		if let Some(change) = change {
			entry.insert("change".to_owned(), change.name().into());
		}
		if let serde_json::Value::Object(measures) = out
			.entry(benchmark.to_owned())
			.or_insert_with(|| serde_json::Map::new().into())
		{
			measures.insert(measure.to_owned(), entry.into());
		}
	}
	(!out.is_empty()).then(|| out.into())
}

/// The measures each benchmark's sweep grows as O(n²) in, by the name of the sweep's largest size,
/// where the growth costs the most: of a standalone run's `measures`.
pub fn quadratic(measures: &BTreeMap<String, Vec<Measure>>) -> BTreeMap<String, Vec<&'static str>> {
	let mut largest: BTreeMap<&str, (f64, &str)> = BTreeMap::new();
	for name in measures.keys() {
		if let Some((base, n)) = size(name) {
			let entry = largest.entry(base).or_insert((n, name));
			if n > entry.0 {
				*entry = (n, name);
			}
		}
	}
	let mut out: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
	for Assessed {
		sweep: (base, measure),
		head,
		..
	} in assess(None, measures)
	{
		if let (
			Some(Side {
				fit: Fit::Class(Class::Quadratic),
				..
			}),
			Some((_, name)),
		) = (head, largest.get(base))
		{
			out.entry((*name).to_owned()).or_default().push(measure);
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	const SIZES: [f64; 4] = [100.0, 1_000.0, 10_000.0, 100_000.0];

	fn series(class: Class, scale: f64, sizes: &[f64]) -> Vec<(f64, f64)> {
		// A constant setup cost beside the growth, as a benchmark's own has.
		sizes
			.iter()
			.map(|&n| (n, 500.0 + scale * class.log_shape(n).exp()))
			.collect()
	}

	#[test]
	fn names_a_quadratic_sweep_at_its_largest_size() {
		let swept = |class: Class, name: &str| -> BTreeMap<String, Vec<Measure>> {
			series(class, 3.0, &SIZES)
				.into_iter()
				.map(|(n, y)| {
					(
						format!("{name}[{n}]"),
						vec![Measure::new("instructions", y.round(), "instructions")],
					)
				})
				.collect()
		};
		let mut measures = swept(Class::Quadratic, "pairs");
		measures.extend(swept(Class::Linear, "scan"));
		let quadratic = quadratic(&measures);
		assert_eq!(
			quadratic,
			BTreeMap::from([("pairs[100000]".to_owned(), vec!["instructions"])])
		);
	}

	#[test]
	fn fits_each_class_at_three_sizes_and_more() {
		for sizes in [&SIZES[..3], &SIZES[..]] {
			for class in Class::ALL {
				for scale in [100.0, 750.0, 1e6] {
					let points = series(class, scale, sizes);
					assert_eq!(
						fit(&points, EXACT),
						Some(Fit::Class(class)),
						"{class:?} x{scale} at {sizes:?}"
					);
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
			assert_eq!(fit(&wobbled, SAMPLED), Some(Fit::Class(class)), "{class:?}");
		}
	}

	#[test]
	fn fits_a_vector_pushing_its_allocations_as_logarithmic() {
		// A Vec doubles its capacity, so n pushes allocate ⌈log₂ n⌉ + 1 times.
		for sizes in [
			[16.0f64, 64.0, 256.0, 1024.0, 4096.0],
			[17.0, 64.0, 257.0, 1024.0, 4097.0],
		] {
			let points = sizes.map(|n| (n, n.log2().ceil() + 1.0));
			assert_eq!(fit(&points, EXACT), Some(Fit::Class(Class::Logarithmic)));
		}
	}

	#[test]
	fn fits_linear_growth_through_a_cache_tier_step() {
		let points = [32.0, 128.0, 512.0, 2048.0, 8192.0, 32768.0]
			.map(|n| (n, 500.0 + if n < 2048.0 { 3.0 * n } else { 4.0 * n }));
		assert_eq!(fit(&points, EXACT), Some(Fit::Class(Class::Linear)));
	}

	#[test]
	fn leaves_unsupported_shapes_unfitted() {
		let sizes = [1.0f64, 2.0, 4.0, 8.0, 16.0];
		for points in [
			sizes.map(|n| (n, (1u64 << n as u32) as f64)),
			sizes.map(|n| (n, n.powi(3))),
			sizes.map(|n| (n, 1.0 / n)),
			sizes.map(|n| (n, if n < 8.0 { 1.0 } else { 100.0 })),
		] {
			assert_eq!(fit(&points, EXACT), Some(Fit::Unfitted), "{points:?}");
		}
	}

	#[test]
	fn the_ratio_bound_treats_reciprocal_errors_alike() {
		for scale in [1e-200, 1.0, 1e200] {
			for direction in [1, -1] {
				let points = |ratio: f64| [(1.0, scale), (10.0, scale), (100.0, scale * ratio.powi(direction))];
				assert!(score(&points(2.25), EXACT, Class::Constant).is_some());
				assert!(score(&points(2.3), EXACT, Class::Constant).is_none());
			}
		}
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
		assert_eq!(fit(&[(1.0, 5.0), (10.0, f64::INFINITY), (100.0, 5.0)], EXACT), None);
		assert_eq!(
			fit(&[(1.0, 5.0), (1.0, 5.0), (100.0, 5.0)], EXACT),
			None,
			"two distinct sizes"
		);
	}

	#[test]
	fn prefers_the_simpler_class_for_a_flat_sweep_with_noise() {
		let flat = [(10.0, 1000.0), (100.0, 1004.0), (1000.0, 998.0), (10_000.0, 1001.0)];
		assert_eq!(fit(&flat, EXACT), Some(Fit::Class(Class::Constant)));
	}

	#[test]
	fn a_small_outlier_in_a_flat_sweep_does_not_suggest_growth() {
		let points =
			[1.0, 16.0, 32.0, 64.0, 128.0, 256.0, 512.0, 1024.0].map(|n| (n, if n == 1.0 { 966.0 } else { 1000.0 }));
		assert_eq!(fit(&points, EXACT), Some(Fit::Class(Class::Constant)));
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
			.map(|&n| (format!("{base}[{n}]"), 500.0 + class.log_shape(n).exp()))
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
	fn only_fitted_sides_have_a_class_verdict() {
		let fitted = line("scan", &[1.0, 10.0, 100.0], 0.0, 1.0);
		let unfitted = measures(
			&[("scan[1]", 100.0), ("scan[10]", 10.0), ("scan[100]", 1.0)],
			"instructions",
		);
		for (before, after, change) in [
			(&fitted, &unfitted, "O(n) → unfitted"),
			(&unfitted, &fitted, "unfitted → O(n)"),
			(&unfitted, &unfitted, "unfitted → unfitted"),
		] {
			let out = table(Some(before), after);
			assert!(
				out.ends_with(&format!("| scan | instructions | {change} |  |\n")),
				"{out}"
			);
		}
		let sampled = measures(&[("scan[1]", 100.0), ("scan[10]", 10.0), ("scan[100]", 1.0)], "time");
		assert!(table(None, &sampled).ends_with("| scan | time | ~unfitted | 3 |\n"));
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
			Some(Fit::Class(Class::Constant))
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
	fn reports_each_sweeps_classes_by_benchmark_and_measure() {
		use serde_json::json;
		assert_eq!(report(None, &BTreeMap::new()), None);
		assert_eq!(report(None, &measures(&[("plain", 1.0)], "instructions")), None);

		let mut before = sweep("scan", Class::Linear, "instructions");
		let mut after = sweep("scan", Class::Quadratic, "instructions");
		before.extend(sweep("sort", Class::Linearithmic, "instructions"));
		after.extend(sweep("sort", Class::Linearithmic, "instructions"));
		// A sweep that matches no class, and one the head added.
		let falling = [("fall[1]", 100.0), ("fall[10]", 10.0), ("fall[100]", 1.0)];
		before.extend(measures(&falling, "instructions"));
		after.extend(measures(&falling, "instructions"));
		after.extend(sweep("new", Class::Constant, "instructions"));
		let side = |class: &str| json!({ "class": class, "sizes": 3 });
		assert_eq!(
			report(Some(&before), &after),
			Some(json!({
				"fall": { "instructions": { "base": side("unfitted"), "head": side("unfitted"), "sampled": false } },
				"new": { "instructions": { "head": side("O(1)"), "sampled": false } },
				"scan": { "instructions": {
					"base": side("O(n)"), "head": side("O(n²)"), "sampled": false, "change": "regressed",
				} },
				"sort": { "instructions": {
					"base": side("O(n log n)"), "head": side("O(n log n)"), "sampled": false, "change": "held",
				} },
			}))
		);

		let run = report(None, &measures(&falling, "time")).unwrap();
		assert_eq!(
			run,
			json!({ "fall": { "time": { "head": side("unfitted"), "sampled": true } } })
		);

		// A sampled head too short to fit leaves the base's exact fit exact.
		let mut short = measures(&falling[..2], "instructions");
		short.values_mut().for_each(|m| m[0].spread = Some((1.0, 200.0)));
		assert_eq!(
			report(Some(&measures(&falling, "instructions")), &short).unwrap()["fall"]["instructions"],
			json!({ "base": side("unfitted"), "sampled": false })
		);
	}

	#[test]
	fn reports_each_side_alone_where_they_share_too_few_sizes() {
		let before = line("scan", &[100.0, 1_000.0, 10_000.0], 0.0, 1.0);
		let after = line("scan", &[128.0, 2_048.0, 16_384.0], 0.0, 1.0);
		assert_eq!(
			report(Some(&before), &after).unwrap()["scan"]["instructions"],
			serde_json::json!({
				"base": { "class": "O(n)", "sizes": 3 },
				"head": { "class": "O(n)", "sizes": 3 },
				"sampled": false,
				"change": "apart",
			})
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
