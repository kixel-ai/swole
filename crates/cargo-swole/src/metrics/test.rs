use super::*;
use crate::profile::{Costs, Function};
use crate::sites::Site;

#[test]
fn the_skill_states_live_report_schema_versions() {
	assert!(crate::SKILL.contains(&format!("**`sim` reports** use `schema_version: {SCHEMA_VERSION}`")));
	assert!(crate::SKILL.contains(&format!(
		"**`bench` verdicts** (report schema_version {BENCH_SCHEMA_VERSION})"
	)));
}

#[test]
fn writes_metrics_by_replacing_the_destination_atomically() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let path = scratch.0.join("metrics.json");
	let witness = scratch.0.join("witness");
	std::fs::write(&path, "old\n").unwrap();
	std::fs::hard_link(&path, &witness).unwrap();
	write(&path, "new\n").unwrap();
	assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
	assert_eq!(std::fs::read_to_string(&witness).unwrap(), "old\n");
	assert!(!scratch.0.join(format!(".swole-{}-0.tmp", std::process::id())).exists());
}

#[cfg(unix)]
#[test]
fn writes_through_a_symlink_to_a_regular_destination() {
	let scratch = crate::cargo::Scratch::create().unwrap();
	let target = scratch.0.join("target.json");
	let link = scratch.0.join("link.json");
	use std::os::unix::fs::PermissionsExt;
	std::fs::write(&target, "old\n").unwrap();
	std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
	std::os::unix::fs::symlink(&target, &link).unwrap();
	write(&link, "new\n").unwrap();
	assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
	assert!(link.is_symlink());
	assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o077, 0);
	// An ordinary file cannot replace a stream. Use a fixture FIFO, never a system device.
	let pipe = scratch.0.join("stream");
	assert!(
		std::process::Command::new("mkfifo")
			.arg(&pipe)
			.status()
			.unwrap()
			.success()
	);
	let mut reader = std::fs::File::options().read(true).write(true).open(&pipe).unwrap();
	write(&pipe, "json").unwrap();
	use std::os::unix::fs::FileTypeExt;
	assert!(pipe.metadata().unwrap().file_type().is_fifo());
	let mut bytes = [0; 4];
	std::io::Read::read_exact(&mut reader, &mut bytes).unwrap();
	assert_eq!(&bytes, b"json");
}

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
		changes(&base, &head, Default::default()),
		json!({
			"misses": {"delta": 5, "unit": "events"},
			"held": {"delta": 0, "unit": "events"},
			"retained_bytes": {"delta": -4, "ratio": 1.5, "unit": "bytes"},
		})
	);
	let net = |n: i64| [Measure::new("retained_bytes", n as f64, "bytes")];
	let high = WHOLE_LIMIT as i64 - 1;
	let low = 1 - high;
	assert_eq!(
		changes(&net(high), &net(low), Default::default())["retained_bytes"]["delta"],
		low - high
	);
}

#[test]
fn compares_spreads_before_rounding_in_either_direction() {
	let sampled = |value, lower, upper| Measure {
		spread: Some((lower, upper)),
		..Measure::new("rate", value, "MPKI")
	};
	let base = [sampled(1.0, 0.0, 1.00001)];
	for (lower, verdict) in [(1.00001, "within_spread"), (1.00002, "beyond_spread")] {
		let head = [sampled(1.5, lower, 2.0)];
		assert_eq!(
			changes(&base, &head, Default::default())["rate"],
			json!({
				"sampled": true, "verdict": verdict, "delta": 0.5, "ratio": 1.5, "unit": "MPKI",
			})
		);
	}
	for value in [0.0, 0.5, 1.00001, 1.00002, 2.0] {
		let exact = [Measure::new("rate", value, "MPKI")];
		let inside = (0.0..=1.00001).contains(&value);
		for (a, b) in [(&exact, &base), (&base, &exact)] {
			let change = changes(a, b, Default::default());
			assert_eq!(change["rate"]["sampled"], true);
			assert_eq!(
				change["rate"]["verdict"],
				if inside { "within_spread" } else { "beyond_spread" }
			);
			assert_eq!(held(Mode::Sim, &a[0], &b[0]), inside);
		}
	}
}

#[test]
fn attributes_the_first_run_separately_from_the_medians() {
	let mut probe = crate::Fingerprint::fixture();
	probe.host_cpu = "00000007.0 00000000 00080000 00000000 00000000\n".into();
	let counter = Counter {
		probe: Box::new(probe),
		fingerprint: "fixture".into(),
		host: "arch: x86_64".into(),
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
		costs.0[crate::profile::EVENTS.len()] = first;
		let f = Function {
			name: "f|g".into(),
			object: "bin".into(),
		};
		let caller = Function {
			name: "run".into(),
			object: "bin".into(),
		};
		let call = crate::profile::Call { count: 1, costs };
		counts
			.callers
			.insert("a".into(), [(f.clone(), [(caller, call)].into())].into());
		counts.functions.insert("a".into(), BTreeMap::from([(f, costs)]));
		counts.text.insert("a".into(), 123);
		counts.skipped.insert("other".into());
		counts.files.insert("a".into(), vec!["input".into()]);
		let env = counts.env.entry("a".into()).or_default();
		env.run.insert("INPUT".into(), [Some(ir.to_string())].into());
		env.build.insert("BUILD".into());
		let site = Site {
			function: "keep".into(),
			calling: "push".into(),
		};
		counts.sites.insert("a".into(), BTreeMap::from([(site, allocations)]));
		counts
	};
	// A serial benchmark can share a repeated job with another, threaded benchmark.
	let mut base = side(1000, 2.0, 980, 5);
	let mut head = side(1200, 5.0, 1220, 2);
	head.self_timed.insert("a".into());
	head.details
		.get_mut("a")
		.unwrap()
		.push(Measure::new("major faults", 1.0, "faults"));
	let Report(single) = report(&head, None, &counter, None);
	head.details.get_mut("a").unwrap().pop();
	crate::schema::assert_contract(&single, "sim-single", include_str!("../schema/sim-single.json"));
	head.self_timed.clear();
	base.fingerprint = "base-fingerprint".into();
	base.host = "base-host\nbase-input".into();
	base.counts.insert("scope".into(), 1);
	head.counts.insert("scope".into(), 1);
	base.self_timed.insert("scope".into());
	let Report(doc) = report(&head, Some(&base), &counter, Some("abc"));
	crate::schema::assert_contract(&doc, "sim", include_str!("../schema/sim.json"));
	assert_eq!(doc["base_fingerprint"], "base-fingerprint");
	assert_eq!(doc["base_host"], json!(["base-host", "base-input"]));
	let row = &doc["benchmarks"]["a"];
	assert_eq!(row["threaded"], false);
	assert_eq!(row["first_run"], true);
	assert_eq!(row["change"]["instructions"]["delta"], 200);
	assert_eq!(
		row["change"]["alloc_churn"],
		json!({
			"delta": -3, "ratio": 0.4, "unit": "bytes/peak byte", "sampled": true,
			"verdict": "unresolved", "reason": "no_spread",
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

#[test]
fn scope_takes_priority_over_resizing_and_only_changes_for_paired_benchmarks() {
	let counter = Counter {
		probe: Box::new(crate::Fingerprint::fixture()),
		fingerprint: String::new(),
		host: String::new(),
	};
	let mut base = Counts::none(&counter);
	let mut head = Counts::none(&counter);
	for (side, amount, single) in [(&mut base, 1, "gone"), (&mut head, 2, "new")] {
		side.self_timed.insert(single.into());
		side.counts.insert(single.into(), 1);
		for name in ["both", "scope"] {
			side.counts.insert(name.into(), 100);
			side.throughput.insert(name.into(), Throughput::Items(amount));
		}
		side.self_timed.insert("both".into());
	}
	base.self_timed.insert("scope".into());
	head.spread.insert("scope".into(), (90, 110));
	let Report(doc) = report(&head, Some(&base), &counter, Some("abc"));
	let rows = &doc["benchmarks"];
	for name in ["gone", "new", "both"] {
		assert_eq!(rows[name]["self_timed"], true);
		assert!(rows[name].get("scope_changed").is_none());
	}
	assert_eq!(rows["both"]["change"]["instructions/item"]["ratio"], 0.5);
	assert!(rows["both"]["change"]["instructions/item"].get("verdict").is_none());
	assert_eq!(
		rows["scope"]["scope_changed"],
		json!({"base_self_timed":true,"head_self_timed":false})
	);
	assert!(rows["scope"].get("self_timed").is_none());
	for name in ["instructions", "instructions/item"] {
		let change = &rows["scope"]["change"][name];
		assert_eq!(change["reason"], "scope_changed");
		assert_eq!(change["verdict"], "unresolved");
		assert_eq!(change["sampled"], true);
	}
}

#[test]
fn reports_a_base_fingerprint_and_host_when_rustflags_differ() {
	let counter = Counter {
		probe: Box::new(crate::Fingerprint::fixture()),
		fingerprint: "head-fingerprint".into(),
		host: "head-host\nhead-input".into(),
	};
	let mut base = Counts::none(&counter);
	base.fingerprint = "base-fingerprint".into();
	base.host = "base-host\nbase-input".into();
	let head = Counts::none(&counter);
	let Report(document) = report(&head, Some(&base), &counter, Some("abc"));
	assert_eq!(document["base"], "abc");
	assert_eq!(document["base_fingerprint"], "base-fingerprint");
	assert_eq!(document["base_host"], json!(["base-host", "base-input"]));
}

#[test]
fn marks_an_unchanged_paired_rate_as_held() {
	let paired = Paired::rate(1.0, 0.99, 1.01);
	assert!(paired.held);
	assert!(!Paired::rate(1.0, 0.97, 1.01).held);
}

#[test]
fn a_single_native_counter_reading_is_not_an_exact_point() {
	let side = |value, spread| {
		BTreeMap::from([(
			"a".into(),
			vec![Measure {
				spread,
				..Measure::new("cycles:u", value, "events")
			}],
		)])
	};
	let base = side(100.0, None);
	let pick = Pick::new(vec![("a".into(), true)], false, true);
	for (least, within) in [(99.0, true), (101.0, false)] {
		let head = side(103.0, Some((least, 105.0)));
		let table = |mode| details(mode, Some(&base), &head, &BTreeMap::new(), &pick);
		assert!(table(Mode::Bench).contains("| ~+3.00% |"));
		let sim = table(Mode::Sim);
		assert_eq!(sim.contains("| cycles:u |"), !within);
		assert_eq!(sim.contains("+3.00% (beyond spread)"), !within);
	}
}
