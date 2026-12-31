use super::*;
use crate::bench::fixtures::clock;
use crate::bench::{CallReason, CallReasons};

struct TestPath(std::path::PathBuf);

impl Drop for TestPath {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

#[test]
fn tables_and_writes_each_side() {
	let wall = |nanos| Time {
		nanos,
		window: TimingWindow::Sample,
		iterations: 1,
	};
	let estimate = |value: f64| Estimate {
		value,
		lower: value * 0.9,
		upper: value * 1.1,
	};
	let both = |base: Time, head: Time, ratio: Estimate| Times::Both {
		base,
		head,
		ratio,
		verdict: Verdict::of(ratio),
	};
	let times = BTreeMap::from([
		("a".to_owned(), both(wall(2000.0), wall(1500.0), estimate(0.75))),
		("gone".to_owned(), Times::Base(wall(5.0))),
		("new|x".to_owned(), Times::Head(wall(12_345_678.0))),
	]);
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	assert_eq!(
		table(&times, true, &details, false).0,
		"| benchmark | base | head | change | 95% interval |\n|---|---:|---:|---:|---:|\n\
		 | a | 2.000 µs | 1.500 µs | -25.00% | -32.50% to -17.50% |\n\
		 | gone | 5.000 ns | - | removed |  |\n\
		 | new\\|x | - | 12.35 ms | added |  |\n"
	);
	// The largest change first; one whose interval holds none after the benchmarks one side
	// has; and the likely cause beside a regression whose measures explain it.
	let unlike = Times::Unlike {
		base: wall(10.0),
		head: Time {
			window: TimingWindow::Own,
			..wall(1_000.0)
		},
	};
	assert!(!unlike.flagged());
	let mut sorted = BTreeMap::from([
		("held".to_owned(), both(wall(10.0), wall(10.1), estimate(1.01))),
		(
			"slow".to_owned(),
			both(
				wall(10.0),
				wall(12.0),
				Estimate {
					value: 1.2,
					lower: 1.08,
					upper: 1.32,
				},
			),
		),
		("unlike".to_owned(), unlike),
		(
			"steady".to_owned(),
			both(
				wall(10.0),
				wall(10.05),
				Estimate {
					value: 1.005,
					lower: 1.0,
					upper: 1.01,
				},
			),
		),
	]);
	sorted.extend(times.keys().map(|name| (name.clone(), Times::Head(wall(1.0)))).take(1));
	let mpki = |value: f64| vec![Measure::new("cache MPKI:u", value, "MPKI")];
	details[0].insert("slow".to_owned(), mpki(1.0));
	details[1].insert("slow".to_owned(), mpki(3.0));
	let (rendered, order) = table(&sorted, true, &details, false);
	assert_eq!(
		rendered,
		"| benchmark | base | head | change | 95% interval | likely cause |\n|---|---:|---:|---:|---:|---|\n\
		 | slow | 10.00 ns | 12.00 ns | +20.00% | +8.00% to +32.00% | memory-bound (cache MPKI:u 1.000 → 3.000) |\n\
		 | a | - | 1.000 ns | added |  |  |\n\
		 | unlike | 10.00 ns | 1.000 µs | timer changed |  |  |\n\
		 | held | 10.00 ns | 10.10 ns | +1.00% (inconclusive) | -9.10% to +11.10% |  |\n\
		 | steady | 10.00 ns | 10.05 ns | +0.50% (unchanged) | +0.00% to +1.00% |  |\n"
	);
	assert_eq!(
		order,
		[
			("slow", true),
			("a", true),
			("unlike", true),
			("held", false),
			("steady", false)
		]
		.map(|(name, shown)| (name.to_owned(), shown))
	);
	let mut details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	let base = "c".repeat(40);
	details[1].insert(
		"a".to_owned(),
		vec![
			Measure::new("alloc_count", 3.0, "allocations"),
			Measure::new("user time", 1.5, "ns"),
		],
	);
	let json = file(&times, &details, ["x86_64-0123456789ab"; 2], Some(&base))
		.unwrap()
		.json()
		.unwrap();
	let json: serde_json::Value = serde_json::from_str(&json).unwrap();
	let measure = "time (x86_64-0123456789ab)";
	assert_eq!(json["units"][measure], "ns");
	assert_eq!(json["samples"][0]["commit"], base);
	assert_eq!(json["samples"][0]["metrics"]["gone"][measure]["value"], 5.0);
	assert_eq!(
		json["samples"][0]["metrics"]["a"][measure],
		serde_json::json!({ "value": 2000.0 })
	);
	assert!(json["samples"][1].get("commit").is_none());
	// Each side's allocations beside its time, and no other measure.
	let allocs = &format!(
		"alloc_count ({})",
		crate::heap::fingerprint("x86_64-0123456789ab", crate::Mode::Bench)
	);
	assert_eq!(json["units"][allocs], "allocations");
	assert_eq!(json["units"].as_object().unwrap().len(), 2);
	assert_eq!(json["samples"][1]["metrics"]["a"][allocs]["value"], 3);
	assert!(json["samples"][0]["metrics"]["a"].get(allocs).is_none());
	assert_eq!(json["samples"][1]["metrics"]["new|x"][measure]["value"], 12_346_000.0);
	assert!(json["samples"][1]["metrics"].get("gone").is_none());
	let snapshot = file(
		&BTreeMap::from([("bench".to_owned(), Times::Head(wall(5.0)))]),
		&Default::default(),
		["x86_64-0123456789ab"; 2],
		None,
	)
	.unwrap()
	.json()
	.unwrap();
	crate::schema::assert_contract(
		&serde_json::from_str(&snapshot).unwrap(),
		"metrics",
		include_str!("../../schema/metrics.json"),
	);
}

#[test]
fn tables_notes_and_reports_v6_with_json_round_trip() {
	const APPLE_TICK_NS: f64 = 125.0 / 3.0;
	let drop_out = TimingWindow::Call(CallReasons::from_list(&[CallReason::OutputDrop]).unwrap());
	let before = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before]).unwrap());
	let before_after = TimingWindow::Call(CallReasons::from_list(&[CallReason::Before, CallReason::After]).unwrap());

	let mk = |nanos, window| Time {
		nanos,
		window,
		iterations: 1000,
	};
	let big_ratio = Estimate {
		value: 1.35,
		lower: 1.25,
		upper: 1.45,
	};
	let times = BTreeMap::from([
		(
			"mixed".to_owned(),
			Times::Both {
				base: mk(50_000.0, TimingWindow::Sample),
				head: mk(67_500.0, drop_out),
				ratio: big_ratio,
				verdict: Verdict::Unresolved(UnresolvedReason::MixedWindow),
			},
		),
		(
			"short_call".to_owned(),
			Times::Both {
				base: mk(100.0, before),
				head: mk(135.0, before_after),
				ratio: big_ratio,
				verdict: Verdict::Unresolved(UnresolvedReason::ShortPerCallWindow),
			},
		),
		(
			"moved".to_owned(),
			Times::Both {
				base: mk(10_000.0, TimingWindow::Sample),
				head: mk(13_500.0, TimingWindow::Sample),
				ratio: big_ratio,
				verdict: Verdict::Slower,
			},
		),
		("added".to_owned(), Times::Head(mk(500.0, drop_out))),
	]);
	let details: [BTreeMap<String, Vec<Measure>>; 2] = Default::default();
	let (rendered, order) = table(&times, true, &details, false);
	assert!(
		rendered.contains("| mixed | 50.00 µs | 67.50 µs | +35.00% (unresolved) |"),
		"{rendered}"
	);
	assert!(
		rendered.contains("| short_call | 100.0 ns | 135.0 ns | +35.00% (unresolved) |"),
		"{rendered}"
	);
	assert!(!rendered.contains("(unchanged)"), "{rendered}");
	// `moved` ranks first, unresolved rows rank beside one-side rows (never Moved, while
	// still keeping their details visible and not mislabeled as held).
	assert_eq!(
		order,
		vec![
			("moved".to_owned(), true),
			("mixed".to_owned(), true),
			("short_call".to_owned(), true),
			("added".to_owned(), true),
		]
	);

	let note = unresolved_note(&times, clock(APPLE_TICK_NS));
	assert!(
		note.contains("mixed timing window") && note.contains("mixed (base: sample, head: call [output_drop])"),
		"{note}"
	);
	assert!(
		note.contains("2.083 µs")
			&& note.contains("41.67 ns")
			&& note.contains("short_call (base: call [before], head: call [before, after])"),
		"{note}"
	);
	assert!(times["mixed"].summary().contains("(unresolved: mixed timing window)"));
	assert!(
		times["short_call"]
			.summary()
			.contains("(unresolved: per-call window near clock resolution or overhead)")
	);

	// Report v6 serialization and strict typed JSON round-trip (paired + standalone).
	let native = Native::probe().unwrap();
	let host = native.label();
	let sha = "a".repeat(40);
	let mut details = details;
	// Paired reports never carry standalone findings. Keep this side's extra measure benign so
	// the paired schema fixture cannot accidentally describe a findings-bearing row.
	details[1].insert("added".into(), vec![Measure::new("user time", 1.0, "ns")]);
	let mut schema_times = times.clone();
	schema_times.insert(
		"throughput".into(),
		Times::Both {
			base: mk(10_000.0, TimingWindow::Sample),
			head: mk(11_000.0, TimingWindow::Sample),
			ratio: big_ratio,
			verdict: Verdict::Unresolved(UnresolvedReason::ThroughputChanged {
				base: crate::metrics::Throughput::Items(1),
				head: crate::metrics::Throughput::Bytes(1),
			}),
		},
	);
	schema_times.insert(
		"timer_changed".into(),
		Times::Unlike {
			base: mk(10_000.0, TimingWindow::Sample),
			head: mk(11_000.0, TimingWindow::Own),
		},
	);
	let mut paired_report = report(
		&schema_times,
		&details,
		&[
			BTreeMap::from([("mixed".into(), 123)]),
			BTreeMap::from([("mixed".into(), 456)]),
		],
		&BTreeMap::from([("mixed".into(), false)]),
		BenchProfiles {
			#[cfg(unix)]
			executables: &BTreeMap::from([("mixed".into(), ["before".into(), "after".into()])]),
			findings: &findings(&schema_times, &details[1]),
			clock: clock(APPLE_TICK_NS),
		},
		[("base", &native), (&host, &native)],
		Some(&sha),
	);
	paired_report.capabilities(Ok(vec![crate::doctor::Check {
		name: "bench_counters",
		affects: &["bench"],
		state: crate::doctor::State::Denied,
		detail: "denied".into(),
		unlocks: "counters",
		fix: vec!["grant".into()],
	}]));
	let dir = std::env::temp_dir().join(format!("swole-report-v6-{}", std::process::id()));
	let _dir_guard = TestPath(dir.clone());
	let path = dir.join("paired.json");
	paired_report.write(Some(&path), false).unwrap();
	let text = std::fs::read_to_string(&path).unwrap();

	#[derive(serde::Deserialize)]
	struct ReportV6 {
		schema_version: u64,
		clock_resolution_ns: f64,
		clock_overhead_ns: f64,
		benchmarks: BTreeMap<String, BenchRowV6>,
	}
	#[derive(serde::Deserialize)]
	struct BenchRowV6 {
		windows: BTreeMap<String, TimingWindow>,
		change: Option<ChangeV6>,
	}
	#[derive(serde::Deserialize)]
	#[serde(deny_unknown_fields)]
	struct ChangeV6 {
		value: Option<f64>,
		lower: Option<f64>,
		upper: Option<f64>,
		unit: Option<String>,
		verdict: String,
		reason: Option<String>,
	}

	let document = serde_json::from_str(&text).unwrap();
	crate::schema::assert_contract(
		&document,
		"bench",
		if cfg!(windows) {
			include_str!("../../schema/bench-windows.json")
		} else {
			include_str!("../../schema/bench.json")
		},
	);
	let parsed: ReportV6 = serde_json::from_str(&text).unwrap();
	assert_eq!(parsed.schema_version, 6);
	assert!((parsed.clock_resolution_ns - 41.667).abs() < 1e-3);

	assert_eq!(parsed.clock_overhead_ns, 15.0);
	let mixed_row = &parsed.benchmarks["mixed"];
	assert_eq!(mixed_row.windows["base"], TimingWindow::Sample);
	assert_eq!(mixed_row.windows["head"], drop_out);
	let mixed_change = mixed_row.change.as_ref().unwrap();
	assert_eq!(mixed_change.verdict, "unresolved");
	assert_eq!(mixed_change.reason.as_deref(), Some("mixed_window"));
	assert_eq!(mixed_change.unit.as_deref(), Some("head/base"));
	assert!((mixed_change.value.unwrap() - 1.35).abs() < 1e-6);
	assert!((mixed_change.lower.unwrap() - 1.25).abs() < 1e-6);
	assert!((mixed_change.upper.unwrap() - 1.45).abs() < 1e-6);

	let short_row = &parsed.benchmarks["short_call"];
	assert_eq!(short_row.windows["base"], before);
	assert_eq!(short_row.windows["head"], before_after);
	let short_change = short_row.change.as_ref().unwrap();
	assert_eq!(short_change.verdict, "unresolved");
	assert_eq!(short_change.reason.as_deref(), Some("short_per_call_window"));

	let moved_row = &parsed.benchmarks["moved"];
	let moved_change = moved_row.change.as_ref().unwrap();
	assert_eq!(moved_change.verdict, "slower");
	assert_eq!(moved_change.reason, None);

	let added_row = &parsed.benchmarks["added"];
	assert_eq!(added_row.windows.len(), 1);
	assert_eq!(added_row.windows["head"], drop_out);
	assert!(added_row.change.is_none());

	// Standalone reports have findings and no paired-only fields. Keep a separate golden contract
	// so adding a paired row cannot accidentally make the standalone schema impossible.
	let single_times = BTreeMap::from([("bench".to_owned(), Times::Head(mk(500.0, drop_out)))]);
	let single_details: [BTreeMap<String, Vec<Measure>>; 2] = [
		Default::default(),
		BTreeMap::from([("bench".to_owned(), vec![Measure::new("major faults", 1.0, "faults")])]),
	];
	let mut standalone = report(
		&single_times,
		&single_details,
		&[Default::default(), Default::default()],
		&BTreeMap::new(),
		BenchProfiles {
			#[cfg(unix)]
			executables: &BTreeMap::new(),
			findings: &findings(&single_times, &single_details[1]),
			clock: clock(APPLE_TICK_NS),
		},
		[(host.as_str(), &native), (host.as_str(), &native)],
		None,
	);
	standalone.capabilities(Ok(vec![]));
	let standalone_path = std::env::temp_dir().join(format!("swole-report-single-{}", std::process::id()));
	let _standalone_guard = TestPath(standalone_path.clone());
	standalone.write(Some(&standalone_path), false).unwrap();
	let standalone_document =
		serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&standalone_path).unwrap()).unwrap();
	crate::schema::assert_contract(
		&standalone_document,
		"bench-single",
		include_str!("../../schema/bench-single.json"),
	);
	standalone.capabilities(Err("capabilities unavailable".to_owned()));
	standalone.write(Some(&standalone_path), false).unwrap();
	let fallback =
		serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&standalone_path).unwrap()).unwrap();
	assert_eq!(
		fallback["capabilities"],
		serde_json::json!({"schema_version": 4, "error": "capabilities unavailable"})
	);
}
