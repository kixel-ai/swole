use super::*;
use crate::bench::fixtures::{Fake, clock};
use crate::bench::process::sample_pair;

#[test]
fn calibrates_until_either_side_fills_a_slice() {
	let log = Default::default();
	let mut slow = Fake {
		name: "slow",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	let mut fast = Fake {
		name: "fast",
		nanos: |_| 10_000,
		step: 0,
		log: &log,
	};
	assert_eq!(calibrate(&mut [&mut fast, &mut slow]).unwrap(), 1);
	assert_eq!(calibrate(&mut [&mut fast]).unwrap(), 128);
	// A step of 10 ms an iteration fills a sample's whole by eight iterations.
	let mut stepped = Fake {
		name: "stepped",
		nanos: |_| 1_000,
		step: 10_000_000,
		log: &log,
	};
	assert_eq!(calibrate(&mut [&mut stepped]).unwrap(), 8);
	let mut nothing = Fake {
		name: "nothing",
		nanos: |_| 0,
		step: 0,
		log: &log,
	};
	assert!(calibrate(&mut [&mut nothing]).unwrap_err().contains("does nothing"));
}

#[test]
fn calibration_recovers_from_a_single_full_probe() {
	let log = Default::default();
	let mut spiky = Fake {
		name: "spiky",
		nanos: |index| if index == 0 { 2_000_000 } else { 10_000 },
		step: 0,
		log: &log,
	};
	assert_eq!(calibrate(&mut [&mut spiky]).unwrap(), 128);
	assert_eq!(
		log.borrow()
			.iter()
			.map(|(_, iterations)| *iterations)
			.collect::<Vec<_>>(),
		[1, 1, 2, 4, 8, 16, 32, 64, 128, 128]
	);
}

/// A time of about a millisecond that a hash of `index` moves by up to half either way.
fn noisy(index: usize) -> u64 {
	let hash = (index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
	let hash = (hash ^ (hash >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	500_000 + (hash >> 40) % 1_000_000
}

/// The pairs' own wall, both sides together.
fn wall(pairs: &[(Sample, Sample)]) -> Duration {
	pairs.iter().map(|(b, h)| b.wall + h.wall).sum()
}

fn fake_pairs(
	base: &mut Fake<'_>,
	head: &mut Fake<'_>,
	coin: &mut Coin,
	windows: (TimingWindow, TimingWindow),
	clock_resolution_ns: f64,
) -> Result<(u64, Vec<(Sample, Sample)>), String> {
	let iterations = calibrate(&mut [base, head])?;
	let pairs = paired(iterations, windows, [None; 2], clock(clock_resolution_ns), |_| {
		let (b, h) = sample_pair(base, head, iterations, coin)?;
		let wall = b.wall + h.wall;
		Ok(((b, h), wall))
	})?;
	Ok((iterations, pairs))
}

#[test]
fn pairs_samples_in_both_orders_until_their_ratio_is_tight() {
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	// A drift that slows each sample, which the pairs see on both sides alike.
	let mut head = Fake {
		name: "head",
		nanos: |index| 1_000_000 + index as u64,
		step: 0,
		log: &log,
	};
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	let (iterations, pairs) = fake_pairs(
		&mut base,
		&mut head,
		&mut coin,
		(TimingWindow::Sample, TimingWindow::Sample),
		1.0,
	)
	.unwrap();
	assert_eq!(iterations, 1);
	// Each pair takes 2 ms, so the floor's 100 ms is 50 of them, and the first checkpoint
	// after it, 80, stops them far short of the cap.
	assert_eq!(pairs.len(), 80);
	let log = log.borrow();
	// Skip calibration, its confirmation and each fresh pair's warm-up.
	let measured = log[4..].chunks(4).map(|requests| &requests[2..]);
	let firsts: Vec<&str> = measured.clone().map(|pair| pair[0].0).collect();
	assert!(firsts.contains(&"base") && firsts.contains(&"head"), "{firsts:?}");
	for pair in measured {
		assert_ne!(pair[0].0, pair[1].0, "a pair holds one sample of each side");
	}
}

#[test]
fn stops_on_a_change_only_where_its_verdict_flags_it() {
	// One pair below no change and thirteen above, an interval too wide to be tight: past 2%,
	// its verdict flags it, which a run timing one side alone never judges.
	let logs = |from: f64| -> Vec<f64> {
		std::iter::once(-0.01)
			.chain((0..13).map(|i| from + 0.008 * i as f64))
			.collect()
	};
	assert!(settled(&logs(0.04), true));
	assert!(!settled(&logs(0.04), false));
	// Past no change, but within 2% of it, which the verdict holds unchanged.
	assert!(!settled(&logs(0.005), true));
	// Tight enough for a lone side, but straddling 2%, so more pairs could still flag it.
	let straddling: Vec<f64> = (0..14).map(|i| 0.01 + 0.02 * i as f64 / 13.0).collect();
	assert!(settled(&straddling, false));
	assert!(!settled(&straddling, true));
	// Wholly within 2% of no change decides it unchanged.
	let steady: Vec<f64> = (0..14).map(|i| -0.01 + 0.02 * i as f64 / 13.0).collect();
	assert!(settled(&steady, true));
}

#[test]
fn own_and_sample_timers_are_unresolved() {
	let own = Time {
		nanos: 100.0,
		window: TimingWindow::Own,
		iterations: 1,
	};
	let sample = Time {
		nanos: 100.0,
		window: TimingWindow::Sample,
		iterations: 1,
	};
	let ratio = Estimate {
		value: 1.0,
		lower: 1.0,
		upper: 1.0,
	};
	assert!(matches!(
		Verdict::judge(own, sample, ratio, [None; 2], clock(1.0)),
		Verdict::Unresolved(UnresolvedReason::TimerChanged)
	));
}

#[test]
fn stops_at_the_first_checkpoint_after_the_floor_once_a_change_is_clear() {
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	let mut head = Fake {
		name: "head",
		nanos: |index| 1_500_000 + 100_000 * (index as u64 % 3),
		step: 0,
		log: &log,
	};
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	let (_, pairs) = fake_pairs(
		&mut base,
		&mut head,
		&mut coin,
		(TimingWindow::Sample, TimingWindow::Sample),
		1.0,
	)
	.unwrap();
	// Apart from no change at ten pairs, but those take 27 ms, short of the floor.
	assert_eq!(pairs.len(), 40);
	assert!(wall(&pairs) >= FLOOR);
}

#[test]
fn runs_a_borderline_ratio_up_to_the_cap() {
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	// Half as fast to half again as slow, with no change in the middle.
	let mut head = Fake {
		name: "head",
		nanos: noisy,
		step: 0,
		log: &log,
	};
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	let (_, pairs) = fake_pairs(
		&mut base,
		&mut head,
		&mut coin,
		(TimingWindow::Sample, TimingWindow::Sample),
		1.0,
	)
	.unwrap();
	let spent = wall(&pairs);
	assert!(spent > Duration::from_secs(1), "{spent:?}");
	assert!(spent >= CAP && spent < CAP + Duration::from_millis(5), "{spent:?}");
}

#[test]
fn slow_setup_leaves_time_to_resolve_a_regression_despite_one_odd_process() {
	let sample = |nanos| Sample {
		nanos,
		wall: Duration::from_nanos(nanos),
		usage: None,
		window: None,
		recorded: Vec::new(),
	};
	let windows = (TimingWindow::Sample, TimingWindow::Sample);
	let pairs = paired(1, windows, [None; 2], clock(1.0), |index| {
		let base = sample(if index == 1 { 1_150_000 } else { 1_000_000 });
		Ok(((base, sample(1_050_000)), Duration::from_millis(120)))
	})
	.unwrap();
	// The ten-pair interval spans the full range. Twenty pairs still fit under the cap.
	assert_eq!(pairs.len(), 20);
	let nanos: Vec<_> = pairs.iter().map(|(b, h)| (b.nanos, h.nanos)).collect();
	let times = Times::pairs(windows, 1, &nanos, [None; 2], clock(1.0)).unwrap();
	assert!(matches!(
		times,
		Times::Both {
			verdict: Verdict::Slower,
			..
		}
	));
}

#[test]
fn stops_a_slow_standalone_benchmark_at_the_first_check() {
	let log = Default::default();
	let mut slow = Fake {
		name: "slow",
		nanos: |index| 100_000_000 + 30_000_000 * (index as u64 % 3),
		step: 0,
		log: &log,
	};
	let (_, samples) = alone(&mut slow).unwrap();
	assert_eq!(samples.len(), MIN_SAMPLES);
	assert!(samples.iter().map(|s| s.wall).sum::<Duration>() >= SLOW);
}

#[test]
fn takes_the_fewest_samples_however_long_each_takes() {
	let log = Default::default();
	let mut slow = Fake {
		name: "slow",
		nanos: |_| 1_000_000_000,
		step: 0,
		log: &log,
	};
	let (iterations, samples) = alone(&mut slow).unwrap();
	assert_eq!((iterations, samples.len()), (1, MIN_SAMPLES));
}

#[test]
fn times_a_steady_benchmark_alone_until_its_median_is_tight() {
	let log = Default::default();
	let mut steady = Fake {
		name: "steady",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	let (_, samples) = alone(&mut steady).unwrap();
	// 100 ms is a hundred samples, and the first checkpoint after it is 160.
	assert_eq!(samples.len(), 160);
	let mut rough = Fake {
		name: "rough",
		nanos: noisy,
		step: 0,
		log: &log,
	};
	let (_, samples) = alone(&mut rough).unwrap();
	let spent: Duration = samples.iter().map(|sample| sample.wall).sum();
	assert!(spent >= CAP, "{spent:?}");
}

#[test]
fn rarely_stops_on_a_change_that_is_not_there() {
	// A million-nanosecond sample whose ratio to its pair is as often above 1 as below it, a
	// thousand runs over, each stopped by the same rule as a benchmark, which the checks along
	// the way must not make more than 5% likely to find a change.
	let mut state = 0x2545_f491_4f6c_dd1d_u64;
	let mut found = 0;
	for _ in 0..1000 {
		let logs = until(
			|_, _| false,
			|_, logs, _| settled(logs, true),
			|| {
				state ^= state << 13;
				state ^= state >> 7;
				state ^= state << 17;
				let log = ((state >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 0.4;
				Ok((log, Duration::from_millis(2), log))
			},
		)
		.unwrap();
		let interval = Estimate::median(logs, ALPHA).map(f64::exp);
		found += matches!(Verdict::of(interval), Verdict::Faster | Verdict::Slower) as usize;
	}
	assert!(found <= 50, "{found} of 1000 runs found a change that was not there");
}

#[test]
fn ranks_the_order_statistics_an_interval_takes() {
	// P(X <= 0) = 1/64 for six, P(X <= 1) = 11/1024 for ten, and for a hundred, P(X <= 39)
	// is 1.8% and P(X <= 40) 2.8%.
	assert_eq!(rank(6, 0.05), Some(1));
	assert_eq!(rank(10, 0.05), Some(2));
	assert_eq!(rank(100, 0.05), Some(40));
	// Enough samples that their first terms underflow.
	let k = rank(5000, 0.05).unwrap();
	assert!((2429..2432).contains(&k), "{k}");
	// The fewest samples still give the interval every look is computed at one.
	assert_eq!(rank(MIN_SAMPLES, ALPHA), Some(1));
}

#[test]
fn flags_a_change_only_where_its_whole_interval_is_past_two_percent() {
	let verdict = |lower, upper| {
		Verdict::of(Estimate {
			value: (lower + upper) / 2.0,
			lower,
			upper,
		})
	};
	assert_eq!(verdict(1.021, 1.05), Verdict::Slower);
	assert_eq!(verdict(0.95, 0.979), Verdict::Faster);
	assert_eq!(verdict(0.98, 1.02), Verdict::Unchanged);
	assert_eq!(verdict(1.01, 1.05), Verdict::Inconclusive);
	assert_eq!(verdict(0.95, 0.99), Verdict::Inconclusive);
	assert_eq!(verdict(1.02, 1.05), Verdict::Inconclusive);
	assert_eq!(verdict(0.9, 1.3), Verdict::Inconclusive);
}

#[test]
fn estimates_a_median_its_extremes_cannot_move() {
	let mut values: Vec<f64> = (1..=10).map(f64::from).collect();
	values[9] = 1e9;
	assert_eq!(
		Estimate::median(values, 0.05),
		Estimate {
			value: 5.5,
			lower: 2.0,
			upper: 9.0
		}
	);
}

#[test]
fn a_pair_compares_in_ratios_of_its_own_samples() {
	// The base drifts from 100 to 200 ns; the head is 10% slower than the base beside it.
	let pairs: Vec<(u64, u64)> = (0..10).map(|i| (100 + 10 * i, (110 + 11 * i))).collect();
	let times = Times::pairs(
		(TimingWindow::Sample, TimingWindow::Sample),
		1,
		&pairs,
		[None; 2],
		clock(1.0),
	)
	.unwrap();
	let Times::Both { ratio, verdict, .. } = times else {
		panic!("{times:?}")
	};
	assert_eq!(verdict, Verdict::Slower);
	for value in [ratio.value, ratio.lower, ratio.upper] {
		assert!((value - 1.1).abs() < 1e-9, "{ratio:?}");
	}
	assert!(
		Times::pairs(
			(TimingWindow::Sample, TimingWindow::Sample),
			1,
			&[(0, 1)],
			[None; 2],
			clock(1.0)
		)
		.unwrap_err()
		.contains("took no time")
	);
}

#[test]
fn parses_and_round_trips_timing_windows_and_reasons() {
	assert_eq!(TimingWindow::parse("sample").unwrap(), TimingWindow::Sample);
	assert_eq!(TimingWindow::parse("own").unwrap(), TimingWindow::Own);
	let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
	assert_eq!(TimingWindow::parse("call output_drop").unwrap(), drop_out);
	let clone_in = TimingWindow::Call(CallReasons::from_list(&[CallReason::InputClone]).unwrap());
	assert_eq!(TimingWindow::parse("call input_clone").unwrap(), clone_in);
	let hooks = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());
	assert_eq!(TimingWindow::parse("call before,after").unwrap(), hooks);
	let fresh = TimingWindow::Call(
		CallReasons::from_list(&[CallReason::Setup, CallReason::InputDrop, CallReason::OutputDrop]).unwrap(),
	);
	assert_eq!(TimingWindow::parse("call setup,input_drop,output_drop").unwrap(), fresh);

	for bad in [
		"",
		"call",
		"call ",
		"call bogus",
		"call before,before",
		"sample extra",
		"own extra",
		"unknown",
	] {
		assert!(TimingWindow::parse(bad).is_err(), "{bad:?}");
	}

	for (window, expected) in [
		(TimingWindow::Sample, serde_json::json!({"window": "sample"})),
		(TimingWindow::Own, serde_json::json!({"window": "own"})),
		(
			drop_out,
			serde_json::json!({"window": "call", "reasons": ["output_drop"]}),
		),
		(
			clone_in,
			serde_json::json!({"window": "call", "reasons": ["input_clone"]}),
		),
		(
			hooks,
			serde_json::json!({"window": "call", "reasons": ["before", "after"]}),
		),
	] {
		let json = serde_json::to_value(window).unwrap();
		assert_eq!(json, expected);
		let round_tripped: TimingWindow = serde_json::from_value(json).unwrap();
		assert_eq!(round_tripped, window);
	}
	assert!(serde_json::from_value::<TimingWindow>(serde_json::json!({"window": "call", "reasons": []})).is_err());
	assert!(
		serde_json::from_value::<TimingWindow>(serde_json::json!({"window": "call", "reasons": ["before", "before"]}))
			.is_err()
	);
}

#[test]
fn clock_resolution_probing_distinguishes_quantization_from_read_latency() {
	let tick = clock_resolution_ns().unwrap();
	assert!(tick.is_finite() && tick > 0.0, "{tick}");
	#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
	assert!((tick - 125.0 / 3.0).abs() < 1e-9, "{tick}");

	// Unquantized fine clock (e.g. x86_64 TSC via vDSO): every read advances ~20 ns, no repeats.
	let tsc: Vec<u64> = (0..512).map(|i| i * 20).collect();
	assert_eq!(observed_tick_ns(&tsc), None);

	// Quantized 24 MHz clock (41.67 ns tick) sampled every 15 ns, plus one preemption spike.
	let mut coarse: Vec<u64> = (0..512)
		.map(|i| {
			let raw = (i as f64 * 15.0 / (125.0 / 3.0)).floor();
			(raw * (125.0 / 3.0)) as u64
		})
		.collect();
	for slot in &mut coarse[200..] {
		*slot += 50_000;
	}
	assert_eq!(observed_tick_ns(&coarse), Some(41.0));

	// Quantized ACPI PM timer (279 ns tick) sampled every 20 ns.
	let acpi: Vec<u64> = (0..512).map(|i| (i * 20 / 279) * 279).collect();
	assert_eq!(observed_tick_ns(&acpi), Some(279.0));

	// Stuck clock with no positive step returns None.
	assert_eq!(observed_tick_ns(&[0; 64]), None);
}

#[test]
fn withholds_verdict_on_mixed_windows_and_short_per_call_windows() {
	const APPLE_TICK_NS: f64 = 125.0 / 3.0; // threshold = 2083.33 ns
	let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
	let before = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap());
	let before_after = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());

	// Mixed sample/call is unresolved even well above clock resolution with a large shift.
	let mixed_pairs: Vec<(u64, u64)> = vec![(100_000, 150_000); 20];
	let mixed = Times::pairs((TimingWindow::Sample, drop_out), 1, &mixed_pairs, [None; 2], clock(1.0)).unwrap();
	assert!(!mixed.flagged());
	let Times::Both { verdict, ratio, .. } = mixed else {
		panic!("{mixed:?}");
	};
	assert_eq!(verdict, Verdict::Unresolved(UnresolvedReason::MixedWindow));
	assert!((ratio.value - 1.5).abs() < 1e-9);

	// Reversed mixed call/sample is also unresolved.
	let mixed_rev = Times::pairs((before, TimingWindow::Sample), 1, &mixed_pairs, [None; 2], clock(1.0)).unwrap();
	assert!(!mixed_rev.flagged());
	assert!(matches!(
		mixed_rev,
		Times::Both {
			verdict: Verdict::Unresolved(UnresolvedReason::MixedWindow),
			..
		}
	));

	// Short per-call pair below tick_ns / PRACTICAL is unresolved.
	let short_pairs: Vec<(u64, u64)> = vec![(100_000, 135_000); 20]; // 100 ns vs 135 ns per call
	let short = Times::pairs(
		(before, before_after),
		1000,
		&short_pairs,
		[None; 2],
		clock(APPLE_TICK_NS),
	)
	.unwrap();
	assert!(!short.flagged());
	assert_eq!(
		short,
		Times::Both {
			base: Time {
				nanos: 100.0,
				window: before,
				iterations: 1000,
			},
			head: Time {
				nanos: 135.0,
				window: before_after,
				iterations: 1000,
			},
			ratio: Estimate {
				value: 1.35,
				lower: 1.35,
				upper: 1.35,
			},
			verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
		}
	);

	// Even if only one side is below the threshold, the pair is unresolved.
	let one_short_pairs: Vec<(u64, u64)> = vec![(1_500_000, 3_000_000); 20]; // 1.5 µs vs 3.0 µs
	let one_short = Times::pairs(
		(before, before),
		1000,
		&one_short_pairs,
		[None; 2],
		clock(APPLE_TICK_NS),
	)
	.unwrap();
	assert!(!one_short.flagged());
	assert!(matches!(
		one_short,
		Times::Both {
			verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
			..
		}
	));

	// Comfortably long matched call/call compares normally.
	let long_call_pairs: Vec<(u64, u64)> = vec![(5_000_000, 6_000_000); 20]; // 5 µs vs 6 µs
	let long_call = Times::pairs(
		(before, before),
		1000,
		&long_call_pairs,
		[None; 2],
		clock(APPLE_TICK_NS),
	)
	.unwrap();
	assert!(long_call.flagged());
	assert!(matches!(
		long_call,
		Times::Both {
			verdict: Verdict::Slower,
			..
		}
	));

	// Matched sample/sample is never gated by per-call clock resolution.
	let short_sample = Times::pairs(
		(TimingWindow::Sample, TimingWindow::Sample),
		1000,
		&short_pairs,
		[None; 2],
		clock(APPLE_TICK_NS),
	)
	.unwrap();
	assert!(short_sample.flagged());
	assert!(matches!(
		short_sample,
		Times::Both {
			verdict: Verdict::Slower,
			..
		}
	));

	// Matched own/own is never gated by per-call clock resolution.
	let short_own = Times::pairs(
		(TimingWindow::Own, TimingWindow::Own),
		1000,
		&short_pairs,
		[None; 2],
		clock(APPLE_TICK_NS),
	)
	.unwrap();
	assert!(short_own.flagged());
	assert!(matches!(
		short_own,
		Times::Both {
			verdict: Verdict::Slower,
			..
		}
	));
}

#[test]
fn unresolved_pairs_stop_at_first_checkpoint_rather_than_cap() {
	let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
	// Mixed sample/call with noisy ratios that would otherwise run all the way to CAP.
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |_| 1_000_000,
		step: 0,
		log: &log,
	};
	let mut head = Fake {
		name: "head",
		nanos: noisy,
		step: 0,
		log: &log,
	};
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	let (_, pairs) = fake_pairs(&mut base, &mut head, &mut coin, (TimingWindow::Sample, drop_out), 1.0).unwrap();
	assert!(wall(&pairs) < Duration::from_millis(500), "{:?}", wall(&pairs));
	assert_eq!(pairs.len(), 80);

	// Short per-call pair (100 ns on 41.67 ns clock) with noisy ratios stops at first checkpoint.
	let log = Default::default();
	let mut base = Fake {
		name: "base",
		nanos: |_| 100,
		step: 0,
		log: &log,
	};
	let mut head = Fake {
		name: "head",
		nanos: |index| 75 + (noisy(index) % 50),
		step: 0,
		log: &log,
	};
	let mut coin = Coin(0x9e37_79b9_7f4a_7c15);
	let (iterations, pairs) = fake_pairs(&mut base, &mut head, &mut coin, (drop_out, drop_out), 125.0 / 3.0).unwrap();
	assert!(iterations > 1);
	assert!(
		wall(&pairs) >= FLOOR && wall(&pairs) < Duration::from_millis(500),
		"{:?}",
		wall(&pairs)
	);
	assert_eq!(pairs.len(), 40);
}
