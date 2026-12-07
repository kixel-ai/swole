//! Whether a paired `bench` time changed: each benchmark's floor, learned from A/A pairs of the
//! working tree's processes timed as the base's and the head's are, judged at a significance every
//! benchmark a run compares shares, so byte-identical sides flag none of a whole suite.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::bench::Estimate;

/// The chance that a run comparing byte-identical sides flags any benchmark, which the benchmarks
/// it compares split evenly.
pub const SIGNIFICANCE: f64 = 0.05;

/// The chance that a slowdown at a benchmark's cutoff is flagged.
pub const POWER: f64 = 0.8;

/// How many A/A pairs a benchmark with too few deviations draws, which a floor's quantiles need:
/// the rest it draws one more of, so its floor follows the code.
pub const FIRST: usize = 8;

/// How many deviations a benchmark keeps, the newest, so older code's noise ages out.
const WINDOW: usize = 32;

/// The most a store file may hold, which a run reads whole.
const LIMIT: u64 = 1 << 24;

/// The format of a store file, which a change to what it holds bumps.
const VERSION: &str = "bench 1";

/// What a paired time says: whether the head is slower or faster than the base beyond its floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
	Unchanged,
	Faster,
	Slower,
}

impl Verdict {
	pub fn name(self) -> &'static str {
		match self {
			Self::Unchanged => "unchanged",
			Self::Faster => "faster",
			Self::Slower => "slower",
		}
	}
}

/// How far a benchmark's A/A pairs strayed from no change: the root mean square of their median
/// ratios' logarithms, about zero, so a pair whose two processes differ by a fixed offset reads as
/// the noise it is, and how many pairs.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Floor {
	pub deviation: f64,
	pub pairs: usize,
}

impl Floor {
	/// The floor of `deviations`, each an A/A pair's median ratio's logarithm, none without any.
	pub fn of(deviations: &[f64]) -> Option<Self> {
		(!deviations.is_empty()).then(|| Self {
			deviation: (deviations.iter().map(|d| d * d).sum::<f64>() / deviations.len() as f64).sqrt(),
			pairs: deviations.len(),
		})
	}

	/// How far, in logs, a change of a run that compares `compared` benchmarks must stray to be
	/// one: a pair of byte-identical sides strays past it with the chance [`SIGNIFICANCE`] leaves
	/// each benchmark, since its log ratio over the floor is Student's t with as many degrees of
	/// freedom as the floor has pairs, where the pairs are normal about zero.
	pub fn threshold(&self, compared: usize) -> f64 {
		let tail = SIGNIFICANCE / (2 * compared.max(1)) as f64;
		student(self.pairs as f64, 1.0 - tail) * self.deviation
	}

	/// How far past a threshold, in logs, a slowdown must be to stray past it with the chance
	/// [`POWER`]: a change's log ratio less its true one, over the floor, is the same Student's t.
	fn power(&self) -> f64 {
		student(self.pairs as f64, POWER) * self.deviation
	}
}

/// What a paired time says against its floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Judged {
	pub verdict: Verdict,
	/// The least slowdown, as head over base, that its verdict flags with the chance [`POWER`],
	/// none when its pairs are too few for an interval at the run's significance.
	pub cutoff: Option<f64>,
	/// How many times its threshold the change strayed, in logs.
	pub times: f64,
}

/// Judges `ratio`, head over base, against `floor` and `strict`, its interval at the significance
/// a run that compares `compared` benchmarks leaves each, none when its pairs are too few for one:
/// a change is one when that interval leaves out none and it strays past the floor's threshold,
/// the larger of the two.
pub fn judge(ratio: Estimate, strict: Option<Estimate>, floor: &Floor, compared: usize) -> Judged {
	let log = ratio.value.ln();
	let threshold = floor.threshold(compared);
	let verdict = match strict {
		Some(strict) if strict.lower > 1.0 && log > threshold => Verdict::Slower,
		Some(strict) if strict.upper < 1.0 && -log > threshold => Verdict::Faster,
		_ => Verdict::Unchanged,
	};
	// How far the interval reaches below its median stands in for the threshold when it is the
	// farther, as processes that sampled little, a spike of load, or one process that landed off
	// leave it: a slowdown moves the whole interval, which must then leave out no change. Below, not
	// half the width, since ratios clustered by process put the median off the interval's middle.
	let cutoff = strict.map(|strict| {
		let below = (strict.value / strict.lower).ln();
		(threshold.max(below) + floor.power()).exp()
	});
	Judged {
		verdict,
		cutoff,
		times: if threshold > 0.0 {
			log.abs() / threshold
		} else {
			f64::INFINITY
		},
	}
}

/// The key a benchmark's floor is kept under: its name, and how many benchmarks its run compared,
/// which sets both the fewest pairs each draw takes, which the processes' rotation weights unlike
/// at another count, and the significance it stops at, and apart for a self-timed one, whose own
/// clock strays unlike the wall's, so a benchmark that changes its timer or its suite's size starts
/// its floor anew.
pub fn key(name: &str, own: bool, compared: usize) -> String {
	let timer = if own { " (own timer)" } else { "" };
	format!("{name}{timer} (of {compared})")
}

/// The A/A deviations of one repository's benchmarks on one host fingerprint, by benchmark.
#[derive(Default)]
pub struct Store {
	path: PathBuf,
	fingerprint: String,
	repo: String,
	run: u64,
	benchmarks: BTreeMap<String, Entry>,
}

/// One benchmark's newest deviations, and the run that last added to them.
#[derive(Clone, Default, Debug, PartialEq)]
struct Entry {
	last: u64,
	deviations: Vec<f64>,
}

impl Store {
	/// The store of the repository `repo`, whose worktrees share it, on `fingerprint`, empty when no
	/// run has learned any.
	pub fn open(fingerprint: &str, repo: &str) -> Result<Self, String> {
		let path = crate::noise::store(&[VERSION, fingerprint, repo])?;
		let mut store = Self {
			path,
			fingerprint: fingerprint.to_owned(),
			repo: repo.to_owned(),
			..Self::default()
		};
		let file = match std::fs::File::open(&store.path) {
			Ok(file) => file,
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(store),
			Err(e) => return Err(format!("cannot read {}: {e}", store.path.display())),
		};
		let fail = |why: &str| {
			format!(
				"{} is {why}: delete it to learn bench's noise floors again",
				store.path.display()
			)
		};
		let size = file
			.metadata()
			.map_err(|e| format!("cannot read {}: {e}", store.path.display()))?
			.len();
		if size > LIMIT {
			return Err(fail("larger than any store swole writes"));
		}
		let value: Value = serde_json::from_reader(file).map_err(|e| fail(&format!("not a store ({e})")))?;
		if value["version"] != VERSION || value["fingerprint"] != fingerprint || value["repo"] != repo {
			return Err(fail("another version's, fingerprint's, or repository's"));
		}
		(store.run, store.benchmarks) = parse(&value).ok_or_else(|| fail("malformed"))?;
		Ok(store)
	}

	/// The floor `name` has with this run's `fresh` deviations added, as [`Store::learn`] keeps them.
	pub fn floor(&self, name: &str, fresh: &[f64]) -> Option<Floor> {
		let kept = self.benchmarks.get(name).map_or(&[][..], |entry| &entry.deviations[..]);
		let all: Vec<f64> = kept.iter().chain(fresh).copied().collect();
		Floor::of(&all[all.len().saturating_sub(WINDOW)..])
	}

	/// How many A/A pairs `name` draws this run: enough to bring it to [`FIRST`], or one more.
	pub fn draws(&self, name: &str) -> usize {
		let have = self.benchmarks.get(name).map_or(0, |entry| entry.deviations.len());
		FIRST.saturating_sub(have).max(1)
	}

	/// Adds each benchmark's `fresh` deviations to the store on disk, read again under its lock,
	/// since other runs of this repository learn while this one times.
	pub fn learn(self, fresh: &BTreeMap<String, Vec<f64>>) -> Result<(), String> {
		if fresh.is_empty() {
			return Ok(());
		}
		let _lock = crate::noise::lock(&self.path)?;
		let mut store = Self::open(&self.fingerprint, &self.repo)?;
		store.record(fresh);
		crate::noise::save(&store.path, &store.encode())
	}

	/// Adds `fresh` deviations, keeping each benchmark's newest [`WINDOW`].
	fn record(&mut self, fresh: &BTreeMap<String, Vec<f64>>) {
		self.run += 1;
		for (name, deviations) in fresh {
			let entry = self.benchmarks.entry(name.clone()).or_default();
			entry.last = self.run;
			entry.deviations.extend(deviations);
			let excess = entry.deviations.len().saturating_sub(WINDOW);
			entry.deviations.drain(..excess);
		}
	}

	/// The store as JSON, the most recently timed benchmarks first kept, within half the limit.
	fn encode(&self) -> String {
		let mut entries: Vec<(&String, &Entry)> = self.benchmarks.iter().collect();
		entries.sort_by(|a, b| b.1.last.cmp(&a.1.last).then(a.0.cmp(b.0)));
		let mut size = 0;
		let kept: Map<String, Value> = entries
			.into_iter()
			.map(|(name, entry)| (name, json!({ "last": entry.last, "deviations": entry.deviations })))
			.take_while(|(name, value)| {
				size += name.len() + value.to_string().len();
				size as u64 <= LIMIT / 2
			})
			.map(|(name, value)| (name.clone(), value))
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
}

/// A store's run and benchmarks from its JSON, none for a malformed one.
fn parse(value: &Value) -> Option<(u64, BTreeMap<String, Entry>)> {
	let mut benchmarks = BTreeMap::new();
	for (name, entry) in value["benchmarks"].as_object()? {
		let deviations = entry["deviations"]
			.as_array()?
			.iter()
			.map(|d| d.as_f64().filter(|d| d.is_finite()))
			.collect::<Option<Vec<_>>>()?;
		benchmarks.insert(
			name.clone(),
			Entry {
				last: entry["last"].as_u64()?,
				deviations,
			},
		);
	}
	Some((value["run"].as_u64()?, benchmarks))
}

/// The `p` quantile of Student's t with `df` degrees of freedom, for `p` above a half.
fn student(df: f64, p: f64) -> f64 {
	// The upper tail beyond `t` is half the regularized incomplete beta at df / (df + t²).
	let upper = |t: f64| 0.5 * incomplete_beta(df / 2.0, 0.5, df / (df + t * t));
	let (mut low, mut high) = (0.0, 1.0);
	while upper(high) > 1.0 - p {
		high *= 2.0;
	}
	for _ in 0..64 {
		let mid = (low + high) / 2.0;
		if upper(mid) > 1.0 - p {
			low = mid;
		} else {
			high = mid;
		}
	}
	(low + high) / 2.0
}

/// The regularized incomplete beta function I_x(a, b), by its continued fraction.
fn incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
	if x <= 0.0 {
		return 0.0;
	}
	if x >= 1.0 {
		return 1.0;
	}
	let front = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
	// The fraction converges fast below its mean, and the symmetry I_x(a, b) = 1 - I_{1-x}(b, a) above.
	if x < (a + 1.0) / (a + b + 2.0) {
		front * fraction(a, b, x) / a
	} else {
		1.0 - front * fraction(b, a, 1.0 - x) / b
	}
}

/// The continued fraction of the incomplete beta, by Lentz's method.
fn fraction(a: f64, b: f64, x: f64) -> f64 {
	const TINY: f64 = 1e-300;
	let (mut c, mut d) = (1.0, 1.0 - (a + b) * x / (a + 1.0));
	d = 1.0 / if d.abs() < TINY { TINY } else { d };
	let mut h = d;
	for m in 1..1000 {
		let m = m as f64;
		for numerator in [
			m * (b - m) * x / ((a + 2.0 * m - 1.0) * (a + 2.0 * m)),
			-(a + m) * (a + b + m) * x / ((a + 2.0 * m) * (a + 2.0 * m + 1.0)),
		] {
			d = 1.0 + numerator * d;
			d = 1.0 / if d.abs() < TINY { TINY } else { d };
			c = 1.0 + numerator / c;
			c = if c.abs() < TINY { TINY } else { c };
			h *= d * c;
		}
		if (d * c - 1.0).abs() < 1e-15 {
			break;
		}
	}
	h
}

/// The logarithm of the gamma function, by Lanczos's approximation.
fn ln_gamma(x: f64) -> f64 {
	const G: [f64; 9] = [
		0.999_999_999_999_809_9,
		676.520_368_121_885_1,
		-1_259.139_216_722_402_8,
		771.323_428_777_653_1,
		-176.615_029_162_140_6,
		12.507_343_278_686_905,
		-0.138_571_095_265_720_12,
		9.984_369_578_019_572e-6,
		1.505_632_735_149_311_6e-7,
	];
	let x = x - 1.0;
	let mut sum = G[0];
	for (i, g) in G.iter().enumerate().skip(1) {
		sum += g / (x + i as f64);
	}
	let t = x + 7.5;
	0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A stream of normal draws: xorshift64* through Box-Muller, seeded so a test repeats.
	struct Normal(u64);

	impl Normal {
		fn uniform(&mut self) -> f64 {
			self.0 ^= self.0 >> 12;
			self.0 ^= self.0 << 25;
			self.0 ^= self.0 >> 27;
			((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 + 0.5) / (1u64 << 53) as f64
		}

		fn draw(&mut self, sigma: f64) -> f64 {
			let (u, v) = (self.uniform(), self.uniform());
			sigma * (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
		}
	}

	/// A change whose log ratio is `log`, with an interval as narrow as a pair's own samples leave
	/// it, far inside the noise between processes.
	fn ratio(log: f64, sigma: f64) -> (Estimate, Option<Estimate>) {
		let interval = Estimate {
			value: log.exp(),
			lower: (log - sigma / 4.0).exp(),
			upper: (log + sigma / 4.0).exp(),
		};
		(interval, Some(interval))
	}

	fn against((ratio, strict): (Estimate, Option<Estimate>), floor: &Floor) -> Judged {
		judge(ratio, strict, floor, SUITE)
	}

	/// The 39 benchmarks of kodecs-rtmp's suite, each with noise of its own between processes.
	const SUITE: usize = 39;

	fn sigmas() -> Vec<f64> {
		(0..SUITE).map(|i| 0.002 + 0.03 * i as f64 / SUITE as f64).collect()
	}

	#[test]
	fn quantiles_match_the_tables() {
		for (df, p, t) in [
			(1.0, 0.975, 12.706_2),
			(8.0, 0.975, 2.306_0),
			(8.0, 0.8, 0.889_4),
			(30.0, 0.995, 2.750_0),
			(1e6, 0.975, 1.960_0),
		] {
			assert!((student(df, p) - t).abs() < 1e-3, "t({df}, {p}) = {}", student(df, p));
		}
	}

	#[test]
	fn byte_identical_suites_flag_nothing_but_by_the_significance() {
		let mut normal = Normal(0x9e37_79b9_7f4a_7c15);
		let trials = 4000;
		let mut flagged = 0;
		for _ in 0..trials {
			let mut any = false;
			for sigma in sigmas() {
				let deviations: Vec<f64> = (0..FIRST).map(|_| normal.draw(sigma)).collect();
				let floor = Floor::of(&deviations).unwrap();
				let judged = against(ratio(normal.draw(sigma), sigma), &floor);
				any |= judged.verdict != Verdict::Unchanged;
			}
			flagged += usize::from(any);
		}
		// At most the 5% a suite allows, within the trials' own spread of about 0.3%.
		let rate = flagged as f64 / trials as f64;
		assert!(rate <= SIGNIFICANCE + 0.01, "{rate} of suites flagged a change");
		assert!(
			rate >= SIGNIFICANCE / 2.0,
			"{rate} of suites flagged a change, far fewer than allowed"
		);
	}

	#[test]
	fn a_slowdown_at_its_cutoff_is_flagged_at_the_stated_power() {
		let mut normal = Normal(0x2545_f491_4f6c_dd1d);
		let trials = 4000;
		let mut flagged = 0;
		for trial in 0..trials {
			let sigma = sigmas()[trial % SUITE];
			let deviations: Vec<f64> = (0..FIRST).map(|_| normal.draw(sigma)).collect();
			let floor = Floor::of(&deviations).unwrap();
			// The cutoff the floor reports, before the slowed change is timed.
			let cutoff = against(ratio(0.0, sigma), &floor).cutoff.unwrap();
			let judged = against(ratio(cutoff.ln() + normal.draw(sigma), sigma), &floor);
			flagged += usize::from(judged.verdict == Verdict::Slower);
		}
		let rate = flagged as f64 / trials as f64;
		assert!(
			(rate - POWER).abs() < 0.02,
			"{rate} of slowdowns at their cutoff flagged"
		);
	}

	#[test]
	fn a_wide_interval_flags_nothing_inside_it_and_widens_the_cutoff() {
		let floor = Floor {
			deviation: 0.001,
			pairs: FIRST,
		};
		// Far past the floor's threshold, but the pair's own samples leave out no change at the
		// run's significance, though they do at one benchmark's.
		let raw = Estimate {
			value: 1.05,
			lower: 1.01,
			upper: 1.09,
		};
		let wide = Estimate {
			lower: 0.99,
			upper: 1.11,
			..raw
		};
		let judged = judge(raw, Some(wide), &floor, SUITE);
		assert_eq!(judged.verdict, Verdict::Unchanged);
		assert!(judged.cutoff.unwrap() > 1.05);
		// One that reaches farther below its median than above, as one process that landed off
		// leaves it, needs a slowdown that clears its lower end, not half its width.
		let lopsided = Estimate {
			lower: 0.995,
			upper: 1.06,
			..raw
		};
		assert!(judge(raw, Some(lopsided), &floor, SUITE).cutoff.unwrap() > 1.05 / 0.995);
		// Too few pairs for any interval at the run's significance flag nothing and detect nothing.
		let few = judge(raw, None, &floor, SUITE);
		assert_eq!((few.verdict, few.cutoff), (Verdict::Unchanged, None));
		let narrow = against(ratio(1.05f64.ln(), 0.001), &floor);
		assert_eq!(narrow.verdict, Verdict::Slower);
		assert!(narrow.cutoff.unwrap() < 1.01);
		let faster = against(ratio(-(1.05f64.ln()), 0.001), &floor);
		assert_eq!(faster.verdict, Verdict::Faster);
	}

	#[test]
	fn a_fixed_offset_between_processes_is_noise() {
		// Every A/A pair differed by the same 2%, which a spread between deviations reads as none.
		let floor = Floor::of(&[0.02; FIRST]).unwrap();
		assert!((floor.deviation - 0.02).abs() < 1e-12);
		assert_eq!(against(ratio(0.02, 0.001), &floor).verdict, Verdict::Unchanged);
	}

	#[test]
	fn keeps_the_newest_window_of_each_benchmark() {
		let mut store = Store::default();
		assert_eq!(store.draws("b"), FIRST);
		store.record(&BTreeMap::from([("b".to_owned(), vec![0.01; FIRST])]));
		assert_eq!(store.draws("b"), 1);
		for _ in 0..WINDOW {
			store.record(&BTreeMap::from([("b".to_owned(), vec![0.02])]));
		}
		assert_eq!(store.benchmarks["b"].deviations, vec![0.02; WINDOW]);
		// The floor a run previews keeps the newest window, as the store will.
		let floor = store.floor("b", &[0.05]).unwrap();
		assert_eq!(floor.pairs, WINDOW);
		assert_eq!(store.floor("new", &[]), None);
		assert_eq!(store.floor("new", &[0.03]).map(|floor| floor.pairs), Some(1));
		let value: Value = serde_json::from_str(&store.encode()).unwrap();
		assert_eq!(parse(&value), Some((store.run, store.benchmarks.clone())));
	}
}
