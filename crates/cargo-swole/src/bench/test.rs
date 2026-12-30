use super::*;

const CLOCK: Clock = Clock {
	resolution_ns: 1.0,
	overhead_ns: 10.0,
};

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
fn clock_overhead_probe_is_positive_and_finite() {
	let overhead = clock_overhead_ns();
	assert!(overhead.is_finite() && overhead > 0.0, "{overhead}");
}
