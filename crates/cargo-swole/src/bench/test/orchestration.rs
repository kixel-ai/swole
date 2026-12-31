use super::*;

#[cfg(target_os = "linux")]
#[test]
fn counting_pass_must_repeat_the_timed_throughput() {
	let dir = crate::work(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
	let how = Counting {
		cpus: &perf::allowed().unwrap(),
		preload: Some(&crate::preload::threads().unwrap()),
		iterations: 1,
		throughput: Some(metrics::Throughput::Bytes(8)),
		threaded: false,
	};
	// The fake harness needs no PMU descriptors to print its declaration.
	for script in [":", "echo 'swole throughput bytes 9 fixture'"] {
		let job = crate::tests::harness_job(crate::shell(script, &dir));
		let staged = crate::Launch::native(&job.command(), &dir.join("staged"), Some(&job.owned)).unwrap();
		let err = counted(&job, &staged, &[], how, &dir, false).err().unwrap();
		assert!(
			err.contains("fixture declared another throughput (or none) counting than timing"),
			"{err}"
		);
	}
	std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn spreads_user_time_over_every_sample_including_those_charged_no_tick() {
	let sample = |user_ns| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			user_ns,
			system_ns: 3,
			..Default::default()
		}),
		window: None,
		recorded: Vec::new(),
	};
	let samples = [sample(0), sample(4), sample(10)];
	let measures = usage(samples.iter(), 1).unwrap();
	let spread = |name: &str| measures.iter().find(|m| m.name == name).unwrap().spread;
	// A sample the tick gave none of its user time used less than one, so the range reaches zero.
	assert_eq!(spread("user time"), Some((0.0, 10.0)));
	assert_eq!(spread("system time"), Some((3.0, 3.0)));
	let mostly = [sample(0), sample(0), sample(9)];
	let measures = usage(mostly.iter(), 1).unwrap();
	let user = measures.iter().find(|m| m.name == "user time").unwrap();
	assert_eq!((user.value, user.spread), (3.0, Some((0.0, 9.0))));
	let none = [sample(0)];
	let measures = usage(none.iter(), 1).unwrap();
	assert_eq!(
		measures.iter().find(|m| m.name == "user time").unwrap().spread,
		Some((0.0, 0.0))
	);
}

#[test]
fn spreads_every_per_sample_switch_counter() {
	let sample = |voluntary_switches, involuntary_switches| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			voluntary_switches: Some(voluntary_switches),
			involuntary_switches: Some(involuntary_switches),
			..Default::default()
		}),
		window: None,
		recorded: Vec::new(),
	};
	let measures = usage([sample(1, 4), sample(3, 9)].iter(), 1).unwrap();
	let spread = |name: &str| measures.iter().find(|m| m.name == name).unwrap().spread;
	assert_eq!(spread("voluntary switches"), Some((1.0, 3.0)));
	assert_eq!(spread("involuntary switches"), Some((4.0, 9.0)));
}

#[test]
fn compares_sub_tick_user_time_by_its_spread() {
	const TICK: u64 = 4_000_000;
	let sample = |user_ns| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			user_ns,
			..Default::default()
		}),
		window: None,
		recorded: Vec::new(),
	};
	// A side's user time as a table reads it: its value and spread.
	let side = |ticks: &[u64]| {
		let samples: Vec<_> = ticks.iter().map(|&ticks| sample(ticks * TICK)).collect();
		let measures = usage(samples.iter(), 1).unwrap();
		let user = measures.into_iter().find(|m| m.name == "user time").unwrap();
		(user.value, user.spread)
	};
	let change = |base: &[u64], head: &[u64]| crate::metrics::change(side(base), side(head));
	// Mostly-zero sides read the same, whichever way round, not a drop to nothing.
	for (base, head) in [(&[0, 0, 1][..], &[0, 0, 0][..]), (&[0, 0, 0], &[0, 0, 1])] {
		let change = change(base, head);
		assert!(change.ends_with("(within spread)"), "{change}");
	}
	// Sides whose samples all used ticks still flag a change past their spreads.
	assert!(change(&[2, 2, 3], &[6, 7, 7]).ends_with("(beyond spread)"));
	assert!(change(&[6, 7, 7], &[2, 2, 3]).ends_with("(beyond spread)"));
}

#[test]
fn selects_a_benchmark_named_with_backslashes() {
	let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<BTreeSet<_>>();
	let exact = |names: &[&str]| crate::Benchmarks::Exact(set(names));
	let portable = |name: &str| name.replace('\\', "/");
	let names = set(&["benches/a.rs::f", "benches/b.rs::f"]);
	assert_eq!(
		select(names.clone(), Some(&exact(&[r"benches\a.rs::f"])), portable),
		Ok(set(&["benches/a.rs::f"]))
	);
	assert_eq!(select(names.clone(), None, portable), Ok(names.clone()));
	assert_eq!(
		select(names.clone(), Some(&exact(&[r"benches\c.rs::f"])), portable),
		Err(r"no benchmark is named benches\c.rs::f".to_owned())
	);
	// Off Windows, a backslash is part of the name.
	assert!(select(names, Some(&exact(&[r"benches\a.rs::f"])), str::to_owned).is_err());
}

#[test]
fn spreads_windows_cpu_time_over_samples_charged_no_tick() {
	let sample = |user_ns| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			user_ns,
			windows: Some((0, 0)),
			..Default::default()
		}),
		window: None,
		recorded: Vec::new(),
	};
	let measures = usage([sample(0), sample(15_625_000)].iter(), 1).unwrap();
	let spread = |name: &str| measures.iter().find(|m| m.name == name).unwrap().spread;
	// A side that also saw a sample charged nothing overlaps one that saw only those.
	assert_eq!(spread("user time"), Some((0.0, 15_625_000.0)));
	assert_eq!(spread("system time"), Some((0.0, 0.0)));
}

#[test]
fn leaves_out_minor_faults_a_sample_lost_count_of() {
	let sample = |minor_faults| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			minor_faults,
			..Default::default()
		}),
		window: None,
		recorded: Vec::new(),
	};
	let names =
		|samples: &[Sample]| -> Vec<String> { usage(samples.iter(), 1).unwrap().into_iter().map(|m| m.name).collect() };
	assert!(names(&[sample(Some(2)), sample(Some(4))]).contains(&"minor faults".to_owned()));
	let names = names(&[sample(Some(2)), sample(None)]);
	assert!(!names.contains(&"minor faults".to_owned()), "{names:?}");
	// Every other measure stays.
	assert!(names.contains(&"major faults".to_owned()), "{names:?}");
	assert!(names.contains(&"user time".to_owned()), "{names:?}");
}

#[test]
fn leaves_out_how_windows_split_and_kept_the_cpus_busy() {
	let sample = |windows| Sample {
		nanos: 1,
		wall: Duration::from_millis(1),
		usage: Some(perf::Usage {
			user_ns: 15_625_000,
			windows,
			..Default::default()
		}),
		window: Some(Duration::from_millis(16)),
		recorded: Vec::new(),
	};
	let has = |samples: &[Sample], name: &str| usage(samples.iter(), 1).unwrap().iter().any(|m| m.name == name);
	for name in ["CPUs busy", "kernel time share"] {
		// A sample a tick long may be charged two, which would say two CPUs were busy, or all
		// of a tick to the kernel that the benchmark mostly ran in user space.
		assert!(!has(&[sample(Some((0, 0)))], name), "{name}");
		// getrusage's accounting splits its tick by what ran, so a sample's share resolves.
		assert!(has(&[sample(None)], name), "{name}");
	}
}

/// A profile that the kernel throttles at every period finer than `coarsest`, logging each
/// period it tried.
fn throttled_below(coarsest: u64, tried: &mut Vec<u64>) -> impl FnMut(u64) -> Result<Option<u64>, Failure> + '_ {
	move |period| {
		tried.push(period);
		if period < coarsest {
			Err(Failure::Throttled(format!("throttled every {period} cycles")))
		} else {
			Ok(Some(period))
		}
	}
}

#[test]
fn backs_off_to_a_coarser_period_while_throttled() {
	let mut tried = Vec::new();
	let found = backoff(throttled_below(perf::PERIODS[1], &mut tried));
	assert_eq!(found, Ok(Some(perf::PERIODS[1])));
	assert_eq!(tried, perf::PERIODS[..2]);
}

#[test]
fn fails_closed_when_every_period_is_throttled() {
	let mut tried = Vec::new();
	let err = backoff(throttled_below(u64::MAX, &mut tried)).unwrap_err();
	assert_eq!(tried, perf::PERIODS);
	let last = perf::PERIODS[perf::PERIODS.len() - 1];
	assert_eq!(err, format!("throttled every {last} cycles, even every {last} cycles"));
}

#[test]
fn retries_no_other_failure() {
	let mut tried = 0;
	let err = backoff(|_| -> Result<(), _> {
		tried += 1;
		Err(Failure::Other("lost samples".to_owned()))
	})
	.unwrap_err();
	assert_eq!((tried, err.as_str()), (1, "lost samples"));
}
