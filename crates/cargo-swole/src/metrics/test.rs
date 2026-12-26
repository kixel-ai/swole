use super::*;
use crate::callgrind::{Costs, Function};
use crate::sites::Site;

#[test]
fn changes_pair_only_like_measures_and_omit_undefined_ratios() {
	let base = [
		Measure::new("misses", 0.0, "events"),
		Measure::new("held", 0.0, "events"),
		Measure::new("retained_bytes", -8.0, "bytes"),
		Measure::new("rate", 20.0, "bytes/s"),
		Measure::new("gone", 1.0, "count"),
	];
	let head = [
		Measure::new("misses", 5.0, "events"),
		Measure::new("held", 0.0, "events"),
		Measure::new("retained_bytes", -12.0, "bytes"),
		Measure::new("rate", 30.0, "items/s"),
		Measure::new("new", 2.0, "count"),
	];
	assert_eq!(
		changes(&base, &head),
		json!({
			"misses": {"delta": 5, "unit": "events"},
			"held": {"delta": 0, "unit": "events"},
			"retained_bytes": {"delta": -4, "ratio": 1.5, "unit": "bytes"},
		})
	);
	let net = |n: i64| [Measure::new("retained_bytes", n as f64, "bytes")];
	let high = WHOLE_LIMIT as i64 - 1;
	let low = 1 - high;
	assert_eq!(changes(&net(high), &net(low))["retained_bytes"]["delta"], low - high);
}

#[test]
fn compares_spreads_before_rounding_and_only_when_both_exist() {
	let sampled = |value, lower, upper| Measure {
		spread: Some((lower, upper)),
		..Measure::new("rate", value, "MPKI")
	};
	let base = [sampled(1.0, 0.0, 1.00001)];
	for (lower, verdict) in [(1.00001, "within_spread"), (1.00002, "beyond_spread")] {
		let head = [sampled(1.5, lower, 2.0)];
		assert_eq!(
			changes(&base, &head)["rate"],
			json!({
				"sampled": true, "verdict": verdict, "delta": 0.5, "ratio": 1.5, "unit": "MPKI",
			})
		);
	}
	let exact = [Measure::new("rate", 2.0, "MPKI")];
	for change in [changes(&base, &exact), changes(&exact, &base)] {
		assert_eq!(change["rate"]["sampled"], true);
		assert!(change["rate"].get("verdict").is_none());
	}
}

#[test]
fn attributes_the_first_run_separately_from_the_medians() {
	let counter = Counter {
		probe: Box::new(crate::Fingerprint::fixture()),
		fingerprint: String::new(),
		host: String::new(),
	};
	let side = |ir, misses, first, allocations| {
		let mut counts = Counts::none(&counter);
		counts.counts.insert("a".into(), ir);
		counts.spread.insert("a".into(), (ir - 50, ir + 50));
		let sampled = |name, value, unit| Measure {
			spread: Some((value - 1.0, value + 1.0)),
			..Measure::new(name, value, unit)
		};
		counts.details.insert(
			"a".into(),
			vec![
				Measure {
					spread: Some(((ir - 50) as f64, (ir + 50) as f64)),
					..Measure::new("instructions", ir as f64, "instructions")
				},
				sampled("LL MPKI", misses, "MPKI"),
				sampled("branch MPKI", misses, "MPKI"),
				sampled("L1i MPKI", misses, "MPKI"),
				sampled("alloc_count", allocations as f64, "allocations"),
				sampled("alloc_bytes", allocations as f64 * 16.0, "bytes"),
				sampled("peak_live_bytes", 16.0, "bytes"),
			],
		);
		let mut costs = Costs::default();
		costs.0[0] = first;
		let f = Function {
			name: "f|g".into(),
			object: "bin".into(),
		};
		counts.functions.insert("a".into(), BTreeMap::from([(f, costs)]));
		let site = Site {
			function: "keep".into(),
			calling: "push".into(),
		};
		counts.sites.insert("a".into(), BTreeMap::from([(site, allocations)]));
		counts
	};
	// A serial benchmark can share a repeated job with another, threaded benchmark.
	let base = side(1000, 2.0, 980, 5);
	let head = side(1200, 5.0, 1220, 2);
	let Report(doc) = report(&head, Some(&base), &counter, Some("abc"));
	let row = &doc["benchmarks"]["a"];
	assert_eq!(row["threaded"], false);
	assert_eq!(row["first_run"], true);
	assert_eq!(row["change"]["instructions"]["delta"], 200);
	assert_eq!(
		row["change"]["alloc_churn"],
		json!({
			"delta": -3, "ratio": 0.4, "unit": "bytes/peak byte", "sampled": true,
		})
	);
	assert_eq!(
		row["moved_functions"][0],
		json!({
			"name": "f|g", "object": "bin", "measure": "instructions", "base": 980, "head": 1220, "delta": 240,
		})
	);
	assert_eq!(
		row["moved_sites"],
		json!([{
			"function": "keep", "calling": "push", "base": 5, "head": 2, "delta": -3,
		}])
	);
	assert_eq!(
		row["cause"],
		json!({
			"kind": "memory-bound",
			"summary": "memory-bound (LL MPKI 2.000 → 5.000); branch mispredicts (branch MPKI 2.000 → 5.000)",
			"details": [
				{"kind": "memory-bound", "measure": "LL MPKI"},
				{"kind": "branch-mispredicts", "measure": "branch MPKI"},
			]
		})
	);
	let Report(doc) = report(&base, Some(&head), &counter, Some("abc"));
	assert!(doc["benchmarks"]["a"].get("cause").is_none());
}
