use super::*;

mod orchestration;

const CLOCK: Clock = Clock {
	resolution_ns: 1.0,
	overhead_ns: 10.0,
};

/// A deterministic generator for timing distributions. Keeping this in the test module makes
/// every Monte Carlo result reproducible without adding a runtime dependency to the runner.
struct MonteCarlo(u64);

struct MonteCarloConfig {
	base: f64,
	head: f64,
	cv: f64,
	spikes: bool,
	resolution_ns: f64,
	drift_per_pair: f64,
	windows: (TimingWindow, TimingWindow),
}

impl MonteCarlo {
	fn new(seed: u64) -> Self {
		// Splitmix64 makes adjacent trial seeds independent while retaining a cheap, reproducible
		// stream for each trial.
		let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
		state = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		state = (state ^ (state >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		Self((state ^ (state >> 31)) | 1)
	}

	fn next(&mut self) -> u64 {
		self.0 ^= self.0 >> 12;
		self.0 ^= self.0 << 25;
		self.0 ^= self.0 >> 27;
		self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
	}

	fn unit(&mut self) -> f64 {
		(self.next() >> 11) as f64 / (1u64 << 53) as f64
	}

	/// Twelve uniforms approximate a standard normal closely enough for timing noise and avoid
	/// logarithms in the hot test loop.
	fn normal(&mut self) -> f64 {
		(0..12).map(|_| self.unit()).sum::<f64>() - 6.0
	}

	fn nanos(&mut self, center: f64, cv: f64, drift: f64, spike: bool) -> u64 {
		let mut value = center * (1.0 + drift + cv * self.normal());
		if spike && self.unit() < 0.12 {
			value *= 2.0 + 8.0 * self.unit();
		}
		value.max(1.0).round() as u64
	}
}

#[derive(Clone, Copy)]
enum Distribution {
	LogNormal,
	Pareto,
	Cauchy,
	Bimodal,
	Quantized,
	PreemptionSpike,
}

impl Distribution {
	fn multiplier(self, random: &mut MonteCarlo) -> f64 {
		let value = match self {
			Self::LogNormal => (0.01 * random.normal()).exp(),
			Self::Pareto => (1.0 - random.unit()).max(1e-6).powf(-1.5) / 2.0_f64.powf(2.0 / 3.0),
			Self::Cauchy => (1.0 + 0.08 * (std::f64::consts::PI * (random.unit() - 0.5)).tan()).clamp(0.1, 10.0),
			Self::Bimodal => {
				if random.unit() < 0.5 {
					0.8
				} else {
					1.2
				}
			}
			Self::Quantized => (0.9 + 0.2 * random.unit()).mul_add(50.0, 0.5).floor() / 50.0,
			Self::PreemptionSpike => {
				if random.unit() < 0.08 {
					5.0 + 20.0 * random.unit()
				} else {
					1.0 + 0.02 * random.normal()
				}
			}
		};
		value.max(0.01)
	}
}

fn shaped_pairs(seed: u64, distribution: Distribution, shift: f64) -> (Times, usize) {
	let mut random = MonteCarlo::new(seed);
	let clock = CLOCK;
	let pairs = paired(
		1,
		(TimingWindow::Sample, TimingWindow::Sample),
		[None; 2],
		clock,
		|_| {
			let wall = Duration::from_millis(100);
			let base = Sample {
				nanos: (1_000_000.0 * distribution.multiplier(&mut random)).round() as u64,
				wall,
				usage: None,
				window: None,
				recorded: Vec::new(),
			};
			let head = Sample {
				nanos: (1_000_000.0 * (1.0 + shift) * distribution.multiplier(&mut random)).round() as u64,
				wall,
				usage: None,
				window: None,
				recorded: Vec::new(),
			};
			Ok(((base, head), wall))
		},
	)
	.unwrap();
	let count = pairs.len();
	let nanos = pairs
		.iter()
		.map(|(base, head)| (base.nanos, head.nanos))
		.collect::<Vec<_>>();
	(
		Times::pairs(
			(TimingWindow::Sample, TimingWindow::Sample),
			1,
			&nanos,
			[None; 2],
			clock,
		)
		.unwrap(),
		count,
	)
}

fn monte_carlo_pairs(seed: u64, config: MonteCarloConfig) -> (Times, usize) {
	let mut random = MonteCarlo::new(seed);
	let clock = Clock {
		resolution_ns: config.resolution_ns,
		overhead_ns: 10.0,
	};
	let pairs = paired(1, config.windows, [None; 2], clock, |index| {
		let drift = index as f64 * config.drift_per_pair;
		// The logical wall reaches the normal three-second cap after thirty pairs, while
		// checkpoints still occur at ten and twenty. No time is actually slept.
		let wall = Duration::from_millis(100);
		let quantize =
			|nanos: u64| ((nanos as f64 / config.resolution_ns).round() * config.resolution_ns).max(1.0) as u64;
		let base = Sample {
			nanos: quantize(random.nanos(config.base, config.cv, drift, config.spikes)),
			wall,
			usage: None,
			window: None,
			recorded: Vec::new(),
		};
		let head = Sample {
			nanos: quantize(random.nanos(config.head, config.cv, drift, config.spikes)),
			wall,
			usage: None,
			window: None,
			recorded: Vec::new(),
		};
		Ok(((base, head), wall))
	})
	.unwrap();
	let count = pairs.len();
	let nanos = pairs
		.iter()
		.map(|(base, head)| (base.nanos, head.nanos))
		.collect::<Vec<_>>();
	(
		Times::pairs(config.windows, 1, &nanos, [None; 2], clock).unwrap(),
		count,
	)
}

fn directional(verdict: Verdict) -> bool {
	matches!(verdict, Verdict::Faster | Verdict::Slower)
}

fn verdict_of(times: &Times) -> (Verdict, Estimate) {
	let Times::Both { verdict, ratio, .. } = times else {
		panic!("expected a paired timing, got {times:?}");
	};
	(*verdict, *ratio)
}

#[test]
fn setup_allowance_ends_at_the_second_checkpoint_or_either_time_limit() {
	let run = |wall_ms, sample_nanos, steady| {
		let sample = |nanos| Sample {
			nanos,
			wall: Duration::from_millis(50),
			usage: None,
			window: None,
			recorded: Vec::new(),
		};
		paired(1, (TimingWindow::Sample, TimingWindow::Sample), [None; 2], CLOCK, |i| {
			let head = if steady || i % 2 == 0 {
				sample_nanos * 11 / 10
			} else {
				sample_nanos * 9 / 10
			};
			Ok(((sample(sample_nanos), sample(head)), Duration::from_millis(wall_ms)))
		})
		.unwrap()
		.len()
	};
	// A clear change still stops at ten. Alternating ratios never settle.
	assert_eq!(run(650, 1_000, true), 10);
	assert_eq!(run(650, 1_000, false), 20);
	assert_eq!(run(250, 1_000, false), 20); // Cap crossed between checkpoints.
	assert_eq!(run(1000, 1_000, false), 15); // 15 s of total wall.
	assert_eq!(run(2000, 1_000, false), 10); // Even that cap respects the minimum.
	assert_eq!(run(300, 1_000, false), 20); // Setup wall is excluded when each timed call is short.
	assert_eq!(run(300, 50_000_000, false), 10); // Measured time still ends the allowance.
}

#[test]
fn standalone_note_names_only_calls_at_or_below_the_clock_threshold() {
	let row = |nanos, window| {
		Times::Head(Time {
			nanos,
			window,
			iterations: 100,
		})
	};
	let drop = TimingWindow::parse("call output_drop").unwrap();
	let mut times = BTreeMap::from([
		("sample".into(), row(1.0, TimingWindow::Sample)),
		("own".into(), row(1.0, TimingWindow::Own)),
		("long".into(), row(101.0, drop)),
	]);
	// A 10 ns read is 10% of 100 ns even when a tick is just 1%.
	assert!(short_per_call_note(&times, CLOCK).is_empty());
	times.insert("first".into(), row(100.0, drop));
	times.insert(
		"second".into(),
		row(1.0, TimingWindow::parse("call before,after").unwrap()),
	);
	let note = short_per_call_note(&times, CLOCK);
	assert!(
		note.contains("first (call [output_drop]), second (call [before, after])"),
		"{note}"
	);
	assert!(
		!note.contains("sample") && !note.contains("own") && !note.contains("long"),
		"{note}"
	);
	assert_eq!(note.matches("swole sim").count(), 1, "{note}");
}

#[cfg(unix)]
#[test]
fn lifecycle_reaps_a_process_on_a_bad_sample() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let work = work(&scratch.0).unwrap();
	let path = work.path.clone();
	let command = crate::shell("read n; echo $$ > pid; echo 'swole sample bad'; read n", &scratch.0);
	let err = Process::start("bad", command, None, &work).err().unwrap();
	assert!(err.contains("no harness prints"), "{err}");
	let pid = std::fs::read_to_string(scratch.0.join("pid"))
		.unwrap()
		.trim()
		.parse()
		.unwrap();
	// SAFETY: wait only for the child named by the fixture. A zombie would return its PID.
	assert_eq!(unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) }, -1);
	assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ECHILD));
	drop(work);
	assert!(!path.exists(), "no logs promised in the error");
}

#[test]
fn workload_changes_keep_only_comparable_rates() {
	use metrics::Throughput::{Bytes, Items};
	let sample = TimingWindow::Sample;
	let call = TimingWindow::parse("call before").unwrap();
	let compare = |windows, declared| Times::pairs(windows, 1, &[(200, 400); 10], declared, CLOCK).unwrap();
	let changed = [Some(Bytes(1024)), Some(Bytes(4096))];
	let timed = compare((sample, sample), changed);
	assert!(!timed.flagged());
	assert!(timed.summary().contains("(unresolved: throughput changed)"));
	assert_eq!(
		timed.paired_rate(changed).unwrap().change,
		"+100.00% (+100.00% to +100.00%)"
	);
	let steady_pairs: Vec<_> = (0..10)
		.map(|i| if i % 2 == 0 { (1000, 3980) } else { (1000, 4020) })
		.collect();
	let steady = Times::pairs((sample, sample), 1, &steady_pairs, changed, CLOCK).unwrap();
	assert!(
		steady.paired_rate(changed).unwrap().change.contains("(unchanged)"),
		"{}",
		steady.paired_rate(changed).unwrap().change
	);
	let uncertain_pairs: Vec<_> = (0..10)
		.map(|i| if i % 2 == 0 { (1000, 3880) } else { (1000, 4120) })
		.collect();
	let uncertain = Times::pairs((sample, sample), 1, &uncertain_pairs, changed, CLOCK).unwrap();
	assert!(
		uncertain
			.paired_rate(changed)
			.unwrap()
			.change
			.contains("(inconclusive)")
	);
	let units = [Some(Bytes(1024)), Some(Items(1024))];
	let different = compare((call, call), units);
	assert!(!different.flagged());
	assert!(different.paired_rate(units).is_none());
	let own = compare((TimingWindow::Own, TimingWindow::Own), changed);
	assert!(!own.flagged());
	assert!(own.paired_rate(changed).is_none());
	let times = BTreeMap::from([("size".into(), timed), ("unit".into(), different), ("own".into(), own)]);
	let notes = unresolved_note(&times, CLOCK);
	assert!(
		notes.contains("1024 bytes to 4096 bytes per call. See the normalized"),
		"{notes}"
	);
	assert!(
		notes.contains("1024 bytes to 1024 items per call. See separate"),
		"{notes}"
	);
	assert!(notes.contains("Self-timed calls have no wall-clock rate"), "{notes}");
	let unlike = Times::Unlike {
		base: Time {
			nanos: 10.0,
			window: sample,
			iterations: 1,
		},
		head: Time {
			nanos: 20.0,
			window: TimingWindow::Own,
			iterations: 1,
		},
	};
	let note = unresolved_note(&BTreeMap::from([("unlike".into(), unlike)]), CLOCK);
	assert!(
		note.contains("base sample to head own") && note.contains("self_timed"),
		"{note}"
	);
	for declared in [[None, changed[1]], [changed[0], None], [changed[0]; 2]] {
		assert!(compare((sample, sample), declared).flagged());
	}
}

#[test]
fn timing_problems_win_over_workload_changes_at_both_clock_limits() {
	use metrics::Throughput::Items;
	let changed = [Some(Items(1)), Some(Items(2))];
	let call = TimingWindow::parse("call before").unwrap();
	let tick = Clock {
		resolution_ns: 2.0,
		overhead_ns: 0.0,
	};
	for clock in [CLOCK, tick] {
		assert_eq!(clock.per_call_threshold_ns(), 100.0);
		for pair in [(100, 200), (200, 100)] {
			for (base, reason) in [
				(TimingWindow::Sample, UnresolvedReason::MixedWindow),
				(call, UnresolvedReason::ShortPerCallWindow),
			] {
				let timed = Times::pairs((base, call), 1, &[pair; 10], changed, clock).unwrap();
				assert!(matches!(timed, Times::Both {verdict: Verdict::Unresolved(r), ..} if r == reason));
				assert_eq!(timed.paired_rate(changed).unwrap().change, "unresolved");
			}
		}
		assert!(
			Times::pairs((call, call), 1, &[(101, 200); 10], [None; 2], clock)
				.unwrap()
				.flagged()
		);
	}
}

#[test]
fn changed_work_stops_at_first_eligible_checkpoint_despite_inconclusive_interval() {
	let sample = |nanos| Sample {
		nanos,
		wall: Duration::ZERO,
		usage: None,
		window: None,
		recorded: vec![],
	};
	let declared = [1, 2].map(|n| Some(metrics::Throughput::Items(n)));
	let pairs = paired(1, (TimingWindow::Sample, TimingWindow::Sample), declared, CLOCK, |i| {
		Ok((
			(sample(1000), sample(if i % 2 == 0 { 900 } else { 1100 })),
			Duration::from_millis(5),
		))
	})
	.unwrap();
	assert_eq!(pairs.len(), 20);
	let logs: Vec<_> = pairs
		.iter()
		.map(|(b, h)| (h.nanos as f64 / b.nanos as f64).ln())
		.collect();
	assert!(!settled(&logs, true));
}

#[test]
fn same_unit_throughput_keeps_sampling_until_the_normalized_interval_settles() {
	let sample = |nanos| Sample {
		nanos,
		wall: Duration::from_millis(10),
		usage: None,
		window: None,
		recorded: vec![],
	};
	let declared = [1, 2].map(|n| Some(metrics::Throughput::Items(n)));
	let pairs = paired(1, (TimingWindow::Sample, TimingWindow::Sample), declared, CLOCK, |i| {
		let head = if i % 2 == 0 { 1970 } else { 2050 };
		Ok(((sample(1000), sample(head)), Duration::from_millis(10)))
	})
	.unwrap();
	assert!(
		pairs.len() > 10,
		"same-unit throughput stopped at {} pairs",
		pairs.len()
	);
	let changed_units = [Some(metrics::Throughput::Items(1)), Some(metrics::Throughput::Bytes(2))];
	let pairs = paired(
		1,
		(TimingWindow::Sample, TimingWindow::Sample),
		changed_units,
		CLOCK,
		|_| Ok(((sample(1000), sample(1000)), Duration::from_millis(10))),
	)
	.unwrap();
	assert_eq!(
		pairs.len(),
		10,
		"unit-changed throughput should stop at the first checkpoint"
	);
	let self_timed = [Some(metrics::Throughput::Items(1)), Some(metrics::Throughput::Items(2))];
	let pairs = paired(1, (TimingWindow::Own, TimingWindow::Own), self_timed, CLOCK, |_| {
		Ok(((sample(1000), sample(1000)), Duration::from_millis(10)))
	})
	.unwrap();
	assert_eq!(
		pairs.len(),
		10,
		"self-timed throughput should stop at the first checkpoint"
	);
}

#[test]
fn setup_cap_extends_only_an_inconclusive_pair_run() {
	let sample = |nanos| Sample {
		nanos,
		wall: Duration::from_millis(300),
		usage: None,
		window: None,
		recorded: vec![],
	};
	let pairs = paired(
		1,
		(TimingWindow::Sample, TimingWindow::Sample),
		[None; 2],
		CLOCK,
		|index| {
			let head = if index % 2 == 0 { 900_000 } else { 1_100_000 };
			Ok(((sample(1_000_000), sample(head)), Duration::from_millis(600)))
		},
	)
	.unwrap();
	// The setup allowance carries the run well past the normal three-second cap and into the
	// second checkpoint, where the next pair can be excluded as the cap is reached.
	assert!(
		pairs.len() >= 19,
		"the setup allowance stopped at {} pairs",
		pairs.len()
	);
	assert!(pairs.iter().map(|(base, head)| base.wall + head.wall).sum::<Duration>() >= Duration::from_secs(11));
}

#[test]
fn monte_carlo_normalized_throughput_stopping_keeps_the_rate_unchanged() {
	use metrics::Throughput::Items;
	for trial in 0..128 {
		let mut random = MonteCarlo::new(0x7a11_0000 + trial);
		let declared = [Some(Items(1)), Some(Items(2))];
		let pairs = paired(1, (TimingWindow::Sample, TimingWindow::Sample), declared, CLOCK, |_| {
			let base = (1_000_000.0 * (1.0 + 0.005 * random.normal())).max(1.0) as u64;
			let head = (2_000_000.0 * (1.0 + 0.005 * random.normal())).max(1.0) as u64;
			Ok((
				(
					Sample {
						nanos: base,
						wall: Duration::from_millis(10),
						usage: None,
						window: None,
						recorded: vec![],
					},
					Sample {
						nanos: head,
						wall: Duration::from_millis(10),
						usage: None,
						window: None,
						recorded: vec![],
					},
				),
				Duration::from_millis(10),
			))
		})
		.unwrap();
		assert!(
			(10..=80).contains(&pairs.len()),
			"trial {trial} took {} pairs",
			pairs.len()
		);
		let nanos = pairs
			.iter()
			.map(|(base, head)| (base.nanos, head.nanos))
			.collect::<Vec<_>>();
		let times = Times::pairs((TimingWindow::Sample, TimingWindow::Sample), 1, &nanos, declared, CLOCK).unwrap();
		assert!(matches!(
			verdict_of(&times).0,
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. })
		));
		assert!(times.paired_rate(declared).unwrap().change.contains("(unchanged)"));
	}
}

#[test]
fn clock_overhead_probe_is_positive_and_finite() {
	let overhead = clock_overhead_ns();
	assert!(overhead.is_finite() && overhead > 0.0, "{overhead}");
}

#[test]
fn monte_carlo_aa_stays_within_the_directional_error_budget() {
	// Nine or fewer rejects a true 5% false-direction rate at 95% confidence. Each stream is
	// paired before its interval is estimated.
	for (name, cv, spikes, resolution) in [
		("low", 0.005, false, 1.0),
		("wide", 0.02, false, 125.0 / 3.0),
		("preempted", 0.02, true, 100.0),
	] {
		let mut false_directional = 0;
		let mut missed_true_ratio = 0;
		let mut inconclusive = 0;
		for trial in 0..320 {
			let (times, pairs) = monte_carlo_pairs(
				0x7e57_0000 + trial,
				MonteCarloConfig {
					base: 1_000_000.0,
					head: 1_000_000.0,
					cv,
					spikes,
					resolution_ns: resolution,
					drift_per_pair: 0.02,
					windows: (TimingWindow::Sample, TimingWindow::Sample),
				},
			);
			assert!((10..=30).contains(&pairs), "{name} stopped at {pairs} pairs");
			let (verdict, ratio) = verdict_of(&times);
			false_directional += directional(verdict) as usize;
			inconclusive += matches!(verdict, Verdict::Inconclusive) as usize;
			missed_true_ratio += (ratio.lower > 1.0 || ratio.upper < 1.0) as usize;
			if ratio.lower < 0.98 || ratio.upper > 1.02 {
				assert_ne!(
					verdict,
					Verdict::Unchanged,
					"{name} hid a straddling interval: {ratio:?}"
				);
			}
		}
		assert!(
			false_directional <= 9,
			"{name}: {false_directional}/320 false directions"
		);
		assert!(
			missed_true_ratio <= 9,
			"{name}: {missed_true_ratio}/320 intervals missed 1.0"
		);
		if name != "low" {
			assert!(inconclusive >= 64, "{name}: only {inconclusive}/320 inconclusive");
		}
	}

	let call = TimingWindow::parse("call before").unwrap();
	for (name, resolution) in [("apple", 125.0 / 3.0), ("windows", 100.0)] {
		let threshold = Clock {
			resolution_ns: resolution,
			overhead_ns: 10.0,
		}
		.per_call_threshold_ns();
		let mut false_directional = 0;
		let mut missed_true_ratio = 0;
		for trial in 0..320 {
			let (times, _) = monte_carlo_pairs(
				0x7100_0000 + trial,
				MonteCarloConfig {
					base: threshold * 1.2,
					head: threshold * 1.2,
					cv: 0.02,
					spikes: false,
					resolution_ns: resolution,
					drift_per_pair: 0.0,
					windows: (call, call),
				},
			);
			let (verdict, ratio) = verdict_of(&times);
			false_directional += directional(verdict) as usize;
			missed_true_ratio += (ratio.lower > 1.0 || ratio.upper < 1.0) as usize;
		}
		assert!(
			false_directional <= 9,
			"{name} above threshold: {false_directional}/320 false directions"
		);
		assert!(
			missed_true_ratio <= 9,
			"{name} above threshold: {missed_true_ratio}/320 intervals missed 1.0"
		);

		for trial in 0..64 {
			let (times, _) = monte_carlo_pairs(
				0x7200_0000 + trial,
				MonteCarloConfig {
					base: threshold * 0.95,
					head: threshold * 0.95,
					cv: 0.005,
					spikes: false,
					resolution_ns: resolution,
					drift_per_pair: 0.0,
					windows: (call, call),
				},
			);
			assert!(matches!(
				verdict_of(&times).0,
				Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow)
			));
		}
	}
}

#[test]
fn monte_carlo_ab_has_power_and_equivalence_settles() {
	for shift in [0.05, 0.10, -0.05, -0.10] {
		let mut flagged = 0;
		for trial in 0..320 {
			let (times, pairs) = monte_carlo_pairs(
				0xabc0_0000 + trial,
				MonteCarloConfig {
					base: 1_000_000.0,
					head: 1_000_000.0 * (1.0 + shift),
					cv: 0.005,
					spikes: false,
					resolution_ns: 1.0,
					drift_per_pair: 0.0005,
					windows: (TimingWindow::Sample, TimingWindow::Sample),
				},
			);
			let (verdict, _) = verdict_of(&times);
			flagged += matches!(
				(shift > 0.0, verdict),
				(true, Verdict::Slower) | (false, Verdict::Faster)
			) as usize;
			assert!((10..=30).contains(&pairs), "shift {shift} stopped at {pairs} pairs");
		}
		assert!(flagged >= 300, "shift {shift}: only {flagged}/320 directional verdicts");
	}

	for (trial, shift) in (0..320).flat_map(|trial| [(trial, -0.005), (trial, 0.005)]) {
		let (times, pairs) = monte_carlo_pairs(
			(0xcafe_0000 + trial * 2 + (shift > 0.0) as usize) as u64,
			MonteCarloConfig {
				base: 1_000_000.0,
				head: 1_000_000.0 * (1.0 + shift),
				cv: 0.001,
				spikes: false,
				resolution_ns: 1.0,
				drift_per_pair: 0.0005,
				windows: (TimingWindow::Sample, TimingWindow::Sample),
			},
		);
		let (verdict, _) = verdict_of(&times);
		assert_eq!(
			verdict,
			Verdict::Unchanged,
			"equivalent shift {shift} settled as {verdict:?}"
		);
		assert_eq!(pairs, 10, "equivalent shift {shift} needed {pairs} pairs");
	}
}

#[test]
fn monte_carlo_coverage_holds_across_non_normal_inputs_and_adaptive_stopping() {
	for (distribution, name) in [
		(Distribution::LogNormal, "log-normal"),
		(Distribution::Pareto, "Pareto"),
		(Distribution::Cauchy, "Cauchy"),
		(Distribution::Bimodal, "bimodal"),
		(Distribution::Quantized, "quantized"),
		(Distribution::PreemptionSpike, "preemption-spiked"),
	] {
		let mut covered = 0;
		let mut false_positive = 0;
		for trial in 0..128 {
			let (times, pairs) = shaped_pairs(0xd15e_0000 + trial, distribution, 0.0);
			let (verdict, ratio) = verdict_of(&times);
			covered += (ratio.lower <= 1.0 && 1.0 <= ratio.upper) as usize;
			false_positive += directional(verdict) as usize;
			assert!((10..=30).contains(&pairs), "{name} stopped at {pairs} pairs");
		}
		assert!(covered >= 120, "{name}: only {covered}/128 intervals covered the null");
		assert!(
			false_positive <= 8,
			"{name}: {false_positive}/128 false directional verdicts"
		);
	}
}

#[test]
fn monte_carlo_classifies_shifts_just_beyond_and_inside_two_percent() {
	for (shift, expected) in [
		(0.05, Verdict::Slower),
		(-0.05, Verdict::Faster),
		(0.01, Verdict::Unchanged),
		(-0.01, Verdict::Unchanged),
	] {
		let mut classified = 0;
		for trial in 0..128 {
			let (times, _) = shaped_pairs(0xe11e_0000 + trial, Distribution::LogNormal, shift);
			classified += (verdict_of(&times).0 == expected) as usize;
		}
		assert!(
			classified >= 64,
			"shift {shift}: {classified}/128 classified as {expected:?}"
		);
	}
}

#[test]
fn quantized_clocks_and_randomized_scope_changes_fail_closed() {
	let call = TimingWindow::parse("call before").unwrap();
	for (resolution, overhead, nanos) in [(1.0, 250.0, 2_000), (125.0 / 3.0, 0.0, 2_000), (100.0, 0.0, 2_000)] {
		let clock = Clock {
			resolution_ns: resolution,
			overhead_ns: overhead,
		};
		assert!(clock.per_call_threshold_ns() >= 2_000.0);
		let quantize = |value: f64| (value / resolution).round() * resolution;
		let pair = (quantize(nanos as f64) as u64, quantize((nanos + 100) as f64) as u64);
		let times = Times::pairs((call, call), 1, &[pair; 20], [None; 2], clock).unwrap();
		assert!(matches!(
			verdict_of(&times).0,
			Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow)
		));
	}
	let coarse = vec![100.0; 128 * 50];
	assert_eq!(clock_overhead_from(&coarse), 100.0);
	let mut quantized = vec![0.0; 128 * 50];
	for (i, reading) in quantized.iter_mut().enumerate() {
		*reading = if i % 128 == 0 { 100.0 } else { 0.0 };
	}
	assert_eq!(clock_overhead_from(&quantized), 100.0 / 128.0);

	use metrics::Throughput::{Bytes, Items};
	for trial in 0..64 {
		let mut random = MonteCarlo::new(0xfeed_0000 + trial * 2);
		let paired_samples = paired(
			1,
			(TimingWindow::Sample, TimingWindow::Sample),
			[Some(Items(1)), Some(Items(2))],
			CLOCK,
			|_| {
				let wall = Duration::from_millis(100);
				let base = Sample {
					nanos: random.nanos(1_000_000.0, 0.001, 0.0, false),
					wall,
					usage: None,
					window: None,
					recorded: Vec::new(),
				};
				let head = Sample {
					nanos: random.nanos(2_000_000.0, 0.001, 0.0, false),
					wall,
					usage: None,
					window: None,
					recorded: Vec::new(),
				};
				Ok(((base, head), wall))
			},
		)
		.unwrap();
		assert!((10..=30).contains(&paired_samples.len()));
		let pairs = paired_samples
			.iter()
			.map(|(base, head)| (base.nanos, head.nanos))
			.collect::<Vec<_>>();
		let same_unit = Times::pairs(
			(TimingWindow::Sample, TimingWindow::Sample),
			1,
			&pairs,
			[Some(Items(1)), Some(Items(2))],
			CLOCK,
		)
		.unwrap();
		assert!(matches!(
			verdict_of(&same_unit).0,
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. })
		));
		assert!(
			same_unit
				.paired_rate([Some(Items(1)), Some(Items(2))])
				.unwrap()
				.change
				.contains("(unchanged)")
		);

		let mixed = Times::pairs(
			(TimingWindow::Sample, call),
			1,
			&pairs,
			[Some(Bytes(1)), Some(Bytes(2))],
			CLOCK,
		)
		.unwrap();
		assert!(matches!(
			verdict_of(&mixed).0,
			Verdict::Unresolved(UnresolvedReason::MixedWindow)
		));

		let units = Times::pairs(
			(TimingWindow::Sample, TimingWindow::Sample),
			1,
			&pairs,
			[Some(Bytes(1)), Some(Items(2))],
			CLOCK,
		)
		.unwrap();
		assert!(matches!(
			verdict_of(&units).0,
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. })
		));
		assert!(units.paired_rate([Some(Bytes(1)), Some(Items(2))]).is_none());

		let self_timed = Times::pairs(
			(TimingWindow::Own, TimingWindow::Own),
			1,
			&pairs,
			[Some(Items(1)), Some(Items(2))],
			CLOCK,
		)
		.unwrap();
		assert!(matches!(
			verdict_of(&self_timed).0,
			Verdict::Unresolved(UnresolvedReason::ThroughputChanged { .. })
		));
		assert!(self_timed.paired_rate([Some(Items(1)), Some(Items(2))]).is_none());
	}
}
