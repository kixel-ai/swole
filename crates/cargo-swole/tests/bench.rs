//! swole's wall-clock times end to end: the harness's fixture timed alone, and a scratch
//! repository's benchmarks paired with its base commit's. Times move with the host's load, so
//! these check what a time is, and only a difference far past any load's.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

mod common;
use common::scratch;

use serde_json::Value;

fn succeeded(out: &Output) {
	assert!(
		out.status.success(),
		"{}\n{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	);
}

/// The kind of time a timing series records.
fn timing_kind(series: &str) -> Option<&str> {
	let (kind, _) = series.split_once(" (")?;
	matches!(kind, "time" | "own time").then_some(kind)
}

/// Reads the metrics file and checks the series it declares.
fn read(path: &Path) -> Value {
	let metrics: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
	let units = metrics["units"].as_object().unwrap();
	let mut others = BTreeSet::new();
	for (series, unit) in units {
		let (name, fingerprint) = series.split_once(" (").unwrap();
		assert!(
			fingerprint.starts_with(&format!("{}-", std::env::consts::ARCH)),
			"{series}"
		);
		match name {
			"time" | "own time" => assert_eq!(unit, "ns", "{series}"),
			"spins" | "timer" => (),
			_ => {
				others.insert(name);
			}
		}
	}
	assert!(
		others.is_empty()
			|| others
				== BTreeSet::from([
					"alloc_bytes",
					"alloc_count",
					"peak_live_bytes",
					"retained_bytes",
					"setup_bytes"
				]),
		"{others:?}"
	);
	metrics
}

/// Each benchmark's time in a sample, a bare value: a time of one side has no interval.
fn times<'a>(sample: &Value, kind: impl Fn(&str) -> &'a str) -> Vec<(String, f64)> {
	sample["metrics"]
		.as_object()
		.unwrap()
		.iter()
		.map(|(name, measures)| {
			let mut timing = measures
				.as_object()
				.unwrap()
				.iter()
				.filter(|(key, _)| timing_kind(key).is_some());
			let (series, time) = timing.next().unwrap_or_else(|| panic!("{name}: {measures}"));
			assert_eq!(timing_kind(series), Some(kind(name)), "{name}");
			assert!(timing.next().is_none(), "{name}: {measures}");
			let time = time.as_object().unwrap();
			assert_eq!(time.len(), 1, "{name}: {time:?}");
			let value = time["value"].as_f64().unwrap();
			assert!(value > 0.0, "{name}: {value}");
			(name.clone(), value)
		})
		.collect()
}

/// swole run in this workspace with `args` on the harness's fixture benchmark target.
fn fixture(args: &[&std::ffi::OsStr]) -> Output {
	Command::new(env!("CARGO_BIN_EXE_swole"))
		.arg("bench")
		.args(args)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		// The target directory the count tests build the fixture in, apart from this test's own.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))
		.output()
		.unwrap()
}

/// The fixture's benchmarks that run another thread, which counters every thread inherits count,
/// sampled, rather than ones read in user space.
const THREADED: [&str; 3] = ["handed", "spawned[100000]", "spawned[10000]"];

#[test]
fn times_each_harness_benchmark() {
	let dir = scratch("time-alone");
	let file = "crates/swole/benches/fixture.rs::";
	let out = fixture(&[
		"--out".as_ref(),
		dir.join("metrics.json").as_os_str(),
		"--report".as_ref(),
		dir.join("report.json").as_os_str(),
		"--all-details".as_ref(),
	]);
	succeeded(&out);
	let metrics = read(&dir.join("metrics.json"));
	let samples = metrics["samples"].as_array().unwrap();
	assert_eq!(samples.len(), 1);
	assert!(samples[0].get("commit").is_none());
	let times = times(&samples[0], |name| {
		if name == format!("{file}timed") {
			"own time"
		} else {
			"time"
		}
	});
	let names: Vec<&str> = times.iter().map(|(name, _)| name.strip_prefix(file).unwrap()).collect();
	assert_eq!(
		names,
		[
			"alone",
			"borrowed",
			"dropped",
			"generic[4000]",
			"handed",
			"inner::nested[a]",
			"inner::nested[bc]",
			"sized[1000]",
			"sized[2000]",
			"sized[4000]",
			"slept",
			"spawned[100000]",
			"spawned[10000]",
			"stepped",
			"timed",
			"unstable[1000]",
			"unstable[8000]",
			"word[word]"
		]
	);
	let time = |name: &str| times.iter().find(|(n, _)| n == &format!("{file}{name}")).unwrap().1;
	// Eight times the spins, which no load makes look like under twice.
	assert!(time("unstable[8000]") > 2.0 * time("unstable[1000]"), "{times:?}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(table.starts_with("| benchmark | time |\n"), "{table}");
	assert_eq!(
		table.lines().take_while(|line| !line.is_empty()).count(),
		2 + names.len(),
		"{table}"
	);
	// Beside each time, what the process used over its samples on any host, and where the host
	// has perf counters, each one's share of a call.
	let report: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("report.json")).unwrap()).unwrap();
	assert_eq!(report["mode"], "bench");
	let host = report["fingerprint"].as_str().unwrap();
	for kind in ["time", "own time"] {
		assert_eq!(metrics["units"][format!("{kind} ({host})")], "ns");
	}
	let row = |name: &str| &report["benchmarks"][format!("{file}{name}")];
	let head = |name: &str| row(name)["head"].clone();
	for name in &names {
		let timer = if *name == "timed" { "own" } else { "wall" };
		assert_eq!(
			report["benchmarks"][format!("{file}{name}")]["timers"],
			serde_json::json!({"head": timer})
		);
		let head = head(name);
		assert_eq!(head["time"]["unit"], "ns", "{name}: {head}");
		assert!(head["max RSS"]["value"].as_f64().unwrap() > 0.0, "{name}: {head}");
		// Sampled within the least and most one sample used, as the tick splits it from system time.
		// macOS can move a process's CPU time from user to system between two reads, which leaves
		// out its split.
		assert!(
			head["user time"]["lower"].is_number() || cfg!(target_os = "macos") && head["user time"].is_null(),
			"{name}: {head}"
		);
		assert!(
			head["CPUs busy"].is_null() || head["CPUs busy"]["unit"] == "CPUs",
			"{name}: {head}"
		);
	}
	// How busy a sample kept the CPUs only where one clock times the whole sample: a step between
	// calls, or a benchmark's own timer, leaves the sample wider than its time.
	for name in ["stepped", "timed"] {
		assert!(head(name)["CPUs busy"].is_null(), "{name}: {}", head(name));
	}
	// A benchmark that sleeps through its calls waits off the CPU, and one that spins does not.
	let busy = |name: &str| head(name)["CPUs busy"]["value"].as_f64().unwrap();
	assert!(busy("slept") < 0.5, "{}", busy("slept"));
	assert!(busy("unstable[8000]") > busy("slept"), "{}", busy("unstable[8000]"));
	// A standalone run flags the wait, naming what it waits on where a trace splits it.
	let findings = row("slept")["findings"]
		.as_array()
		.unwrap_or_else(|| panic!("{}", row("slept")))
		.clone();
	assert!(
		findings.iter().any(|finding| matches!(
			finding["kind"].as_str().unwrap(),
			"off-cpu" | "blocked" | "runnable" | "futex-wait" | "lock-contention"
		)),
		"{findings:?}"
	);
	assert!(table.contains("\nFindings to investigate"), "{table}");
	assert_eq!(report["schema_version"], 2);
	// What the host let the run do, each check bench depends on, and the hint naming any it lacked.
	let capabilities = &report["capabilities"];
	assert_eq!(capabilities["schema_version"], 1, "{capabilities}");
	let names: Vec<&str> = capabilities["checks"]
		.as_array()
		.unwrap()
		.iter()
		.map(|check| check["name"].as_str().unwrap())
		.collect();
	assert_eq!(
		names,
		[
			"bench_counters",
			"perf_kernel",
			"sampling",
			"offcpu_tracing",
			"cpufreq_governor"
		],
		"{capabilities}"
	);
	let stderr = String::from_utf8_lossy(&out.stderr);
	// A hint only for what the host could grant.
	let grantable = capabilities["checks"]
		.as_array()
		.unwrap()
		.iter()
		.any(|check| check["state"] == "denied" || check["state"] == "indeterminate");
	assert_eq!(
		stderr
			.lines()
			.any(|line| line.starts_with("hint: ") && line.contains("swole doctor")),
		grantable,
		"{stderr}"
	);
	// A benchmark that declares what each call processes reports how many it processes a second,
	// from its time.
	for (name, unit, amount) in [("sized[2000]", "bytes/s", 2000.0), ("alone", "items/s", 1000.0)] {
		let head = head(name);
		assert_eq!(head["throughput"]["unit"], unit, "{name}: {head}");
		let rate = head["throughput"]["value"].as_f64().unwrap();
		let time = head["time"]["value"].as_f64().unwrap();
		assert!((rate * time / (amount * 1e9) - 1.0).abs() < 1e-3, "{name}: {head}");
	}
	assert!(head("borrowed").get("throughput").is_none());
	assert!(
		table.contains("| crates/swole/benches/fixture.rs::sized[2000] | throughput | "),
		"{table}"
	);
	// Each one's allocations, on a host with the interposer: none in a loop alone, exactly, and a
	// sample's beside another thread.
	if cfg!(any(
		all(target_os = "linux", target_arch = "x86_64"),
		target_os = "macos"
	)) {
		assert_eq!(head("alone")["alloc_count"]["value"], 0);
		assert_eq!(head("alone")["alloc_count"]["sampled"], false);
		assert_eq!(head("alone")["retained_bytes"]["value"], 0);
		assert_eq!(row("alone")["alloc_profile"]["head"]["size_histogram"][0]["count"], 0);
		for name in THREADED {
			assert_eq!(head(name)["alloc_bytes"]["sampled"], true, "{name}");
			assert_eq!(row(name)["alloc_profile"]["head"]["sampled"], true, "{name}");
		}
	}
	let host: Vec<&str> = report["host"]
		.as_array()
		.unwrap()
		.iter()
		.map(|line| line.as_str().unwrap())
		.collect();
	if host.iter().any(|line| line.starts_with("perf: tier")) {
		// A benchmark beside which another thread ran counts every thread, the other's spins among
		// them, each counter the median of several counts with their least and most, and the note
		// under the table names it.
		for name in THREADED {
			let head = head(name);
			let instructions = &head["instructions:u"];
			let (value, lower, upper) = (
				instructions["value"].as_f64().unwrap(),
				instructions["lower"].as_f64().unwrap(),
				instructions["upper"].as_f64().unwrap(),
			);
			assert!(lower <= value && value <= upper, "{name}: {head}");
			assert_eq!(report["benchmarks"][format!("{file}{name}")]["threaded"], true);
		}
		for name in ["handed", "spawned[100000]"] {
			let instructions = head(name)["instructions:u"]["value"].as_f64().unwrap();
			assert!(instructions > 400_000.0, "{name}: {instructions}");
		}
		assert!(table.contains(&format!(
			"\nOther threads ran beside {}, so bench counted every thread",
			THREADED.map(|name| format!("{file}{name}")).join(", ")
		)));
		// A call of `alone` spins a thousand times, some four thousand instructions, as Valgrind
		// counts it, and as many calls of a counter pass share them.
		let instructions = head("alone")["instructions:u"]["value"].as_f64().unwrap();
		assert!((3600.0..4400.0).contains(&instructions), "{instructions}");
		let unstable = head("unstable[8000]")["instructions:u"]["value"].as_f64().unwrap();
		assert!(
			(7.5..8.5).contains(&(unstable / instructions)),
			"{unstable} {instructions}"
		);
		assert!(head("alone")["IPC:u"]["value"].as_f64().unwrap() > 0.0);
		// What derives from the counters: misses a thousand instructions, the clock against its
		// reference where the PMU counts one, else an estimate from user time, and the top-down
		// breakdown's first level, which divides every slot, where the PMU breaks it down.
		let alone = head("alone");
		// Whether one pass, one group, counts every one of `events`.
		let pass = |events: &[&str]| {
			host.iter().any(|line| {
				line.strip_prefix("pass ")
					.and_then(|line| line.split_once(": "))
					.is_some_and(|(_, names)| events.iter().all(|event| names.split(' ').any(|name| name == *event)))
			})
		};
		if pass(&["branch-misses:u"]) {
			assert_eq!(alone["branch MPKI:u"]["unit"], "MPKI", "{alone}");
		}
		if pass(&["branch-misses:u"]) && pass(&["branches:u"]) {
			assert!(
				alone["branch miss rate:u"]["value"].as_f64().unwrap() < 100.0,
				"{alone}"
			);
		}
		if pass(&["cycles:u", "ref-cycles:u"]) {
			let clock = alone["cycles/ref-cycles:u"]["value"].as_f64().unwrap();
			assert!((0.1..10.0).contains(&clock), "{alone}");
			assert!(alone.get("estimated clock:u").is_none(), "{alone}");
		} else if pass(&["cycles:u"]) {
			// User time is counted in scheduler ticks, so on a loaded host a sample can see none,
			// and a clock over a user time that may be zero is unbounded, so none is estimated.
			let user = &alone["user time"];
			if user.get("lower").unwrap_or(&user["value"]).as_f64().unwrap() > 0.0 {
				assert_eq!(alone["estimated clock:u"]["unit"], "GHz", "{alone}");
			} else {
				assert!(alone.get("estimated clock:u").is_none(), "{alone}");
			}
		}
		if pass(&["slots:u"]) || pass(&["topdown-retiring:u"]) {
			// A long call makes the breakdown's window edges a small part of what it measures.
			let long = head("unstable[8000]");
			let raw = if pass(&["slots:u"]) {
				"slots:u"
			} else {
				"topdown-retiring:u"
			};
			assert!(long.get(raw).is_some(), "{long}");
			let first = [
				"retiring",
				"bad speculation",
				"frontend bound",
				"backend bound",
				"SMT contention",
			];
			let total: f64 = first
				.iter()
				.filter_map(|share| long[format!("topdown {share}")]["value"].as_f64())
				.sum();
			// The SMT sibling's share, which a PMU a counter short leaves out, is all that may be
			// missing, and with it as much as the sibling took.
			assert!(
				first[..4]
					.iter()
					.all(|share| long.get(format!("topdown {share}")).is_some()),
				"{long}"
			);
			// AMD's sibling share, which no pass counts on a PMU a counter short.
			let smt = "de_no_dispatch_per_slot.smt_contention:u";
			let amd = host.iter().any(|line| line.contains("de_no_dispatch_per_slot"));
			let least = if amd && !pass(&[smt]) { 0.0 } else { 90.0 };
			assert!((least..=100.5).contains(&total), "{total}: {long}");
			for name in std::iter::once(raw.to_owned()).chain(first.map(|share| format!("topdown {share}"))) {
				if let Some(measure) = long.get(name) {
					let value = measure["value"].as_f64().unwrap();
					let lower = measure["lower"].as_f64().unwrap();
					let upper = measure["upper"].as_f64().unwrap();
					assert!(lower <= value && value <= upper, "{measure}");
				}
			}
		}
		// And each counter per byte, cycles among them where the host counts them.
		let sized = head("sized[2000]");
		let per_byte = sized["instructions:u/byte"]["value"].as_f64().unwrap();
		let instructions = sized["instructions:u"]["value"].as_f64().unwrap();
		assert!((per_byte * 2000.0 / instructions - 1.0).abs() < 1e-3, "{sized}");
		if let Some(cycles) = sized["cycles:u"]["value"].as_f64() {
			let per_byte = sized["cycles:u/byte"]["value"].as_f64().unwrap();
			assert!((per_byte * 2000.0 / cycles - 1.0).abs() < 1e-3, "{sized}");
		}
		// A drop to run after each call changes nothing counted: each count, of each side,
		// starts and stops around every call alike.
		let alone = head("alone")["instructions:u"]["value"].as_f64().unwrap();
		let dropped = head("dropped")["instructions:u"]["value"].as_f64().unwrap();
		assert!((dropped - alone).abs() < 16.0, "{dropped} {alone}");
		// The counters are read in user space, so a count holds none of the kernel's work to
		// start and stop them, some 18,000 instructions a call: only interrupts', a few a call.
		// A benchmark that times itself counts as one called each time does, but for the
		// reads' own fixed few dozen instructions a call.
		if let Some(kernel) = head("alone")["instructions:k"]["value"].as_f64() {
			assert!(kernel < 1000.0, "{kernel}");
			let timed = head("timed")["instructions:u"]["value"].as_f64().unwrap();
			assert!((alone - timed).abs() < 300.0, "{alone} {timed}");
		}
	} else {
		assert!(head("alone").get("instructions:u").is_none());
	}
}

/// A benchmark target spinning `work` times in `work`, which records its spins, a thousand in
/// `same`, and with `extra`, a benchmark of that name.
fn spins(work: u64, extra: &str) -> String {
	format!(
		"use std::hint::black_box;\n\
		 use swole::bench;\n\
		 fn spin(n: u64) -> u64 {{ let mut sum = 0u64; for i in 0..n {{ sum = black_box(sum.wrapping_add(i)); }} sum }}\n\
		 static SPINS: swole::Counter = swole::Counter::new(\"spins\");\n\
		 #[bench] fn work() -> u64 {{ SPINS.add({work}); spin({work}) }}\n\
		 #[bench] fn same() -> u64 {{ spin(1000) }}\n\
		 #[bench] fn {extra}() -> u64 {{ spin(1000) }}\n\
		 fn main() {{ swole::main(); }}\n"
	)
}

/// Two timer kinds, with known self-reported durations and a counter named `timer`.
fn timer_cases(wall: &str, own: &str, only: &str, millis: u64) -> String {
	format!(
		"use std::time::Duration;\n\
		 use swole::Iterations;\n\
		 static TIMER: swole::Counter = swole::Counter::new(\"timer\");\n\
		 #[bench] fn {wall}() -> u64 {{ TIMER.add(3); spin(1000) }}\n\
		 fn own(iterations: Iterations) -> Duration {{\n\
		     let mut total = Duration::ZERO;\n\
		     for _ in iterations {{ TIMER.add(7); black_box(spin(1000)); total += Duration::from_millis({millis}); }}\n\
		     total\n\
		 }}\n\
		 #[bench] fn {own}(iterations: Iterations) -> Duration {{ own(iterations) }}\n\
		 #[bench] fn own_to_own(iterations: Iterations) -> Duration {{ own(iterations) }}\n\
		 #[bench] fn {only}(iterations: Iterations) -> Duration {{ own(iterations) }}\n"
	)
}

fn git(dir: &Path, args: &[&str]) -> String {
	let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
	succeeded(&out);
	String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn pairs_a_base_commit_with_the_working_tree() {
	let dir = scratch("time-paired");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"paired\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"spin\"\nharness = false\n",
			harness.to_str().unwrap()
		),
	)
	.unwrap();
	// The runner's own lock, so the scratch workspace resolves the harness's dependencies offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/spin.rs"),
		spins(1000, "gone") + &timer_cases("wall_to_own", "own_to_wall", "own_gone", 2),
	)
	.unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	let base = git(&repo, &["rev-parse", "HEAD"]);
	let run = |args: &[&str]| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.arg("bench")
			.args(args)
			.args(["--out", "metrics.json", "--report", "report.json"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("CARGO_ENCODED_RUSTFLAGS")
			.env_remove("RUSTFLAGS")
			.output()
			.unwrap();
		succeeded(&out);
		let metrics = read(&repo.join("metrics.json"));
		let report: Value = serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
		(metrics, report, out)
	};
	let benchmark = |name: &str| format!("benches/spin.rs::{name}");
	let work = benchmark("work");
	let wall_to_own = benchmark("wall_to_own");
	std::fs::write(repo.join("selected"), format!("{work}\n{wall_to_own}\n")).unwrap();
	let selected = ["--benchmarks", "selected"];
	let (base_metrics, base_report, base_out) = run(&selected);
	// On a host that samples precise cycles, a standalone run names each benchmark's hottest
	// functions, `work`'s spin leading, inlined though it is.
	if String::from_utf8_lossy(&base_out.stderr).contains("swole: sampling each benchmark with cycles:pp") {
		let table = String::from_utf8(base_out.stdout).unwrap();
		let (_, hottest) = table
			.split_once("\nHottest functions")
			.unwrap_or_else(|| panic!("{table}"));
		let first = hottest
			.lines()
			.find(|line| line.starts_with(&format!("| {work} |")))
			.unwrap_or_else(|| panic!("{table}"));
		assert!(first.starts_with(&format!("| {work} | spin::spin |")), "{table}");
		let functions = &base_report["benchmarks"][&work]["functions"];
		assert!(functions.get("base").is_none(), "{functions}");
		assert_eq!(functions["head"]["event"], "cycles:pp", "{functions}");
		assert_eq!(
			functions["head"]["functions"][0]["function"], "spin::spin",
			"{functions}"
		);
	}
	// The working tree spins eight times as long in `work`, and trades `gone` for `new`.
	std::fs::write(
		repo.join("benches/spin.rs"),
		spins(8000, "new") + &timer_cases("own_to_wall", "wall_to_own", "own_new", 4),
	)
	.unwrap();

	let (metrics, report, out) = run(&["HEAD"]);
	assert!(report.get("base_fingerprint").is_none(), "{report}");
	assert!(report.get("base_host").is_none(), "{report}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(!table.contains("environment changed"), "{table}");
	let row = |name: &str| {
		table
			.lines()
			.find(|line| line.starts_with(&format!("| {} |", benchmark(name))))
			.unwrap_or_else(|| panic!("{table}"))
	};
	assert_eq!(report["schema_version"], 2);
	for (name, base, head) in [("wall_to_own", "wall", "own"), ("own_to_wall", "own", "wall")] {
		let cells: Vec<_> = row(name).split('|').map(str::trim).collect();
		assert!(
			!matches!(cells[2], "" | "-") && !matches!(cells[3], "" | "-"),
			"{cells:?}"
		);
		assert_eq!(&cells[4..6], &["timer changed", ""], "{cells:?}");
		assert!(cells[6..].iter().all(|cell| cell.is_empty()), "{cells:?}");
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["timers"], serde_json::json!({"base": base, "head": head}));
		assert!(
			reported.get("change").is_none() && reported.get("functions").is_none(),
			"{reported}"
		);
		for (side, timer) in [("base", base), ("head", head)] {
			let measures = &reported[side];
			assert!(measures["time"]["value"].as_f64().unwrap() > 0.0, "{measures}");
			assert_eq!(
				measures["timer"]["value"].as_f64(),
				Some(if timer == "own" { 7.0 } else { 3.0 })
			);
		}
	}
	for (name, kind) in [("work", "wall"), ("own_to_own", "own")] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["timers"], serde_json::json!({"base": kind, "head": kind}));
		assert_eq!(reported["change"]["unit"], "head/base", "{reported}");
		assert!(row(name).contains('%'), "{}", row(name));
	}
	assert_eq!(report["benchmarks"][benchmark("own_to_own")]["change"]["value"], 2.0);
	// Each paired change judged against the floor eight A/A pairs taught a cache that had none: a
	// self-timed benchmark whose pairs never strayed flags any change, as its row says.
	for name in ["work", "own_to_own"] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["change"]["verdict"], "slower", "{reported}");
		assert!(reported["change"]["cutoff"].as_f64().unwrap() >= 1.0, "{reported}");
		assert_eq!(reported["noise"]["pairs"], 8, "{reported}");
	}
	assert_eq!(report["benchmarks"][benchmark("own_to_own")]["noise"]["deviation"], 0.0);
	assert!(
		row("own_to_own").contains("(no noise observed)"),
		"{}",
		row("own_to_own")
	);
	for (name, side, state) in [("own_gone", "base", "removed"), ("own_new", "head", "added")] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["timers"], serde_json::json!({side: "own"}));
		assert!(row(name).contains(&format!("| {state} |")), "{}", row(name));
	}
	let samples = metrics["samples"].as_array().unwrap();
	assert_eq!(samples.len(), 2);
	assert_eq!(samples[0]["commit"], base);
	assert!(samples[1].get("commit").is_none());
	let before = times(&samples[0], |name| match name {
		"benches/spin.rs::own_gone" | "benches/spin.rs::own_to_own" | "benches/spin.rs::own_to_wall" => "own time",
		_ => "time",
	});
	let after = times(&samples[1], |name| match name {
		"benches/spin.rs::own_new" | "benches/spin.rs::own_to_own" | "benches/spin.rs::wall_to_own" => "own time",
		_ => "time",
	});
	let names = |times: &[(String, f64)]| times.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
	assert_eq!(
		names(&before),
		[
			"benches/spin.rs::gone",
			"benches/spin.rs::own_gone",
			"benches/spin.rs::own_to_own",
			"benches/spin.rs::own_to_wall",
			"benches/spin.rs::same",
			"benches/spin.rs::wall_to_own",
			"benches/spin.rs::work"
		]
	);
	assert_eq!(
		names(&after),
		[
			"benches/spin.rs::new",
			"benches/spin.rs::own_new",
			"benches/spin.rs::own_to_own",
			"benches/spin.rs::own_to_wall",
			"benches/spin.rs::same",
			"benches/spin.rs::wall_to_own",
			"benches/spin.rs::work"
		]
	);
	// Eight times the spins, which no load makes look like under twice.
	assert!(
		after.last().unwrap().1 > 2.0 * before.last().unwrap().1,
		"{before:?} {after:?}"
	);
	assert!(row("gone").contains("| removed |"), "{table}");
	assert!(row("new").contains("| added |"), "{table}");
	// `+NN.NN%` and how it compares with its floor, then its interval.
	let change: f64 = row("work")
		.split('|')
		.nth(4)
		.unwrap()
		.split_whitespace()
		.next()
		.unwrap()
		.trim_end_matches('%')
		.parse()
		.unwrap();
	assert!(change > 300.0, "{table}");
	// What `work` recorded pairs as its time does, each pair's ratio exact, and reaches `--out` as a
	// count a call, with its interval.
	assert!(
		table.contains(
			"| benches/spin.rs::work | spins | ~1000 (1000 to 1000) | ~8000 (8000 to 8000) | +700.00% (+700.00% to +700.00%) |\n"
		),
		"{table}"
	);
	let spins = |sample: &Value| {
		let metrics = sample["metrics"]["benches/spin.rs::work"].as_object().unwrap();
		metrics
			.iter()
			.find(|(name, _)| name.starts_with("spins ("))
			.unwrap()
			.1
			.clone()
	};
	let head = spins(&samples[1]);
	for field in ["value", "lower_value", "upper_value"] {
		assert_eq!(head[field].as_f64(), Some(8000.0), "{head}");
	}
	assert_eq!(spins(&samples[0])["value"].as_f64(), Some(1000.0));
	// The function whose spins grew eightfold leads those behind the change, even though it was inlined.
	let stderr = String::from_utf8_lossy(&out.stderr);
	if let Some((_, backend)) = stderr.split_once("swole: sampling each changed benchmark with cycles:pp by ") {
		let (measure, unit) = match backend.split_once(',').map(|(name, _)| name) {
			Some("AMD IBS op") => ("dispatch samples", "samples"),
			Some("PEBS") => ("cycles", "cycles"),
			_ => panic!("unexpected sampling backend: {backend}"),
		};
		let first = table
			.lines()
			.find(|line| line.starts_with(&format!("| {work} | {measure} |")))
			.unwrap_or_else(|| panic!("{table}"));
		assert!(first.contains("| `spin::spin` |"), "{table}");
		let functions = &report["benchmarks"][&work]["functions"];
		for side in ["base", "head"] {
			assert_eq!(functions[side]["unit"], unit, "{functions}");
		}
	}

	// Add rustflags only to the working tree. Each paired side should export the same series as it
	// did on its own, even when the other side builds with different flags.
	std::fs::create_dir(repo.join(".cargo")).unwrap();
	std::fs::write(
		repo.join(".cargo/config.toml"),
		"[build]\nrustflags = [\"--cfg\", \"audit_side\"]\n",
	)
	.unwrap();
	let (head_metrics, head_report, head_out) = run(&selected);
	assert_ne!(base_report["fingerprint"], head_report["fingerprint"]);
	let (paired, report, out) = run(&["HEAD", selected[0], selected[1]]);
	let table = String::from_utf8(out.stdout).unwrap();
	assert_eq!(report["schema_version"], 2);
	assert_eq!(report["base"], base);
	let paired_stderr = String::from_utf8_lossy(&out.stderr);
	assert_eq!(
		(&report["base_fingerprint"], &report["base_host"]),
		(&base_report["fingerprint"], &base_report["host"]),
		"standalone base stderr:\n{}\npaired stderr:\n{paired_stderr}",
		String::from_utf8_lossy(&base_out.stderr)
	);
	assert_eq!(
		(&report["fingerprint"], &report["host"]),
		(&head_report["fingerprint"], &head_report["host"]),
		"standalone head stderr:\n{}\npaired stderr:\n{paired_stderr}",
		String::from_utf8_lossy(&head_out.stderr)
	);
	assert!(
		table
			.lines()
			.any(|row| row.starts_with(&format!("| {work} |")) && row.contains(", environment changed")),
		"{table}"
	);
	assert!(
		table.lines().any(|row| row.starts_with(&format!("| {wall_to_own} |"))
			&& row.contains("| timer changed, environment changed |")),
		"{table}"
	);
	let changed = &report["benchmarks"][&wall_to_own];
	assert_eq!(changed["timers"], serde_json::json!({"base": "wall", "head": "own"}));
	assert!(changed.get("change").is_none(), "{changed}");

	let series = |sample: &Value, name: &str| {
		sample["metrics"][name]
			.as_object()
			.unwrap()
			.keys()
			.cloned()
			.collect::<BTreeSet<_>>()
	};
	let mut units = serde_json::Map::new();
	let samples = paired["samples"].as_array().unwrap();
	assert_eq!(samples.len(), 2);
	assert_eq!(samples[0]["commit"], base);
	assert!(samples[1].get("commit").is_none());
	for (sample, (alone, report, kind)) in samples.iter().zip([
		(&base_metrics, &base_report, "time"),
		(&head_metrics, &head_report, "own time"),
	]) {
		let fingerprint = report["fingerprint"].as_str().unwrap();
		let standalone = &alone["samples"][0];
		for (name, timing, counter) in [(&work, "time", "spins"), (&wall_to_own, kind, "timer")] {
			let keys = series(sample, name);
			assert_eq!(keys, series(standalone, name));
			assert!(keys.contains(&format!("{timing} ({fingerprint})")), "{keys:?}");
			assert!(keys.contains(&format!("{counter} ({fingerprint})")), "{keys:?}");
		}
		if cfg!(any(
			all(target_os = "linux", target_arch = "x86_64"),
			target_os = "macos"
		)) {
			let keys = series(sample, &work);
			for alloc in [
				"alloc_bytes",
				"alloc_count",
				"peak_live_bytes",
				"retained_bytes",
				"setup_bytes",
			] {
				assert!(
					keys.iter()
						.any(|key| key.starts_with(&format!("{alloc} ({fingerprint}+"))),
					"{keys:?}"
				);
			}
		}
		units.extend(alone["units"].as_object().unwrap().clone());
	}
	assert_eq!(paired["units"], Value::Object(units));
}

/// Self-timed benchmarks of fixed durations, which time alike in every run: three that take 2 ms
/// a call, `slow`, which takes `slow` ms, `extra`, and `flip`, by its own clock when `own_flip`
/// and the wall's otherwise.
fn shard_cases(slow: u64, extra: &str, own_flip: bool) -> String {
	let flip = if own_flip {
		"#[bench] fn flip(iterations: Iterations) -> Duration { own(iterations, 2) }"
	} else {
		"#[bench] fn flip() -> u64 { black_box(1) }"
	};
	format!(
		"use std::hint::black_box;\n\
		 use std::time::Duration;\n\
		 use swole::{{bench, Iterations}};\n\
		 fn own(iterations: Iterations, millis: u64) -> Duration {{\n\
		     let mut total = Duration::ZERO;\n\
		     for _ in iterations {{ black_box(millis); total += Duration::from_millis(millis); }}\n\
		     total\n\
		 }}\n\
		 #[bench] fn same_a(iterations: Iterations) -> Duration {{ own(iterations, 2) }}\n\
		 #[bench] fn same_b(iterations: Iterations) -> Duration {{ own(iterations, 2) }}\n\
		 #[bench] fn same_c(iterations: Iterations) -> Duration {{ own(iterations, 2) }}\n\
		 #[bench] fn slow(iterations: Iterations) -> Duration {{ own(iterations, {slow}) }}\n\
		 #[bench] fn {extra}(iterations: Iterations) -> Duration {{ own(iterations, 2) }}\n\
		 {flip}\n\
		 fn main() {{ swole::main(); }}\n"
	)
}

#[test]
fn merges_shards_into_what_one_run_of_the_suite_reports() {
	let dir = scratch("time-sharded");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"sharded\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"spin\"\nharness = false\n",
			harness.to_str().unwrap()
		),
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join("benches/spin.rs"), shard_cases(2, "gone", false)).unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	// The head doubles `slow`, trades `gone` for `new`, and times `flip` by its own clock.
	std::fs::write(repo.join("benches/spin.rs"), shard_cases(4, "new", true)).unwrap();
	// One cache, so every run keeps its A/A floors in one store, keyed as the suite is.
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.arg("bench")
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("CARGO_ENCODED_RUSTFLAGS")
			.env_remove("RUSTFLAGS")
			.output()
			.unwrap()
	};
	let swole = |args: &[&str]| {
		let out = run(args);
		succeeded(&out);
		String::from_utf8(out.stdout).unwrap()
	};
	let report = |name: &str| -> Value { serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap() };
	let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
	let whole_table = swole(&["HEAD", "--report", &path("whole.json")]);
	let whole = report("whole.json");
	let shards: Vec<String> = (1..=3).map(|i| format!("shard-{i}.json")).collect();
	for (i, shard) in shards.iter().enumerate() {
		swole(&["HEAD", "--shard", &format!("{}/3", i + 1), "--report", &path(shard)]);
	}
	// More shards than benchmarks would leave one empty, which no process fingerprints.
	let out = run(&["HEAD", "--shard", "8/8", "--report", &path("empty.json")]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains("splits 7 benchmarks into more shards than it has"),
		"{err}"
	);
	let mut merge = vec!["--merge"];
	let paths: Vec<String> = shards.iter().map(|shard| path(shard)).collect();
	// In any order.
	merge.extend(paths.iter().rev().map(String::as_str));
	let merged_report = path("merged.json");
	merge.extend(["--report", &merged_report]);
	let merged_table = swole(&merge);
	let merged = report("merged.json");

	let benchmark = |name: &str| format!("benches/spin.rs::{name}");
	let all = ["flip", "gone", "new", "same_a", "same_b", "same_c", "slow"].map(benchmark);
	let names = |report: &Value| {
		report["benchmarks"]
			.as_object()
			.unwrap()
			.keys()
			.cloned()
			.collect::<Vec<_>>()
	};
	assert_eq!(names(&whole), all);
	assert_eq!(names(&merged), all);
	let mut covered = Vec::new();
	let hash = report(&shards[0])["shard"]["suite_names_hash"].clone();
	assert!(hash.is_string(), "{hash}");
	for (i, shard) in shards.iter().enumerate() {
		let shard = report(shard);
		// Each shard judged its slice as one of the suite's five compared benchmarks.
		assert_eq!(
			shard["shard"],
			serde_json::json!({
				"index": i + 1,
				"total": 3,
				"suite_compared": 5,
				"suite_names_hash": hash,
				"cargo_args_hash": "cbf29ce484222325",
			})
		);
		assert_eq!(shard["head_tree"], merged["head_tree"]);
		// Round-robin over the sorted suite.
		let slice: Vec<String> = all.iter().skip(i).step_by(3).cloned().collect();
		assert_eq!(names(&shard), slice);
		covered.extend(slice);
	}
	covered.sort();
	assert_eq!(covered, all);
	assert!(merged.get("shard").is_none(), "{merged}");
	assert_eq!(merged["base"], whole["base"]);
	assert_eq!(merged["fingerprint"], whole["fingerprint"]);
	for name in &all {
		let (whole, merged) = (&whole["benchmarks"][name], &merged["benchmarks"][name]);
		assert!(merged.get("shard").is_none(), "{merged}");
		assert_eq!(whole["timers"], merged["timers"], "{name}");
		assert_eq!(whole.get("change"), merged.get("change"), "{name}");
	}
	for name in ["same_a", "same_b", "same_c", "slow"].map(benchmark) {
		let verdict = if name.ends_with("slow") { "slower" } else { "unchanged" };
		assert_eq!(merged["benchmarks"][&name]["change"]["verdict"], verdict, "{merged}");
		// The whole run learned eight A/A pairs under the suite's key, and each shard, keyed as one
		// of the suite's five rather than of its own slice, drew one more beside them.
		assert_eq!(whole["benchmarks"][&name]["noise"]["pairs"], 8, "{whole}");
		assert_eq!(merged["benchmarks"][&name]["noise"]["pairs"], 9, "{merged}");
	}
	for name in ["flip", "gone", "new"].map(benchmark) {
		assert!(merged["benchmarks"][&name].get("change").is_none(), "{merged}");
	}
	// The same table, but `flip`'s base, which the wall clock times as load moves it, and the likely
	// cause of a change, which live counters name.
	let rows = |table: &str| -> Vec<String> {
		table
			.split("\n\n")
			.next()
			.unwrap()
			.lines()
			.filter(|row| !row.starts_with(&format!("| {} |", benchmark("flip"))))
			.map(|row| row.split('|').take(6).collect::<Vec<_>>().join("|"))
			.collect()
	};
	assert_eq!(rows(&merged_table), rows(&whole_table), "{merged_table}");
	assert_eq!(rows(&merged_table).len(), 2 + 6, "{merged_table}");
}

/// Writes a workspace package `name` under `repo` with one harness benchmark target, `bench`.
fn package(repo: &Path, name: &str, bench: &str) {
	let dir = repo.join(name);
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	std::fs::create_dir_all(dir.join("src")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		dir.join("Cargo.toml"),
		format!(
			"[package]\nname = \"{name}\"\nedition = \"2024\"\npublish = false\n\n\
			 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n\
			 [[bench]]\nname = \"{bench}\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::write(dir.join("src/lib.rs"), "").unwrap();
	std::fs::write(dir.join("benches").join(format!("{bench}.rs")), spins(1000, "other")).unwrap();
}

#[test]
fn times_a_selection_only_one_side_has() {
	let dir = scratch("time-select");
	let repo = dir.join("repo");
	std::fs::create_dir_all(&repo).unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x");
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	// The head adds a package, which a run names before committing it.
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "b", "y");
	// The head adds `a` a feature and a target that requires it.
	let manifest = repo.join("a/Cargo.toml");
	let mut a = std::fs::read_to_string(&manifest).unwrap();
	a.push_str(
		"\n[[bench]]\nname = \"w\"\nharness = false\nrequired-features = [\"bench\"]\n\n[features]\nbench = []\n",
	);
	std::fs::write(&manifest, a).unwrap();
	std::fs::write(repo.join("a/benches/w.rs"), spins(1000, "other")).unwrap();
	let time = |cargo: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["bench", "HEAD", "--"])
			.args(cargo)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap()
	};

	let out = time(&["-p", "a", "--package=b", "--bench", "x", "--bench=y"]);
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no -p b"), "{err}");
	assert!(err.contains("HEAD has no --bench y"), "{err}");
	let stdout = String::from_utf8(out.stdout).unwrap();
	// The times' table, before what else each benchmark measured.
	let table = stdout.split("\n\n").next().unwrap();
	// Each package's three benchmarks, `b`'s only at the head.
	assert_eq!(table.lines().count(), 2 + 6, "{table}");
	for row in table.lines().skip(2) {
		assert_eq!(
			row.contains("| added |"),
			row.starts_with("| b/benches/y.rs::"),
			"{table}"
		);
	}

	// The head's package alone: the base times nothing, rather than every benchmark.
	let out = time(&["-p", "b"]);
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	assert!(
		err.contains("HEAD has nothing the cargo args select, so times none"),
		"{err}"
	);
	let stdout = String::from_utf8(out.stdout).unwrap();
	let table = stdout.split("\n\n").next().unwrap();
	assert_eq!(table.matches("| added |").count(), 3, "{table}");
	assert_eq!(table.lines().count(), 2 + 3, "{table}");

	// The head's feature and the target that requires it: the base, which has neither, times
	// nothing, rather than failing its build.
	let out = time(&["-p", "a", "--bench", "w", "--features", "bench"]);
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no feature bench"), "{err}");
	assert!(err.contains("HEAD has no --bench w"), "{err}");
	let stdout = String::from_utf8(out.stdout).unwrap();
	let table = stdout.split("\n\n").next().unwrap();
	assert_eq!(table.matches("| added |").count(), 3, "{table}");
	assert_eq!(table.lines().count(), 2 + 3, "{table}");
	// A feature neither side declares fails too.
	let out = time(&["-p", "a", "--features", "quik"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains("neither HEAD nor the working tree has feature quik"),
		"{err}"
	);
	assert!(!err.contains("building"), "{err}");

	// A selector neither side has still fails, before either side builds.
	let out = time(&["-p", "a", "-p", "c"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(err.contains("neither HEAD nor the working tree has -p c"), "{err}");
	assert!(!err.contains("building"), "{err}");
}

/// A Nix shell whose `NIX_LDFLAGS` holds only its unused `$out/lib` rpath, which swole drops for the
/// build, leaving it empty. A Cargo `[env]` that names the variable decides what each launch gets
/// back, as Cargo resolves it: a forced `""` stays empty, and an unforced `""`, which Cargo leaves
/// to the shell, gets the shell's value back. Either way `--save-builds` finds each launch as
/// Cargo's own probe does.
#[cfg(target_os = "linux")]
#[test]
fn saves_builds_whose_cargo_env_names_a_dropped_linker_variable() {
	use std::fs;

	fn copy_crate(from: &Path, to: &Path) {
		fs::create_dir_all(to).unwrap();
		for entry in fs::read_dir(from).unwrap() {
			let entry = entry.unwrap();
			let dest = to.join(entry.file_name());
			if entry.file_type().unwrap().is_dir() {
				copy_crate(&entry.path(), &dest);
			} else {
				fs::copy(entry.path(), dest).unwrap();
			}
		}
	}

	let dir = scratch("time-env-linker");
	let repo = dir.join("repo");
	let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
	for name in ["swole", "swole-macros"] {
		copy_crate(&crate_dir.join("..").join(name), &repo.join("crates").join(name));
	}
	let manifest = include_str!("../../../Cargo.toml")
		.replace("members = [\"crates/*\"]", "members = [\"crates/*\", \"consumer\"]");
	fs::write(repo.join("Cargo.toml"), manifest).unwrap();
	fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	let consumer = repo.join("consumer");
	fs::create_dir_all(consumer.join("benches")).unwrap();
	fs::write(
		consumer.join("Cargo.toml"),
		"[package]\nname = \"consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
		 [dev-dependencies]\nswole = { path = \"../crates/swole\" }\n\
		 [[bench]]\nname = \"fixture\"\nharness = false\n",
	)
	.unwrap();
	fs::write(
		consumer.join("benches/fixture.rs"),
		"#[swole::bench]\nfn spin() -> u64 {\n\t(0..100u64).map(std::hint::black_box).sum()\n}\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	succeeded(
		&Command::new("cargo")
			.args(["generate-lockfile", "--offline"])
			.current_dir(&repo)
			.output()
			.unwrap(),
	);
	git(&repo, &["init", "--quiet"]);
	let shell = format!("-rpath {}/outputs/out/lib", repo.display());
	for (name, env) in [
		("forced", "[env]\nNIX_LDFLAGS = { value = \"\", force = true }\n"),
		("unforced", "[env]\nNIX_LDFLAGS = \"\"\n"),
	] {
		fs::create_dir_all(repo.join(".cargo")).unwrap();
		fs::write(repo.join(".cargo/config.toml"), env).unwrap();
		git(&repo, &["add", "."]);
		git(
			&repo,
			&[
				"-c",
				"user.name=t",
				"-c",
				"user.email=t@t",
				"-c",
				"commit.gpgsign=false",
				"commit",
				"--quiet",
				"-m",
				name,
			],
		);
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["bench", "--save-builds"])
			.arg(dir.join(format!("builds-{name}")))
			.args(["--", "-p", "consumer", "--bench", "fixture"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env("NIX_LDFLAGS", &shell)
			.env("out", repo.join("outputs/out"))
			.output()
			.unwrap();
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!stderr.contains("unsupported launch variable"), "{name}: {stderr}");
		succeeded(&out);
	}
}

#[test]
fn refuses_to_save_builds_with_a_feature_selected_external_path_dependency() {
	use std::fs;

	let dir = scratch("time-external-build-dep");
	let external = dir.join("external");
	fs::create_dir_all(external.join("src")).unwrap();
	fs::write(
		external.join("Cargo.toml"),
		"[package]\nname = \"external\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
	)
	.unwrap();
	fs::write(external.join("src/lib.rs"), "").unwrap();
	let repo = dir.join("repo");
	fs::create_dir_all(repo.join("benches")).unwrap();
	fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
			 [features]\nextra = [\"dep:external\"]\n\
			 [dependencies]\nexternal = {{ path = {:?}, optional = true }}\n\
			 [[bench]]\nname = \"fixture\"\nharness = false\n[workspace]\n",
			external
		),
	)
	.unwrap();
	fs::write(repo.join("benches/fixture.rs"), "fn main() {}\n").unwrap();
	succeeded(
		&Command::new("cargo")
			.args(["generate-lockfile", "--offline"])
			.current_dir(&repo)
			.output()
			.unwrap(),
	);
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	let artifact = dir.join("builds");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["bench", "--save-builds"])
		.arg(&artifact)
		.args(["--", "--features", "extra"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", dir.join("cache"))
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{stderr}");
	assert!(
		stderr.contains("path dependency") && stderr.contains("is outside the checkout"),
		"{stderr}"
	);
	assert!(!artifact.exists());
}

#[test]
fn reuses_a_clean_commits_linked_benchmarks_with_its_package_fixtures() {
	use std::fs;

	fn copy_crate(from: &Path, to: &Path) {
		fs::create_dir_all(to).unwrap();
		for entry in fs::read_dir(from).unwrap() {
			let entry = entry.unwrap();
			let dest = to.join(entry.file_name());
			if entry.file_type().unwrap().is_dir() {
				copy_crate(&entry.path(), &dest);
			} else {
				fs::copy(entry.path(), dest).unwrap();
			}
		}
	}

	let dir = scratch("time-reuse-builds");
	let repo = dir.join("repo");
	let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
	for name in ["swole", "swole-macros"] {
		copy_crate(&crate_dir.join("..").join(name), &repo.join("crates").join(name));
	}
	let manifest = include_str!("../../../Cargo.toml")
		.replace("members = [\"crates/*\"]", "members = [\"crates/*\", \"consumer\"]");
	fs::write(repo.join("Cargo.toml"), manifest).unwrap();
	fs::write(
		repo.join(".gitignore"),
		"/target\n/.cargo/local.toml\n/.cargo/config.toml\n",
	)
	.unwrap();
	let consumer = repo.join("consumer");
	fs::create_dir_all(consumer.join("benches")).unwrap();
	fs::write(
		consumer.join("Cargo.toml"),
		"[package]\nname = \"consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
		 [dev-dependencies]\nswole = { path = \"../crates/swole\" }\nnative-fixture = { path = \"../crates/native-fixture\" }\n\
		 [[bench]]\nname = \"fixture\"\nharness = false\n",
	)
	.unwrap();
	fs::write(consumer.join("fixture"), "2").unwrap();
	let native = dir.join("native");
	fs::create_dir(&native).unwrap();
	std::os::unix::fs::symlink(&native, repo.join("workspace-native")).unwrap();
	let archive = native.join("libfixture.a");
	fs::write(&archive, b"!<arch>\n").unwrap();
	let missing = dir.join("optional-native");
	let pc_dir = dir.join("pkgconfig");
	fs::create_dir(&pc_dir).unwrap();
	let pc = pc_dir.join("fixture.pc");
	let metadata = format!("libdir={}\n", native.display());
	fs::write(&pc, &metadata).unwrap();
	let internal_pc = dir.join("internal-pkgconfig");
	fs::create_dir(&internal_pc).unwrap();
	fs::write(internal_pc.join("fixture.pc"), &metadata).unwrap();
	let vendor = dir.join("vendor");
	for release in ["v1", "v2"] {
		fs::create_dir_all(vendor.join(release).join("sysroot")).unwrap();
		fs::create_dir(vendor.join(release).join("pkgconfig")).unwrap();
		fs::write(vendor.join(release).join("pkgconfig/fixture.pc"), &metadata).unwrap();
		fs::write(vendor.join(release).join("sysroot/fixture.h"), release).unwrap();
	}
	std::os::unix::fs::symlink("v1", vendor.join("current")).unwrap();
	let extra_pc = vendor.join("current/sysroot/../pkgconfig");
	let pkg_config = dir.join("fixture-pkg-config");
	common::script(
		&pkg_config,
		r#"#!/bin/sh
case $1 in
--version) echo 1.0;;
--variable=pc_path) echo '';;
--variable=libdir)
    IFS=:
    for dir in $PKG_CONFIG_PATH; do
        if [ -f "$dir/fixture.pc" ]; then
            exec sed -n 's/^libdir=//p' "$dir/fixture.pc"
        fi
    done
    exit 1;;
*) exit 1;;
esac
"#,
	);
	let dependency = repo.join("crates/native-fixture");
	fs::create_dir_all(dependency.join("src")).unwrap();
	fs::create_dir(dependency.join("metadata-files")).unwrap();
	fs::write(dependency.join("metadata-files/relative.pc"), "Name: relative\n").unwrap();
	std::os::unix::fs::symlink("metadata-files", dependency.join("metadata")).unwrap();
	fs::write(
		dependency.join("Cargo.toml"),
		"[package]\nname = \"native-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
	)
	.unwrap();
	fs::write(dependency.join("src/lib.rs"), "").unwrap();
	fs::write(
		dependency.join("build.rs"),
		r#"fn main() {
    println!("cargo:rerun-if-env-changed=NATIVE_FIXTURE_OPTIONAL");
    println!("cargo:rerun-if-env-changed=NATIVE_FIXTURE_INTERNAL_PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=NATIVE_FIXTURE_DECLARED_PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let search = if let Some(path) = std::env::var_os("NATIVE_FIXTURE_INTERNAL_PKG_CONFIG") {
        // An internal override can choose different metadata without changing the inherited environment.
        path
    } else {
        let paths = std::env::var_os("PKG_CONFIG_PATH").unwrap();
        for path in std::env::split_paths(&paths) {
            assert!(path.is_dir(), "{} must resolve from the build script's package", path.display());
            println!("cargo:rerun-if-changed={}", path.canonicalize().unwrap().display());
        }
        let extra = std::path::PathBuf::from(std::env::var_os("NATIVE_FIXTURE_DECLARED_PKG_CONFIG").unwrap());
        println!("cargo:rerun-if-changed={}", extra.display());
        std::env::join_paths(std::iter::once(extra).chain(std::env::split_paths(&paths))).unwrap()
    };
    let out = std::process::Command::new(std::env::var_os("PKG_CONFIG").unwrap())
        .env("PKG_CONFIG_PATH", search).args(["--variable=libdir", "fixture"]).output().unwrap();
    assert!(out.status.success());
    let dir = std::str::from_utf8(&out.stdout).unwrap().trim();
    println!("cargo:rustc-link-search=native={}", std::env::var("NATIVE_FIXTURE_OPTIONAL").unwrap());
    println!("cargo:rustc-link-search=native=workspace-native");
    println!("cargo:rustc-link-search=native={dir}");
}
"#,
	)
	.unwrap();
	fs::write(
		consumer.join("benches/fixture.rs"),
		r#"
use std::time::Duration;
static FIXTURE: swole::Counter = swole::Counter::new("fixture");
#[swole::bench]
fn fixture(iterations: swole::Iterations) -> Duration {
    let path = std::path::Path::new("fixture");
    assert_eq!(path.canonicalize().unwrap(), std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(path).canonicalize().unwrap());
    let value: u64 = std::fs::read_to_string(path).unwrap().parse().unwrap();
    let mut time = Duration::ZERO;
    for _ in iterations {
        FIXTURE.add(value);
        time += Duration::from_millis(value);
    }
    time
}
fn main() { swole::main(); }
"#,
	).unwrap();
	succeeded(
		&Command::new("cargo")
			.args(["generate-lockfile", "--offline"])
			.current_dir(&repo)
			.output()
			.unwrap(),
	);
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	let base = git(&repo, &["rev-parse", "HEAD"]);
	let artifact = dir.join("builds");
	let unverified = dir.join("unverified-builds");
	let report = artifact.join("report.json");
	let tunables = "glibc.malloc.trim_threshold=131072";
	let config = format!("env.GLIBC_TUNABLES={tunables:?}");
	let artifact_path = artifact.to_str().unwrap();
	let search = std::env::join_paths([Path::new("metadata"), &pc_dir]).unwrap();
	let command = |cwd: &Path, args: &[&str], selectors: &[&str], flags: &str, output: &Path| {
		let swole = env!("CARGO_BIN_EXE_swole");
		let mut command = if cfg!(target_os = "macos") && args == ["--save-builds", artifact_path] {
			// Exercise an artifact destination that allows file creation but denies hard links.
			let path = serde_json::to_string(&dir.canonicalize().unwrap().join("builds")).unwrap();
			let profile = format!("(version 1) (allow default) (deny file-link (subpath {path}))");
			let mut command = Command::new("/usr/bin/sandbox-exec");
			command.args(["-p", &profile, "/usr/bin/env"]);
			// Apple platform binaries strip dyld variables from their environment on exec.
			for name in ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"] {
				if let Ok(value) = std::env::var(name) {
					command.arg(format!("{name}={value}"));
				}
			}
			command.arg(swole);
			command
		} else {
			Command::new(swole)
		};
		command
			.arg("bench")
			.args(args)
			.arg("--report")
			.arg(output)
			.arg("--")
			.args(selectors)
			.current_dir(cwd)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env("CARGO_PKG_FIXTURE_PRIVATE", "external-env-value")
			.env("NATIVE_FIXTURE_OPTIONAL", &missing)
			.env("NATIVE_FIXTURE_DECLARED_PKG_CONFIG", &extra_pc)
			.env("PKG_CONFIG", &pkg_config)
			.env("PKG_CONFIG_PATH", &search)
			.env_remove("NATIVE_FIXTURE_INTERNAL_PKG_CONFIG")
			.env_remove("CARGO_ENCODED_RUSTFLAGS")
			.env("RUSTFLAGS", flags);
		if cfg!(target_os = "linux") {
			command.args(["--config", &config]).env("GLIBC_TUNABLES", tunables);
		}
		command
	};
	let run_at = |cwd: &Path, args: &[&str], selectors: &[&str], flags: &str| {
		command(cwd, args, selectors, flags, &report).output().unwrap()
	};
	let run_unverified = |args: &[&str]| {
		command(&repo, args, &["-p", "consumer", "--bench", "fixture"], "", &report)
			.env("NATIVE_FIXTURE_INTERNAL_PKG_CONFIG", &internal_pc)
			.output()
			.unwrap()
	};
	let run = |args: &[&str], selectors: &[&str], flags: &str| run_at(&repo, args, selectors, flags);
	let save = ["--save-builds", artifact_path];
	let selectors = ["-p", "consumer", "--bench", "fixture"];
	// Even an ignored config at the invocation directory must stay out of the export.
	fs::create_dir(repo.join(".cargo")).unwrap();
	fs::write(
		repo.join(".cargo/config.toml"),
		"[target.'cfg(all())']\nrunner = ['ignored-runner']\n",
	)
	.unwrap();
	succeeded(&run(&save, &["--locked", "-p", "consumer", "--bench=fixture"], ""));
	fs::remove_file(repo.join(".cargo/config.toml")).unwrap();
	let exists = run(&save, &selectors, "");
	let stderr = String::from_utf8_lossy(&exists.stderr);
	assert!(
		!exists.status.success() && stderr.contains("already exists"),
		"{stderr}"
	);
	assert!(!stderr.contains("building benchmarks in"), "{stderr}");
	fs::remove_file(&report).unwrap();
	let bad_destination = dir.join("missing-parent/builds");
	let failed_export = run(&["--save-builds", bad_destination.to_str().unwrap()], &selectors, "");
	let stderr = String::from_utf8_lossy(&failed_export.stderr);
	assert!(
		!failed_export.status.success() && stderr.contains("cannot create build artifact directory"),
		"{stderr}"
	);
	assert!(String::from_utf8_lossy(&failed_export.stdout).contains("consumer/benches/fixture.rs::fixture"));
	assert!(
		report.is_file(),
		"the finished run's report must survive an export error"
	);
	let collision = dir.join("manifest-collision");
	let report_at_manifest = collision.join("manifest.json");
	let out = command(
		&repo,
		&["--save-builds", collision.to_str().unwrap()],
		&selectors,
		"",
		&report_at_manifest,
	)
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && stderr.contains(&format!("cannot create {}", report_at_manifest.display())),
		"{stderr}"
	);
	let data: Value = serde_json::from_slice(&fs::read(&report_at_manifest).unwrap()).unwrap();
	assert!(
		data["benchmarks"]["consumer/benches/fixture.rs::fixture"].is_object(),
		"{data}"
	);
	assert_eq!(fs::read_dir(collision).unwrap().count(), 1);

	let save_unverified = run_unverified(&["--save-builds", unverified.to_str().unwrap()]);
	succeeded(&save_unverified);
	let manifest_path = artifact.join("manifest.json");
	let original = fs::read(&manifest_path).unwrap();
	assert!(!String::from_utf8_lossy(&original).contains("external-env-value"));
	let manifest: Value = serde_json::from_slice(&original).unwrap();
	assert_eq!(manifest["commit"], base);
	let directories = &manifest["pkg_config"]["verified"][0]["directories"];
	let relative = &directories["crates/native-fixture/metadata"];
	assert_eq!(relative["resolved"], "crates/native-fixture/metadata-files");
	assert!(relative["files"]["relative.pc"].is_string());
	assert_eq!(
		directories[extra_pc.to_str().unwrap()]["resolved"],
		vendor.join("v1/pkgconfig").canonicalize().unwrap().to_str().unwrap()
	);
	assert!(manifest["native_archives"]["workspace-native"]["libfixture.a"].is_string());
	let exe = artifact.join(manifest["executables"][0]["path"].as_str().unwrap());

	fs::write(repo.join("untracked"), "dirty").unwrap();
	let dirty = run(&save, &selectors, "");
	assert!(!dirty.status.success());
	assert!(String::from_utf8_lossy(&dirty.stderr).contains("requires a clean working tree at HEAD"));
	fs::remove_file(repo.join("untracked")).unwrap();
	fs::write(consumer.join("fixture"), "4").unwrap();

	let reuse = [base.as_str(), "--base-builds", artifact_path];
	#[cfg(unix)]
	{
		// GitHub Actions downloads recorded executables without their original mode.
		fs::set_permissions(
			&exe,
			<std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o644),
		)
		.unwrap();
	}
	let used = command(&repo, &reuse, &selectors, "", &report)
		.env("NIX_BUILD_TOP", &dir)
		.output()
		.unwrap();
	succeeded(&used);
	let stderr = String::from_utf8_lossy(&used.stderr);
	assert!(stderr.contains("reusing linked benchmarks"), "{stderr}");
	assert_eq!(stderr.matches("building benchmarks in").count(), 1, "{stderr}");
	let data: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
	let paired = &data["benchmarks"]["consumer/benches/fixture.rs::fixture"];
	assert_eq!(paired["base"]["fixture"]["value"], 2.0, "{data}");
	assert_eq!(paired["head"]["fixture"]["value"], 4.0, "{data}");
	assert_eq!(paired["change"]["value"], 2.0, "{data}");
	if cfg!(target_os = "linux") {
		let changed = command(&repo, &reuse, &selectors, "", &report)
			.env_remove("GLIBC_TUNABLES")
			.output()
			.unwrap();
		let stderr = String::from_utf8_lossy(&changed.stderr);
		assert!(!changed.status.success(), "{stderr}");
		assert!(
			stderr.contains("skipping saved base builds") && stderr.contains("GLIBC_TUNABLES"),
			"{stderr}"
		);
	}

	// Keep the original library directory intact while internally selected metadata changes.
	fs::write(
		internal_pc.join("fixture.pc"),
		format!("libdir={}\n", missing.display()),
	)
	.unwrap();
	let skipped = run_unverified(&[base.as_str(), "--base-builds", unverified.to_str().unwrap()]);
	succeeded(&skipped);
	let stderr = String::from_utf8_lossy(&skipped.stderr);
	assert!(
		stderr.contains("skipping saved base builds") && stderr.contains("cannot verify pkg-config library discovery"),
		"{stderr}"
	);
	assert_eq!(stderr.matches("building benchmarks in").count(), 2, "{stderr}");

	let fallback = |reason: &str, selectors: &[&str], flags: &str| {
		let out = run(&reuse, selectors, flags);
		succeeded(&out);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(
			stderr.contains("skipping saved base builds") && stderr.contains(reason),
			"{stderr}"
		);
		assert_eq!(stderr.matches("building benchmarks in").count(), 2, "{stderr}");
	};
	let subdir = run_at(&consumer, &reuse, &selectors, "");
	succeeded(&subdir);
	let stderr = String::from_utf8_lossy(&subdir.stderr);
	assert!(stderr.contains("invocation directory differs"), "{stderr}");
	fs::write(&archive, b"changed archive").unwrap();
	fallback("native archives", &selectors, "");
	fs::write(&archive, b"!<arch>\n").unwrap();
	fs::create_dir(&missing).unwrap();
	fallback("native archives", &selectors, "");
	fs::remove_dir(&missing).unwrap();
	fs::write(&pc, "libdir=/new/version\n").unwrap();
	fallback(
		"pkg-config's library metadata or search directories differ",
		&selectors,
		"",
	);
	fs::write(&pc, &metadata).unwrap();
	// Both releases publish identical metadata, but the selected headers differ.
	fs::remove_file(vendor.join("current")).unwrap();
	std::os::unix::fs::symlink("v2", vendor.join("current")).unwrap();
	fallback(
		"pkg-config's library metadata or search directories differ",
		&selectors,
		"",
	);
	fs::remove_file(vendor.join("current")).unwrap();
	std::os::unix::fs::symlink("v1", vendor.join("current")).unwrap();
	for (field, value, reason) in [
		("commit", serde_json::json!("deadbeef"), "manifest commit"),
		("harness", serde_json::json!("0.0.0"), "harness version"),
	] {
		let mut changed = manifest.clone();
		changed[field] = value;
		fs::write(&manifest_path, serde_json::to_vec(&changed).unwrap()).unwrap();
		fallback(reason, &selectors, "");
	}
	let mut changed = manifest.clone();
	changed["build"]["resolved target CPU/features"] = serde_json::json!({});
	fs::write(&manifest_path, serde_json::to_vec(&changed).unwrap()).unwrap();
	fallback("resolved target CPU/features differs", &selectors, "");
	fs::write(&manifest_path, &original).unwrap();
	fallback("Cargo selectors differs", &["-p", "consumer"], "");
	fallback("rustflags differs", &selectors, "--cfg artifact_mismatch");

	fs::write(&exe, "tampered").unwrap();
	fallback("executable digest differs", &selectors, "");
	#[cfg(unix)]
	{
		// This target still lists successfully but exits on the first timing request.
		let name = manifest["executables"][0]["names"][0].as_str().unwrap();
		fs::write(&exe, format!("#!/bin/sh\nif [ -n \"$SWOLE_LIST\" ]; then\nprintf '%s\\n' 'swole version {}' 'swole ran {name}'\nelse\necho 'swole: incompatible' >&2\nexit 23\nfi\n", env!("CARGO_PKG_VERSION"))).unwrap();
		let digest = git(&repo, &["hash-object", "--no-filters", "--", exe.to_str().unwrap()]);
		let mut changed = manifest.clone();
		changed["executables"][0]["digest"] = serde_json::json!(digest);
		fs::write(&manifest_path, serde_json::to_vec(&changed).unwrap()).unwrap();
		let out = run(&reuse, &selectors, "");
		succeeded(&out);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(
			stderr.contains("skipping saved base builds") && stderr.contains("incompatible"),
			"{stderr}"
		);
	}
	fs::remove_file(&manifest_path).unwrap();
	fallback("cannot read", &selectors, "");
}
