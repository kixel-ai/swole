use super::*;
use crate::protocol::{Record, Simulated, parse_line};

fn parse(stdout: &str) -> Result<BTreeMap<&str, Vec<Measure>>, String> {
	Ok(Simulated::parse(stdout.as_bytes())?.recorded)
}

fn timed(fields: &str, iterations: u64) -> Result<Measure, String> {
	let line = format!("swole recorded {fields}");
	let Some(Record::Recorded(name, reading)) = parse_line(line.as_bytes())? else {
		panic!("{line}");
	};
	reading.measure(name, Some(iterations))
}

fn counter(name: &str, value: f64, unit: &'static str, kind: Aggregation) -> Measure {
	Measure {
		recorded: Some(kind),
		..Measure::new(name, value, unit)
	}
}

#[test]
fn parses_each_benchmarks_counters() {
	let out = "noise\nswole recorded sum count 3 turns a b\nswole recorded max ns 0 wait a b\nswole recorded sum bytes 7 sent c\n";
	let recorded = parse(out).unwrap();
	assert_eq!(
		recorded["a b"],
		[
			counter("turns", 3.0, "count", Aggregation::Sum),
			counter("wait", 0.0, "ns", Aggregation::Max)
		]
	);
	assert_eq!(recorded["c"], [counter("sent", 7.0, "bytes", Aggregation::Sum)]);
	assert!(
		parse("swole recorded sum count 1 turns a\nswole recorded max ns 2 turns a\n")
			.unwrap_err()
			.contains("twice")
	);
	for bad in [
		"1 turns a",
		"mean count 1 turns a",
		"sum ms 1 turns a",
		"sum count x turns a",
		"max ns 1 Turns a",
		"sum ns 1 turns",
		"max bytes 1  a",
		"sum count -1 turns a",
		"max ns 1 abcdefghijklmnopqrstuvwxyz123 a",
	] {
		assert!(parse(&format!("swole recorded {bad}\n")).is_err(), "{bad}");
	}
}

#[test]
fn refuses_recorded_counts_outside_exact_range() {
	let limit = WHOLE_LIMIT;
	let line = format!("swole recorded max ns {} turns a\n", limit - 1);
	let recorded = parse(&line).unwrap();
	assert_eq!(recorded["a"][0].value as u64, limit - 1);
	for value in [limit, (1u64 << 53) + 1, u64::MAX] {
		let err = parse(&format!("swole recorded sum count {value} turns a\n")).unwrap_err();
		assert!(err.contains(&format!("swole::Counter turns recorded {value}")), "{err}");
		let err = parse(&format!("swole recorded max ns {value} turns a\n")).unwrap_err();
		assert!(err.contains(&format!("swole::Peak turns recorded {value}")), "{err}");
	}
}

#[test]
fn harness_and_runner_reject_swole_measure_names() {
	let heap = crate::heap::MEASURES.map(|(name, _)| name);
	let events = crate::callgrind::EVENTS.map(|(_, name)| name);
	for name in RESERVED
		.into_iter()
		.chain(heap)
		.chain(events)
		.chain([crate::callgrind::ESTIMATED])
	{
		assert!(
			std::panic::catch_unwind(|| swole::Counter::new(name)).is_err(),
			"{name}"
		);
		assert!(std::panic::catch_unwind(|| swole::Peak::new(name)).is_err(), "{name}");
		if !name.contains(' ') {
			let err = timed(&format!("max ns 1 {name} a"), 2).unwrap_err();
			assert!(err.contains(&format!("swole::Peak {name} takes")), "{err}");
			let err = parse(&format!("swole recorded sum bytes 1 {name} a\n")).unwrap_err();
			assert!(err.contains(&format!("swole::Counter {name} takes")), "{err}");
			assert!(distinct("a", &[counter(name, 1.0, "bytes", Aggregation::Max)]).is_err());
		}
	}
	let ours = Measure::new("instructions", 1.0, "instructions");
	let wait = counter("wait", 3.0, "ns", Aggregation::Max);
	assert!(distinct("a", &[ours, wait.clone()]).is_ok());
	assert!(distinct("a", &[Measure::new("wait", 1.0, "ns"), wait]).is_err());
}

#[test]
fn refuses_inconsistent_declarations_and_shared_series_units() {
	let first = counter("delay", 4.0, "ns", Aggregation::Max);
	for other in [
		counter("delay", 2.0, "bytes", Aggregation::Max),
		counter("delay", 2.0, "ns", Aggregation::Sum),
	] {
		let runs = [vec![first.clone()], vec![other]];
		assert!(samples(runs.iter().map(Vec::as_slice)).unwrap_err().contains("delay"));
		assert!(crate::summarize(&runs).unwrap_err().contains("delay"));
		let [base, head] = runs.map(|run| BTreeMap::from([("a".to_owned(), run)]));
		assert!(compare(&base, &head).unwrap_err().contains("a: delay"));
	}
	let mut units = BTreeMap::new();
	let mut aggregations = BTreeMap::new();
	series(&[first], "host", &mut units, &mut aggregations).unwrap();
	let sum = counter("delay", 2.0, "ns", Aggregation::Sum);
	let err = series(std::slice::from_ref(&sum), "host", &mut units, &mut aggregations).unwrap_err();
	assert!(err.contains("two aggregations: max and sum"), "{err}");
	series(&[sum], "other", &mut units, &mut aggregations).unwrap();
	let bytes = counter("delay", 2.0, "bytes", Aggregation::Max);
	assert!(
		series(&[bytes], "host", &mut units, &mut aggregations)
			.unwrap_err()
			.contains("two units")
	);
}

#[test]
fn refuses_suite_wide_declaration_conflicts() {
	let sum = counter("shared", 1.0, "count", Aggregation::Sum);
	let peak = counter("shared", 1.0, "count", Aggregation::Max);
	let bytes = counter("shared", 1.0, "bytes", Aggregation::Sum);
	for rows in [
		BTreeMap::from([
			(String::from("first"), vec![sum.clone()]),
			(String::from("second"), vec![peak.clone()]),
		]),
		BTreeMap::from([
			(String::from("first"), vec![sum]),
			(String::from("second"), vec![bytes]),
		]),
	] {
		let err = validate_suite(&rows).unwrap_err();
		assert!(
			err.contains("shared") && err.contains("first") && err.contains("second"),
			"{err}"
		);
	}
}

#[test]
fn only_sums_have_per_iteration_and_per_throughput_shares() {
	for unit in ["count", "ns", "bytes"] {
		let sum = timed(&format!("sum {unit} 30 work a"), 4).unwrap();
		let peak = timed(&format!("max {unit} 30 peak a"), 4).unwrap();
		assert_eq!(sum.value, 7.5);
		assert_eq!(peak.value, 30.0);
		for (throughput, per) in [(Throughput::Items(3), "item"), (Throughput::Bytes(3), "byte")] {
			let derived = throughput.measures(&[sum.clone(), peak.clone()]);
			assert_eq!(derived.len(), 1);
			assert_eq!(derived[0].name, format!("work/{per}"));
			assert_eq!(derived[0].value, 2.5);
			assert_eq!(derived[0].unit, format!("{unit}/{per}"));
			assert!(derived[0].recorded.is_none());
		}
		let mixed = [vec![peak.clone()], vec![], vec![peak.clone()]];
		let simulated = crate::summarize(&mixed).unwrap();
		assert_eq!(simulated[0].spread, Some((0.0, 30.0)));
		assert_eq!(simulated[0].recorded, Some(Aggregation::Max));
	}
}

#[test]
fn pairs_each_counter_both_sides_recorded() {
	let sum = |name, total| timed(&format!("sum count {total} {name} a"), 2).unwrap();
	let peak = |value| timed(&format!("max ns {value} latency a"), 2).unwrap();
	// Ten pairs of two calls each: turns and latency double, steady holds, rare counts
	// none in some base samples, and new is the head's alone.
	let base: Vec<_> = (0..10)
		.map(|i| {
			vec![
				sum("turns", 10),
				sum("steady", 4),
				sum("rare", if i % 2 == 0 { 0 } else { 4 }),
				peak(8),
			]
		})
		.collect();
	let head = vec![
		vec![
			sum("turns", 20),
			sum("steady", 4),
			sum("rare", 4),
			sum("new", 2),
			peak(16)
		];
		10
	];
	let base = samples(base.iter().map(Vec::as_slice)).unwrap();
	let head = samples(head.iter().map(Vec::as_slice)).unwrap();
	let changes = paired(&base, &head, [Some(Throughput::Items(2)), Some(Throughput::Items(4))]);
	assert_eq!(changes["turns"].change, "+100.00% (+100.00% to +100.00%)");
	assert!(!changes["turns"].held);
	assert_eq!(changes["latency"].change, changes["turns"].change);
	assert!(!changes.contains_key("latency/item"));
	assert!(changes["steady"].held);
	assert_eq!(changes["rare"].change, "~+1 (+0 to +2) (within spread)");
	assert!(changes["rare"].held);
	assert_eq!(changes["turns/item"].change, "+0.00% (+0.00% to +0.00%)");
	assert!(changes["turns/item"].held);
	assert!(!changes.contains_key("new"));
	let measures = side(head);
	for (name, value) in [("turns", 10.0), ("latency", 16.0)] {
		let found = measures.iter().find(|m| m.name == name).unwrap();
		assert_eq!(found.value, value);
		assert_eq!(found.spread, Some((value, value)));
	}
	// A sample that lacks a counter counts it as zero, including samples before the first add.
	let mixed: Vec<_> = (0..10)
		.map(|i| if i % 2 == 0 { vec![] } else { vec![peak(4)] })
		.collect();
	let late = side(samples(mixed.iter().map(Vec::as_slice)).unwrap());
	assert_eq!(late[0].value, 2.0);
	assert_eq!(late[0].spread, Some((0.0, 4.0)));
}

#[test]
fn zero_head_uses_the_linear_midpoint_of_paired_ratios() {
	let gone = change(&[4.0; 10], &[0.0; 10]);
	assert_eq!(gone.change, "-100.00% (-100.00% to -100.00%)");
	assert!(!gone.held);

	// Half the pairs drop to zero, half hold. Comparing the two medians would give -80%.
	let base = [4.0, 1.0].repeat(5);
	let half = change(&base, &[0.0, 1.0].repeat(5));
	assert_eq!(half.change, "-50.00% (-100.00% to +0.00%)");
	assert!(half.held);

	// With all ratios positive the midpoint between halving and doubling stays at one.
	let positive = change(&base, &[2.0, 2.0].repeat(5));
	assert_eq!(positive.change, "+0.00% (-50.00% to +100.00%)");
}
