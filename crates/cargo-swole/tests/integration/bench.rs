//! swole's wall-clock times end to end: the harness's fixture timed alone, and a scratch
//! repository's benchmarks paired with its base commit's. Times move with the host's load, so
//! these check what a time is, and only a difference far past any load's.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use crate::common;
use common::{THREADED, scratch};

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
			"spins" | "timer" => assert_eq!(unit, "count", "{series}"),
			"delay" => assert_eq!(unit, "ns", "{series}"),
			"payload" => assert_eq!(unit, "bytes", "{series}"),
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
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	command
		.arg("bench")
		.args(args)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		// The target directory the count tests build the fixture in, apart from this test's own.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))
		.output()
		.unwrap()
}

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
			"fields[64]",
			"generic[4000]",
			"handed",
			"inner::nested[a]",
			"inner::nested[bc]",
			"logged",
			"parsed",
			"prepared[1000]",
			"seeded[1]",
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
	// Neither million-spin step belongs to the thousand-spin call.
	assert!(time("prepared[1000]") < time("unstable[8000]"), "{times:?}");
	let stdout = String::from_utf8(out.stdout).unwrap();
	// The fingerprint leads stdout on the table's own stream, as a paragraph of its own.
	let (fingerprint, table) = stdout.split_once("\n\n").unwrap();
	assert!(
		fingerprint.starts_with(&format!("fingerprint: {}-", std::env::consts::ARCH)),
		"{stdout}"
	);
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
		assert!(row(name).get("timers").is_none(), "{name}");
		assert_eq!(
			row(name)["windows"]["head"]["window"] == "own",
			*name == "timed",
			"{name}"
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
	for name in ["stepped", "prepared[1000]", "timed"] {
		assert!(head(name)["CPUs busy"].is_null(), "{name}: {}", head(name));
	}
	// A benchmark that sleeps through its calls waits off the CPU, and one that spins does not.
	let busy = |name: &str| head(name)["CPUs busy"]["value"].as_f64().unwrap();
	assert!(busy("slept") < 0.5, "{}", busy("slept"));
	assert!(busy("unstable[8000]") > busy("slept"), "{}", busy("unstable[8000]"));
	// A standalone run flags the wait.
	let findings = row("slept")["findings"]
		.as_array()
		.unwrap_or_else(|| panic!("{}", row("slept")))
		.clone();
	assert!(
		findings.iter().any(|finding| finding["kind"] == "off-cpu"),
		"{findings:?}"
	);
	assert!(table.contains("\nFindings to investigate"), "{table}");
	assert_eq!(report["schema_version"], 6);
	assert!(report["clock_resolution_ns"].as_f64().unwrap() > 0.0, "{report}");
	assert_eq!(
		row("alone")["windows"],
		serde_json::json!({"head": {"window": "sample"}})
	);
	assert_eq!(
		row("borrowed")["windows"],
		serde_json::json!({"head": {"window": "sample"}})
	);
	assert_eq!(
		row("dropped")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["output_drop"]}})
	);
	// An output that borrows from the input still says whether it needs dropping.
	assert_eq!(
		row("parsed")["windows"],
		serde_json::json!({"head": {"window": "sample"}})
	);
	assert_eq!(
		row("fields[64]")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["output_drop"]}})
	);
	assert_eq!(
		row("logged")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["before", "after"]}})
	);
	// Each drop's million spins, a thousand times the call's, are outside its clock.
	assert!(time("fields[64]") < 100.0 * time("alone"), "{times:?}");
	assert_eq!(
		row("generic[4000]")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["setup"]}})
	);
	assert_eq!(
		row("stepped")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["before", "after"]}})
	);
	assert_eq!(row("timed")["windows"], serde_json::json!({"head": {"window": "own"}}));
	assert_eq!(
		row("prepared[1000]")["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["each"]}})
	);
	// What the host let the run do, each check bench depends on, and the hint naming any it lacked.
	let capabilities = &report["capabilities"];
	assert_eq!(capabilities["schema_version"], 4, "{capabilities}");
	let names: Vec<&str> = capabilities["checks"]
		.as_array()
		.unwrap()
		.iter()
		.map(|check| check["name"].as_str().unwrap())
		.collect();
	assert_eq!(names, ["bench_counters"], "{capabilities}");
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
		for name in THREADED {
			assert_eq!(head(name)["alloc_bytes"]["sampled"], true, "{name}");
		}
	}
	let host: Vec<&str> = report["host"]
		.as_array()
		.unwrap()
		.iter()
		.map(|line| line.as_str().unwrap())
		.collect();
	// Thread tracking covers the timing pass even on hosts with no counters. The two
	// spawned cases join their workers before the end of every call.
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	{
		assert_eq!(row("alone")["threaded"], false);
		for name in THREADED {
			assert_eq!(row(name)["threaded"], true, "{name}: {}", row(name));
			assert!(stderr.contains(&format!("{file}{name} runs other threads")), "{stderr}");
		}
	}
	// The events the host counts, as the probe lists them.
	let counted: Vec<&str> = host
		.iter()
		.find_map(|line| line.strip_prefix("perf: "))
		.filter(|events| !events.starts_with("none"))
		.map_or(Vec::new(), |events| events.split(' ').collect());
	if !counted.is_empty() {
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
		}
		for name in ["handed", "spawned[100000]"] {
			let instructions = head(name)["instructions:u"]["value"].as_f64().unwrap();
			assert!(instructions > 400_000.0, "{name}: {instructions}");
		}
		assert!(table.contains(&format!(
			"\nOther threads ran beside {}, so bench counted every thread",
			THREADED.map(|name| format!("{file}{name}")).join(", ")
		)));
		// A call of `alone` spins a thousand times, some four thousand instructions, as `sim`
		// counts it, and as many calls of a counter pass share them.
		let instructions = head("alone")["instructions:u"]["value"].as_f64().unwrap();
		assert!((3600.0..4400.0).contains(&instructions), "{instructions}");
		let unstable = head("unstable[8000]")["instructions:u"]["value"].as_f64().unwrap();
		// The profiling bracket used by inspect --native must leave out both long steps.
		assert!(head("prepared[1000]")["instructions:u"]["value"].as_f64().unwrap() < unstable);
		assert!(
			(7.5..8.5).contains(&(unstable / instructions)),
			"{unstable} {instructions}"
		);
		assert!(head("alone")["IPC:u"]["value"].as_f64().unwrap() > 0.0);
		// What derives from the counters: misses a thousand instructions where the PMU counts them.
		let alone = head("alone");
		if counted.contains(&"branch-misses:u") {
			assert_eq!(alone["branch MPKI:u"]["unit"], "MPKI", "{alone}");
			assert!(
				alone["branch miss rate:u"]["value"].as_f64().unwrap() < 100.0,
				"{alone}"
			);
		}
		if counted.contains(&"cache-misses:u") {
			assert_eq!(alone["cache MPKI:u"]["unit"], "MPKI", "{alone}");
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
		// A drop to run after each call has the counters start and stop around each call, as its
		// clock does, which adds the few dozen user-space instructions either side of the system
		// calls that do, some 24 a call; the kernel's own work in them, user space alone never counts.
		let alone = head("alone")["instructions:u"]["value"].as_f64().unwrap();
		let dropped = head("dropped")["instructions:u"]["value"].as_f64().unwrap();
		assert!((0.0..64.0).contains(&(dropped - alone)), "{dropped} {alone}");
		// A benchmark that times itself counts as one called each time does, but for its own
		// clock's reads, spread over its iterations.
		let timed = head("timed")["instructions:u"]["value"].as_f64().unwrap();
		assert!((alone - timed).abs() < 300.0, "{alone} {timed}");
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
		 static DELAY: swole::Peak = swole::Peak::new(\"delay\").in_ns();\n\
		 static PAYLOAD: swole::Counter = swole::Counter::new(\"payload\").in_bytes();\n\
		 #[bench] fn work() -> u64 {{ SPINS.add({work}); DELAY.record({work}); DELAY.record(2); PAYLOAD.add(24); spin({work}) }}\n\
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
		 #[bench(self_timed)] fn {own}(iterations: Iterations) -> Duration {{ own(iterations) }}\n\
		 #[bench(self_timed)] fn own_to_own(iterations: Iterations) -> Duration {{ own(iterations) }}\n\
		 #[bench(self_timed)] fn {only}(iterations: Iterations) -> Duration {{ own(iterations) }}\n"
	)
}

fn git(dir: &Path, args: &[&str]) -> String {
	let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
	succeeded(&out);
	String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn paired_repo(dir: &common::Scratch, source: &str) -> std::path::PathBuf {
	let package = dir.name();
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"{package}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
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
	std::fs::write(repo.join("benches/spin.rs"), source).unwrap();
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
	repo
}

#[test]
fn checks_counter_declarations_before_output() {
	let dir = scratch("counter-declarations");
	// Each job runs in its own process, so the harness never sees both statics.
	let source = r#"
		use swole::{Counter, Peak, bench};
		static TOTAL: Counter = Counter::new("frames");
		static HIGH: Peak = Peak::new("frames");
		static DATA: Counter = Counter::new("frames").in_bytes();

		#[bench] fn total() { TOTAL.add(3); }
		#[bench] fn high() { HIGH.record(2); }
		#[bench] fn data() { DATA.add(4); }
		fn main() { swole::main(); }
	"#;
	let repo = paired_repo(&dir, source);
	let run = |args: &[&str]| {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		common::clean_cargo_env(&mut command);
		command
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap()
	};
	let fails = |args: &[&str], message: &str| {
		let out = run(args);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(message), "{args:?}: {err}");
		assert!(out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
		assert!(!repo.join("metrics.json").exists() && !repo.join("report.json").exists());
	};
	let modes = [
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		"sim",
		"bench",
	];
	for mode in modes {
		fails(
			&[
				mode,
				"--filter",
				"::total",
				"--filter",
				"::high",
				"--report",
				"report.json",
				"--out",
				"metrics.json",
			],
			"frames differs between benches/spin.rs::high (max count) and benches/spin.rs::total (sum count)",
		);
		fails(
			&[mode, "--filter", "::total", "--filter", "::data"],
			"frames differs between benches/spin.rs::data (sum bytes) and benches/spin.rs::total (sum count)",
		);
		fails(&[mode, "HEAD", "--json"], "frames differs between");
	}

	// Rename the two conflicting metrics. The remaining matched declaration is unchanged.
	let fixed = source
		.replace("Peak::new(\"frames\")", "Peak::new(\"largest\")")
		.replace(
			"Counter::new(\"frames\").in_bytes()",
			"Counter::new(\"payload\").in_bytes()",
		);
	std::fs::write(repo.join("benches/spin.rs"), fixed).unwrap();
	for mode in modes {
		let out = run(&[mode, "HEAD", "--json"]);
		succeeded(&out);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(
			err.contains("swole: warning: base commit has conflicting counter declarations"),
			"{err}"
		);
		let _: Value = serde_json::from_slice(&out.stdout).unwrap();
	}
	// The base still can't be written into a single series.
	fails(
		&[
			"bench",
			"HEAD",
			"--filter",
			"::total",
			"--filter",
			"::high",
			"--out",
			"metrics.json",
		],
		"has two aggregations",
	);

	// Changing the meaning of a matched metric remains an error even with a consistent head.
	let changed = source
		.replace("HIGH.record(2)", "TOTAL.add(2)")
		.replace("DATA.add(4)", "TOTAL.add(4)");
	std::fs::write(repo.join("benches/spin.rs"), changed).unwrap();
	for mode in modes {
		fails(
			&[mode, "HEAD", "--filter", "::high"],
			"high: frames changed aggregation",
		);
		fails(&[mode, "HEAD", "--filter", "::data"], "data: frames changed unit");
	}
}

#[test]
fn distinguishes_process_layout_from_a_repeatable_change() {
	// Model #434 with identical sources and a stable time within each process. Start the
	// sides eight launches apart on the same cycle. Four processes a side (even after four
	// more for CPU selection) observe only one layout each, however many samples they take.
	let dir = scratch("time-layout");
	let repo = paired_repo(
		&dir,
		r#"
		use std::time::Duration;
		use swole::{Iterations, bench};

		fn layout() -> u64 {
			let launches = std::fs::OpenOptions::new().write(true).create(true).truncate(false)
				.open("launches").unwrap();
			let n = launches.metadata().unwrap().len();
			launches.set_len(n + 1).unwrap();
			if n % 16 < 8 { 1000 } else { 1158 }
		}
		#[bench(setup = layout, self_timed)]
		fn aa(micros: &mut u64, iterations: Iterations) -> Duration {
			Duration::from_micros(*micros * iterations.count() as u64)
		}

		#[bench(self_timed)]
		fn control(iterations: Iterations) -> Duration {
			let micros = if std::path::Path::new("slower").exists() { 1030 } else { 1000 };
			Duration::from_micros(micros * iterations.count() as u64)
		}
		fn main() { swole::main(); }
	"#,
	);
	std::fs::write(repo.join("launches"), [0; 8]).unwrap();
	std::fs::write(repo.join("slower"), []).unwrap();
	let mut command = common::fixture();
	command
		.args(["bench", "HEAD", "--report", "report.json"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", dir.join("cache"));
	let out = common::non_timing(command);
	succeeded(&out);
	let report: Value = serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
	let aa = &report["benchmarks"]["benches/spin.rs::aa"];
	let change = &aa["change"];
	assert_eq!(change["verdict"], "inconclusive", "{aa}");
	assert!(
		change["lower"].as_f64().unwrap() < 1.0 && change["upper"].as_f64().unwrap() > 1.0,
		"{aa}"
	);
	// A real change in a runtime input can move even byte-identical executables.
	let control = &report["benchmarks"]["benches/spin.rs::control"];
	assert_eq!(control["change"]["verdict"], "slower", "{control}");
	assert_eq!(control["change"]["value"], 1.03);
	for side in ["base", "head"] {
		let digest = &aa["executable_blake3"][side];
		assert_eq!(digest.as_str().unwrap().len(), 64);
		assert_eq!(*digest, control["executable_blake3"][side]);
	}
}

#[test]
fn heavy_setup_pairs_reach_a_second_checkpoint() {
	let dir = scratch("time-heavy-setup");
	let repo = paired_repo(
		&dir,
		r#"
		use std::time::Duration;
		use swole::{Iterations, bench};

		fn setup() -> u64 {
			// Twenty fresh setups consume the full 3 s budget at ten pairs. Only the
			// working tree has this file. One unusually fast launch masks its slowdown
			// at ten pairs, whether CPU selection took one or two launches up front.
			std::thread::sleep(Duration::from_millis(150));
			if !std::path::Path::new("launches").exists() {
				return 1000;
			}
			let file = std::fs::OpenOptions::new().write(true).open("launches").unwrap();
			let n = file.metadata().unwrap().len();
			file.set_len(n + 1).unwrap();
			if n == 5 { 950 } else { 1100 }
		}

		#[bench(setup = setup, self_timed)]
		fn heavy(micros: &u64, iterations: Iterations) -> Duration {
			Duration::from_micros(*micros * iterations.count() as u64)
		}
		fn main() { swole::main(); }
	"#,
	);
	std::fs::write(repo.join("launches"), []).unwrap();
	let mut command = common::fixture();
	command
		.args(["bench", "HEAD", "--json"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", dir.join("cache"));
	let out = common::non_timing(command);
	succeeded(&out);
	let report: Value = serde_json::from_slice(&out.stdout).unwrap();
	let change = &report["benchmarks"]["benches/spin.rs::heavy"]["change"];
	assert_eq!(change["verdict"], "slower", "{change}");
	assert_eq!(change["lower"], 1.1, "{change}");
	assert!(std::fs::metadata(repo.join("launches")).unwrap().len() >= 20);
}

#[test]
fn pairs_a_base_commit_with_the_working_tree() {
	let dir = scratch("time-paired");
	let repo = paired_repo(
		&dir,
		&(spins(1000, "gone") + &timer_cases("wall_to_own", "own_to_wall", "own_gone", 2)),
	);
	let base = git(&repo, &["rev-parse", "HEAD"]);
	let run = |args: &[&str]| {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		common::clean_cargo_env(&mut command);
		let out = command
			.arg("bench")
			.args(args)
			.args(["--out", "metrics.json", "--report", "report.json"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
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
	// bench samples no functions: `swole inspect --native` does, and `sim` attributes them.
	let base_table = String::from_utf8(base_out.stdout).unwrap();
	assert!(!base_table.contains("Hottest functions"), "{base_table}");
	assert!(
		base_report["benchmarks"][&work].get("functions").is_none(),
		"{base_report}"
	);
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
	assert_eq!(report["schema_version"], 6);
	for (name, base, head) in [("wall_to_own", "sample", "own"), ("own_to_wall", "own", "sample")] {
		let cells: Vec<_> = row(name).split('|').map(str::trim).collect();
		assert!(
			!matches!(cells[2], "" | "-") && !matches!(cells[3], "" | "-"),
			"{cells:?}"
		);
		assert_eq!(&cells[4..6], &["timer changed", ""], "{cells:?}");
		assert!(cells[6..].iter().all(|cell| cell.is_empty()), "{cells:?}");
		let reported = &report["benchmarks"][benchmark(name)];
		assert!(reported.get("timers").is_none());
		assert_eq!(
			reported["windows"],
			serde_json::json!({"base":{"window":base}, "head":{"window":head}})
		);
		assert_eq!(
			reported["change"],
			serde_json::json!({"verdict":"unresolved", "reason":"timer_changed"}),
			"{reported}"
		);
		assert!(reported.get("functions").is_none(), "{reported}");
		for (side, timer) in [("base", base), ("head", head)] {
			let measures = &reported[side];
			assert!(measures["time"]["value"].as_f64().unwrap() > 0.0, "{measures}");
			assert_eq!(
				measures["timer"]["value"].as_f64(),
				Some(if timer == "own" { 7.0 } else { 3.0 })
			);
		}
	}
	for (name, kind) in [("work", "sample"), ("own_to_own", "own")] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(
			reported["windows"],
			serde_json::json!({"base":{"window":kind}, "head":{"window":kind}})
		);
		assert_eq!(reported["change"]["unit"], "head/base", "{reported}");
		assert!(row(name).contains('%'), "{}", row(name));
	}
	assert_eq!(report["benchmarks"][benchmark("own_to_own")]["change"]["value"], 2.0);
	// Each paired change past 2% across its whole interval is slower, a self-timed benchmark's
	// exact.
	for name in ["work", "own_to_own"] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["change"]["verdict"], "slower", "{reported}");
		assert!(
			reported.get("noise").is_none() && reported["change"].get("cutoff").is_none(),
			"{reported}"
		);
	}
	for (name, side, state) in [("own_gone", "base", "removed"), ("own_new", "head", "added")] {
		let reported = &report["benchmarks"][benchmark(name)];
		assert_eq!(reported["windows"], serde_json::json!({side: {"window":"own"}}));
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
	// `+NN.NN%`, then its interval.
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
	assert!(
		table.contains("| benches/spin.rs::work | delay | ~1000 ns (1000 ns to 1000 ns) | ~8000 ns (8000 ns to 8000 ns) | +700.00% (+700.00% to +700.00%) |"),
		"{table}"
	);
	for (i, side, peak) in [(0, "base", 1000.0), (1, "head", 8000.0)] {
		for (name, value, unit) in [
			("delay", peak, "ns"),
			("payload", 24.0, "bytes"),
			("spins", peak, "count"),
		] {
			let estimate = &report["benchmarks"][&work][side][name];
			assert_eq!(estimate["unit"], unit);
			let series = format!("{name} ({})", report["fingerprint"].as_str().unwrap());
			assert_eq!(metrics["units"][&series], unit);
			let point = &samples[i]["metrics"][&work][&series];
			for (field, bound) in [("value", "value"), ("lower", "lower_value"), ("upper", "upper_value")] {
				assert_eq!(estimate[field].as_f64(), Some(value), "{estimate}");
				assert_eq!(point[bound].as_f64(), Some(value), "{point}");
			}
		}
	}
	assert!(report["benchmarks"][&work].get("functions").is_none(), "{report}");

	// Add rustflags only to the working tree. Each paired side should export the same series as it
	// did on its own, even when the other side builds with different flags.
	std::fs::create_dir(repo.join(".cargo")).unwrap();
	std::fs::write(
		repo.join(".cargo/config.toml"),
		"[build]\nrustflags = [\"--cfg\", \"audit_side\"]\n",
	)
	.unwrap();
	let (head_metrics, head_report, head_out) = run(&["--json", selected[0], selected[1]]);
	assert_eq!(head_out.stdout, std::fs::read(repo.join("report.json")).unwrap());
	assert_eq!(head_report["schema_version"], 6);
	assert_eq!(head_report["mode"], "bench");
	assert!(head_report.get("base").is_none());
	assert_ne!(base_report["fingerprint"], head_report["fingerprint"]);
	let (_, json_report, json_out) = run(&["HEAD", "--json", selected[0], selected[1]]);
	assert_eq!(json_out.stdout, std::fs::read(repo.join("report.json")).unwrap());
	assert_eq!(json_report["schema_version"], 6);
	assert_eq!(json_report["base"], base);
	assert_eq!(json_report["benchmarks"][&work]["change"]["unit"], "head/base");
	let mut no_file = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut no_file);
	let no_file = no_file
		.args([
			"bench",
			"HEAD",
			"--json",
			selected[0],
			selected[1],
			"--out",
			"metrics-json.json",
		])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", dir.join("cache"))
		.env("CARGO_TARGET_DIR", dir.join("target"))
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	succeeded(&no_file);
	let no_file_report: Value = serde_json::from_slice(&no_file.stdout).unwrap();
	for side in ["base", "head"] {
		assert!(no_file_report["benchmarks"][&work]["executable_blake3"][side].is_string());
	}
	let (paired, report, out) = run(&["HEAD", selected[0], selected[1]]);
	let table = String::from_utf8(out.stdout).unwrap();
	assert_eq!(report["schema_version"], 6);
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
	assert_eq!(
		changed["windows"],
		serde_json::json!({"base":{"window":"sample"}, "head":{"window":"own"}})
	);
	assert_eq!(
		changed["change"],
		serde_json::json!({"verdict":"unresolved", "reason":"timer_changed"})
	);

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
		let mut command = common::fixture();
		command
			.args(["bench", "HEAD", "--"])
			.args(cargo)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"));
		common::non_timing(command)
	};

	let out = time(&["-p", "a", "--package=b", "--bench", "x", "--bench=y"]);
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no -p b"), "{err}");
	assert!(err.contains("HEAD has no --bench y"), "{err}");
	let stdout = String::from_utf8(out.stdout).unwrap();
	// The times' table, after the fingerprint and before what else each benchmark measured.
	let table = stdout.split("\n\n").nth(1).unwrap();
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
	let table = stdout.split("\n\n").nth(1).unwrap();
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
	let table = stdout.split("\n\n").nth(1).unwrap();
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

#[test]
fn reports_windows_and_unresolved_verdicts_end_to_end() {
	let dir = scratch("time-windows");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"windows\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"win\"\nharness = false\n",
			harness.to_str().unwrap()
		),
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();

	let common = "\
		use std::hint::black_box;\n\
		use swole::bench;\n\
		fn spin(n: u64) -> u64 { let mut s = 0u64; for i in 0..n { s = black_box(s.wrapping_add(i)); } s }\n\
		struct Dropped(u64);\n\
		impl Drop for Dropped { fn drop(&mut self) { black_box(self.0); } }\n\
		#[derive(Clone)] struct CloneOnly(usize);\n\
		impl std::fmt::Display for CloneOnly { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.fmt(f) } }\n\
		fn make_u64() -> u64 { 1 }\n\
		fn touch(v: &mut u64) { *v = v.wrapping_add(1); }\n\
		#[bench(args = [String::from(\"x\")])] fn input_drop(s: String) -> usize { s.len() }\n\
		#[bench(args = [CloneOnly(1)])] fn input_clone(s: CloneOnly) -> usize { s.0 }\n\
		#[bench(setup = make_u64)] fn by_value_setup(v: u64) -> u64 { v + spin(10) }\n\
		#[bench] fn short_call() -> Dropped { Dropped(spin(5)) }\n";

	let base_src = format!(
		"{common}\
		 #[bench(bytes = 1024)] fn resized() -> u64 {{ spin(50_000) }}\n\
		 #[bench(bytes = 1024)] fn units() -> u64 {{ spin(50_000) }}\n\
		 #[bench(bytes = 1024)] fn sample_to_drop() -> u64 {{ spin(50_000) }}\n\
		 #[bench(setup = make_u64)] fn sample_to_hook(v: &mut u64) -> u64 {{ *v + spin(50_000) }}\n\
		 #[bench(setup = make_u64, before = touch)] fn long_call(v: &mut u64) -> u64 {{ *v + spin(20_000) }}\n\
		 fn main() {{ swole::main(); }}\n"
	);
	let head_src = format!(
		"{common}\
		 #[bench(bytes = 4096)] fn resized() -> u64 {{ spin(50_000) }}\n\
		 #[bench(items = 1024)] fn units() -> u64 {{ spin(50_000) }}\n\
		 #[bench(bytes = 1024)] fn sample_to_drop() -> Dropped {{ Dropped(spin(50_000)) }}\n\
		 #[bench(setup = make_u64, after = touch)] fn sample_to_hook(v: &mut u64) -> u64 {{ *v + spin(50_000) }}\n\
		 #[bench(setup = make_u64, before = touch)] fn long_call(v: &mut u64) -> u64 {{ *v + spin(160_000) }}\n\
		 fn main() {{ swole::main(); }}\n"
	);

	std::fs::write(repo.join("benches/win.rs"), &base_src).unwrap();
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

	// Standalone run records windows and call reasons with no Drop stderr warning.
	let run = |args: &[&str]| {
		let out = common::fixture()
			.arg("bench")
			.args(args)
			.args(["--report", "report.json"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.output()
			.unwrap();
		succeeded(&out);
		let report: Value = serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
		(report, out)
	};

	let (alone_report, alone_out) = run(&[]);
	assert_eq!(alone_report["schema_version"], 6);
	let alone_stderr = String::from_utf8_lossy(&alone_out.stderr);
	assert!(!alone_stderr.to_lowercase().contains("warning"), "{alone_stderr}");
	let bench = |name: &str| format!("benches/win.rs::{name}");
	assert_eq!(
		alone_report["benchmarks"][bench("input_drop[x]")]["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["input_drop"]}})
	);
	assert_eq!(
		alone_report["benchmarks"][bench("input_clone[1]")]["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["input_clone"]}})
	);
	assert_eq!(
		alone_report["benchmarks"][bench("by_value_setup")]["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["setup"]}})
	);
	assert_eq!(
		alone_report["benchmarks"][bench("short_call")]["windows"],
		serde_json::json!({"head": {"window": "call", "reasons": ["output_drop"]}})
	);

	let alone_stdout = String::from_utf8_lossy(&alone_out.stdout);
	assert!(alone_report["clock_overhead_ns"].as_f64().unwrap() >= 0.0);
	assert!(
		alone_stdout
			.lines()
			.any(|line| line.contains("short_call (call [output_drop])")
				&& line.contains("clock-read overhead")
				&& line.contains("swole sim")),
		"{alone_stdout}"
	);

	// Paired run against base.
	std::fs::write(repo.join("benches/win.rs"), &head_src).unwrap();
	let (report, out) = run(&["HEAD", "--all-details"]);
	assert_eq!(report["schema_version"], 6);
	let tick_ns = report["clock_resolution_ns"].as_f64().unwrap();
	assert!(tick_ns > 0.0, "{report}");
	let stdout = String::from_utf8(out.stdout).unwrap();
	assert!(!stdout.contains("Use `swole sim` for sub-microsecond work"), "{stdout}");
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(!stderr.to_lowercase().contains("warning"), "{stderr}");

	// Mixed sample/call pairs are always unresolved even well above clock resolution.
	for (name, reason) in [("sample_to_drop", "output_drop"), ("sample_to_hook", "after")] {
		let row = &report["benchmarks"][bench(name)];
		assert_eq!(
			row["windows"],
			serde_json::json!({
				"base": {"window": "sample"},
				"head": {"window": "call", "reasons": [reason]},
			}),
			"{name}: {row}"
		);
		assert_eq!(row["change"]["verdict"], "unresolved", "{name}: {row}");
		assert_eq!(row["change"]["reason"], "mixed_window", "{name}: {row}");
		assert!(row["change"]["value"].as_f64().unwrap() > 0.0, "{name}: {row}");
		assert!(
			stdout.contains(&format!("| {} |", bench(name))) && stdout.contains("(unresolved)"),
			"{stdout}"
		);
	}
	assert!(stdout.contains("Unresolved (mixed timing window:"), "{stdout}");
	// Unresolved pairs with declared throughput must label the details throughput row `unresolved`
	// rather than falling back to an unlabelled side-median shift.
	let throughput_row = stdout
		.lines()
		.find(|line| line.starts_with(&format!("| {} | throughput |", bench("sample_to_drop"))))
		.unwrap_or_else(|| panic!("missing throughput details row:\n{stdout}"));
	assert!(throughput_row.ends_with("| unresolved |"), "{throughput_row}\n{stdout}");

	// Comfortably long matched call/call compares normally.
	let long = &report["benchmarks"][bench("long_call")];
	assert_eq!(
		long["windows"],
		serde_json::json!({
			"base": {"window": "call", "reasons": ["before"]},
			"head": {"window": "call", "reasons": ["before"]},
		})
	);
	assert_eq!(long["change"]["verdict"], "slower", "{long}");

	let short = &report["benchmarks"][bench("short_call")];
	let overhead = report["clock_overhead_ns"].as_f64().unwrap();
	let shorter = short["base"]["time"]["value"]
		.as_f64()
		.unwrap()
		.min(short["head"]["time"]["value"].as_f64().unwrap());
	assert!(
		tick_ns >= shorter * 0.02 || overhead >= shorter * 0.10,
		"{short} {tick_ns} {overhead}"
	);
	assert_eq!(short["change"]["verdict"], "unresolved", "{short}");
	assert_eq!(short["change"]["reason"], "short_per_call_window", "{short}");
	assert!(short["change"].get("clock_resolution_ns").is_none(), "{short}");
	assert!(
		stdout.contains("Unresolved (per-call timing window at or below"),
		"{stdout}"
	);

	for name in ["resized", "units"] {
		let row = &report["benchmarks"][bench(name)];
		let change = &row["change"];
		assert_eq!(change["verdict"], "unresolved", "{row}");
		assert_eq!(change["reason"], "throughput_changed", "{row}");
		assert_eq!(change["unit"], "head/base");
		for field in ["value", "lower", "upper"] {
			assert!(change[field].as_f64().unwrap() > 0.0, "{row}");
		}
		let rates: Vec<_> = stdout
			.lines()
			.filter(|line| line.starts_with(&format!("| {} | throughput |", bench(name))))
			.collect();
		if name == "resized" {
			assert_eq!(rates.len(), 1, "{rates:?}");
			assert!(rates[0].ends_with("% |"), "{rates:?}");
		} else {
			assert_eq!(rates.len(), 2, "{rates:?}");
			assert!(rates.iter().any(|line| line.contains("items/s | added |")), "{rates:?}");
			assert!(rates.iter().any(|line| line.ends_with("| removed |")), "{rates:?}");
		}
	}
}

/// The fixture and runner share a FIFO so a launch failure gives EOF with diagnostics.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn lifecycle_interrupts_live_benchmarks_and_removes_launches() {
	use std::fs::{self, File};
	use std::io::{BufRead, BufReader};
	use std::os::unix::process::ExitStatusExt;

	let dir = scratch("interrupt-benchmarks");
	let repo = paired_repo(
		&dir,
		r#"
		#[swole::bench]
		fn block() {
			std::fs::write("ready", b"started\n").unwrap();
			std::fs::File::open("park").unwrap();
		}
		fn main() { swole::main(); }
	"#,
	);
	assert!(
		Command::new("mkfifo")
			.args(["ready", "park"])
			.current_dir(&repo)
			.status()
			.unwrap()
			.success()
	);
	for (args, signal) in [
		(&["bench"][..], libc::SIGTERM),
		(&["sim"][..], libc::SIGINT),
		(&["inspect", "block"][..], libc::SIGHUP),
	] {
		let writer = File::options().read(true).write(true).open(repo.join("ready")).unwrap();
		let mut reader = BufReader::new(File::open(repo.join("ready")).unwrap());
		let mut runner = Command::new(env!("CARGO_BIN_EXE_swole"));
		common::clean_cargo_env(&mut runner);
		let mut runner = runner
			.args(args)
			.args(["--", "--offline", "--bench", "spin"])
			.current_dir(&repo)
			.stderr(writer)
			.spawn()
			.unwrap();
		let mut log = String::new();
		while !log.ends_with("started\n") {
			assert_ne!(reader.read_line(&mut log).unwrap(), 0, "{args:?}: {log}");
		}
		let pid = runner.id();
		let children: Vec<_> = fs::read_dir(format!("/proc/{pid}/task"))
			.unwrap()
			.flat_map(|task| {
				fs::read_to_string(task.unwrap().path().join("children"))
					.unwrap()
					.split_whitespace()
					.map(str::to_owned)
					.collect::<Vec<_>>()
			})
			.collect();
		let prefix = format!("swole-{pid:08x}");
		let launches: Vec<_> = fs::read_dir("/tmp")
			.unwrap()
			.flatten()
			.filter(|entry| entry.file_name().as_encoded_bytes().starts_with(prefix.as_bytes()))
			.map(|entry| entry.path())
			.collect();
		// SAFETY: only our unreaped runner receives the signal. It must stop the worker itself.
		assert_eq!(unsafe { libc::kill(pid as i32, signal) }, 0);
		assert_eq!(runner.wait().unwrap().signal(), Some(signal), "{log}");
		assert!(!children.is_empty(), "{args:?}: {log}");
		for child in children {
			assert!(!Path::new(&format!("/proc/{child}")).exists(), "{args:?}: {child}");
		}
		if args[0] != "bench" {
			assert!(!launches.is_empty(), "{args:?}: {log}");
		}
		for launch in launches {
			assert!(!launch.exists(), "{}", launch.display());
		}
		assert!(!repo.join(format!("target/swole/jobs-{pid}-0")).exists());
	}
}
