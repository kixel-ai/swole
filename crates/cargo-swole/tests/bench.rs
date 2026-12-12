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
