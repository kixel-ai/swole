//! swole end to end, under the Valgrind on PATH: this test binary is also the program it
//! counts, before libtest starts, which brackets each benchmark with Callgrind's client requests.

// Valgrind, and the fingerprint, are x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common::{self, callgrind, mbx};
use callgrind::{DUMP_STATS_AT, START_INSTRUMENTATION, STOP_INSTRUMENTATION, ZERO_STATS, request};
use common::scratch;

/// The benchmarks the fixture runs, `name=iterations` comma-separated, when it is the program.
const FIXTURE: &str = "SWOLE_FIXTURE";
const COUNTER_OVERFLOW: &str = "SWOLE_TEST_COUNTER_OVERFLOW";

/// A timer setting, as `timerfd_settime` takes it.
#[repr(C)]
struct Itimerspec {
	interval: [i64; 2],
	value: [i64; 2],
}

unsafe extern "C" {
	fn timerfd_create(clock: i32, flags: i32) -> i32;
	fn timerfd_settime(fd: i32, flags: i32, new: *const Itimerspec, old: *mut Itimerspec) -> i32;
}

/// The fixture: runs each benchmark `FIXTURE` names as a loop of its iterations, between
/// Callgrind's client requests. One whose name starts with `noisy` runs up to 2,000
/// more, as many as std's random `HashMap` seed and the clock choose. One whose name starts
/// with `abstimer` first arms a timer at an absolute time, repeating every 2^64 ns and more,
/// which the kernel takes though the span overflows a count of nanoseconds. One whose name
/// starts with `cwd` runs as many more as its working directory's path has bytes. One whose name
/// starts with `seq` or `stride` instead reads that many words of a 1 MiB buffer, one after
/// another or a cache line apart, and one whose name starts with `sorted` or `shuffled` branches
/// on that many bits, about half of them set, all set first or in a fixed pseudorandom order, so each
/// pair runs the same instructions but for its caches' or branch predictor's hits.
fn fixture() {
	let Ok(list) = std::env::var(FIXTURE) else { return };
	// A program counts as swole says, never as a caller's harness variable would have it time.
	assert!(
		std::env::var_os("SWOLE_TIME").is_none(),
		"the program inherited SWOLE_TIME"
	);
	match list.as_str() {
		"exit-main" => {
			std::thread::spawn(|| {
				request(START_INSTRUMENTATION, 0);
				std::hint::black_box(42);
				request(STOP_INSTRUMENTATION, 0);
				request(DUMP_STATS_AT, c"worker".as_ptr() as u64);
			});
			// SAFETY: end only this thread, as pthread_exit does after cleanup.
			unsafe { libc::syscall(libc::SYS_exit, 0) };
			unreachable!();
		}
		"spawn-command" => {
			assert!(Command::new("true").status().unwrap().success());
			return;
		}
		"nonblocking" => {
			// SAFETY: FIONBIO reads one int.
			unsafe { libc::ioctl(1, libc::FIONBIO, &1) };
			return;
		}
		_ => {}
	}
	for bench in list.split(',').filter(|bench| !bench.is_empty()) {
		let (name, iterations) = bench.split_once('=').expect("name=iterations");
		let mut iterations: u64 = iterations.parse().expect("a count");
		if name.starts_with("noisy") {
			use std::hash::BuildHasher;
			let seeded = std::collections::hash_map::RandomState::new().hash_one(name) % 1000;
			let clock = std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH)
				.unwrap()
				.subsec_nanos() as u64
				% 1000;
			iterations += seeded + clock;
		}
		if name.starts_with("cwd") {
			iterations += std::env::current_dir().unwrap().as_os_str().len() as u64;
		}
		if name.starts_with("abstimer") {
			const CLOCK_MONOTONIC: i32 = 1;
			const TFD_TIMER_ABSTIME: i32 = 1;
			let setting = Itimerspec {
				interval: [18_446_744_074, 0],
				value: [86_400, 50_000_000],
			};
			// SAFETY: a timerfd armed with a setting to read; nothing reads the timer.
			let armed = unsafe {
				timerfd_settime(
					timerfd_create(CLOCK_MONOTONIC, 0),
					TFD_TIMER_ABSTIME,
					&setting,
					std::ptr::null_mut(),
				)
			};
			assert_eq!(armed, 0, "the kernel takes the setting");
		}
		let words = vec![1u64; 1 << 17];
		let step = std::hint::black_box(if name.starts_with("stride") { 8 } else { 1 });
		// xorshift64's top bit, from a fixed seed.
		let mut state = 0x9e37_79b9_7f4a_7c15u64;
		let mut bits: Vec<u8> = (0..iterations)
			.map(|_| {
				state ^= state << 13;
				state ^= state >> 7;
				state ^= state << 17;
				(state >> 63) as u8
			})
			.collect();
		if name.starts_with("sorted") {
			bits.sort_unstable_by(|a, b| b.cmp(a));
		}
		// Read before counting starts: comparing names counts as their addresses fall.
		let reads = name.starts_with("seq") || name.starts_with("stride");
		let branches = name.starts_with("sorted") || name.starts_with("shuffled");
		request(ZERO_STATS, 0);
		request(START_INSTRUMENTATION, 0);
		let mut sum = 0u64;
		if reads {
			for i in 0..iterations as usize {
				sum = sum.wrapping_add(words[(i * step) & (words.len() - 1)]);
			}
		} else if branches {
			for &bit in &bits {
				if std::hint::black_box(bit) != 0 {
					sum = std::hint::black_box(sum + 1);
				}
			}
		} else {
			for i in 0..iterations {
				sum = std::hint::black_box(sum.wrapping_add(i));
			}
		}
		std::hint::black_box(sum);
		request(STOP_INSTRUMENTATION, 0);
		let name = std::ffi::CString::new(name).expect("no NUL");
		request(DUMP_STATS_AT, name.as_ptr() as u64);
	}
}

/// Runs the fixture, then exits, before libtest's `main` when `FIXTURE` is set, so its benchmarks
/// run alone: libtest runs even one test on a thread of its own, beside a main thread that may
/// still be on its way to waiting for it when a benchmark starts, and Callgrind counts both.
#[used]
#[unsafe(link_section = ".init_array")]
static FIXTURE_FIRST: extern "C" fn() = {
	extern "C" fn first() {
		if std::env::var_os(FIXTURE).is_some() {
			fixture();
			std::process::exit(0);
		}
	}
	first
};

/// The shell command that runs the fixture as a program counting `benches`, launched through
/// the command `wrap`, if any.
fn program(benches: &str, wrap: &str) -> String {
	let me = std::env::current_exe().unwrap();
	// Quoted for the shell, which may otherwise split the path.
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	format!("{FIXTURE}={benches} {wrap} '{me}'")
}

/// swole, run in `dir` with `args`, counting the fixture as its one program, launched
/// through the command `wrap`, if any.
fn bench(dir: &Path, benches: &str, wrap: &str, args: &[&str]) -> Output {
	command(dir, benches, wrap, args).output().unwrap()
}

/// The command [`bench`] runs.
fn command(dir: &Path, benches: &str, wrap: &str, args: &[&str]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.arg("sim")
		.args(["--program", &program(benches, wrap)])
		.args(args)
		.current_dir(dir)
		.env_remove("GITHUB_STEP_SUMMARY");
	command
}

#[test]
fn counts_each_benchmark_a_program_brackets() {
	let dir = scratch("counts");
	let out = bench(&dir, "a=1000,b=2000", "", &["--out", "metrics.json"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let units = metrics["units"].as_object().unwrap();
	assert_eq!(units.len(), 2);
	let (measure, unit) = units.iter().find(|(name, _)| name.starts_with("instructions")).unwrap();
	assert_eq!(unit, "instructions");
	assert!(measure.starts_with("instructions (x86_64-"), "{measure}");
	let (cycles, unit) = units.iter().find(|(name, _)| name.starts_with("estimated")).unwrap();
	assert_eq!(unit, "cycles");
	assert_eq!(cycles, &measure.replace("instructions", "estimated cycles"));
	let count = |name: &str| {
		metrics["samples"][0]["metrics"][name][measure]["value"]
			.as_u64()
			.unwrap()
	};
	let (a, b) = (count("a"), count("b"));
	// The loop dominates each count, so twice the iterations is near twice the count.
	assert!(a > 1000 && b > 1000, "{a} {b}");
	let ratio = b as f64 / a as f64;
	assert!((1.9..2.1).contains(&ratio), "{a} {b}");
	// The same program counts the same again.
	let again = bench(&dir, "a=1000,b=2000", "", &["--out", "again.json"]);
	assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
	assert_eq!(
		std::fs::read(dir.join("metrics.json")).unwrap(),
		std::fs::read(dir.join("again.json")).unwrap()
	);
}

#[test]
fn fingerprints_the_loader_of_a_measured_process() {
	// getcwd resolves the target directory's symlinks when the runner makes a path absolute.
	let scratch = scratch("sim-loader");
	let dir = scratch.canonicalize().unwrap();
	let report = |library: Option<&Path>| {
		let mut sim = command(&dir, "a=1000", "", &["--report", "report.json"]);
		if let Some(library) = library {
			sim.env("VALGRIND_LIB", library);
		}
		let out = sim.output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		assert!(String::from_utf8_lossy(&out.stderr).contains(&format!(
			"swole: fingerprint {}\n",
			report["fingerprint"].as_str().unwrap()
		)));
		report
	};
	let field = |report: &serde_json::Value, field: &str| {
		report["host"]
			.as_array()
			.unwrap()
			.iter()
			.find_map(|line| line.as_str().unwrap().strip_prefix(field))
			.unwrap()
			.to_owned()
	};
	let ordinary = report(None);
	let libc = field(&ordinary, "libc: ");
	assert!(libc.starts_with("glibc ") && libc.contains(" (build-id "), "{libc}");
	let original = field(&ordinary, "valgrind library directory: ");
	let relocated = dir.join("relocated%valgrind");
	std::os::unix::fs::symlink(original, &relocated).unwrap();
	let moved = report(Some(&relocated));
	assert_eq!(field(&moved, "libc: "), libc);
	assert_eq!(
		field(&moved, "valgrind library directory: "),
		relocated.to_str().unwrap()
	);
	assert_ne!(ordinary["fingerprint"], moved["fingerprint"]);
	assert_eq!(
		report(Some(Path::new("relocated%valgrind")))["fingerprint"],
		moved["fingerprint"]
	);
}

/// Callgrind's cache and branch simulation tells apart what its instructions alone cannot: a pair
/// of benchmarks that run the same instructions, but miss the cache or mispredict a branch on
/// every iteration in one and seldom in the other, and estimates the cycles each takes, the same
/// in every sample and every run.
#[test]
fn simulates_caches_and_branches_exactly() {
	let dir = scratch("simulated");
	const N: f64 = 10_000.0;
	let benches = "seq=10000,stride=10000,sorted=10000,shuffled=10000";
	let report = |name: &str| {
		let out = bench(&dir, benches, "", &["--report", name]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		std::fs::read_to_string(dir.join(name)).unwrap()
	};
	let text = report("one.json");
	exact(&text);
	let again = report("two.json");
	exact(&again);
	assert_eq!(text, again, "a second run counts otherwise");
	let report: serde_json::Value = serde_json::from_str(&text).unwrap();
	assert!(
		report["host"].as_array().unwrap().iter().any(|line| line
			.as_str()
			.unwrap()
			.starts_with("simulation: --cache-sim=yes --branch-sim=yes --I1=")),
		"{}",
		report["host"]
	);
	let value = |bench: &str, measure: &str| {
		report["benchmarks"][bench]["head"][measure]["value"]
			.as_f64()
			.unwrap_or_else(|| panic!("{bench} has no {measure}: {report}"))
	};
	let near = |a: f64, b: f64| (a - b).abs() / b < 0.01;
	for (fast, slow, event) in [
		("seq", "stride", "D1 read misses"),
		("sorted", "shuffled", "conditional mispredicts"),
	] {
		let ir = (value(fast, "instructions"), value(slow, "instructions"));
		assert!(near(ir.0, ir.1), "{fast} {slow}: {ir:?} instructions");
		let missed = (value(fast, event), value(slow, event));
		assert!(
			missed.0 < N / 7.0 && missed.1 > N / 3.0,
			"{fast} {slow}: {missed:?} {event}"
		);
		let cycles = (value(fast, "estimated cycles"), value(slow, "estimated cycles"));
		// A debug build's dozens of instructions an iteration dilute what a miss adds.
		assert!(cycles.1 > 1.1 * cycles.0, "{fast} {slow}: {cycles:?} estimated cycles");
	}
}

/// Fails unless every sample of every benchmark in the sim report `text` counted the same, each
/// measure's least and most its value: the fixture runs no other thread, but swole cannot watch a
/// program's threads, so it samples each benchmark, and one divergent sample fails here within a
/// run rather than only when two runs disagree.
fn exact(text: &str) {
	let report: serde_json::Value = serde_json::from_str(text).unwrap();
	assert_eq!(report["mode"], "sim", "{text}");
	let benchmarks = report["benchmarks"].as_object().unwrap();
	assert!(!benchmarks.is_empty(), "{text}");
	for (bench, entry) in benchmarks {
		let head = entry["head"].as_object().unwrap_or_else(|| panic!("{bench}: {entry}"));
		for (measure, measured) in head {
			assert!(measured["value"].is_number(), "{bench} {measure}: {measured}");
			assert_eq!(measured["lower"], measured["value"], "{bench} {measure}: {measured}");
			assert_eq!(measured["upper"], measured["value"], "{bench} {measure}: {measured}");
		}
	}
}

#[test]
fn counts_only_the_benchmarks_a_list_names() {
	let dir = scratch("listed");
	std::fs::write(dir.join("list"), "b\n").unwrap();
	let out = bench(
		&dir,
		"a=10,b=20",
		"",
		&["--benchmarks", "list", "--out", "metrics.json"],
	);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let names: Vec<&String> = metrics["samples"][0]["metrics"].as_object().unwrap().keys().collect();
	assert_eq!(names, ["b"]);
}

#[test]
fn fails_on_a_listed_benchmark_no_program_has() {
	let dir = scratch("missing");
	std::fs::write(dir.join("list"), "a\nsuspect\n").unwrap();
	let out = bench(&dir, "a=10", "", &["--benchmarks", "list"]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("no benchmark is named suspect"), "{err}");
}

#[test]
fn allowed_counts_the_listed_benchmarks_a_program_has_and_reports_the_rest() {
	let dir = scratch("allowed");
	std::fs::write(dir.join("list"), "a\nsuspect\n").unwrap();
	let summary = dir.join("summary.md");
	let out = command(
		&dir,
		"a=10,b=20",
		"",
		&["--benchmarks", "list", "--allow-missing", "--out", "metrics.json"],
	)
	.env("GITHUB_STEP_SUMMARY", &summary)
	.output()
	.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("no benchmark is named suspect; counted the rest"), "{err}");
	assert!(std::fs::read_to_string(&summary).unwrap().contains("- `suspect`"));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let names: Vec<&String> = metrics["samples"][0]["metrics"].as_object().unwrap().keys().collect();
	assert_eq!(names, ["a"]);

	// None of them there still fails.
	std::fs::write(dir.join("list"), "suspect\n").unwrap();
	let out = bench(&dir, "a=10", "", &["--benchmarks", "list", "--allow-missing"]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("no benchmark is named suspect"), "{err}");
}

#[test]
fn fails_on_two_benchmarks_of_one_name() {
	let dir = scratch("twice");
	let out = bench(&dir, "a=10,a=20", "", &[]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("two benchmarks are named a"), "{err}");
}

#[test]
fn fails_on_a_program_that_measures_nothing() {
	let dir = scratch("nothing");
	let out = bench(&dir, "", "", &[]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("measured no benchmark"), "{err}");
}

/// swole, run in this workspace with `args` on the harness's fixture benchmark target,
/// built in a target directory of its own, since this test's build holds the workspace's.
fn harness(args: &[&str]) -> Output {
	target("fixture", args).output().unwrap()
}

/// swole, run in this workspace with `args` on the harness's benchmark target `bench`.
fn target(bench: &str, args: &[&str]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command.args(args);
	// Fresh each time: these tests prove what a count repeats, which a reused one would not.
	if !args.starts_with(&["bench"]) {
		command.arg("--no-cache");
	}
	command
		.args(["--", "-p", "swole", "--bench", bench])
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		// Never a scratch directory's name: scratch empties its directory, which would delete
		// the binaries a concurrent test is running.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))
		.env_remove(COUNTER_OVERFLOW)
		.env_remove("GITHUB_STEP_SUMMARY");
	command
}

/// Each of a benchmark's allocation measures in a report's side: its value, and whether it is
/// sampled, its least and most beside it.
fn allocs(side: &serde_json::Value) -> ([i64; 5], bool) {
	let mut values = [0; 5];
	let mut sampled = None;
	for (i, name) in [
		"alloc_count",
		"alloc_bytes",
		"peak_live_bytes",
		"retained_bytes",
		"setup_bytes",
	]
	.into_iter()
	.enumerate()
	{
		let measure = &side[name];
		assert_eq!(measure["pass"], "allocation", "{name}: {side}");
		values[i] = measure["value"].as_i64().unwrap_or_else(|| panic!("{name}: {side}"));
		let this = measure["sampled"].as_bool().unwrap();
		assert_eq!(this, measure.get("lower").is_some(), "{name}: {side}");
		assert_eq!(*sampled.get_or_insert(this), this, "{side}");
	}
	(values, sampled.unwrap())
}

/// The interposer counts what a counting `#[global_allocator]` does on every single-threaded
/// workload, exactly, its heap kept across blocks from before the call too; a call beside another
/// thread, even one that never allocates, is sampled; and an allocator that never reaches malloc
/// has no counts rather than none.
#[test]
fn counts_allocations_as_a_global_allocator_does() {
	let dir = scratch("allocs");
	let report = dir.join("report.json");
	let metrics = dir.join("metrics.json");
	let out = target(
		"allocs",
		&[
			"sim",
			// More benchmarks than the table details by default.
			"--all-details",
			"--report",
			report.to_str().unwrap(),
			"--out",
			metrics.to_str().unwrap(),
		],
	)
	.env("SWOLE_TEST_ALLOCS", &dir)
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let file = "crates/swole/benches/allocs.rs::";
	let row = |name: &str| &report["benchmarks"][format!("{file}{name}")];
	let side = |name: &str| row(name)["head"].clone();
	for name in ["vec", "boxes", "string", "aligned", "grown", "dropped", "warmed"] {
		let counted: Vec<i64> = std::fs::read_to_string(dir.join(name))
			.unwrap()
			.split(' ')
			.map(|n| n.parse().unwrap())
			.collect();
		let (values, sampled) = allocs(&side(name));
		assert!(!sampled, "{name}");
		assert_eq!(
			&values[..4],
			&counted[..4],
			"{name}: the interposer against the global allocator"
		);
	}
	// A standalone run flags where to look: the string's 200 small formatted pieces, and nothing of
	// a call's net change to the heap, which a returned or a dropped value makes.
	let kinds = |name: &str| -> Vec<String> {
		row(name)["findings"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {}", row(name)))
			.iter()
			.map(|finding| finding["kind"].as_str().unwrap().to_owned())
			.collect()
	};
	assert!(
		kinds("string").iter().any(|kind| kind == "alloc-count"),
		"{}",
		row("string")
	);
	let count = row("string")["findings"]
		.as_array()
		.unwrap()
		.iter()
		.find(|finding| finding["kind"] == "alloc-count")
		.unwrap()
		.clone();
	assert_eq!(count["evidence"][0]["direction"], "above", "{count}");
	assert!(count["impact"].as_f64().unwrap() > 1.0, "{count}");
	for name in ["warmed", "dropped", "grown"] {
		assert!(
			kinds(name)
				.iter()
				.all(|kind| !matches!(kind.as_str(), "alloc-churn" | "alloc-count")),
			"{name}: {:?}",
			kinds(name)
		);
	}
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(table.contains("\nFindings to investigate"), "{table}");
	assert!(table.contains("allocs.rs::string | "), "{table}");
	// The setup's vector the call regrows keeps only its growth, 64 u64s to 128, and the input
	// the call drops leaves it holding less than before.
	assert_eq!(allocs(&side("grown")).0[3], (128 - 64) * 8);
	assert_eq!(allocs(&side("dropped")).0[3], 100 - 4096);
	// The kept vector the first, uncounted call grew has room by the counted one.
	assert_eq!(allocs(&side("warmed")).0[..4], [0; 4]);
	// The heap held as the counted call starts: its own input, 64 u64s or 4096 bytes, built just
	// before it; the kept vector as the uncounted call grew it, to 128 u64s; and nothing for a
	// benchmark without setup, whose uncounted call kept nothing.
	assert_eq!(allocs(&side("grown")).0[4], 64 * 8);
	assert_eq!(allocs(&side("dropped")).0[4], 4096);
	assert_eq!(allocs(&side("warmed")).0[4], 128 * 8);
	for name in ["vec", "boxes", "string", "aligned", "arged[8]"] {
		assert_eq!(allocs(&side(name)).0[4], 0, "{name}");
	}
	// Build inputs can give a clean benchmark an environment hash of its own.
	let clean = &report["benchmarks"][format!("{file}arged[8]")];
	assert!(clean["variables"].is_null() && clean["files"].is_null(), "{clean}");
	for name in ["vec", "boxes", "string", "aligned", "grown", "dropped"] {
		let count = allocs(&side(name)).0[0];
		assert!(count > 0, "{name}");
		// Sim names where they came from: the benchmark itself, past the global allocator that
		// counts them, and the sites add up to the count.
		let sites = report["benchmarks"][format!("{file}{name}")]["alloc_sites"]["head"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {report}"))
			.clone();
		let sited: i64 = sites.iter().map(|site| site["allocations"].as_i64().unwrap()).sum();
		assert_eq!(sited, count, "{name}: {sites:?}");
		assert!(
			sites.iter().all(|site| site["function"] == format!("allocs::{name}")),
			"{name}: {sites:?}"
		);
	}
	let string = &report["benchmarks"][format!("{file}string")]["alloc_sites"]["head"][0];
	assert_eq!(string["calling"], "alloc::fmt::format::format_inner", "{string}");
	assert_eq!(string["allocations"], 200, "{string}");
	let matched = |name: &str| {
		let sites = row(name)["alloc_sites"]["head"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {}", row(name)));
		sites
			.iter()
			.map(|site| site["allocations"].as_u64().unwrap())
			.sum::<u64>()
	};
	assert_eq!(
		matched("dispatched"),
		side("dispatched")["alloc_count"]["value"].as_u64().unwrap()
	);
	assert_eq!(matched("zero_resize"), 2);
	let zero = side("zero_resize");
	assert_eq!(zero["retained_bytes"]["value"], 0);
	let failed = row("failed_resize");
	assert!(failed.get("alloc_sites").is_none(), "{failed}");
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(
		stderr.contains(
			"failed_resize: Callgrind saw 2 calls into glibc's allocator, but the allocation pass counted 1 \
			 allocations of the same call, so it names no allocation sites"
		),
		"{stderr}"
	);
	// A sampled call's sites are its first run's, unchecked against a count that can move.
	for name in ["spawned", "beside", "after"] {
		assert!(allocs(&side(name)).1, "{name}");
		assert!(row(name)["alloc_sites"]["head"].is_array(), "{name}: {}", row(name));
	}
	// The CLI marks a sampled measure, and metrics.json holds each, with its spread when sampled.
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains(&format!("| {file}beside | alloc_count | ~1 allocations (")),
		"{table}"
	);
	let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
	// Named by the run's fingerprint and the interposer's hash.
	let (series, unit) = metrics["units"]
		.as_object()
		.unwrap()
		.iter()
		.find(|(series, _)| series.starts_with("alloc_count ("))
		.unwrap();
	assert_eq!(unit, "allocations");
	let fingerprint = series.strip_prefix("alloc_count (").unwrap().split(' ').next().unwrap();
	assert!(
		fingerprint.starts_with(&format!("{}+", report["fingerprint"].as_str().unwrap())),
		"{fingerprint}"
	);
	// Each benchmark's series also carry the hash of the variables it read, which one that starts
	// a thread does where its setup reads none.
	let point = |name: &str| {
		let measures = metrics["samples"][0]["metrics"][format!("{file}{name}")]
			.as_object()
			.unwrap();
		let (series, point) = measures
			.iter()
			.find(|(series, _)| series.starts_with("peak_live_bytes ("))
			.unwrap();
		assert!(
			series.starts_with(&format!("peak_live_bytes ({fingerprint}")),
			"{series}"
		);
		point.clone()
	};
	assert!(point("vec").get("lower_value").is_none(), "{}", point("vec"));
	assert!(point("spawned").get("lower_value").is_some(), "{}", point("spawned"));

	let report = dir.join("bypass.json");
	let out = target("bypass", &["sim", "--report", report.to_str().unwrap()])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("never reaches swole's allocation interposer"), "{err}");
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(
		head["instructions"].is_object() && head.get("alloc_count").is_none(),
		"{head}"
	);
	// The code of the executable the benchmark ran in, read after the run.
	let text = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["text_bytes"];
	assert!(
		text["head"].as_u64().unwrap() > 10_000 && text.get("base").is_none(),
		"{text}"
	);
}

/// A caller's `SWOLE_HEAP=1` belongs to the allocation pass alone: reaching a listing or a count, it
/// would fail the run before anything is counted.
#[test]
fn counts_despite_a_stray_harness_variable() {
	let dir = scratch("stray-harness");
	let path = dir.join("report.json");
	let out = target("bypass", &["sim", "--report", path.to_str().unwrap()])
		.env("SWOLE_HEAP", "1")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(head["instructions"].is_object(), "{head}");
}

/// A caller's `SWOLE_TIME`, which the fixture refuses, never reaches a `--program`.
#[test]
fn a_program_inherits_no_harness_variable() {
	let dir = scratch("stray-program");
	let out = command(&dir, "a=1000", "", &["--out", "metrics.json"])
		.env("SWOLE_TIME", "1")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A benchmark's recorded counts, through each of a count's outputs: the table, `--report`, and
/// `--out`, exact for a call alone and sampled for one another thread adds to, under sim, and
/// under quick on a host that exposes perf counters.
#[test]
fn carries_recorded_counts_through_sim_and_quick() {
	let dir = scratch("recorded");
	let file = "crates/swole/benches/recorded.rs::";
	for mode in ["sim", "quick"] {
		let metrics = dir.join(format!("{mode}.json"));
		let report = dir.join(format!("{mode}-report.json"));
		let out = target(
			"recorded",
			&[
				mode,
				"--out",
				metrics.to_str().unwrap(),
				"--report",
				report.to_str().unwrap(),
				"--all-details",
			],
		)
		.output()
		.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		if mode == "quick" && !out.status.success() && err.contains("quick counts with perf counters, and") {
			continue;
		}
		assert!(out.status.success(), "{mode}: {err}");
		let table = String::from_utf8(out.stdout).unwrap();
		assert!(
			table.contains(&format!("| {file}steady | turns | 3 |\n")),
			"{mode}: {table}"
		);
		assert!(
			table.contains(&format!("| {file}steady | turns/item | 0.750 count/item |\n")),
			"{mode}: {table}"
		);
		let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
		let head = |name: &str| report["benchmarks"][format!("{file}{name}")]["head"].clone();
		assert_eq!(
			head("steady")["turns"],
			serde_json::json!({ "value": 3, "unit": "count" }),
			"{mode}"
		);
		assert_eq!(head("steady")["passes"]["value"], 2, "{mode}");
		assert_eq!(
			head("steady")["zero"],
			serde_json::json!({ "value": 0, "unit": "count" }),
			"{mode}"
		);
		assert_eq!(head("steady")["turns/item"]["value"], 0.75, "{mode}");
		// Another thread ran, so the count is the median of several, each the same.
		assert_eq!(
			head("threaded")["worker_adds"],
			serde_json::json!({ "value": 5, "unit": "count", "lower": 5, "upper": 5 }),
			"{mode}"
		);
		assert!(head("steady").get("worker_adds").is_none(), "{mode}");
		let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
		let units = metrics["units"].as_object().unwrap();
		let turns = units.keys().find(|name| name.starts_with("turns (")).unwrap();
		assert_eq!(units[turns], "count");
		let values = &metrics["samples"][0]["metrics"];
		let zero = units.keys().find(|name| name.starts_with("zero (")).unwrap();
		assert_eq!(
			values[format!("{file}steady")][zero],
			serde_json::json!({ "value": 0 }),
			"{mode}"
		);
		assert_eq!(
			values[format!("{file}steady")][turns],
			serde_json::json!({ "value": 3 }),
			"{mode}"
		);
		let adds = units.keys().find(|name| name.starts_with("worker_adds (")).unwrap();
		assert_eq!(
			values[format!("{file}threaded")][adds],
			serde_json::json!({ "value": 5, "lower_value": 5, "upper_value": 5 }),
			"{mode}"
		);
	}
}

#[test]
fn rejects_recorded_counter_overflow() {
	let dir = scratch("recorded-overflow");
	let list = dir.join("list");
	let name = "crates/swole/benches/recorded.rs::overflowing[enabled]";
	std::fs::write(&list, format!("{name}\n")).unwrap();
	for mode in ["sim", "quick", "bench"] {
		let metrics = dir.join(format!("{mode}.json"));
		let out = target(
			"recorded",
			&[
				mode,
				"--benchmarks",
				list.to_str().unwrap(),
				"--out",
				metrics.to_str().unwrap(),
			],
		)
		.env(COUNTER_OVERFLOW, "1")
		.output()
		.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		if mode == "quick" && !out.status.success() && err.contains("quick counts with perf counters, and") {
			continue;
		}
		assert!(!out.status.success(), "{mode} reported a wrapped count: {err}");
		assert!(
			err.contains(&format!("{name}: the swole::Counter audit_total overflowed")),
			"{mode}: {err}"
		);
		assert!(!metrics.exists(), "{mode} wrote a measurement after overflow");
	}
}

/// The fingerprint a `sim` of the harness's fixture counted under, built with `RUSTFLAGS` and
/// `--config`s as given, in a target directory of its own so another test's build is not rebuilt.
fn fingerprint_of(rustflags: Option<&str>, config: &[&str]) -> String {
	let mut command = target("fixture", &["sim"]);
	command.env("CARGO_TARGET_DIR", common::tmpdir().join("rustflags-target"));
	// No flags from this host's own environment or Cargo home, so only the ones given count: a
	// home of links to the real one's crates, without its configuration.
	let real = std::env::var_os("CARGO_HOME")
		.map(PathBuf::from)
		.unwrap_or_else(|| Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"));
	let home = common::tmpdir().join("rustflags-cargo-home");
	std::fs::create_dir_all(&home).unwrap();
	for entry in std::fs::read_dir(&real).into_iter().flatten().flatten() {
		let name = entry.file_name();
		if name != "config" && name != "config.toml" && !home.join(&name).exists() {
			std::os::unix::fs::symlink(entry.path(), home.join(&name)).unwrap();
		}
	}
	command
		.env("CARGO_HOME", &home)
		.env_remove("CARGO_ENCODED_RUSTFLAGS")
		.env_remove("RUSTFLAGS");
	if let Some(rustflags) = rustflags {
		command.env("RUSTFLAGS", rustflags);
	}
	for config in config {
		command.args(["--config", config]);
	}
	let out = command.output().unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	let line = err
		.lines()
		.find_map(|line| line.strip_prefix("swole: fingerprint "))
		.unwrap();
	line.to_owned()
}

#[test]
fn counts_the_rustflags_a_build_was_given_in_another_series() {
	let host = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["fingerprint", "sim"])
		.output()
		.unwrap();
	let host = String::from_utf8(host.stdout).unwrap().trim().to_owned();
	// A build with none is the host's alone.
	let none = fingerprint_of(None, &[]);
	assert_eq!(none, host);
	// Flags from the environment, and the same flags from Cargo's configuration, are one series
	// that is not the host's; other flags are another.
	let env = fingerprint_of(Some("--cfg=swole_a"), &[]);
	let config = fingerprint_of(None, &["build.rustflags=['--cfg=swole_a']"]);
	let other = fingerprint_of(None, &["build.rustflags=['--cfg=swole_b']"]);
	assert_ne!(env, none);
	assert_eq!(env, config);
	assert_ne!(other, env);
}

#[test]
fn counts_each_harness_benchmark_alone_without_its_setup() {
	let dir = scratch("harness");
	let metrics = dir.join("metrics.json");
	let report = dir.join("report.json");
	let out = harness(&[
		"sim",
		"--out",
		metrics.to_str().unwrap(),
		"--report",
		report.to_str().unwrap(),
		"--all-details",
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// A benchmark that declares what each call processes reports its instructions per byte or item,
	// but no rate, since sim measures no native time; one that declares none, neither.
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 2);
	// A benchmark that times itself is labeled so, since its count spans what its clock leaves out.
	let entry = |name: &str| report["benchmarks"][format!("crates/swole/benches/fixture.rs::{name}")].clone();
	assert_eq!(entry("timed")["self_timed"], true, "{report:#}");
	assert!(entry("alone").get("self_timed").is_none(), "{report:#}");
	let stdout = String::from_utf8_lossy(&out.stdout);
	assert!(
		stdout.lines().any(|line| line.contains("fixture.rs::timed")
			&& line.contains("time themselves, so each count spans the whole call")),
		"{stdout}"
	);
	let head = |name: &str| report["benchmarks"][format!("crates/swole/benches/fixture.rs::{name}")]["head"].clone();
	for (name, per, amount) in [("sized[2000]", "byte", 2000.0), ("alone", "item", 1000.0)] {
		let head = head(name);
		let instructions = head["instructions"]["value"].as_f64().unwrap();
		let derived = &head[format!("instructions/{per}")];
		assert_eq!(derived["unit"], format!("instructions/{per}"), "{name}: {head}");
		let ratio = derived["value"].as_f64().unwrap() * amount / instructions;
		assert!((ratio - 1.0).abs() < 1e-3, "{name}: {head}");
		assert!(head.get("throughput").is_none(), "{name}: {head}");
		// So does every other count and the call's allocations, but not the most it held at once.
		assert_eq!(
			head[format!("estimated cycles/{per}")]["unit"],
			format!("cycles/{per}"),
			"{name}: {head}"
		);
		assert_eq!(
			head[format!("data reads/{per}")]["unit"],
			format!("events/{per}"),
			"{name}: {head}"
		);
		if head.get("alloc_count").is_some() {
			assert_eq!(
				head[format!("alloc_count/{per}")]["unit"],
				format!("allocations/{per}"),
				"{name}: {head}"
			);
			assert!(head.get(format!("peak_live_bytes/{per}")).is_none(), "{name}: {head}");
		}
	}
	let borrowed = head("borrowed");
	assert!(
		borrowed
			.as_object()
			.unwrap()
			.keys()
			.all(|key| !key.ends_with("/byte") && !key.ends_with("/item")),
		"{borrowed}"
	);
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains("| crates/swole/benches/fixture.rs::sized[2000] | instructions/byte | "),
		"{table}"
	);
	let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
	let metrics = metrics["samples"][0]["metrics"].as_object().unwrap();
	let file = "crates/swole/benches/fixture.rs::";
	let names: Vec<&str> = metrics.keys().map(|name| name.strip_prefix(file).unwrap()).collect();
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
	let count = |name: &str| {
		let measures = metrics[&format!("{file}{name}")].as_object().unwrap();
		let (_, instructions) = measures
			.iter()
			.find(|(measure, _)| measure.starts_with("instructions ("))
			.unwrap();
		instructions["value"].as_u64().unwrap()
	};
	let alone = count("alone");
	assert!(alone > 1000, "{alone}");
	let near = |name: &str, expected: u64| {
		let ratio = count(name) as f64 / expected as f64;
		assert!(
			(0.9..1.1).contains(&ratio),
			"{name}: {} against {expected}",
			count(name)
		);
	};
	// Every one spins a thousand times but the larger sized ones; a setup's or a step's million
	// spins and its input's free would count a thousand times as much, were they counted.
	near("sized[1000]", alone);
	near("sized[2000]", 2 * alone);
	near("sized[4000]", 4 * alone);
	near("unstable[1000]", alone);
	near("unstable[8000]", 8 * alone);
	near("borrowed", alone);
	near("dropped", alone);
	near("generic[4000]", alone);
	near("word[word]", alone);
	near("stepped", alone);
	near("timed", alone);
	near("inner::nested[a]", alone);
	near("inner::nested[bc]", alone);

	// A list counts only what it names, and fails, before counting any, on a name none has.
	std::fs::write(dir.join("list"), format!("{file}sized[2000]\n")).unwrap();
	let only = dir.join("only.json");
	let out = harness(&[
		"sim",
		"--benchmarks",
		dir.join("list").to_str().unwrap(),
		"--out",
		only.to_str().unwrap(),
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let only: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(only).unwrap()).unwrap();
	let only = only["samples"][0]["metrics"].as_object().unwrap();
	assert_eq!(only.keys().collect::<Vec<_>>(), [&format!("{file}sized[2000]")]);
	std::fs::write(dir.join("list"), format!("{file}sized[3000]\n")).unwrap();
	let out = harness(&["sim", "--benchmarks", dir.join("list").to_str().unwrap()]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		err.contains(&format!("no benchmark is named {file}sized[3000]")),
		"{err}"
	);
	// Allowed, it counts the one there.
	std::fs::write(dir.join("list"), format!("{file}sized[2000]\n{file}sized[3000]\n")).unwrap();
	let some = dir.join("some.json");
	let out = harness(&[
		"sim",
		"--benchmarks",
		dir.join("list").to_str().unwrap(),
		"--allow-missing",
		"--out",
		some.to_str().unwrap(),
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let some: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(some).unwrap()).unwrap();
	let some = some["samples"][0]["metrics"].as_object().unwrap();
	assert_eq!(some.keys().collect::<Vec<_>>(), [&format!("{file}sized[2000]")]);
}

/// Each count and name of the table `run` prints.
fn table(stdout: &[u8]) -> std::collections::BTreeMap<String, u64> {
	rows(stdout).map(|(name, count, _)| (name, count)).collect()
}

/// Each name of the table `run` prints whose count is sampled (`~`).
fn sampled(stdout: &[u8]) -> Vec<String> {
	rows(stdout)
		.filter(|(_, _, sampled)| *sampled)
		.map(|(name, _, _)| name)
		.collect()
}

/// Each row of the table `run` prints: its name, count, and whether the count is sampled.
fn rows(stdout: &[u8]) -> impl Iterator<Item = (String, u64, bool)> {
	String::from_utf8_lossy(stdout)
		.lines()
		.map_while(|line| {
			let (count, rest) = line.trim_start().split_once("  ")?;
			// A sampled count's least and most follow its name.
			let name = rest.split("  ").next()?;
			let (count, sampled) = match count.strip_prefix('~') {
				Some(count) => (count, true),
				None => (count, false),
			};
			Some((name.to_owned(), count.parse().ok()?, sampled))
		})
		.collect::<Vec<_>>()
		.into_iter()
}

/// The fixture's benchmarks that run another thread.
const THREADED: [&str; 3] = ["handed", "spawned[100000]", "spawned[10000]"];

/// A file naming each of the fixture's benchmarks that runs no other thread, one a line.
fn single_threaded(dir: &Path) -> PathBuf {
	let file = "crates/swole/benches/fixture.rs::";
	let names = [
		"alone",
		"borrowed",
		"dropped",
		"generic[4000]",
		"inner::nested[a]",
		"inner::nested[bc]",
		"sized[1000]",
		"sized[2000]",
		"sized[4000]",
		"slept",
		"stepped",
		"timed",
		"unstable[1000]",
		"unstable[8000]",
		"word[word]",
	];
	let list = dir.join("single-threaded");
	std::fs::write(&list, names.map(|name| format!("{file}{name}\n")).concat()).unwrap();
	list
}

/// On a host that exposes perf counters, they count what Valgrind does: the calling thread's
/// exactly, read in user space, for a benchmark that runs no other thread, and every thread's,
/// sampled, with counters each inherits, for one that does. On one that exposes none, as a hosted
/// CI runner, the run fails, saying so.
#[test]
fn counts_with_perf_counters_what_valgrind_does() {
	let dir = scratch("quick-single");
	let file = "crates/swole/benches/fixture.rs::";
	let report = dir.join("report.json");
	let out = harness(&["quick", "--report", report.to_str().unwrap()]);
	let err = String::from_utf8_lossy(&out.stderr);
	if !out.status.success() && err.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(out.status.success(), "{err}");
	// Each counter's share of a byte, of a benchmark that declares its bytes.
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
	let head = &report["benchmarks"][format!("{file}sized[2000]")]["head"];
	let instructions = head["instructions:u"]["value"].as_f64().unwrap();
	let per_byte = head["instructions:u/byte"]["value"].as_f64().unwrap();
	assert!((per_byte * 2000.0 / instructions - 1.0).abs() < 1e-3, "{head}");
	assert!(head.get("throughput").is_none(), "{head}");
	assert_eq!(
		report["benchmarks"][format!("{file}timed")]["self_timed"],
		true,
		"{report:#}"
	);
	let all = table(&out.stdout);
	let sim = harness(&["sim"]);
	assert!(sim.status.success(), "{}", String::from_utf8_lossy(&sim.stderr));
	let valgrind = table(&sim.stdout);
	assert_eq!(all.keys().collect::<Vec<_>>(), valgrind.keys().collect::<Vec<_>>());
	assert_eq!(all.len(), 18);
	// The threaded ones alone are sampled, each counting the other thread's spins as Valgrind
	// does, within what the scheduler and the thread's start move.
	let threaded: Vec<String> = THREADED.iter().map(|name| format!("{file}{name}")).collect();
	assert_eq!(sampled(&out.stdout), threaded);
	assert!(
		out.stdout.windows(b"(~)".len()).any(|window| window == b"(~)"),
		"{}",
		String::from_utf8_lossy(&out.stdout)
	);
	for name in &threaded {
		let (count, under) = (all[name], valgrind[name]);
		let ratio = count as f64 / under as f64;
		assert!(
			(0.97..1.03).contains(&ratio),
			"{name}: {count} natively, {under} under Valgrind"
		);
	}
	assert!(all[&format!("{file}handed")] > 400_000, "{all:?}");
	assert!(all[&format!("{file}spawned[100000]")] > 400_000, "{all:?}");
	let list = single_threaded(&dir);
	let list = list.to_str().unwrap();
	let perf: std::collections::BTreeMap<String, u64> =
		all.into_iter().filter(|(name, _)| !threaded.contains(name)).collect();
	assert_eq!(perf.len(), 15);
	for (name, &count) in &perf {
		// The same instructions, but for each bracket's own few dozen.
		let under = valgrind[name];
		assert!(
			count.abs_diff(under) < 100,
			"{name}: {count} natively, {under} under Valgrind"
		);
	}
	// A count reads the counters in user space, the same few instructions around every call,
	// whatever follows it, and exactly so on every run.
	let (alone, dropped) = (perf[&format!("{file}alone")], perf[&format!("{file}dropped")]);
	assert!(alone.abs_diff(dropped) < 16, "{alone} {dropped}");
	// A call that sleeps leaves the CPU and its counters move, which moves its count not at all:
	// it is as far from Valgrind's as `alone`'s.
	let gap = |name: &str| {
		let name = format!("{file}{name}");
		perf[&name] as i64 - valgrind[&name] as i64
	};
	assert!(
		gap("slept").abs_diff(gap("alone")) < 16,
		"{} {}",
		gap("slept"),
		gap("alone")
	);
	// Repeat counts stay tight for short calls (at most a few instructions if a hardware interrupt
	// lands under load) and close for longer ones.
	let again = table(&harness(&["quick", "--benchmarks", list]).stdout);
	assert_eq!(perf.keys().collect::<Vec<_>>(), again.keys().collect::<Vec<_>>());
	let short = perf.values().filter(|&&count| count < 5000).count();
	assert_eq!(short, 12, "{perf:?}");
	for (name, &count) in &perf {
		let other = again[name];
		if count < 5000 {
			assert!(count.abs_diff(other) <= 4, "{name}: {count} then {other}");
		} else {
			assert!(count.abs_diff(other) < 16, "{name}: {count} then {other}");
		}
	}
}

#[test]
fn repeats_a_count_that_reads_randomness_and_the_clock() {
	let dir = scratch("noisy");
	let count = |out: &str| {
		let run = bench(&dir, "noisy=1000", "", &["--out", out]);
		assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
		std::fs::read(dir.join(out)).unwrap()
	};
	// Each run would otherwise draw one of a million counts.
	assert_eq!(count("one.json"), count("two.json"));
}

#[test]
fn fails_on_a_process_that_never_loaded_the_preload() {
	let dir = scratch("bypass");
	let out = bench(&dir, "a=10", "env -u LD_PRELOAD", &[]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("never loaded swole's preload"), "{err}");
}

#[test]
fn fails_on_a_timer_armed_at_an_absolute_time() {
	let dir = scratch("abstimer");
	let out = bench(&dir, "abstimer=10", "", &[]);
	assert!(
		!out.status.success(),
		"a timer the kernel reads on the host's clock was counted"
	);
}

/// Each benchmark's instructions and estimated cycles in a `--report`.
fn counted(report: &Path) -> Vec<(String, f64, f64)> {
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
	let benchmarks = report["benchmarks"].as_object().unwrap();
	benchmarks
		.iter()
		.map(|(name, side)| {
			let head = &side["head"];
			let value = |measure: &str| {
				head[measure]["value"]
					.as_f64()
					.unwrap_or_else(|| panic!("{name}: {head}"))
			};
			(name.clone(), value("instructions"), value("estimated cycles"))
		})
		.collect()
}

/// The harness's `hardware` target spins as many times as its setup's `rdtsc`, `rdtscp`, `rdrand`,
/// and `rdseed` say, and fails unless its own `SIGILL` handler gets the `ud2` it runs, so its counts
/// repeat only when sim patches those instructions, emulates them, and forwards every other `SIGILL`;
/// its jobs patch at once on the second run, where a staged binary held open for writing would fail
/// with `ETXTBSY`. Its `mask` benchmark spins only when its process sees sim's RDRAND mask.
#[test]
fn repeats_counts_whose_setup_reads_the_cpus_clock_and_randomness() {
	let dir = scratch("hardware");
	let run = |jobs: &str| {
		let report = dir.join(format!("jobs-{jobs}.json"));
		let out = target(
			"hardware",
			&["sim", "--jobs", jobs, "--report", report.to_str().unwrap()],
		)
		.output()
		.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		counted(&report)
	};
	let first = run("1");
	assert_eq!(first.len(), 5, "{first:?}");
	assert_eq!(first, run("4"));
	// The process saw the RDRAND mask, so its setup made the call spin a thousand times.
	let (_, masked, _) = first.iter().find(|(name, _, _)| name.ends_with("::mask")).unwrap();
	assert!(*masked > 1000.0, "{first:?}");
	// The patches went into a copy: the executable Cargo built still reads the CPU itself.
	let deps = common::tmpdir().join("harness-target/release/deps");
	let built: Vec<_> = std::fs::read_dir(&deps)
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.filter(|path| {
			let name = path.file_name().unwrap().to_str().unwrap();
			name.starts_with("hardware-") && path.extension().is_none()
		})
		.collect();
	assert!(!built.is_empty(), "no hardware executable in {}", deps.display());
	for exe in built {
		let out = Command::new("objdump").arg("-d").arg(&exe).output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let text = String::from_utf8_lossy(&out.stdout);
		for instruction in ["rdtsc", "rdtscp", "rdrand", "rdseed"] {
			assert!(
				text.lines()
					.any(|line| line.split_whitespace().any(|word| word == instruction)),
				"{} lost its {instruction}",
				exe.display()
			);
		}
	}
}

/// A target that sets the variable sim masks RDRAND with would pick its own code under the count.
#[test]
fn fails_on_a_target_that_sets_the_rdrand_mask_itself() {
	let out = target("hardware", &["sim", "--jobs", "1"])
		.env("OPENSSL_ia32cap", "~0x200000000000000")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{err}");
	assert!(
		err.contains("OPENSSL_ia32cap is set to ~0x200000000000000, but sim sets it to ~0x4000000000000000"),
		"{err}"
	);
}

/// An emulated read inside a measured call would count the handler's instructions, so it fails.
/// A scratch package of its own, since a target that always fails would fail any `sim` of
/// swole's workspace.
#[test]
fn fails_on_a_cpu_clock_or_randomness_read_inside_a_measured_call() {
	use std::io::Write;

	let dir = scratch("hardware-measured");
	package(&dir, "measured", "x", &[]);
	let repo = dir.join("measured");
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("Cargo.toml"))
		.unwrap()
		.write_all(b"\n[workspace]\n")
		.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/x.rs"),
		r#"
#[swole::bench]
fn clock() -> u64 {
	let (lo, hi): (u32, u32);
	// SAFETY: rdtsc only writes edx:eax.
	unsafe { std::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
	u64::from(hi) << 32 | u64::from(lo)
}

#[swole::bench]
fn random() -> u64 {
	let value: u64;
	// SAFETY: rdrand writes its register and the flags alone; a failed read returns zero.
	unsafe { std::arch::asm!("rdrand {v}", v = out(reg) value, options(nomem, nostack)) };
	value
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	for (bench, instruction) in [("clock", "rdtsc"), ("random", "rdrand")] {
		let list = dir.join(bench);
		std::fs::write(&list, format!("benches/x.rs::{bench}\n")).unwrap();
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args([
				"sim",
				"--no-cache",
				"--jobs",
				"1",
				"--benchmarks",
				list.to_str().unwrap(),
			])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("hardware-measured-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{err}");
		assert!(
			err.contains(&format!("{instruction} at 0x")) && err.contains("ran inside a measured call"),
			"{err}"
		);
	}
}

/// Runs git in `dir` under a fixed identity, returning its stdout.
fn git(dir: &Path, args: &[&str]) -> String {
	let out = Command::new("git")
		.args([
			"-c",
			"user.name=test",
			"-c",
			"user.email=test@localhost",
			"-c",
			"commit.gpgsign=false",
		])
		.args(args)
		.current_dir(dir)
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"git {args:?}: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	String::from_utf8(out.stdout).unwrap()
}

#[test]
fn compares_a_base_with_every_change_in_the_working_tree_from_one_directory() {
	let repo = scratch("compare");
	let cache = scratch("compare-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::write(repo.join("a.list"), "cwd=1000,a=1000,").unwrap();
	// Each side's list takes as many bytes, since the shell exports it past swole's padding: a
	// longer one moves the fixture's stack, and with it the cache lines its counts miss on.
	std::fs::write(repo.join("d.list"), "d=10000,").unwrap();
	std::fs::write(repo.join(".gitignore"), "Cargo.lock\n").unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Changed but unstaged, staged only, untracked, and deleted.
	std::fs::write(repo.join("a.list"), "cwd=1000,a=2000,").unwrap();
	std::fs::write(repo.join("c.list"), "c=3,").unwrap();
	git(&repo, &["add", "c.list"]);
	std::fs::write(repo.join("b.list"), "b=5,").unwrap();
	std::fs::remove_file(repo.join("d.list")).unwrap();
	let status = git(&repo, &["status", "--porcelain"]);
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "HEAD", "--program", &program("$(cat *.list)", "")])
		// Each side's build resolves its own ignored lockfile, never the side's before.
		.args(["--build", "! test -e Cargo.lock && touch Cargo.lock"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let table = String::from_utf8(out.stdout).unwrap();
	let change = |name: &str| {
		let row = table
			.lines()
			.find(|row| row.starts_with(&format!("| {name} |")))
			.unwrap_or_else(|| panic!("no {name} in {table}"));
		// The change, before any likely cause.
		row.split('|').nth(4).unwrap().trim().to_owned()
	};
	// Both sides count from one working directory, whose path is in the count. A program's
	// threads swole cannot see, so each count is sampled, and compares by its spread.
	assert_eq!(change("cwd"), "~+0.00% (within spread)");
	let a = change("a");
	assert!(a.starts_with('+') && a.ends_with("(beyond spread)"), "{table}");
	assert_eq!(change("b"), "added");
	assert_eq!(change("c"), "added");
	assert_eq!(change("d"), "removed");
	// The caller's index, working tree, and stash are as they were.
	assert_eq!(git(&repo, &["status", "--porcelain"]), status);
	assert_eq!(git(&repo, &["stash", "list"]), "");
}

/// Writes a workspace package `name` under `repo` with one harness benchmark target, `bench`,
/// which needs the package's features `needs`.
fn package(repo: &Path, name: &str, bench: &str, needs: &[&str]) {
	let dir = repo.join(name);
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	let features: String = needs.iter().map(|f| format!("{f} = []\n")).collect();
	std::fs::write(
		dir.join("Cargo.toml"),
		format!(
			"[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[features]\n{features}\n\
			 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n\
			 [[bench]]\nname = \"{bench}\"\nharness = false\nrequired-features = {needs:?}\n"
		),
	)
	.unwrap();
	std::fs::create_dir_all(dir.join("src")).unwrap();
	std::fs::write(dir.join("src/lib.rs"), "").unwrap();
	std::fs::write(
		dir.join("benches").join(format!("{bench}.rs")),
		"#[swole::bench]\nfn spin() -> u64 {\n\t(0..1000u64).map(std::hint::black_box).sum()\n}\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
}

#[test]
fn sim_rejects_counts_for_another_benchmark() {
	use std::io::Write;

	let dir = scratch("sim-mismatched-names");
	package(&dir, "fixture", "x", &[]);
	let repo = dir.join("fixture");
	// Cargo's default target/tmp places this scratch package inside swole's workspace.
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("Cargo.toml"))
		.unwrap()
		.write_all(b"\n[workspace]\n")
		.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::create_dir_all(repo.join("benches/support")).unwrap();
	std::fs::write(
		repo.join("benches/support/callgrind.rs"),
		include_str!("common/callgrind.rs"),
	)
	.unwrap();
	let source = repo.join("benches/x.rs");
	std::fs::write(
		&source,
		r#"
#[path = "support/callgrind.rs"]
mod callgrind;

#[swole::bench]
fn spin() -> u64 { std::hint::black_box(42) }

fn main() {
	if std::env::var_os("SWOLE_TEST_LIST_OTHER").is_some() {
		// Lists `other`, then dumps its count under `spin`'s name.
		if std::env::var_os("SWOLE_LIST").is_some() {
			println!("swole version {}\nswole ran other", std::env::var("SWOLE_VERSION").unwrap());
		} else {
			use callgrind::*;
			request(ZERO_STATS, 0);
			request(START_INSTRUMENTATION, 0);
			// Crosses a basic block once Callgrind instruments.
			for i in 0..std::hint::black_box(100) {
				std::hint::black_box(i);
			}
			request(STOP_INSTRUMENTATION, 0);
			request(DUMP_STATS_AT, c"benches/x.rs::spin".as_ptr() as u64);
		}
		return;
	}
	swole::main();
	println!("swole recorded 1 turns unmeasured");
}
"#,
	)
	.unwrap();
	for (list_other, reason) in [
		(
			true,
			"other should measure itself alone, but measured [benches/x.rs::spin]",
		),
		(
			false,
			"recorded counts of unmeasured, which Valgrind counted nothing of",
		),
	] {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		if list_other {
			command.env("SWOLE_TEST_LIST_OTHER", "1");
		} else {
			command.env_remove("SWOLE_TEST_LIST_OTHER");
		}
		let out = command
			.args(["sim", "--no-cache"])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("sim-mismatched-names-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(reason), "{err}");
	}
}

/// `quick` runs each benchmark target from a copy of its own, made once per run: a build that
/// relinks the executable Cargo built mid-run, as a concurrent `cargo` of a shared target
/// directory can, then neither fails a later process's exec with `ETXTBSY` in the linker's
/// rename-to-close window nor swaps the binary that process measures. Here the first process that
/// measures replaces Cargo's executable with a script that fails, as the linker renames a new one
/// over it, before the native heap pass and any later pass launch.
#[test]
fn quick_runs_a_copy_of_a_target_relinked_mid_run() {
	use std::io::Write;

	let dir = scratch("quick-relinked");
	package(&dir, "relinked", "x", &[]);
	let repo = dir.join("relinked");
	// Cargo's default target/tmp places this scratch package inside swole's workspace.
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("Cargo.toml"))
		.unwrap()
		.write_all(b"\n[workspace]\n")
		.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/x.rs"),
		r##"
#[swole::bench]
fn spin() -> u64 { std::hint::black_box(42) }

fn main() {
	if std::env::var_os("SWOLE_LIST").is_none() {
		let deps = std::path::PathBuf::from(std::env::var_os("SWOLE_TEST_RELINK").unwrap());
		let built = std::fs::read_dir(&deps)
			.unwrap()
			.map(|entry| entry.unwrap().path())
			.find(|path| {
				let name = path.file_name().unwrap().to_str().unwrap();
				name.starts_with("x-") && !name.contains('.')
			})
			.unwrap();
		let first = std::fs::read(&built).unwrap() != b"#!/bin/sh\nexit 3\n";
		if first {
			use std::os::unix::fs::PermissionsExt;
			let next = deps.join("relinked.tmp");
			std::fs::write(&next, "#!/bin/sh\nexit 3\n").unwrap();
			std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o755)).unwrap();
			std::fs::rename(&next, &built).unwrap();
		}
	}
	swole::main();
}
"##,
	)
	.unwrap();
	let target = dir.join("target");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["quick", "--no-cache"])
		.current_dir(&repo)
		.env("CARGO_TARGET_DIR", &target)
		.env("CARGO_NET_OFFLINE", "true")
		.env("SWOLE_TEST_RELINK", target.join("release/deps"))
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	if !out.status.success() && err.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(out.status.success(), "{err}");
	// The relink happened, so every process after the first ran swole's copy.
	let relinked = std::fs::read_dir(target.join("release/deps"))
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.filter(|path| std::fs::read(path).is_ok_and(|bytes| bytes == b"#!/bin/sh\nexit 3\n"))
		.count();
	assert_eq!(relinked, 1, "{err}");
}

/// The library of a package whose benchmark calls `encode` and `decode`, the second spending
/// `rounds` on each call, neither inlined.
fn codec(rounds: u64) -> String {
	format!(
		"pub const ROUNDS: u64 = {rounds};\n\n\
		 #[inline(never)]\npub fn encode(n: u64) -> u64 {{\n\t(0..n).fold(0, |a, b| std::hint::black_box(a ^ b))\n}}\n\n\
		 #[inline(never)]\npub fn decode(n: u64) -> u64 {{\n\t(0..n * ROUNDS).fold(0, |a, b| std::hint::black_box(a + b))\n}}\n\n\
		 #[inline(never)]\npub fn keep(n: u64) -> Vec<Box<u64>> {{\n\t(0..n * ROUNDS).map(Box::new).collect()\n}}\n"
	)
}

#[test]
fn names_the_function_whose_work_changed_beside_each_changed_benchmark() {
	let repo = scratch("compare-functions");
	let cache = scratch("compare-functions-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	std::fs::write(repo.join("a/src/lib.rs"), codec(1)).unwrap();
	std::fs::write(
		repo.join("a/benches/x.rs"),
		"static ROUNDS: swole::Counter = swole::Counter::new(\"rounds\");\n\n\
		 #[swole::bench]\nfn codec() -> u64 {\n\tROUNDS.add(a::ROUNDS);\n\ta::encode(std::hint::black_box(1000)) + a::decode(std::hint::black_box(1000))\n}\n\n\
		 #[swole::bench]\nfn steady() -> u64 {\n\ta::encode(std::hint::black_box(1000))\n}\n\n\
		 #[swole::bench]\nfn kept() -> Vec<Box<u64>> {\n\ta::keep(std::hint::black_box(2))\n}\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Only `decode` does more, in a file of the same size, edited as soon as it was committed.
	std::fs::write(repo.join("a/src/lib.rs"), codec(3)).unwrap();
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "HEAD"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.env("CARGO_TARGET_DIR", common::tmpdir().join("compare-functions-target"))
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let stdout = String::from_utf8(out.stdout).unwrap();
	let (_, shifted) = stdout
		.split_once("Functions behind each change")
		.unwrap_or_else(|| panic!("{stdout}"));
	let rows = |measure: &str| -> Vec<&str> {
		shifted
			.lines()
			.filter(|row| row.starts_with("| a/benches/x.rs::codec |") && row.contains(&format!("| {measure} |")))
			.collect()
	};
	// Only `decode` ran more instructions, and the unchanged benchmark has none to attribute. A
	// cache measure may name more: moving `decode`'s code can move where `encode`'s lands.
	for measure in ["instructions", "estimated cycles", "data reads"] {
		let rows = rows(measure);
		assert!(
			rows.first().is_some_and(|row| row.contains("`a::decode`")),
			"{measure}: {shifted}"
		);
	}
	assert_eq!(rows("instructions").len(), 1, "{shifted}");
	// What the benchmark recorded compares as any other measure does.
	assert!(
		stdout.contains("| a/benches/x.rs::codec | rounds | 1 | 3 | +200.00% |\n"),
		"{stdout}"
	);
	assert!(
		!shifted.contains("| a/benches/x.rs::steady | instructions |"),
		"{shifted}"
	);
	// `keep` allocates four boxes more, beside the one `Vec` it collects them into, all through
	// Rust's allocation shim, and the sites name it.
	let (_, sites) = stdout
		.split_once("Sites behind each allocation change")
		.unwrap_or_else(|| panic!("{stdout}"));
	let rows: Vec<&str> = sites.lines().filter(|row| row.starts_with("| a/")).collect();
	assert_eq!(rows.len(), 1, "{sites}");
	assert!(
		rows[0].starts_with("| a/benches/x.rs::kept | `a::keep` → `") && rows[0].ends_with("| 3 | 7 | +4 (+133.33%) |"),
		"{sites}"
	);

	// Alone, the working tree's run names each benchmark's hottest functions and their callers,
	// from the records the comparison kept.
	let report = repo.join("report.json");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--report", report.to_str().unwrap()])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.env("CARGO_TARGET_DIR", common::tmpdir().join("compare-functions-target"))
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let stdout = String::from_utf8(out.stdout).unwrap();
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let hot = report["benchmarks"]["a/benches/x.rs::codec"]["functions"]
		.as_array()
		.unwrap_or_else(|| panic!("{report}"))
		.clone();
	// `decode` does three times `encode`'s work, each called once by the benchmark, and the shares,
	// hottest first, are of the benchmark's estimated cycles.
	let named: Vec<&str> = hot.iter().map(|hot| hot["function"].as_str().unwrap()).collect();
	assert_eq!(named[..2], ["a::decode", "a::encode"], "{hot:#?}");
	let decode = &hot[0];
	assert_eq!(decode["object"], "x", "{decode}");
	let caller = &decode["callers"][0];
	assert_eq!(
		(&caller["function"], &caller["calls"]),
		(&"x::codec".into(), &1.into()),
		"{decode}"
	);
	assert!(
		caller["inclusive"]["estimated cycles"].as_u64() >= decode["self"]["estimated cycles"].as_u64(),
		"{decode}"
	);
	let shares: Vec<f64> = hot.iter().map(|hot| hot["share"].as_f64().unwrap()).collect();
	assert!(
		shares.is_sorted_by(|a, b| a >= b) && shares.iter().sum::<f64>() <= 1.0,
		"{shares:?}"
	);
	assert!(shares[0] > 0.5, "{shares:?}");
	assert!(
		stdout
			.lines()
			.any(|row| row.starts_with("| a/benches/x.rs::codec | a::decode | x | ")
				&& row.ends_with("| x::codec (1 call) |")),
		"{stdout}"
	);
}

#[test]
fn compares_a_selection_only_one_side_has() {
	let repo = scratch("compare-select");
	let cache = scratch("compare-select-cache");
	git(&repo, &["init", "--quiet"]);
	// The runner's own lockfile, so the workspace resolves the harness's dependencies as the
	// runner's build already has, offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// The head adds a package whose benchmark target needs a feature.
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "b", "y", &["f"]);
	// Compare from `dir`, in `mode`, with the `cargo` args.
	let run = |dir: &Path, mode: &str, cargo: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args([mode, "HEAD"])
			.arg("--")
			.args(cargo)
			.current_dir(dir)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("compare-select-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap()
	};
	let compare = |cargo: &[&str]| run(&repo, "sim", cargo);
	let out = compare(&["-p", "a", "--package=b", "--bench", "x", "--bench=y", "-F", "b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no -p b"), "{err}");
	assert!(err.contains("HEAD has no --bench y"), "{err}");
	assert!(err.contains("feature b/f"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = |table: &str, name: &str| {
		table
			.lines()
			.find(|row| row.starts_with(&format!("| {name}/benches/")))
			.unwrap_or_else(|| panic!("no {name} in {table}"))
			.to_owned()
	};
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// The head's package alone: the base selects nothing, rather than every benchmark.
	let out = compare(&["-p", "b", "--features", "b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has nothing the cargo args select"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// So does a manifest only the head has.
	let out = compare(&["--manifest-path", "b/Cargo.toml", "--features", "f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no --manifest-path b/Cargo.toml"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// So does the directory of a package only the head has, even once a run left the head's
	// build output in it.
	for _ in 0..2 {
		let out = run(&repo.join("b"), "sim", &["--features", "f"]);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(out.status.success(), "{err}");
		let table = String::from_utf8(out.stdout).unwrap();
		assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
		assert!(row(&table, "b").ends_with("| added |"), "{table}");
	}

	// Under perf counters, the empty side carries the counted side's fingerprint.
	let out = run(&repo, "quick", &["-p", "b", "--features", "b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	if out.status.success() {
		assert!(row(&String::from_utf8(out.stdout).unwrap(), "b").ends_with("| added |"));
	} else {
		assert!(err.contains("quick counts with perf counters, and"), "{err}");
	}

	// Without `-p`, the base leaves out the feature of a package it lacks.
	let out = compare(&["--workspace", "--features", "b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no feature b/f"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// Beside `--benches`, a target the base lacks leaves it every other target.
	let out = compare(&["-p", "a", "-p", "b", "--bench", "y", "--benches", "-F", "b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// A selector neither side has still fails.
	let out = compare(&["-p", "a", "-p", "c"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(err.contains("neither HEAD nor the working tree has -p c"), "{err}");
	// Even beside a manifest only one side has.
	let out = compare(&["--manifest-path", "b/Cargo.toml", "-p", "b", "-p", "c"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(err.contains("neither HEAD nor the working tree has -p c"), "{err}");
}

/// A target that lists no benchmark, its `#[bench]`es all compiled out or of empty args, or a plain `main` as
/// Criterion's before a rewrite, adds none and is named, on either side of a compare; a run
/// left with no benchmark still fails.
#[test]
fn counts_a_target_that_lists_no_benchmark_as_none() {
	let repo = scratch("empty-targets");
	let cache = scratch("empty-targets-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	let real = std::fs::read_to_string(repo.join("a/benches/x.rs")).unwrap();
	let manifest = repo.join("a/Cargo.toml");
	let mut toml = std::fs::read_to_string(&manifest).unwrap();
	toml.push_str("\n[[bench]]\nname = \"none\"\nharness = false\n");
	std::fs::write(&manifest, toml).unwrap();
	std::fs::write(
		repo.join("a/benches/none.rs"),
		"#[cfg(any())]\n#[swole::bench]\nfn gone() {}\n\n#[swole::bench(args = Vec::<u32>::new())]\nfn absent(_: u32) {}\n\nfn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	// The base's `x` is a plain `main`, as a Criterion target's that prints nothing swole reads.
	std::fs::write(repo.join("a/benches/x.rs"), "fn main() {}\n").unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	std::fs::write(repo.join("a/benches/x.rs"), real).unwrap();
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("empty-targets-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap()
	};
	let named = |err: &str, target: &str| err.contains(&format!("benchmark target {target} lists no benchmark"));

	let out = run(&["sim"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(named(&err, "none"), "{err}");
	assert!(String::from_utf8_lossy(&out.stdout).contains("| a/benches/x.rs::spin |"));

	// Both of the base's targets list none, so its benchmark is the head's alone.
	let out = run(&["sim", "HEAD"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(named(&err, "x") && named(&err, "none"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = table.lines().find(|row| row.starts_with("| a/benches/x.rs::spin |"));
	assert!(row.is_some_and(|row| row.ends_with("| added |")), "{table}");

	// A run of only targets that list none, alone or compared, measured nothing.
	for args in [
		&["sim", "--", "--bench", "none"][..],
		&["sim", "HEAD", "--", "--bench", "none"],
	] {
		let out = run(args);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{args:?}");
		assert!(err.contains("no benchmark ran"), "{args:?}: {err}");
	}
}

/// A benchmark whose args check what the CPU has, as one gated on a feature Valgrind hides does,
/// lists natively and not under Valgrind: `sim` counts the rest, saying which it skipped and why,
/// and fails where `--benchmarks` names it, unless `--allow-missing`.
#[test]
fn skips_a_benchmark_only_the_host_lists_and_fails_on_naming_it() {
	let repo = scratch("valgrind-hides");
	let cache = scratch("valgrind-hides-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	// The base's `gated` lists everywhere.
	let source = |gate: &str| {
		format!(
			"fn native() -> Vec<u32> {{\n\t{gate}\n}}\n\n\
			 #[swole::bench(args = native())]\nfn gated(n: u32) -> u32 {{\n\tstd::hint::black_box(n)\n}}\n\n\
			 #[swole::bench]\nfn spin() -> u64 {{\n\t(0..1000u64).map(std::hint::black_box).sum()\n}}\n\n\
			 fn main() {{\n\tswole::main();\n}}\n"
		)
	};
	std::fs::write(repo.join("a/benches/x.rs"), source("vec![1]")).unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Valgrind's launcher preloads its own library into each process it runs, which stands in for
	// a CPU feature it hides on every host. `y` lists only its fallback, and only under Valgrind.
	let manifest = repo.join("a/Cargo.toml");
	let toml = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, toml + "\n[[bench]]\nname = \"y\"\nharness = false\n").unwrap();
	let valgrind = "std::env::var(\"LD_PRELOAD\").is_ok_and(|preload| preload.contains(\"vgpreload\"))";
	std::fs::write(
		repo.join("a/benches/y.rs"),
		format!(
			"fn fallback() -> Vec<u32> {{\n\tif {valgrind} {{ vec![2] }} else {{ Vec::new() }}\n}}\n\n\
			 #[swole::bench(args = fallback())]\nfn slow(n: u32) -> u32 {{\n\tstd::hint::black_box(n)\n}}\n\n\
			 fn main() {{\n\tswole::main();\n}}\n"
		),
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/x.rs"),
		source(&format!("if {valgrind} {{ Vec::new() }} else {{ vec![1] }}")),
	)
	.unwrap();
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("valgrind-hides-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap()
	};
	let gated = "a/benches/x.rs::gated[1]";
	let skipped = format!("skipped {gated} listed natively, absent under Valgrind; ");

	let out = run(&["list"]);
	assert!(String::from_utf8_lossy(&out.stdout).contains(gated));

	let out = run(&["sim", "--no-cache", "--report", "report.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains(&skipped), "{err}");
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains("| a/benches/x.rs::spin |")
			&& table.contains("| a/benches/y.rs::slow[2] |")
			&& !table.contains(gated),
		"{table}"
	);
	let report: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(repo.join("report.json")).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 2);
	assert_eq!(report["skipped_by_valgrind"], serde_json::json!([gated]));
	assert!(report["hidden_cpu_features"].is_array(), "{report}");
	// The run's capabilities name the features Valgrind hides, as swole doctor does.
	let capabilities = &report["capabilities"];
	assert_eq!(capabilities["schema_version"], 1, "{capabilities}");
	assert_eq!(
		capabilities["checks"][0]["name"], "valgrind_cpu_features",
		"{capabilities}"
	);
	let hidden = report["hidden_cpu_features"].as_array().unwrap();
	assert_eq!(
		capabilities["degraded"].as_array().unwrap().is_empty(),
		hidden.is_empty(),
		"{capabilities}"
	);
	// The allocation pass runs under Valgrind too, so it counts the fallback only Valgrind lists.
	let slow = &report["benchmarks"]["a/benches/y.rs::slow[2]"]["head"];
	assert_eq!(slow["alloc_count"]["value"], 0, "{slow}");

	std::fs::write(repo.join("list"), format!("{gated}\na/benches/x.rs::spin\n")).unwrap();
	let out = run(&["sim", "--no-cache", "--benchmarks", "list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under Valgrind")) && !err.contains("skipped"),
		"{err}"
	);

	let out = run(&["sim", "--no-cache", "--benchmarks", "list", "--allow-missing"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(
		err.contains(&skipped) && !err.contains("no benchmark is named"),
		"{err}"
	);
	assert!(String::from_utf8_lossy(&out.stdout).contains("| a/benches/x.rs::spin |"));

	// The base counts it, and the working tree's Valgrind does not: still not a removal.
	let out = run(&["sim", "HEAD", "--no-cache", "--benchmarks", "list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under Valgrind")) && !err.contains("skipped"),
		"{err}"
	);

	// `inspect` profiles what `sim` lists.
	let out = run(&["inspect", "y.rs::slow"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let out = run(&["inspect", gated]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under Valgrind")),
		"{err}"
	);
}

/// The path outside every checkout, the build, the Nix store, and the temporary directories that
/// `reader`'s `host` benchmark stats, one for each test process, in the home directory.
fn host_path() -> PathBuf {
	let home = std::env::var_os("HOME").expect("the test toggles a path in HOME");
	Path::new(&home).join(format!(".swole-envfp-host-{}", std::process::id()))
}

/// A workspace whose benchmarks read the environment and a file: `branch` runs as many
/// iterations as a variable read in its setup and one compiled in with `option_env!` have bytes,
/// `file` reads a fixture in its setup, and `plain` reads nothing of its own but a path its build
/// script made; its build script reruns on `ENVFP_BUILD`. Its `inside` target reads a variable and
/// stats a path inside each call, and reads a variable inside its first call alone. Its `host`
/// target stats [`host_path`] in its setup.
fn reader(repo: &Path) {
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::create_dir_all(repo.join("a/benches")).unwrap();
	std::fs::create_dir_all(repo.join("a/src")).unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("a/Cargo.toml"),
		format!(
			"[package]\nname = \"a\"\nedition = \"2024\"\n\n[dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n\
			 [[bench]]\nname = \"e\"\nharness = false\n\n[[bench]]\nname = \"inside\"\nharness = false\n\n\
			 [[bench]]\nname = \"host\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::write(repo.join("a/src/lib.rs"), "").unwrap();
	std::fs::write(repo.join("a/fixture.bin"), [7u8; 64]).unwrap();
	std::fs::write(repo.join("root.txt"), "root").unwrap();
	std::fs::write(repo.join("a/host-path.txt"), host_path().to_str().unwrap()).unwrap();
	std::fs::write(
		repo.join("a/benches/host.rs"),
		r#"use std::hint::black_box;

/// Whether the host has the path the checkout names, which no checkout holds. The workspace's
/// own file, above the package, is the checkout's too, wherever swole runs.
fn probe() -> bool {
	let package = std::env::current_dir().unwrap();
	std::fs::read(package.parent().unwrap().join("root.txt")).unwrap();
	let path = std::fs::read_to_string("host-path.txt").unwrap();
	let path = std::path::Path::new(path.trim());
	match std::fs::read_to_string("operation").unwrap_or_default().as_str() {
		"read" => {
			use std::io::Write;
			let mut output = std::fs::File::create(path.with_extension("output")).unwrap();
			output.write_all(b"write-only").unwrap();
			std::fs::read("/proc/cpuinfo").unwrap();
			std::fs::read(path).is_ok()
		}
		"pair" => {
			std::fs::read("baseline").unwrap();
			std::fs::read(path).is_ok()
		}
		"delete" => {
			std::fs::write(path, "delete me").unwrap();
			std::fs::read(path).unwrap();
			std::fs::remove_file(path).unwrap();
			true
		}
		"target-tmp" => {
			// Cargo's scratch directory for benchmarks, which a later run may have emptied.
			let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("setup-scratch");
			std::fs::write(&scratch, "scratch").unwrap();
			std::fs::read(&scratch).unwrap();
			std::fs::remove_file(&scratch).unwrap();
			true
		}
		"tmpfile" => {
			use std::io::{Read, Seek, Write};
			use std::os::unix::fs::OpenOptionsExt;
			// O_TMPFILE: an unnamed file, which no other run could read or change.
			let mut file = std::fs::OpenOptions::new()
				.read(true)
				.write(true)
				.custom_flags(0o20200000)
				.open(path.parent().unwrap())
				.unwrap();
			file.write_all(b"scratch").unwrap();
			file.rewind().unwrap();
			file.read_to_end(&mut Vec::new()).unwrap();
			// Reopened by its descriptor link, it is still setup's own unnamed file.
			use std::os::fd::AsRawFd;
			std::fs::read(format!("/dev/fd/{}", file.as_raw_fd())).unwrap();
			true
		}
		_ => path.exists(),
	}
}

#[swole::bench(setup = probe)]
fn host(_: &bool) -> u64 {
	(0..1000u64).map(black_box).sum()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("a/build.rs"),
		"fn main() {\n\tprintln!(\"cargo::rerun-if-env-changed=ENVFP_BUILD\");\n\t\
		 let out = std::env::var(\"OUT_DIR\").unwrap();\n\tprintln!(\"cargo::rustc-env=ENVFP_GEN={out}/gen\");\n}\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/e.rs"),
		r#"use std::hint::black_box;

fn iterations() -> u64 {
	let read = std::env::var("ENVFP_RUN").map_or(0, |value| value.len() as u64);
	1000 + read + option_env!("ENVFP_MACRO").map_or(0, |value| value.len() as u64)
}

#[swole::bench(setup = iterations)]
fn branch(n: &u64) -> u64 {
	(0..*n).map(black_box).sum()
}

fn fixture_args() -> Vec<&'static str> {
	if std::env::var_os("ENVFP_ARGS").is_some_and(|value| value == "duplicate") {
		vec!["fixture.bin", "fixture.bin"]
	} else {
		vec!["fixture.bin"]
	}
}

fn fixture(path: &str) -> Vec<u8> {
	// Relative to the package, where Cargo runs a benchmark, so no build names the checkout.
	std::fs::read(path).unwrap()
}

#[swole::bench(args = fixture_args(), setup = fixture)]
fn file(data: &Vec<u8>) -> u64 {
	data.iter().map(|&b| black_box(u64::from(b))).sum()
}

/// A path its build script made, which names where the checkout is.
const GENERATED: &str = env!("ENVFP_GEN");

#[swole::bench]
fn plain() -> u64 {
	(0..1000u64).map(black_box).sum::<u64>() + black_box(GENERATED.len() as u64 & 0)
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/inside.rs"),
		r#"#[swole::bench]
fn variable() -> bool {
	std::env::var_os("ENVFP_INSIDE").is_some()
}

static ONCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Reads the variable on its first call alone, as a library's lazy setup does, which the
/// uncounted call before the count absorbs.
#[swole::bench]
fn once() -> bool {
	*ONCE.get_or_init(|| std::env::var_os("ENVFP_INSIDE").is_some())
}

#[swole::bench]
fn path() -> bool {
	std::path::Path::new("/envfp-inside").exists()
}

/// Marks each process that sets it up, so a test can count how many ran.
fn mark() {
	if let Some(path) = std::env::var_os("ENVFP_MARKS") {
		use std::io::Write;
		let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
		file.write_all(b"ran\n").unwrap();
	}
}

/// Reads the variable in its measured call, as `variable` does, but beside another thread, so
/// its count is sampled and its spread stands for what the read moves.
#[swole::bench(setup = mark)]
fn threaded(_: &()) -> bool {
	let read = std::env::var_os("ENVFP_INSIDE").is_some();
	std::thread::spawn(move || read).join().unwrap()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
}

#[test]
fn hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count() {
	let repo = scratch("env");
	// The same workspace at a longer path, which must hash the same.
	let moved = scratch("env-moved-somewhere-longer");
	let cache = scratch("env-cache");
	reader(&repo);
	reader(&moved);
	let run = |mode: &str, dir: &Path, vars: &[(&str, &str)], args: &[&str]| {
		let report = dir.join("report.json");
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		command
			.args([mode, "--no-cache", "--report"])
			.arg(&report)
			.args(args)
			.current_dir(dir)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("env-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY");
		for name in [
			"ENVFP_RUN",
			"ENVFP_ARGS",
			"ENVFP_MACRO",
			"ENVFP_BUILD",
			"ENVFP_INSIDE",
			"ENVFP_MARKS",
		] {
			command.env_remove(name);
		}
		command.envs(vars.iter().copied());
		let out = command.output().unwrap();
		let report = out
			.status
			.success()
			.then(|| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&report).unwrap()).unwrap());
		(out, report)
	};
	let hashes = |dir: &Path, vars: &[(&str, &str)]| {
		let (out, report) = run("sim", dir, vars, &["--", "--bench", "e"]);
		let report = report.unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&out.stderr)));
		let hash = |name: &str| report["benchmarks"][format!("a/benches/e.rs::{name}")]["env"].clone();
		(hash("branch"), hash("file[fixture.bin]"), hash("plain"), report)
	};
	let (branch, file, plain, base) = hashes(&repo, &[]);
	let report = &base;
	// Every benchmark of the build reads what its build read, unset.
	assert!(plain.is_string(), "{report:#}");
	let entry = &report["benchmarks"]["a/benches/e.rs::branch"];
	assert_eq!(entry["variables"], serde_json::json!(["ENVFP_RUN"]), "{report:#}");
	let built = entry["build_variables"].as_array().unwrap();
	for name in ["ENVFP_BUILD", "ENVFP_MACRO"] {
		assert!(built.contains(&name.into()), "{report:#}");
	}
	// Only the fixture's case sees its args generator and file read.
	let entry = &report["benchmarks"]["a/benches/e.rs::file[fixture.bin]"];
	assert_eq!(entry["variables"], serde_json::json!(["ENVFP_ARGS"]), "{report:#}");
	let files = &entry["files"];
	assert!(
		files
			.as_array()
			.is_some_and(|files| files.contains(&"open 0 a/fixture.bin flags=0x80000".into())),
		"{report:#}"
	);
	assert!(
		report["benchmarks"]["a/benches/e.rs::plain"]["files"].is_null(),
		"{report:#}"
	);
	assert!(
		report["benchmarks"]["a/benches/e.rs::plain"]["variables"].is_null(),
		"{report:#}"
	);
	// Discovery still expands every generator, so a sibling's duplicate case fails listing.
	let (out, _) = run("sim", &repo, &[("ENVFP_ARGS", "duplicate")], &["--", "--bench", "e"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{err}");
	assert!(err.contains("failed listing its benchmarks"), "{err}");
	assert!(
		err.contains("two benchmarks are named a/benches/e.rs::file[fixture.bin]"),
		"{err}"
	);

	// A value the setup reads moves only its benchmark's hash; a variable none reads moves none.
	let (b, f, p, report) = hashes(&repo, &[("ENVFP_RUN", "abc"), ("USER", "envfp"), ("ENVFP_UNREAD", "1")]);
	assert_ne!(b, branch, "{report:#}");
	assert_eq!((&f, &p), (&file, &plain), "{report:#}");
	// What the build reads moves every benchmark it built.
	for vars in [[("ENVFP_BUILD", "1")], [("ENVFP_MACRO", "1")]] {
		let (b, f, p, report) = hashes(&repo, &vars);
		assert!(b != branch && f != file && p != plain, "{vars:?}: {report:#}");
	}
	// Where the checkout is moves nothing, the counts included, though the inputs directory the
	// launch names sits under it.
	let (b, f, p, report) = hashes(&moved, &[]);
	assert_eq!((b, f, p), (branch.clone(), file.clone(), plain.clone()), "{report:#}");
	for name in ["branch", "file[fixture.bin]", "plain"] {
		let head = |report: &serde_json::Value| report["benchmarks"][format!("a/benches/e.rs::{name}")]["head"].clone();
		assert_eq!(head(&report), head(&base), "{name}");
	}

	// A path the host owns moves the hash of the benchmark that stats it, by whether it exists and
	// not by what it holds, wherever the checkout is.
	let probe = host_path();
	let _ = std::fs::remove_file(&probe);
	let host = |dir: &Path| {
		let (out, report) = run(
			"sim",
			dir,
			&[],
			&["--out", "host-metrics.json", "--", "--bench", "host"],
		);
		let report = report.unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&out.stderr)));
		let entry = report["benchmarks"]["a/benches/host.rs::host"].clone();
		let metrics: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("host-metrics.json")).unwrap()).unwrap();
		let series = metrics["units"]
			.as_object()
			.unwrap()
			.keys()
			.find(|name| name.starts_with("instructions ("))
			.unwrap();
		assert!(series.contains(entry["env"].as_str().unwrap()), "{series}: {entry}");
		(entry["env"].clone(), entry["files"].clone())
	};
	let (missing, files) = host(&repo);
	assert!(missing.is_string(), "{files:#}");
	assert_eq!(host(&moved).0, missing);
	// Run from the package, the workspace's root is still the checkout's.
	assert_eq!(host(&repo.join("a")).0, missing);
	std::fs::write(&probe, "a").unwrap();
	let (present, files) = host(&repo);
	assert_ne!(present, missing, "{files:#}");
	assert_eq!(host(&moved).0, present);
	std::fs::write(&probe, "another").unwrap();
	assert_eq!(host(&repo).0, present);
	std::fs::write(repo.join("a/operation"), "read").unwrap();
	let direct = host(&repo).0;
	std::fs::write(&probe, "anotHer").unwrap();
	assert_ne!(host(&repo).0, direct);
	std::os::unix::fs::symlink(&probe, repo.join("a/linked")).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), "linked").unwrap();
	let linked = host(&repo).0;
	assert_eq!(host(&repo).0, linked);
	std::fs::write(&probe, "another").unwrap();
	assert_ne!(host(&repo).0, linked);
	// Two links trading targets moves the hash, since each digest names the link it was opened as.
	let other = probe.with_extension("baseline");
	std::fs::write(&other, "baseline").unwrap();
	let baseline = repo.join("a/baseline");
	let candidate = repo.join("a/linked");
	std::os::unix::fs::symlink(&other, &baseline).unwrap();
	std::fs::write(repo.join("a/operation"), "pair").unwrap();
	let before = host(&repo).0;
	std::fs::remove_file(&baseline).unwrap();
	std::fs::remove_file(&candidate).unwrap();
	std::os::unix::fs::symlink(&other, &candidate).unwrap();
	std::os::unix::fs::symlink(&probe, &baseline).unwrap();
	assert_ne!(host(&repo).0, before);
	std::fs::remove_file(&baseline).unwrap();
	std::fs::remove_file(&other).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), probe.to_str().unwrap()).unwrap();
	std::fs::write(repo.join("a/operation"), "delete").unwrap();
	let (out, _) = run("sim", &repo, &[], &["--", "--bench", "host"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains(&format!("cannot verify external setup file {}", probe.display())),
		"{err}"
	);
	// A setup's own unnamed file is no external fixture to verify.
	std::fs::write(repo.join("a/operation"), "tmpfile").unwrap();
	let (out, _) = run("sim", &repo, &[], &["--", "--bench", "host"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// So is a scratch file under `CARGO_TARGET_TMPDIR`, even with the target directory outside the checkout.
	std::fs::write(repo.join("a/operation"), "target-tmp").unwrap();
	let target = probe.with_extension("target");
	let (out, _) = run(
		"sim",
		&repo,
		&[("CARGO_TARGET_DIR", target.to_str().unwrap())],
		&["--", "--bench", "host"],
	);
	std::fs::remove_dir_all(&target).unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	std::fs::remove_file(repo.join("a/linked")).unwrap();
	std::fs::remove_file(probe.with_extension("output")).unwrap();
	std::fs::remove_file(repo.join("a/operation")).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), probe.to_str().unwrap()).unwrap();
	assert_eq!(host(&repo).0, missing);

	// A read inside a count fails it, naming each, natively too where perf counters are allowed.
	for mode in ["sim", "quick"] {
		let (out, _) = run(mode, &repo, &[("ENVFP_INSIDE", "1")], &["--", "--bench", "inside"]);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{mode}: {err}");
		if mode == "quick" && err.contains("quick counts with perf counters, and") {
			continue;
		}
		assert!(
			err.contains("a/benches/inside.rs::variable: its measured call read the environment variable ENVFP_INSIDE"),
			"{mode}: {err}"
		);
		assert!(
			err.contains("a/benches/inside.rs::path: its measured call called statx on /envfp-inside"),
			"{mode}: {err}"
		);
		assert!(!err.contains("inside.rs::once: its measured call"), "{mode}: {err}");
		assert!(!err.contains("inside.rs::threaded: its measured call"), "{mode}: {err}");
	}
	// The first round alone shows the reads that fail the run, so a sampled benchmark beside them
	// never counts again, while alone its read passes.
	let marks = cache.join("marks");
	let ran = |args: &[&str]| {
		let _ = std::fs::remove_file(&marks);
		let (out, _) = run(
			"sim",
			&repo,
			&[("ENVFP_INSIDE", "1"), ("ENVFP_MARKS", marks.to_str().unwrap())],
			args,
		);
		(out, std::fs::read_to_string(&marks).unwrap_or_default().lines().count())
	};
	let sampled = cache.join("sampled");
	std::fs::write(&sampled, "a/benches/inside.rs::threaded\n").unwrap();
	let (out, alone) = ran(&["--benchmarks", sampled.to_str().unwrap(), "--", "--bench", "inside"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let (out, beside) = ran(&["--", "--bench", "inside"]);
	assert!(!out.status.success());
	// Four repeat rounds, each a process of its own, ran alone and none beside the failures.
	assert_eq!(beside + 4, alone, "{}", String::from_utf8_lossy(&out.stderr));
	// Natively, the benchmarks read what they read under Valgrind, and swole's own `LD_PRELOAD`,
	// which the harness looks up, enters no hash.
	let (out, report) = run("quick", &repo, &[], &["--", "--bench", "e"]);
	let err = String::from_utf8_lossy(&out.stderr);
	if !err.contains("quick counts with perf counters, and") {
		let report = report.unwrap_or_else(|| panic!("{err}"));
		let hash = |name: &str| report["benchmarks"][format!("a/benches/e.rs::{name}")]["env"].clone();
		assert_eq!(
			(hash("branch"), hash("file[fixture.bin]"), hash("plain")),
			(branch, file, plain),
			"{report:#}"
		);
	}
}

#[test]
fn discovers_benchmarks_and_dependency_build_inputs_in_both_cargo_layouts() {
	use std::io::Write;

	let dir = scratch("cargo-layout");
	let repo = dir.join("repo");
	package(&repo, "app", "fixture", &[]);
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("app/Cargo.toml"))
		.unwrap()
		.write_all(b"\n[dependencies]\nlayout-dep = { path = \"../dep\" }\n")
		.unwrap();
	std::fs::create_dir_all(repo.join("dep/src")).unwrap();
	std::fs::write(
		repo.join("dep/Cargo.toml"),
		"[package]\nname = \"layout-dep\"\nedition = \"2024\"\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("dep/build.rs"),
		"fn main() { println!(\"cargo::rerun-if-env-changed=LAYOUT_SCRIPT\"); }\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("dep/src/lib.rs"),
		"pub const BUILT: &str = env!(\"LAYOUT_RUSTC\");\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("app/benches/fixture.rs"),
		"#[swole::bench]\nfn spin() -> usize { std::hint::black_box(layout_dep::BUILT).len() }\n\
		 fn main() { swole::main(); }\n",
	)
	.unwrap();
	let rustc = Command::new("rustc").arg("-vV").output().unwrap();
	let version = String::from_utf8(rustc.stdout).unwrap();
	let host = version.lines().find_map(|line| line.strip_prefix("host: ")).unwrap();
	let report = dir.join("report.json");
	for layout in ["false", "true"] {
		let target = dir.join(layout);
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--no-cache", "--report"])
			.arg(&report)
			.args(["--", "--package", "app", "--bench", "fixture", "--target", host])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", &target)
			.env("CARGO_NET_OFFLINE", "true")
			// Enable Cargo 1.98's unstable layout switch in this build alone.
			.env("__CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS", "nightly")
			.env("CARGO_UNSTABLE_BUILD_DIR_NEW_LAYOUT", layout)
			.env("LAYOUT_SCRIPT", "script")
			.env("LAYOUT_RUSTC", "rustc")
			.output()
			.unwrap();
		assert!(
			out.status.success(),
			"{layout}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
		assert_eq!(
			target.join(host).join("release/build/layout-dep").is_dir(),
			layout == "true"
		);
		let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		let vars = &data["benchmarks"]["app/benches/fixture.rs::spin"]["build_variables"];
		for name in ["LAYOUT_RUSTC", "LAYOUT_SCRIPT"] {
			assert!(
				vars.as_array().is_some_and(|vars| vars.contains(&name.into())),
				"{layout}: {vars}"
			);
		}
	}
}

#[test]
fn lists_benchmarks_without_running_a_setup_or_a_call() {
	let repo = scratch("list");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	// Neither the setup nor the call can run, so a listing that ran either would fail.
	std::fs::write(
		repo.join("a/benches/x.rs"),
		"fn boom(_: u64) -> u64 { panic!(\"set up\") }\n\n\
		 #[swole::bench(args = [1, 2], setup = boom)]\nfn sized(_: u64) {}\n\n\
		 #[swole::bench]\nfn plain() { panic!(\"called\") }\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["list", "--", "-p", "a"])
		.current_dir(&repo)
		.env("CARGO_TARGET_DIR", common::tmpdir().join("list-target"))
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert_eq!(
		String::from_utf8(out.stdout).unwrap(),
		"a/benches/x.rs::plain\na/benches/x.rs::sized[1]\na/benches/x.rs::sized[2]\n"
	);
	// A job lists the same way, so its failure is the measured run's, not the listing's.
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--", "-p", "a"])
		.current_dir(&repo)
		.env("CARGO_TARGET_DIR", common::tmpdir().join("list-target"))
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{err}");
	assert!(
		err.contains("failed under Valgrind") && !err.contains("failed listing"),
		"{err}"
	);
}

#[cfg(target_env = "gnu")]
#[test]
fn detects_c11_threads_and_uncounted_or_late_workers() {
	let dir = scratch("thread-watch");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"threads\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n[[bench]]\nname = \"workers\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/workers.rs"),
		r#"use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use swole::bench;

unsafe extern "C" {
	fn thrd_create(thr: *mut u64, func: extern "C" fn(*mut c_void) -> c_int, arg: *mut c_void) -> c_int;
	fn thrd_join(thr: u64, res: *mut c_int) -> c_int;
}

extern "C" fn noop(_: *mut c_void) -> c_int { 0 }

#[bench]
fn c11_worker() {
	let mut thr = 0u64;
	let mut res = 0;
	unsafe {
		assert_eq!(thrd_create(&mut thr, noop, std::ptr::null_mut()), 0);
		assert_eq!(thrd_join(thr, &mut res), 0);
	}
}

/// Spawns and immediately joins a short-lived worker only on the 10th call. Each call sleeps 2ms
/// so bench calibration settles on 1 iteration (meaning the counter process runs only 3 calls and
/// never reaches call 10, while timed samples run at least 12 calls and must catch the worker via
/// the thread-start counter even though it exits before the sample ends).
#[bench]
fn late_worker() -> u64 {
	static CALLS: AtomicU64 = AtomicU64::new(0);
	if CALLS.fetch_add(1, Ordering::Relaxed) == 10 {
		std::thread::spawn(|| {}).join().unwrap();
	}
	std::thread::sleep(std::time::Duration::from_millis(2));
	std::hint::black_box(1)
}

fn main() { swole::main(); }
"#,
	)
	.unwrap();

	let run_swole = |args: &[&str]| {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		// Bench never reuses a result; quick's are fresh here, as every count a test proves repeats.
		command
			.args(&args[..1])
			.args((args[0] != "bench").then_some("--no-cache"));
		command
			.args(&args[1..])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_TARGET_DIR", dir.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap()
	};

	let list = dir.join("c11");
	std::fs::write(&list, "benches/workers.rs::c11_worker\n").unwrap();
	let out = run_swole(&["quick", "--benchmarks", list.to_str().unwrap()]);
	let err = String::from_utf8_lossy(&out.stderr);
	if !out.status.success() && err.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(out.status.success(), "{err}");
	// A C11 thread is seen too, so the count is every thread's, sampled.
	assert_eq!(sampled(&out.stdout), ["benches/workers.rs::c11_worker"]);

	let late = dir.join("late");
	std::fs::write(&late, "benches/workers.rs::late_worker\n").unwrap();
	let report_path = dir.join("report.json");
	let out = run_swole(&[
		"bench",
		"--benchmarks",
		late.to_str().unwrap(),
		"--report",
		report_path.to_str().unwrap(),
	]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
	let host = report["host"].as_array().unwrap();
	assert!(
		host.iter().any(|line| line
			.as_str()
			.is_some_and(|line| line.starts_with("libc: ") && line.contains("build-id "))),
		"{host:?}"
	);
	// Seen only by the timed samples, so every counter pass counts every thread, sampled.
	let entry = &report["benchmarks"]["benches/workers.rs::late_worker"];
	assert_eq!(entry["threaded"], true, "{entry}");
	let instructions = &entry["head"]["instructions:u"];
	assert!(
		instructions["lower"].is_number() && instructions["upper"].is_number(),
		"{entry}"
	);
}

/// A workspace at `dir` of one package, `a`, whose benchmark target `x` is built where its
/// profile asks for no debuginfo.
fn checkout(dir: &Path) {
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		dir.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		dir.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n\n[profile.bench]\ndebug = false\nstrip = true\n",
	)
	.unwrap();
	package(dir, "a", "x", &[]);
}

/// swole in the checkout `dir` with `args`, offline.
fn swole(dir: &Path, args: &[&str]) -> Output {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	// A count is fresh unless a test says otherwise, since these prove what one repeats.
	command.arg(args[0]);
	if matches!(args[0], "quick" | "sim") {
		command.arg("--no-cache");
	}
	command
		.args(&args[1..])
		.current_dir(dir)
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap()
}

/// The benchmark target `x`'s executable in the checkout `dir`.
fn executable(dir: &Path) -> PathBuf {
	let found: Vec<_> = std::fs::read_dir(dir.join("target/release/deps"))
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.filter(|path| {
			path.extension().is_none()
				&& path
					.file_name()
					.is_some_and(|name| name.to_string_lossy().starts_with("x-"))
		})
		.collect();
	assert_eq!(found.len(), 1, "{found:?}");
	found.into_iter().next().unwrap()
}

/// Two target directories at paths of different lengths count a benchmark the same, though
/// Cargo's `LD_LIBRARY_PATH` names a build script's `OUT_DIR` and `deps` under them, and the
/// loader copies each entry to its heap, moving this thread's TLS block and the heap after it,
/// whose addresses `x` spins by, through its startup and a `dlopen` that searches every entry. `y`
/// still finds the libraries in the `OUT_DIR` through the loader's search path: one it links, one
/// it opens by name.
#[test]
fn sim_counts_the_same_whatever_the_target_directory_path() {
	let dir = scratch("sim-target-dirs");
	checkout(&dir);
	let manifest = dir.join("a/Cargo.toml");
	let source = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, source + "\n[[bench]]\nname = \"y\"\nharness = false\n").unwrap();
	std::fs::write(
		dir.join("a/build.rs"),
		r#"fn main() {
	let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
	for (name, source) in [
		("needed", "unsigned long needed(void) { return 7; }\n"),
		("plugin", "unsigned long plugin(void) { return 11; }\n"),
	] {
		let c = out.join(format!("{name}.c"));
		std::fs::write(&c, source).unwrap();
		let status = std::process::Command::new(std::env::var("CC").unwrap_or("cc".to_owned()))
			.args(["-shared", "-fPIC", "-o"])
			.arg(out.join(format!("lib{name}.so")))
			.arg(&c)
			.status()
			.unwrap();
		assert!(status.success());
	}
	println!("cargo::rustc-link-search=native={}", out.display());
	println!("cargo::rerun-if-changed=build.rs");
}
"#,
	)
	.unwrap();
	let dl = r#"use std::ffi::{c_char, c_void};

unsafe extern "C" {
	fn dlopen(name: *const c_char, flags: i32) -> *mut c_void;
	fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// The library `name` as the loader finds it, `RTLD_NOW`.
fn open(name: &std::ffi::CStr) -> *mut c_void {
	// SAFETY: a NUL-terminated name.
	unsafe { dlopen(name.as_ptr(), 2) }
}
"#;
	std::fs::write(
		dir.join("a/benches/x.rs"),
		format!(
			"{dl}{}",
			r#"
thread_local! {
	static SLOT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// This thread's TLS, which the loader placed after its own allocations, and the heap after a
/// `dlopen` that searched every entry for a library no entry has. It reads the loader's search
/// path too, which labels its series.
fn placed() -> (usize, usize) {
	assert!(std::env::var_os("LD_LIBRARY_PATH").is_some());
	let tls = SLOT.with(|slot| slot.as_ptr() as usize);
	assert!(open(c"libswole-absent.so").is_null());
	(tls, Box::into_raw(Box::new(0u64)) as usize)
}

#[swole::bench(setup = placed)]
fn addresses(placed: &(usize, usize)) -> u64 {
	let spins = ((placed.0 ^ placed.1) >> 4) & 255;
	(0..spins as u64).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
"#
		),
	)
	.unwrap();
	std::fs::write(
		dir.join("a/benches/y.rs"),
		format!(
			"{dl}{}",
			r#"
#[link(name = "needed")]
unsafe extern "C" {
	fn needed() -> u64;
}

/// What the library `dlopen` found returns.
fn plugin() -> u64 {
	let handle = open(c"libplugin.so");
	assert!(!handle.is_null(), "libplugin.so is not on the loader's search path");
	// SAFETY: a NUL-terminated name in a handle `dlopen` returned.
	let plugin = unsafe { dlsym(handle, c"plugin".as_ptr()) };
	assert!(!plugin.is_null());
	// SAFETY: `plugin` takes nothing and returns an unsigned long.
	let plugin: extern "C" fn() -> u64 = unsafe { std::mem::transmute(plugin) };
	plugin()
}

#[swole::bench(setup = plugin)]
fn libraries(plugin: &u64) -> u64 {
	// SAFETY: `needed` takes nothing and returns an unsigned long.
	std::hint::black_box(*plugin + unsafe { needed() })
}

fn main() {
	swole::main();
}
"#
		),
	)
	.unwrap();
	// Each entry hundreds of bytes longer, which moves the loader's allocations past an alignment.
	let long = vec!["x".repeat(200); 4].join("/");
	let mut counts = Vec::new();
	// The third run adds an entry of the caller's own, which the benchmark's read of the search
	// path labels a series of its own, wherever the build is.
	for (target, caller) in [("t", None), (long.as_str(), None), ("t", Some("/opt/swole-sdk/lib"))] {
		let metrics = dir.join("metrics.json");
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		match caller {
			Some(caller) => command.env("LD_LIBRARY_PATH", caller),
			None => command.env_remove("LD_LIBRARY_PATH"),
		};
		let out = command
			.args(["sim", "--no-cache", "--out", metrics.to_str().unwrap()])
			.current_dir(&dir)
			.env("CARGO_TARGET_DIR", dir.join(target))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let metrics: serde_json::Value = serde_json::from_slice(&std::fs::read(metrics).unwrap()).unwrap();
		let metrics = &metrics["samples"][0]["metrics"];
		assert!(metrics["a/benches/y.rs::libraries"].is_object(), "{metrics}");
		let metrics = metrics["a/benches/x.rs::addresses"].clone();
		for measure in ["instructions", "estimated cycles"] {
			assert!(
				metrics.as_object().unwrap().keys().any(|key| key.starts_with(measure)),
				"{metrics}"
			);
		}
		counts.push(metrics);
	}
	assert_eq!(counts[0], counts[1]);
	let labels = |metrics: &serde_json::Value| metrics.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
	assert!(
		labels(&counts[0]).iter().all(|label| label.contains(" env ")),
		"{}",
		counts[0]
	);
	assert_ne!(labels(&counts[0]), labels(&counts[2]));

	// `y` opens its library by name without reading the search path, so its local reuse keys on the
	// path Cargo set: the same one reuses its count, and another entry of the caller's measures
	// afresh. An entry of the caller's own keeps the cross-host cache out of it.
	let names = dir.join("names");
	std::fs::write(&names, "a/benches/y.rs::libraries\n").unwrap();
	let reused = |caller: &str| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.env("LD_LIBRARY_PATH", caller)
			.arg("sim")
			.arg("--benchmarks")
			.arg(&names)
			.current_dir(&dir)
			.env("CARGO_TARGET_DIR", dir.join("t"))
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
		assert!(out.status.success(), "{stderr}");
		stderr
	};
	reused("/opt/swole-sdk-1/lib");
	let again = reused("/opt/swole-sdk-1/lib");
	assert!(again.contains("[reused]"), "{again}");
	let other = reused("/opt/swole-sdk-2/lib");
	assert!(!other.contains("[reused]"), "{other}");
}

/// Every mode builds the benchmarks the same way, and the build records the workspace as
/// `${workspace}`: switching modes recompiles nothing, and two checkouts at paths of different
/// lengths build the same binary and count the same, whatever the profile asks for debuginfo,
/// though its executable's path, `argv[0]`, is longer in one, and a setup copies it to the heap,
/// where it moves every address after it.
#[test]
fn builds_one_binary_for_every_mode_whatever_the_checkout_path() {
	let (first, second) = (
		scratch("unified-a"),
		scratch("unified-with-a-much-longer-checkout-path"),
	);
	let mut counts = Vec::new();
	let mut heads = Vec::new();
	let mut fingerprints = Vec::new();
	for dir in [&first, &second] {
		checkout(dir);
		std::fs::write(
			dir.join("a/benches/x.rs"),
			r#"
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, DefaultHasher};

#[swole::bench]
fn spin() -> u64 {
	(0..1000u64).map(std::hint::black_box).sum()
}

fn program() -> String {
	std::env::args().next().unwrap()
}

#[swole::bench(setup = program)]
fn argv(program: &String) -> usize {
	program.len()
}

fn boxes() -> (String, Vec<Box<u64>>) {
	(program(), (0..64).map(Box::new).collect())
}

/// Probes a map keyed by its boxes' addresses, which lie after `argv[0]`'s copy.
#[swole::bench(setup = boxes)]
fn addresses(input: &(String, Vec<Box<u64>>)) -> u64 {
	let mut map: HashMap<usize, u64, BuildHasherDefault<DefaultHasher>> = HashMap::default();
	for value in &input.1 {
		map.insert(&raw const **value as usize, **value);
	}
	map.iter().fold(0, |sum, (key, value)| sum.wrapping_mul(31) ^ (*key as u64 >> 4) ^ value)
}

fn main() {
	swole::main();
}
"#,
		)
		.unwrap();
		let metrics = dir.join("metrics.json");
		let report = dir.join("report.json");
		let out = swole(
			dir,
			&[
				"sim",
				"--out",
				metrics.to_str().unwrap(),
				"--report",
				report.to_str().unwrap(),
			],
		);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		assert!(String::from_utf8_lossy(&out.stderr).contains("Compiling a "));
		let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
		counts.push(metrics["samples"][0]["metrics"].clone());
		let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
		assert!(report["fingerprint"].is_string());
		fingerprints.push(report["fingerprint"].clone());
		let head = |name: &str| report["benchmarks"][format!("a/benches/x.rs::{name}")]["head"].clone();
		let argv = head("argv");
		assert!(
			argv["setup_bytes"]["value"].as_i64().is_some_and(|bytes| bytes > 0),
			"{argv}"
		);
		heads.push([head("spin"), argv, head("addresses")]);
	}
	assert_eq!(heads[0], heads[1]);
	assert_eq!(counts[0], counts[1]);
	assert_eq!(fingerprints[0], fingerprints[1]);
	assert_eq!(
		std::fs::read(executable(&first)).unwrap(),
		std::fs::read(executable(&second)).unwrap()
	);
	let bytes = std::fs::read(executable(&first)).unwrap();
	let has = |needle: &str| bytes.windows(needle.len()).any(|window| window == needle.as_bytes());
	assert!(has("${workspace}"));
	assert!(!has(first.to_str().unwrap()));
	// The line tables and the symbols stay where the profile asks for neither.
	use object::Object;
	let file = object::File::parse(&*bytes).unwrap();
	assert!(file.section_by_name(".debug_line").is_some());
	assert!(file.symbols().next().is_some());

	// Callgrind names the benchmark's source file in what it dumps.
	let profile = first.join("callgrind");
	let status = Command::new("valgrind")
		.args([
			"--tool=callgrind",
			"--instr-atstart=no",
			"--dump-line=no",
			"--compress-strings=no",
		])
		.arg(format!("--callgrind-out-file={}.%p", profile.display()))
		.arg(executable(&first))
		.env("SWOLE_BENCH", "a/benches/x.rs::spin")
		.env("SWOLE_VERSION", env!("CARGO_PKG_VERSION"))
		.output()
		.unwrap();
	assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
	let dumped: String = std::fs::read_dir(&first)
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("callgrind."))
		.map(|path| std::fs::read_to_string(path).unwrap())
		.collect();
	assert!(dumped.contains("fl=${workspace}/a/benches/x.rs"), "{dumped}");

	// Timing builds the same flags, and so does counting natively where the host can.
	let out = swole(&first, &["bench"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(
		!String::from_utf8_lossy(&out.stderr).contains("Compiling "),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	let out = swole(&first, &["quick"]);
	let err = String::from_utf8_lossy(&out.stderr);
	if out.status.success() {
		assert!(!err.contains("Compiling "), "{err}");
	} else {
		assert!(err.contains("quick counts with perf counters, and"), "{err}");
	}
	let out = swole(&first, &["sim"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(!String::from_utf8_lossy(&out.stderr).contains("Compiling "));
	// So does listing.
	let out = swole(&first, &["list"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(!String::from_utf8_lossy(&out.stderr).contains("Compiling "));
}

#[test]
fn judges_a_quick_change_by_the_noise_it_learned_of_the_working_tree() {
	let repo = scratch("compare-noise");
	let cache = scratch("compare-noise-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	package(&repo, "a", "x", &[]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	let run = |extra: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["quick", "HEAD"])
			.args(extra)
			.args(["--", "-p", "a"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("compare-noise-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.output()
			.unwrap()
	};
	// Twice the work in the working tree, which no two counts of the same code differ by.
	let bench = repo.join("a/benches/x.rs");
	let source = std::fs::read_to_string(&bench).unwrap();
	std::fs::write(&bench, source.replace("1000u64", "2000u64")).unwrap();
	let report = repo.join("report.json");
	let out = run(&["--report", report.to_str().unwrap()]);
	let err = String::from_utf8_lossy(&out.stderr);
	if !out.status.success() && err.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(out.status.success(), "{err}");
	assert!(err.contains("counting the working tree again"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = table
		.lines()
		.find(|row| row.starts_with("| a/benches/x.rs::spin |"))
		.unwrap_or_else(|| panic!("{table}"));
	let change = row.split('|').nth(4).unwrap().trim();
	assert!(
		change.starts_with("+9") && (change.ends_with("× noise)") || change.ends_with("(no noise observed)")),
		"{table}"
	);
	// The details table judges each measure against its own floor as well.
	let detail = table
		.lines()
		.find(|row| row.starts_with("| a/benches/x.rs::spin | instructions:u |"))
		.unwrap_or_else(|| panic!("{table}"));
	assert!(
		detail.ends_with("× noise) |") || detail.ends_with("(no noise observed) |"),
		"{table}"
	);
	// What it learned is in the cache, and in the report.
	let stores: Vec<_> = std::fs::read_dir(cache.join("swole/noise"))
		.unwrap()
		.filter(|entry| {
			entry
				.as_ref()
				.unwrap()
				.path()
				.extension()
				.is_some_and(|ext| ext == "json")
		})
		.collect();
	assert_eq!(stores.len(), 1);
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let floor = &report["benchmarks"]["a/benches/x.rs::spin"]["noise"]["instructions:u"];
	assert!(floor[0]["absolute"].as_f64().unwrap() < 100.0, "{report}");
	// A second run reuses both sides' kept counts and still judges the change against the floors the
	// first learned. Whether it counts the working tree again depends on whether the kept count of
	// every measure, a timing among them, lands in a scale some floor holds, which the host decides.
	let out = run(&[]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert_eq!(err.matches("swole: reused 1 of 1").count(), 2, "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = table
		.lines()
		.find(|row| row.starts_with("| a/benches/x.rs::spin |"))
		.unwrap_or_else(|| panic!("{table}"));
	let change = row.split('|').nth(4).unwrap().trim();
	assert!(
		change.starts_with("+9") && (change.ends_with("× noise)") || change.ends_with("(no noise observed)")),
		"{table}"
	);
}

/// swole in `dir` in `mode`, pinned to `cpus` when given, with `args`.
fn pinned(dir: &Path, cpus: Option<&[usize]>, args: &[&str]) -> Command {
	use std::os::unix::process::CommandExt;
	unsafe extern "C" {
		fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
	}
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.args(args)
		.current_dir(dir)
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY");
	if let Some(cpus) = cpus {
		let mut mask = [0u64; 64];
		for cpu in cpus {
			mask[cpu / 64] |= 1 << (cpu % 64);
		}
		// SAFETY: between fork and exec it makes one system call, with a mask as large as it says.
		unsafe {
			command.pre_exec(move || {
				if sched_setaffinity(0, size_of_val(&mask), mask.as_ptr()) != 0 {
					return Err(std::io::Error::last_os_error());
				}
				Ok(())
			});
		}
	}
	command
}

/// The CPUs this process may run on.
fn allowed() -> Vec<usize> {
	unsafe extern "C" {
		fn sched_getaffinity(pid: i32, size: usize, mask: *mut u64) -> i32;
	}
	let mut mask = [0u64; 64];
	// SAFETY: the mask is as large as it says.
	assert_eq!(
		unsafe { sched_getaffinity(0, size_of_val(&mask), mask.as_mut_ptr()) },
		0
	);
	(0..mask.len() * 64)
		.filter(|cpu| mask[cpu / 64] & 1 << (cpu % 64) != 0)
		.collect()
}

/// `sim` pins each count to one CPU, so a benchmark that sizes its work and its setup's heap by
/// the CPUs it may use, and reads its cgroup membership, counts the same, and shares a cached
/// result, whatever CPUs the run itself may use.
#[test]
fn counts_a_benchmark_sized_by_its_cpus_the_same_on_any_of_them() {
	let dir = scratch("one-cpu");
	checkout(&dir);
	std::fs::write(
		dir.join("a/benches/x.rs"),
		r#"
fn sized() -> Vec<Box<u64>> {
	let cpus = std::thread::available_parallelism().unwrap().get();
	assert_eq!(cpus, 1, "sim counts on one CPU");
	let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
	assert_eq!(cgroup, "", "sim serves an empty cgroup membership");
	(0..64 * cpus as u64).map(Box::new).collect()
}

/// Folds its boxes' addresses, which move with whatever the setup allocated before them.
#[swole::bench(setup = sized)]
fn sized_by_cpus(boxes: &Vec<Box<u64>>) -> u64 {
	boxes.iter().fold(0, |sum, value| sum.wrapping_mul(31) ^ (&raw const **value as u64 >> 4) ^ **value)
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let cpus = allowed();
	assert!(
		cpus.len() > 1,
		"this test needs two CPUs to pin swole to, but may use {cpus:?}"
	);
	let cache = scratch("one-cpu-cache");
	let report = dir.join("report.json");
	let report_arg = report.to_str().unwrap();
	let run = |cpus: Option<&[usize]>, cached: bool| {
		let mut args = vec!["sim", "--report", report_arg];
		if !cached {
			args.push("--no-cache");
		}
		let out = pinned(&dir, cpus, &args)
			.env("XDG_CACHE_HOME", &cache)
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr).into_owned();
		assert!(out.status.success(), "{err}");
		let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		let head = report["benchmarks"]["a/benches/x.rs::sized_by_cpus"]["head"].clone();
		assert!(
			head["setup_bytes"]["value"].as_i64().is_some_and(|bytes| bytes > 0),
			"{head}"
		);
		((report["fingerprint"].clone(), head), err)
	};
	let (every, _) = run(None, false);
	let (one, _) = run(Some(&cpus[..1]), false);
	let (two, _) = run(Some(&cpus[cpus.len() - 2..]), false);
	assert_eq!(every, one);
	assert_eq!(every, two);
	// A result one run kept is reused by a run that may use other CPUs.
	let (kept, _) = run(Some(&cpus[..1]), true);
	assert_eq!(kept, every);
	let (reused, err) = run(None, true);
	assert_eq!(reused, every);
	assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
}

/// swole in `repo` in `mode`, with its own cache, measuring `names` and writing a report.
fn reuse_command(repo: &Path, cache: &Path, mode: &str, args: &[&str], names: &[&str]) -> Command {
	let list = repo.join("names");
	std::fs::write(&list, names.join("\n")).unwrap();
	let report = repo.join("report.json");
	let _ = std::fs::remove_file(&report);
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.arg(mode)
		.args(["--benchmarks"])
		.arg(&list)
		.arg("--report")
		.arg(&report)
		.args(args)
		.args(["--", "--bench", "e", "--bench", "more"])
		.current_dir(repo)
		.env("XDG_CACHE_HOME", cache)
		// Other fixtures build the same package and target names while this one measures.
		.env("CARGO_TARGET_DIR", repo.join("target"))
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.env_remove("GLIBC_TUNABLES");
	for name in [
		"ENVFP_RUN",
		"ENVFP_ARGS",
		"ENVFP_MACRO",
		"ENVFP_BUILD",
		"ENVFP_INSIDE",
		"SWOLE_TEST_HEAP_EXIT",
	] {
		command.env_remove(name);
	}
	command
}

/// A successful reuse run's stdout, stderr, and report.
fn reusing(
	repo: &Path,
	cache: &Path,
	mode: &str,
	vars: &[(&str, &str)],
	args: &[&str],
	names: &[&str],
) -> (String, String, String) {
	let out = reuse_command(repo, cache, mode, args, names)
		.envs(vars.iter().copied())
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	(
		String::from_utf8(out.stdout).unwrap(),
		err,
		std::fs::read_to_string(repo.join("report.json")).unwrap(),
	)
}

/// How many benchmarks a run says it reused, and measured fresh.
fn reuse_line(err: &str) -> &str {
	err.lines()
		.find_map(|line| line.strip_prefix("swole: reused "))
		.unwrap_or_else(|| panic!("{err}"))
}

#[test]
fn sim_measures_fresh_when_setup_enumerates_the_environment() {
	let repo = scratch("reuse-environ");
	let cache = scratch("reuse-environ-cache");
	let server = mbx::serve();
	let key = cache.join("key");
	std::fs::write(&key, [9; 32]).unwrap();
	reader(&repo);
	let manifest = repo.join("a/Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(
		repo.join("a/benches/more.rs"),
		r#"fn iterations() -> u64 {
	std::env::vars_os()
		.find(|(name, _)| name == "ENVFP_ENUMERATED")
		.and_then(|(_, value)| value.to_str()?.parse().ok())
		.unwrap()
}

#[swole::bench(setup = iterations)]
fn enumerate(iterations: &u64) -> u64 {
	(0..*iterations).map(std::hint::black_box).sum()
}

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let run = |iterations, args: &[&str]| {
		let output = reuse_command(&repo, &cache, "sim", args, &["a/benches/more.rs::enumerate"])
			.env("ENVFP_ENUMERATED", iterations)
			.env("SWOLE_SIM_ENV_KEY_FILE", &key)
			.env("MBX_REMOTE_URL", &server.url)
			.env("MBX_REMOTE_NAMESPACE", "fixture")
			.env("MBX_REMOTE_TRUST_WRITES", "true")
			.env("MBX_REMOTE_MODE", "read-write")
			.env_remove("MBX_REMOTE_TOKEN")
			.env_remove("MBX_REMOTE_TOKEN_FILE")
			.env_remove("RUSTC_WRAPPER")
			.output()
			.unwrap();
		let err = String::from_utf8(output.stderr).unwrap();
		assert!(output.status.success(), "{err}");
		(String::from_utf8(output.stdout).unwrap(), err)
	};
	let (cold, _) = run("5", &[]);
	let (changed, err) = run("20", &[]);
	let (fresh, _) = run("20", &["--no-cache"]);
	assert_ne!(cold, fresh);
	assert_eq!(changed, fresh, "{err}");
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	assert!(err.contains("can read environ directly"), "{err}");
	assert_eq!(server.state.lock().unwrap().results("swole sim"), 0);
}

#[test]
fn sim_shares_contents_across_checkouts() {
	let server = mbx::serve();
	let home = scratch("sim-shared-contents");
	let source = home.join("source");
	std::fs::create_dir_all(&source).unwrap();
	package(&source, "a", "main", &[]);
	let member = source.join("a");
	std::fs::write(
		member.join("Cargo.lock"),
		std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock")).unwrap(),
	)
	.unwrap();
	std::fs::write(member.join("data"), [7; 64]).unwrap();
	let manifest = member.join("Cargo.toml");
	let source = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(
		manifest,
		source + "\n[[bench]]\nname = \"hidden\"\nharness = false\n\n[[bench]]\nname = \"listing\"\nharness = false\n\n[workspace]\n",
	)
	.unwrap();
	std::fs::write(
		member.join("benches/hidden.rs"),
		r#"fn native_cases() -> Vec<u32> {
	match std::env::var("LD_PRELOAD") {
		Ok(preload) if preload.contains("vgpreload") => Vec::new(),
		_ => vec![1],
	}
}

#[swole::bench(args = native_cases())]
fn native_only(n: u32) -> u32 { std::hint::black_box(n) }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	std::fs::write(
		member.join("benches/listing.rs"),
		r#"fn cases() -> Vec<u32> {
	std::env::var_os("SIM_CACHE_LIST_ROW").map(|_| vec![1]).unwrap_or_default()
}

#[swole::bench(args = cases())]
fn optional(n: u32) -> u32 { std::hint::black_box(n) }

#[swole::bench]
fn always() -> u64 { std::hint::black_box(1) }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	std::fs::write(
		member.join("benches/main.rs"),
		r#"fn contents() -> Vec<u8> {
	let mut data = std::fs::read("data").unwrap();
	match std::fs::read("missing") {
		Ok(additional) => data.extend(additional),
		Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::NotFound),
	}
	data
}

#[swole::bench(setup = contents)]
fn read(bytes: &Vec<u8>) -> u64 {
	bytes.iter().map(|byte| u64::from(std::hint::black_box(*byte))).sum()
}

fn directory_inode() -> u64 {
	use std::os::unix::fs::DirEntryExt;
	std::fs::read_dir(".").unwrap().map(Result::unwrap)
		.find(|entry| entry.file_name() == "data").unwrap().ino()
}

#[swole::bench(setup = directory_inode)]
fn directory(inode: &u64) -> u64 {
	(0..(*inode & 63)).map(std::hint::black_box).sum()
}

#[repr(C, align(8))]
struct Statx([u8; 256]);

unsafe extern "C" {
	fn statx(dir: i32, path: *const std::ffi::c_char, flags: i32, mask: u32, out: *mut Statx) -> i32;
}

fn narrow_inode() -> u64 {
	let mut buf = Statx([0; 256]);
	// SAFETY: Linux x86-64 statx writes a 256-byte struct. 0x200 requests only stx_size.
	assert_eq!(unsafe { statx(-100, c"data".as_ptr(), 0, 0x200, &mut buf) }, 0);
	let inode = u64::from_ne_bytes(buf.0[32..40].try_into().unwrap());
	assert_ne!(inode, 0, "statx returned inode data even with a size-only request");
	inode
}

#[swole::bench(setup = narrow_inode)]
fn narrow(inode: &u64) -> u64 {
	(0..(*inode & 63)).map(std::hint::black_box).sum()
}

fn ambient() -> u64 {
	std::env::var_os("SIM_CACHE_ITERATIONS")
		.map(|value| value.len() as u64 + 12)
		.unwrap_or(3)
}

#[swole::bench(setup = ambient)]
fn keyed(n: &u64) -> u64 {
	(0..*n).map(std::hint::black_box).sum()
}

fn working_directory() -> usize {
	let launch = std::env::current_dir().unwrap();
	std::env::set_current_dir("cwd-link").unwrap();
	let len = std::env::current_dir().unwrap().as_os_str().len();
	std::env::set_current_dir(launch).unwrap();
	len
}

#[swole::bench(setup = working_directory)]
fn cwd(n: &usize) -> usize {
	(0..*n).map(std::hint::black_box).sum()
}

#[swole::bench]
fn measured_cwd() -> std::path::PathBuf {
	std::env::current_dir().unwrap()
}

#[swole::bench]
fn sampled() -> u64 {
	std::thread::spawn(|| std::hint::black_box(1)).join().unwrap()
}

fn ia32cap() -> u64 {
	std::env::var_os("OPENSSL_ia32cap").map_or(3, |value| value.len() as u64)
}

#[swole::bench(setup = ia32cap)]
fn masked(n: &u64) -> u64 {
	(0..*n).map(std::hint::black_box).sum()
}

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let metadata = Command::new("cargo")
		.args(["metadata", "--offline", "--format-version", "1"])
		.current_dir(&member)
		.output()
		.unwrap();
	assert!(
		metadata.status.success(),
		"{}",
		String::from_utf8_lossy(&metadata.stderr)
	);
	git(&member, &["init", "-q"]);
	git(&member, &["add", "Cargo.toml", "Cargo.lock", "benches", "src", "data"]);
	git(&member, &["commit", "-qm", "benchmarks"]);
	let other = home.join("other");
	git(&member, &["clone", "-q", ".", other.to_str().unwrap()]);
	// One checkout as umask 0022 writes it, the other as 0002 does, which share a pre-build hit.
	let chmod = |repo: &Path, file: u32, dir: u32| {
		use std::os::unix::fs::PermissionsExt;
		let mut pending = vec![repo.to_owned()];
		while let Some(dir_path) = pending.pop() {
			std::fs::set_permissions(&dir_path, std::fs::Permissions::from_mode(dir)).unwrap();
			for entry in std::fs::read_dir(&dir_path).unwrap() {
				let entry = entry.unwrap();
				if entry.file_name() == ".git" {
					continue;
				}
				match entry.file_type().unwrap().is_dir() {
					true => pending.push(entry.path()),
					false => std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(file)).unwrap(),
				}
			}
		}
	};
	chmod(&member, 0o644, 0o755);
	chmod(&other, 0o664, 0o775);
	let chmod_one = |path: &Path, mode: u32| {
		use std::os::unix::fs::PermissionsExt;
		std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
	};

	let key = home.join("key");
	std::fs::write(&key, [7; 32]).unwrap();
	let command = |repo: &Path, cache: &Path| {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		command
			.arg("sim")
			.current_dir(repo)
			.env("XDG_CACHE_HOME", cache)
			.env("CARGO_TARGET_DIR", "target")
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.env_remove("GLIBC_TUNABLES")
			.env_remove("LD_LIBRARY_PATH")
			.env_remove("SWOLE_SIM_ENV_KEY_FILE")
			.env_remove("SIM_CACHE_LIST_ROW")
			.env("MBX_REMOTE_URL", &server.url)
			.env("MBX_REMOTE_NAMESPACE", "fixture")
			.env("MBX_REMOTE_TRUST_WRITES", "true")
			.env("MBX_REMOTE_MODE", "read-write")
			.env_remove("MBX_REMOTE_TOKEN")
			.env_remove("MBX_REMOTE_TOKEN_FILE")
			.env_remove("RUSTC_WRAPPER");
		command
	};
	let run = |repo: &Path, cache: &Path, benchmarks: &[&str], args: &[&str], vars: &[(&str, &str)]| {
		let report = cache.join("report.json");
		std::fs::create_dir_all(cache).unwrap();
		let selection = cache.join("selection");
		std::fs::write(&selection, benchmarks.join("\n")).unwrap();
		let output = command(repo, cache)
			.args(args)
			.arg("--report")
			.arg(&report)
			.arg("--benchmarks")
			.arg(selection)
			.envs(vars.iter().copied())
			.args(["--", "--target-dir"])
			.arg(repo.join("custom-target"))
			.args(["--bench", "main"])
			.args(if benchmarks.iter().any(|name| name.contains("hidden.rs")) {
				&["--bench", "hidden"][..]
			} else {
				&[]
			})
			.output()
			.unwrap();
		let stderr = String::from_utf8(output.stderr).unwrap();
		assert!(output.status.success(), "{stderr}");
		let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
		(report, stderr)
	};
	let cache_a = home.join("cache-a");
	let cache_b = home.join("cache-b");
	let results = || server.state.lock().unwrap().results("swole sim");
	let read = &["benches/main.rs::read"];
	let (cold, stderr) = run(&member, &cache_a, read, &[], &[]);
	assert_eq!(results(), 1, "{stderr}");
	let (_, stderr) = run(&other, &cache_b, read, &["HEAD"], &[]);
	assert_eq!(stderr.matches("[reused]").count(), 2, "{stderr}");
	assert!(!stderr.contains("building benchmarks"), "{stderr}");
	// An executable bit Git tracks is a build input, which Cargo then builds the same benchmark from.
	let lib = other.join("src/lib.rs");
	let (_, stderr) = run(&other, &cache_b, read, &[], &[]);
	assert!(!stderr.contains("building benchmarks"), "{stderr}");
	chmod_one(&lib, 0o775);
	let (_, stderr) = run(&other, &cache_b, read, &[], &[]);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert!(stderr.contains("[reused] benches/main.rs::read"), "{stderr}");
	chmod_one(&lib, 0o664);
	let previous_requests = server.state.lock().unwrap().requests.len();
	let (fresh, _) = run(&other, &cache_b, read, &["--no-cache"], &[]);
	assert_eq!(server.state.lock().unwrap().requests.len(), previous_requests);
	assert_eq!(cold["benchmarks"], fresh["benchmarks"]);
	let program = program("bypass=5", "");
	let output = command(&other, &cache_b)
		.args(["--program", &program])
		.output()
		.unwrap();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	assert_eq!(server.state.lock().unwrap().requests.len(), previous_requests);
	for benchmark in [
		"benches/main.rs::directory",
		"benches/main.rs::narrow",
		"benches/main.rs::sampled",
	] {
		let previous_requests = server.state.lock().unwrap().requests.len();
		let (_, stderr) = run(&other, &cache_b, &[benchmark], &[], &[]);
		assert!(stderr.contains("building benchmarks"), "{stderr}");
		assert!(!stderr.contains("[reused]"), "{stderr}");
		assert_eq!(results(), 1, "{stderr}");
		assert!(
			server.state.lock().unwrap().requests[previous_requests..]
				.iter()
				.all(|request| !request.starts_with("PUT ") && !request.starts_with("GET /v1/action-results/"))
		);
	}
	let selection = cache_b.join("selection");
	std::fs::write(&selection, "benches/main.rs::measured_cwd\n").unwrap();
	let measured = command(&other, &cache_b)
		.arg("--benchmarks")
		.arg(selection)
		.args(["--", "--target-dir", "custom-target", "--bench", "main"])
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&measured.stderr);
	assert!(!measured.status.success(), "{stderr}");
	assert!(stderr.contains("its measured call called getcwd on"), "{stderr}");

	let mixed = &[read[0], "benches/main.rs::sampled"];
	let (_, stderr) = run(&other, &home.join("cache-mixed"), mixed, &[], &[]);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert!(stderr.contains("[reused] benches/main.rs::read"), "{stderr}");
	assert!(reuse_line(&stderr).starts_with("1 of 2"), "{stderr}");

	// A benchmark that reads sim's RDRAND mask publishes without an environment key, replays
	// before and after a build, and fails against the warm cache once the variable is exported.
	let masked = &["benches/main.rs::masked"];
	let previous_results = results();
	let (cold, stderr) = run(&member, &cache_a, masked, &[], &[]);
	assert_eq!(results(), previous_results + 1, "{stderr}");
	let (replayed, stderr) = run(&other, &cache_b, masked, &[], &[]);
	assert!(
		stderr.contains("[reused]") && !stderr.contains("building benchmarks"),
		"{stderr}"
	);
	assert_eq!(replayed["benchmarks"], cold["benchmarks"]);
	let (_, stderr) = run(
		&other,
		&home.join("cache-masked"),
		&[masked[0], "benches/main.rs::sampled"],
		&[],
		&[],
	);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert!(stderr.contains("[reused] benches/main.rs::masked"), "{stderr}");
	let selection = cache_b.join("selection");
	std::fs::write(&selection, masked[0]).unwrap();
	let exported = command(&other, &cache_b)
		.env("OPENSSL_ia32cap", "~0x0")
		.arg("--benchmarks")
		.arg(selection)
		.args(["--", "--target-dir", "custom-target", "--bench", "main"])
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&exported.stderr);
	assert!(!exported.status.success(), "{stderr}");
	assert!(stderr.contains("OPENSSL_ia32cap is set to ~0x0"), "{stderr}");

	let key = ("SWOLE_SIM_ENV_KEY_FILE", key.to_str().unwrap());
	let list = |repo: &Path, cache: &Path, row: Option<&str>| {
		let mut command = command(repo, cache);
		command.env(key.0, key.1).args(["--", "--bench", "listing"]);
		if let Some(row) = row {
			command.env("SIM_CACHE_LIST_ROW", row);
		}
		let out = command.output().unwrap();
		let stderr = String::from_utf8(out.stderr).unwrap();
		assert!(out.status.success(), "{stderr}");
		(String::from_utf8(out.stdout).unwrap(), stderr)
	};
	let (disabled, _) = list(&member, &cache_a, None);
	assert!(!disabled.contains("::optional"), "{disabled}");
	let (same, stderr) = list(&other, &cache_b, None);
	assert_eq!(same, disabled);
	assert!(
		stderr.contains("[reused]") && !stderr.contains("building benchmarks"),
		"{stderr}"
	);
	let (enabled, stderr) = list(&other, &cache_b, Some("yes"));
	assert!(enabled.contains("::optional[1]"), "{enabled}");
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert!(stderr.contains("[reused] benches/listing.rs::always"), "{stderr}");
	let var = ("SIM_CACHE_ITERATIONS", "runner-secret-for-sim-cache");
	let keyed = &["benches/main.rs::keyed"];
	let previous_results = results();
	let (_, stderr) = run(&member, &cache_a, keyed, &[], &[key, var]);
	assert_eq!(results(), previous_results + 1, "{stderr}");
	assert!(!server.state.lock().unwrap().contains(var.1.as_bytes()));
	let (replayed, stderr) = run(&other, &cache_b, keyed, &[], &[key, var]);
	assert!(
		stderr.contains("[reused]") && !stderr.contains("building benchmarks"),
		"{stderr}"
	);
	let (fresh, _) = run(&other, &cache_b, keyed, &["--no-cache"], &[key, var]);
	assert_eq!(replayed["benchmarks"], fresh["benchmarks"]);
	let (empty, stderr) = run(&other, &cache_b, keyed, &[], &[key, (var.0, "")]);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	let (unset, stderr) = run(&other, &cache_b, keyed, &[], &[key]);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert_ne!(unset["benchmarks"], empty["benchmarks"]);
	let native_only = "benches/hidden.rs::native_only[1]";
	let allow_missing = &[read[0], native_only];
	let cache_c = home.join("cache-c");
	let (listed, _) = run(&member, &cache_c, allow_missing, &["--allow-missing"], &[]);
	assert_eq!(listed["skipped_by_valgrind"], serde_json::json!([native_only]));
	let (replayed, stderr) = run(&other, &cache_b, allow_missing, &["--allow-missing"], &[]);
	assert!(
		stderr.contains("[reused]") && stderr.contains("building benchmarks"),
		"{stderr}"
	);
	assert_eq!(replayed["skipped_by_valgrind"], listed["skipped_by_valgrind"]);

	std::fs::write(other.join("missing"), [2; 16]).unwrap();
	let (changed, stderr) = run(&other, &cache_b, read, &[], &[]);
	assert!(stderr.contains("building benchmarks"), "{stderr}");
	assert_ne!(changed["benchmarks"], cold["benchmarks"]);

	let link = other.join("cwd-link");
	std::fs::create_dir(other.join("retargeted")).unwrap();
	std::os::unix::fs::symlink(".", &link).unwrap();
	let cwd = ["benches/main.rs::cwd"];
	let instructions = |report: &serde_json::Value| {
		report["benchmarks"][cwd[0]]["head"]["instructions"]["value"]
			.as_u64()
			.unwrap()
	};
	let previous_results = results();
	let (initial, _) = run(&other, &cache_b, &cwd, &[], &[]);
	let (same, warm_stderr) = run(&other, &cache_b, &cwd, &[], &[]);
	std::fs::remove_file(&link).unwrap();
	std::os::unix::fs::symlink("retargeted", &link).unwrap();
	let (changed, stderr) = run(&other, &cache_b, &cwd, &[], &[]);
	let (fresh, _) = run(&other, &cache_b, &cwd, &["--no-cache"], &[]);
	assert_eq!(instructions(&initial), instructions(&same));
	assert_ne!(instructions(&initial), instructions(&fresh));
	assert_eq!(instructions(&changed), instructions(&fresh), "{stderr}");
	assert!(reuse_line(&warm_stderr).starts_with("0 of 1"), "{warm_stderr}");
	assert!(reuse_line(&stderr).starts_with("0 of 1"), "{stderr}");
	assert_eq!(results(), previous_results);
}

#[test]
fn reuses_a_count_until_an_input_it_depends_on_moves() {
	use std::os::unix::fs::PermissionsExt;

	// Resolve true outside the traced fixture, whose cleared child needs an absolute path.
	let path = std::env::var_os("PATH").expect("the test driver needs PATH");
	let true_path = std::env::split_paths(&path)
		.map(|dir| dir.join("true"))
		.find(|file| {
			file.metadata()
				.is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
		})
		.expect("the test driver needs an executable true on PATH");
	let true_path = std::path::absolute(true_path).expect("resolve true to an absolute path");
	let true_path = true_path.to_str().expect("true's path must be UTF-8");

	let repo = scratch("reuse");
	let cache = scratch("reuse-cache");
	reader(&repo);
	let manifest = repo.join("a/Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(
		repo.join("a/benches/more.rs"),
		r#"use std::ffi::{CStr, c_char};
use std::ptr::null;

const TRUE: &CStr = TRUE_PATH;

// Exercise the trace for both children without std::process directly importing environ.
unsafe extern "C" {
	fn fork() -> i32;
	fn execv(path: *const c_char, argv: *const *const c_char) -> i32;
	fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> i32;
	fn waitpid(pid: i32, status: *mut i32, flags: i32) -> i32;
	fn _exit(status: i32) -> !;
}

fn run_child(clear_env: bool) -> bool {
	let argv = [TRUE.as_ptr(), null()];
	let envp = [null()];
	let mut status = 0;
	// SAFETY: the child calls only async-signal-safe functions. argv and envp are terminated.
	unsafe {
		let pid = fork();
		if pid == 0 {
			if clear_env {
				execve(TRUE.as_ptr(), argv.as_ptr(), envp.as_ptr());
			} else {
				execv(TRUE.as_ptr(), argv.as_ptr());
			}
			_exit(127);
		}
		assert!(pid > 0);
		waitpid(pid, &mut status, 0) == pid && status == 0
	}
}

fn missing() -> bool {
	std::path::Path::new("absent.bin").exists()
}

#[swole::bench(setup = missing)]
fn absent(found: &bool) -> bool {
	std::hint::black_box(*found)
}

fn heap_fixture() -> Vec<u8> {
	let size = if std::env::var_os("SWOLE_HEAP").is_some() {
		std::fs::read_to_string("heap-size.txt").unwrap().parse().unwrap()
	} else {
		0
	};
	vec![0; size]
}

#[swole::bench(setup = heap_fixture)]
fn heap_only(input: &[u8]) -> usize {
	std::hint::black_box(input).len()
}

fn heap_connection() -> bool {
	std::env::var_os("SWOLE_HEAP").is_some() && std::os::unix::net::UnixDatagram::unbound().is_ok()
}

#[swole::bench(setup = heap_connection)]
fn heap_socket(opened: &bool) -> bool {
	std::hint::black_box(*opened)
}

fn heap_read_setup(sampled: bool) -> bool {
	let heap = std::env::var_os("SWOLE_HEAP").is_some();
	if heap && sampled {
		std::thread::spawn(|| {}).join().unwrap();
	}
	heap
}

#[swole::bench(args = [false, true], setup = heap_read_setup)]
fn heap_read(read: &bool) -> bool {
	*read && std::path::Path::new("heap-size.txt").exists()
}

fn child() -> bool {
	run_child(false)
}

#[swole::bench(setup = child)]
fn spawned(ok: &bool) -> bool {
	std::hint::black_box(*ok)
}

fn cleared() -> bool {
	let ok = run_child(true);
	assert!(ok, "the untraced child failed");
	ok
}

#[swole::bench(setup = cleared)]
fn unseen(ok: &bool) -> bool {
	std::hint::black_box(*ok)
}

#[swole::bench]
fn socketed() -> bool {
	std::os::unix::net::UnixDatagram::unbound().is_ok()
}

#[swole::bench]
fn threads() -> u64 {
	std::thread::spawn(|| 1u64).join().unwrap()
}

fn main() {
	swole::main();
	if std::env::var_os("SWOLE_HEAP").is_some() {
		match std::env::var("SWOLE_TEST_HEAP_EXIT").as_deref() {
			Ok("without-trace") => {
				std::io::Write::flush(&mut std::io::stdout()).unwrap();
				// SAFETY: stops the process after printing, bypassing the preload's destructor.
				unsafe { _exit(0) };
			}
			Ok("without-window") => {
				std::io::Write::flush(&mut std::io::stdout()).unwrap();
				let argv = [TRUE.as_ptr(), null()];
				// SAFETY: TRUE and argv are properly terminated, and execv leaves the environment intact.
				unsafe { execv(TRUE.as_ptr(), argv.as_ptr()) };
				panic!("{}", std::io::Error::last_os_error());
			}
			_ => {}
		}
	}
}
"#
		.replace("TRUE_PATH", &format!("c{true_path:?}")),
	)
	.unwrap();
	let size = repo.join("a/heap-size.txt");
	std::fs::write(&size, "128").unwrap();
	let heap_name = "a/benches/more.rs::heap_only";
	let heap = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &[heap_name]);
	let setup_bytes = |report: &str| {
		let report: serde_json::Value = serde_json::from_str(report).unwrap();
		report["benchmarks"][heap_name]["head"]["setup_bytes"]["value"]
			.as_i64()
			.unwrap()
	};
	let (_, err, cold) = heap(&[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	let (_, err, warm) = heap(&[]);
	assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
	assert_eq!(setup_bytes(&cold), 128);
	assert_eq!(setup_bytes(&warm), 128);
	std::fs::write(&size, "512").unwrap();
	let (_, err, after_edit) = heap(&[]);
	let (_, _, fresh) = heap(&["--no-cache"]);
	assert_eq!(setup_bytes(&fresh), 512);
	assert_eq!(setup_bytes(&after_edit), setup_bytes(&fresh), "{err}");
	assert!(
		reuse_line(&err).starts_with("0 of 1") && err.contains("heap-size.txt changed"),
		"{err}"
	);

	let heap_socket = || reusing(&repo, &cache, "sim", &[], &[], &["a/benches/more.rs::heap_socket"]);
	heap_socket();
	let (_, err, _) = heap_socket();
	assert!(
		reuse_line(&err).starts_with("0 of 1")
			&& err.contains("it called socket, whose output swole cannot observe again"),
		"{err}"
	);

	let sampled_heap = "a/benches/more.rs::heap_read[true]";
	let (_, _, report) = reusing(&repo, &cache, "sim", &[], &["--no-cache"], &[sampled_heap]);
	let report: serde_json::Value = serde_json::from_str(&report).unwrap();
	let sampled = &report["benchmarks"][sampled_heap];
	assert_eq!(sampled["threaded"], false, "{sampled}");
	assert_eq!(sampled["head"]["setup_bytes"]["sampled"], true, "{sampled}");

	let fails_heap = |name: &str, vars: &[(&str, &str)], reason: &str| {
		let out = reuse_command(&repo, &cache, "sim", &["--no-cache"], &[name])
			.envs(vars.iter().copied())
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(reason), "{err}");
	};
	fails_heap(
		"a/benches/more.rs::heap_read[false]",
		&[],
		"its allocation pass's measured call called",
	);
	fails_heap(heap_name, &[("SWOLE_TEST_HEAP_EXIT", "without-trace")], "left no trace");
	fails_heap(
		heap_name,
		&[("SWOLE_TEST_HEAP_EXIT", "without-window")],
		"its allocation pass never said which call it measured",
	);

	let names = [
		"a/benches/e.rs::branch",
		"a/benches/e.rs::file[fixture.bin]",
		"a/benches/e.rs::plain",
		"a/benches/more.rs::absent",
	];
	let sim = |vars: &[(&str, &str)], args: &[&str]| reusing(&repo, &cache, "sim", vars, args, &names);

	// The first run measures all four; the next reuses all four, without a Valgrind run, and
	// prints what a fresh run does.
	let (cold, err, cold_report) = sim(&[], &[]);
	assert!(reuse_line(&err).starts_with("0 of 4"), "{err}");
	let (warm, err, warm_report) = sim(&[], &[]);
	assert!(reuse_line(&err).starts_with("4 of 4"), "{err}");
	assert!(!err.contains("swole: [1/"), "{err}");
	let (fresh, err, fresh_report) = sim(&[], &["--no-cache"]);
	assert!(!err.contains("reused"), "{err}");
	assert_eq!((&warm, &warm_report), (&cold, &cold_report));
	assert_eq!((&warm, &warm_report), (&fresh, &fresh_report));

	// --no-cache neither reads nor writes: with no record, it leaves none.
	std::fs::remove_dir_all(cache.join("swole/results")).unwrap();
	sim(&[], &["--no-cache"]);
	assert!(!cache.join("swole/results").exists());
	let (_, err, _) = sim(&[], &[]);
	assert!(reuse_line(&err).starts_with("0 of 4"), "{err}");

	// A variable a setup read moves only that benchmark; one nothing reads moves none.
	let (_, err, _) = sim(&[("ENVFP_RUN", "abc"), ("ENVFP_UNREAD", "1")], &[]);
	assert!(
		reuse_line(&err).contains("3 of 4") && err.contains("the variable ENVFP_RUN changed"),
		"{err}"
	);
	// A file's contents, and a path that was missing.
	std::fs::write(repo.join("a/fixture.bin"), [8u8; 64]).unwrap();
	std::fs::write(repo.join("a/absent.bin"), "").unwrap();
	let (_, err, _) = sim(&[], &[]);
	// The earlier run's variable is gone from this one, so that benchmark's result moved again.
	assert!(reuse_line(&err).starts_with("1 of 4"), "{err}");
	assert!(
		err.contains("fixture.bin changed") && err.contains("absent.bin changed"),
		"{err}"
	);
	// A variable the build read that leaves its executable as it was leaves each count, though the
	// series' label names it, as it does when the count is measured fresh.
	let (_, err, built) = sim(&[("ENVFP_BUILD", "1")], &[]);
	assert!(reuse_line(&err).starts_with("4 of 4"), "{err}");
	assert_ne!(built, cold_report);
	// One that changes the executable moves every benchmark of its target.
	let (_, err, _) = sim(&[("ENVFP_MACRO", "1")], &[]);
	assert!(
		reuse_line(&err).starts_with("1 of 4") && err.contains("executable changed"),
		"{err}"
	);
	// The environment a count is comparable within, as the fingerprint holds it.
	sim(&[], &[]);
	let (_, err, _) = sim(&[("GLIBC_TUNABLES", "glibc.malloc.tcache_count=1")], &[]);
	assert!(
		reuse_line(&err).starts_with("0 of 4") && err.contains("fingerprint changed"),
		"{err}"
	);
	// A rebuilt executable.
	sim(&[], &[]);
	let source = repo.join("a/benches/e.rs");
	let text = std::fs::read_to_string(&source).unwrap();
	std::fs::write(&source, text.replace("0..1000u64", "0..1001u64")).unwrap();
	let (_, err, _) = sim(&[], &[]);
	assert!(
		reuse_line(&err).contains("1 of 4") && err.contains("executable changed"),
		"{err}"
	);

	// A child process of the setup has code and output no key holds, so nothing is kept.
	let spawned = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/more.rs::spawned"]);
	spawned(&[]);
	let (_, err, _) = spawned(&[]);
	assert!(
		reuse_line(&err).starts_with("0 of 1") && err.contains("processes ran"),
		"{err}"
	);

	// So does one that loads no preload, which leaves no trace of its own: the parent's call to
	// start it is what says it ran.
	let unseen = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/more.rs::unseen"]);
	unseen(&[]);
	let (_, err, _) = unseen(&[]);
	assert!(
		reuse_line(&err).starts_with("0 of 1") && err.contains("whose output swole cannot"),
		"{err}"
	);

	// A socket made in a measured call reads nothing in, so the benchmark counts, and is not kept.
	let socketed = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/more.rs::socketed"]);
	socketed(&["--no-cache"]);
	socketed(&[]);
	let (_, err, _) = socketed(&[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");

	// Other threads move a count, so it is sampled fresh each run, never reused.
	let sampled = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/more.rs::threads"]);
	sampled(&[]);
	let (_, err, _) = sampled(&[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
}

#[test]
fn reuses_counts_until_observed_metadata_or_access_changes() {
	use std::fs::{File, FileTimes, Permissions};
	use std::io::Write;
	use std::os::fd::{AsRawFd, FromRawFd};
	use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
	use std::time::SystemTime;

	let repo = scratch("reuse-metadata");
	let cache = scratch("reuse-metadata-cache");
	reader(&repo);
	let package = repo.join("a");
	let file = package.join("fixture.bin");
	std::fs::set_permissions(&file, Permissions::from_mode(0o700)).unwrap();
	std::fs::copy(&file, package.join("same-contents")).unwrap();
	symlink("fixture.bin", package.join("descriptor-link")).unwrap();
	symlink("fixture.bin", package.join("link")).unwrap();
	std::fs::create_dir(package.join("directory")).unwrap();
	std::fs::create_dir(package.join("next-directory")).unwrap();
	std::fs::set_permissions(package.join("directory"), Permissions::from_mode(0o700)).unwrap();
	std::fs::set_permissions(package.join("next-directory"), Permissions::from_mode(0o701)).unwrap();
	symlink("directory", package.join("cwd-link")).unwrap();
	let mut master = -1;
	let mut slave = -1;
	// SAFETY: the outputs are writable, and no name, terminal settings, or window size is needed.
	let opened = unsafe {
		libc::openpty(
			&mut master,
			&mut slave,
			std::ptr::null_mut(),
			std::ptr::null(),
			std::ptr::null(),
		)
	};
	assert_eq!(opened, 0, "{}", std::io::Error::last_os_error());
	// SAFETY: openpty returned two fresh owned descriptors.
	let (_master, mut slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
	let device = std::fs::read_link(format!("/proc/self/fd/{}", slave.as_raw_fd())).unwrap();
	slave
		.set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
		.unwrap();
	std::fs::write(package.join("device"), device.as_os_str().as_encoded_bytes()).unwrap();
	let manifest = package.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap().replacen(
		"[dev-dependencies]\n",
		"[dev-dependencies]\nlibc = \"0.2.191\"\n",
		1,
	);
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(
		package.join("benches/more.rs"),
		r#"use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn links() -> u64 {
	let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
	let mut statx = std::mem::MaybeUninit::<libc::statx>::zeroed();
	let path = c"fixture.bin";
	// SAFETY: the path is NUL-terminated and both output buffers are writable.
	unsafe {
		assert_eq!(libc::fstatat(libc::AT_FDCWD, path.as_ptr(), stat.as_mut_ptr(), libc::AT_EMPTY_PATH), 0);
		assert_eq!(libc::statx(libc::AT_FDCWD, path.as_ptr(), libc::AT_EMPTY_PATH, libc::STATX_NLINK, statx.as_mut_ptr()), 0);
		let links = stat.assume_init().st_nlink;
		assert_eq!(links, u64::from(statx.assume_init().stx_nlink));
		links
	}
}
fn descriptor_links() -> u64 {
	File::open("descriptor-link").unwrap().metadata().unwrap().nlink()
}
fn path_only() -> u64 {
	OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open("link")
		.unwrap().metadata().unwrap().nlink()
}
fn path_mode(path: &std::ffi::CStr) -> u64 {
	let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
	// SAFETY: the path is a C string and stat is writable.
	assert_eq!(unsafe { libc::statx(libc::AT_FDCWD, path.as_ptr(), 0, libc::STATX_MODE, stat.as_mut_ptr()) }, 0);
	// SAFETY: statx succeeded.
	u64::from(unsafe { stat.assume_init() }.stx_mode)
}
fn directory_mode() -> u64 {
	path_mode(c"directory")
}
fn device_mode() -> u64 {
	let path = std::ffi::CString::new(include_str!("../device")).unwrap();
	path_mode(&path)
}
fn cwd_mode() -> u64 {
	std::env::set_current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/cwd-link")).unwrap();
	let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
	// SAFETY: the path is an empty C string and the output buffer is writable.
	let result = unsafe {
		libc::statx(libc::AT_FDCWD, c"".as_ptr(), libc::AT_EMPTY_PATH, libc::STATX_MODE, stat.as_mut_ptr())
	};
	assert_eq!(result, 0);
	// SAFETY: statx succeeded.
	u64::from(unsafe { stat.assume_init() }.stx_mode)
}
fn executable() -> u64 {
	// SAFETY: the path is a C string; X_OK tests execution permission.
	u64::from(unsafe { libc::access(c"fixture.bin".as_ptr(), libc::X_OK) } == 0)
}
fn effective_executable() -> u64 {
	// SAFETY: the path is a C string; AT_EACCESS tests effective execution permission.
	u64::from(unsafe { libc::faccessat(libc::AT_FDCWD, c"link".as_ptr(), libc::X_OK, libc::AT_EACCESS) } == 0)
}
fn link_executable() -> u64 {
	// SAFETY: the path is a C string; AT_SYMLINK_NOFOLLOW tests the link itself.
	u64::from(unsafe {
		libc::faccessat(
			libc::AT_FDCWD, c"link".as_ptr(), libc::X_OK, libc::AT_SYMLINK_NOFOLLOW | libc::AT_EMPTY_PATH,
		)
	} == 0)
}
fn descriptor_executable() -> u64 {
	let file = OpenOptions::new().read(true).custom_flags(libc::O_PATH).open("fixture.bin").unwrap();
	// SAFETY: the descriptor is open, and AT_EMPTY_PATH applies the check to it directly.
	u64::from(unsafe { libc::faccessat(file.as_raw_fd(), c"".as_ptr(), libc::X_OK, libc::AT_EMPTY_PATH) } == 0)
}

macro_rules! case {
	($name:ident, $setup:ident) => {
		#[swole::bench(setup = $setup)]
		fn $name(value: &u64) {
			for i in 0..*value {
				std::hint::black_box(i);
			}
		}
	};
}
case!(file, links);
case!(descriptor_file, descriptor_links);
case!(symlink, path_only);
case!(directory, directory_mode);
case!(device, device_mode);
case!(cwd, cwd_mode);
case!(access, executable);
case!(faccessat, effective_executable);
case!(access_link_only, link_executable);
case!(descriptor_access, descriptor_executable);

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let names = [
		"a/benches/more.rs::access",
		"a/benches/more.rs::access_link_only",
		"a/benches/more.rs::cwd",
		"a/benches/more.rs::descriptor_access",
		"a/benches/more.rs::descriptor_file",
		"a/benches/more.rs::device",
		"a/benches/more.rs::directory",
		"a/benches/more.rs::faccessat",
		"a/benches/more.rs::file",
		"a/benches/more.rs::symlink",
	];
	let sim = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &names);
	let (cold, err, _) = sim(&[]);
	assert!(reuse_line(&err).starts_with("0 of 10"), "{err}");
	let (warm, err, _) = sim(&[]);
	assert!(reuse_line(&err).starts_with("8 of 10"), "{err}");
	assert_eq!(warm, cold);

	std::fs::hard_link(&file, package.join("hard-link")).unwrap();
	std::fs::write(package.join("directory/unrelated"), "").unwrap();
	slave.write_all(b"hello").unwrap();
	assert_ne!(slave.metadata().unwrap().mtime(), 0);
	let (updated, err, report) = sim(&[]);
	assert!(reuse_line(&err).starts_with("6 of 10"), "{err}");
	assert_ne!(updated, warm);
	let (fresh, _, fresh_report) = sim(&["--no-cache"]);
	assert_eq!((updated, report), (fresh, fresh_report));

	std::fs::remove_file(package.join("descriptor-link")).unwrap();
	symlink("same-contents", package.join("descriptor-link")).unwrap();
	std::fs::remove_file(package.join("cwd-link")).unwrap();
	symlink("next-directory", package.join("cwd-link")).unwrap();
	let (updated, err, report) = sim(&[]);
	assert!(reuse_line(&err).starts_with("7 of 10"), "{err}");
	let (fresh, _, fresh_report) = sim(&["--no-cache"]);
	assert_eq!((updated, report), (fresh, fresh_report));

	std::fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
	let (updated, err, report) = sim(&[]);
	assert!(reuse_line(&err).starts_with("5 of 10"), "{err}");
	assert!(report.contains("fixture.bin mode=1 flags=0x1000"), "{report}");
	assert!(report.contains("next-directory mask=2 flags=0x1000"), "{report}");
	let (fresh, _, fresh_report) = sim(&["--no-cache"]);
	assert_eq!((updated, report), (fresh, fresh_report));
}

#[test]
fn remeasures_when_setup_path_stats_change() {
	use std::fs::{File, FileTimes};
	use std::os::unix::fs::symlink;
	use std::time::{Duration, SystemTime};

	let repo = scratch("reuse-path-stats");
	let cache = scratch("reuse-path-stats-cache");
	reader(&repo);
	let package = repo.join("a");
	let manifest = package.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap().replacen(
		"[dev-dependencies]\n",
		"[dev-dependencies]\nlibc = \"0.2.191\"\n",
		1,
	);
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(package.join("benches/more.rs"), "fn main() {}\n").unwrap();
	for dir in ["directory", "old", "new"] {
		std::fs::create_dir(package.join(dir)).unwrap();
	}
	let directory = File::open(package.join("directory")).unwrap();
	let set_mtime = |seconds| {
		let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
		directory.set_times(FileTimes::new().set_modified(time)).unwrap();
		assert_eq!(directory.metadata().unwrap().modified().unwrap(), time);
	};
	set_mtime(2);
	for dir in ["old", "new"] {
		std::fs::write(package.join(dir).join("input"), "same contents").unwrap();
	}
	std::fs::hard_link(package.join("old/input"), package.join("old/alias")).unwrap();
	for name in ["statx", "legacy"] {
		symlink("old", package.join(name)).unwrap();
		symlink("new", package.join(format!("next-{name}"))).unwrap();
	}
	std::fs::write(
		package.join("benches/e.rs"),
		r#"use std::ffi::CStr;

fn path_statx(path: &CStr, mask: u32) -> libc::statx {
	let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
	// SAFETY: path is a C string and stat is writable.
	assert_eq!(unsafe { libc::statx(libc::AT_FDCWD, path.as_ptr(), 0, mask, stat.as_mut_ptr()) }, 0);
	// SAFETY: statx succeeded.
	let stat = unsafe { stat.assume_init() };
	assert_eq!(stat.stx_mask & mask, mask);
	stat
}

fn retarget(from: &str, to: &str) {
	if let Err(error) = std::fs::rename(from, to) {
		assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
	}
}

fn directory_setup() -> u64 {
	path_statx(c"directory", libc::STATX_MTIME).stx_mtime.tv_sec.try_into().unwrap()
}

fn statx_setup() -> u64 {
	let links = path_statx(c"statx/input", libc::STATX_NLINK).stx_nlink.into();
	retarget("next-statx", "statx");
	links
}

fn legacy_setup() -> u64 {
	let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
	// SAFETY: the path is a C string and stat is writable.
	assert_eq!(unsafe { libc::stat(c"legacy/input".as_ptr(), stat.as_mut_ptr()) }, 0);
	// SAFETY: stat succeeded.
	let links = unsafe { stat.assume_init() }.st_nlink;
	retarget("next-legacy", "legacy");
	links
}

macro_rules! case {
	($name:ident, $setup:ident) => {
		#[swole::bench(setup = $setup)]
		fn $name(links: &u64) {
			for i in 0..*links * 1000 {
				std::hint::black_box(i);
			}
		}
	};
}
case!(directory, directory_setup);
case!(statx, statx_setup);
case!(legacy, legacy_setup);

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();

	let run =
		|name: &str, args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &[&format!("a/benches/e.rs::{name}")]);
	let (cold, _, _) = run("directory", &[]);
	let (warm, err, _) = run("directory", &[]);
	assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
	assert_eq!(warm, cold);
	set_mtime(3);
	let (updated, err, report) = run("directory", &[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	assert_ne!(updated, cold);
	let (fresh, _, fresh_report) = run("directory", &["--no-cache"]);
	assert_eq!((updated, report), (fresh, fresh_report));

	for name in ["statx", "legacy"] {
		let (cold, err, _) = run(name, &[]);
		// The count and allocation passes saw different results for the same pathname.
		assert!(
			err.contains("cannot verify the metadata returned for") && err.contains(&format!("/{name}/input")),
			"{err}"
		);
		let (updated, err, report) = run(name, &[]);
		assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
		assert_ne!(updated, cold);
		let (fresh, _, fresh_report) = run(name, &["--no-cache"]);
		assert_eq!((&updated, report), (&fresh, fresh_report));
		let (warm, err, _) = run(name, &[]);
		assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
		assert_eq!(warm, fresh);
	}
}

#[test]
fn remeasures_when_an_open_target_moves_during_setup() {
	use std::os::fd::AsRawFd;

	let repo = scratch("reuse-open-target");
	let cache = scratch("reuse-open-target-cache");
	reader(&repo);
	let package = repo.join("a");
	let manifest = package.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(package.join("benches/more.rs"), "fn main() {}\n").unwrap();
	for dir in ["old", "new"] {
		std::fs::create_dir(package.join(dir)).unwrap();
		std::fs::write(package.join(dir).join("input"), "same contents").unwrap();
	}
	std::fs::hard_link(package.join("old/input"), package.join("old/alias")).unwrap();
	std::os::unix::fs::symlink("old", package.join("current")).unwrap();
	std::os::unix::fs::symlink("new", package.join("next-current")).unwrap();
	std::fs::write(
		package.join("benches/e.rs"),
		r#"use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;

fn setup() -> u64 {
	let input = File::open("current/input").unwrap();
	// Switch the parent link after opening, without touching either input file.
	if let Err(error) = fs::rename("next-current", "current") {
		assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
	}
	input.metadata().unwrap().nlink()
}

#[swole::bench(setup = setup)]
fn links(links: &u64) {
	for i in 0..*links {
		std::hint::black_box(i);
	}
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let run = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/e.rs::links"]);
	let (cold, _, _) = run(&[]);
	let (updated, err, report) = run(&[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	assert_ne!(updated, cold);
	let (warm, err, _) = run(&[]);
	assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
	let (fresh, _, fresh_report) = run(&["--no-cache"]);
	assert_eq!(warm, fresh);
	assert_eq!((&updated, &report), (&fresh, &fresh_report));

	// A bind remount can change only the mount ID. Exercise that cache lookup by changing
	// just the ID in the record, without requiring a mount namespace in the test environment.
	let results = cache.join("swole/results");
	let place = std::fs::read_dir(results).unwrap().next().unwrap().unwrap().path();
	let record = std::fs::read_dir(place)
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.find(|path| path.extension().is_some_and(|ext| ext == "json"))
		.unwrap();
	let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
	let target = package.join("new/input").canonicalize().unwrap();
	let fd_stat = saved["files"]
		.as_array_mut()
		.unwrap()
		.iter_mut()
		.find(|pair| {
			pair[0].as_str().is_some_and(|line| {
				(matches!(line.split(' ').next(), Some("fstat" | "statx")) && line.contains("flags=0x1100"))
					&& line.contains(target.to_str().unwrap())
			})
		})
		.unwrap();
	let (other, mount) = fd_stat[1].as_str().unwrap().rsplit_once(' ').unwrap();
	let mount: u64 = mount.parse().unwrap();
	let file = std::fs::File::open(&target).unwrap();
	let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
	// SAFETY: statx accepts a live file descriptor, empty C string, and writable buffer.
	let rc = unsafe {
		libc::statx(
			file.as_raw_fd(),
			c"".as_ptr(),
			libc::AT_EMPTY_PATH,
			libc::STATX_MNT_ID_UNIQUE,
			stat.as_mut_ptr(),
		)
	};
	assert_eq!(rc, 0);
	// SAFETY: the buffer was zeroed and the statx call succeeded.
	let stat = unsafe { stat.assume_init() };
	assert_ne!(stat.stx_mask & libc::STATX_MNT_ID_UNIQUE, 0);
	assert_eq!(mount, stat.stx_mnt_id);
	fd_stat[1] = format!("{other} {}", mount ^ 1).into();
	std::fs::write(&record, serde_json::to_vec(&saved).unwrap()).unwrap();
	let (count, err, report) = run(&[]);
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	assert!(err.contains(&format!("{} changed", target.display())), "{err}");
	assert_eq!((count, report), (fresh, fresh_report));
}

#[test]
fn reuses_only_current_descriptor_inputs() {
	let repo = scratch("reuse-descriptor-inputs");
	let cache = scratch("reuse-descriptor-inputs-cache");
	reader(&repo);
	let package = repo.join("a");
	let manifest = package.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(package.join("benches/more.rs"), "fn main() {}\n").unwrap();
	for (dir, contents) in [("current", [2]), ("next", [9])] {
		std::fs::create_dir(package.join(dir)).unwrap();
		std::fs::write(package.join(dir).join("input"), contents).unwrap();
	}
	std::fs::write(
		package.join("benches/e.rs"),
		r#"use std::fs::{self, File};
use std::io::Read;

fn parallelism() -> usize {
	std::thread::available_parallelism().unwrap().get()
}

#[swole::bench(setup = parallelism)]
fn quota(size: &usize) -> usize {
	std::hint::black_box(*size)
}

fn input() -> u8 {
	let mut file = File::open("current/input").unwrap();
	if fs::rename("current", "retired").is_ok() {
		fs::rename("next", "current").unwrap();
	}
	let mut value = [0];
	file.read_exact(&mut value).unwrap();
	value[0]
}

#[swole::bench(setup = input)]
fn replaced(value: &u8) {
	for i in 0..*value {
		std::hint::black_box(i);
	}
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let run = |name: &str, args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &[name]);
	let quota = "a/benches/e.rs::quota";
	let (quota_cold, _, _) = run(quota, &[]);
	let (quota_warm, quota_err, _) = run(quota, &[]);
	let replaced = "a/benches/e.rs::replaced";
	let (cold, _, _) = run(replaced, &[]);
	let (updated, updated_err, report) = run(replaced, &[]);
	let (fresh, _, fresh_report) = run(replaced, &["--no-cache"]);
	assert!(
		reuse_line(&quota_err).starts_with("1 of 1") && reuse_line(&updated_err).starts_with("0 of 1"),
		"quota:\n{quota_err}\nreplacement:\n{updated_err}"
	);
	assert_eq!(quota_warm, quota_cold);
	assert_ne!(updated, cold);
	assert_eq!((updated, report), (fresh, fresh_report));
}

#[test]
fn descriptor_provenance_overflow_keeps_the_measurement_trace() {
	let repo = scratch("reuse-provenance-overflow");
	let cache = scratch("reuse-provenance-overflow-cache");
	reader(&repo);
	let package = repo.join("a");
	let manifest = package.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(package.join("benches/more.rs"), "fn main() {}\n").unwrap();
	// The short input names fit in the measurement trace. Their resolved paths alone exceed 1 MiB.
	let mut target = PathBuf::new();
	for _ in 0..4 {
		target.push("d".repeat(210));
	}
	std::fs::create_dir_all(package.join(&target)).unwrap();
	target.push("input");
	std::fs::write(package.join(&target), []).unwrap();
	for i in 0..1500 {
		std::os::unix::fs::symlink(&target, package.join(format!("input-{i}"))).unwrap();
	}
	std::fs::write(
		package.join("benches/e.rs"),
		r#"fn setup() {
	for i in 0..1500 {
		std::fs::File::open(format!("input-{i}")).unwrap();
	}
}

#[swole::bench(setup = setup)]
fn count(_: &()) -> u64 {
	(0..100).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let run = |args: &[&str]| reusing(&repo, &cache, "sim", &[], args, &["a/benches/e.rs::count"]);
	let (fresh, _, fresh_report) = run(&["--no-cache"]);
	let line = "open 0 a/input-1499 flags=";
	assert!(fresh_report.contains(line), "the last open is missing from the report");
	for _ in 0..2 {
		let (count, err, report) = run(&[]);
		assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
		assert!(err.contains("cache input trace is incomplete"), "{err}");
		assert_eq!((&count, &report), (&fresh, &fresh_report));
	}
}

#[test]
fn reuses_a_native_count_too() {
	let repo = scratch("reuse-quick");
	let cache = scratch("reuse-quick-cache");
	reader(&repo);
	let manifest = repo.join("a/Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(repo.join("a/benches/more.rs"), "fn main() {}\n").unwrap();
	let list = repo.join("names");
	std::fs::write(&list, "a/benches/e.rs::plain\n").unwrap();
	let quick = || {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["quick", "--benchmarks"])
			.arg(&list)
			.args(["--", "--bench", "e"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("reuse-quick-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("ENVFP_ARGS")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap()
	};
	let cold = quick();
	let err = String::from_utf8_lossy(&cold.stderr);
	if !cold.status.success() && err.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(cold.status.success(), "{err}");
	assert!(reuse_line(&err).starts_with("0 of 1"), "{err}");
	let warm = quick();
	let err = String::from_utf8_lossy(&warm.stderr);
	assert!(warm.status.success(), "{err}");
	assert!(reuse_line(&err).starts_with("1 of 1"), "{err}");
	// The count it prints is the one it measured.
	assert_eq!(warm.stdout, cold.stdout);
}

#[test]
fn a_compare_keeps_each_sides_results_apart() {
	let repo = scratch("reuse-compare");
	let cache = scratch("reuse-compare-cache");
	reader(&repo);
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "-A"]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// The working tree differs from the base in one benchmark's executable.
	let source = repo.join("a/benches/e.rs");
	let text = std::fs::read_to_string(&source).unwrap();
	std::fs::write(&source, text.replace("0..1000u64", "0..1001u64")).unwrap();
	let compare = || {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "HEAD", "--", "--bench", "e"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env("CARGO_TARGET_DIR", common::tmpdir().join("reuse-compare-target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("ENVFP_ARGS")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		(out.stdout, String::from_utf8(out.stderr).unwrap())
	};
	let (cold, err) = compare();
	assert!(!err.contains("swole: reused 3"), "{err}");
	// Both sides, built in one worktree at one path, hit on the next run, which prints the same.
	let (warm, err) = compare();
	assert_eq!(err.matches("swole: reused 3 of 3").count(), 2, "{err}");
	assert_eq!(warm, cold);
}

#[test]
fn a_sim_compare_reuses_the_other_sides_count_when_nothing_it_read_differs() {
	let repo = scratch("reuse-peer");
	let cache = scratch("reuse-peer-cache");
	reader(&repo);
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "-A"]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Only documentation differs, so each benchmark's executable and inputs are the base's.
	std::fs::write(repo.join("NOTES.md"), "notes\n").unwrap();
	let compare = |args: &[&str]| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "HEAD"])
			.args(args)
			.args(["--", "--bench", "e"])
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env(
				"CARGO_TARGET_DIR",
				Path::new(env!("CARGO_TARGET_TMPDIR")).join("reuse-peer-target"),
			)
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("ENVFP_ARGS")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		let err = String::from_utf8(out.stderr).unwrap();
		assert!(out.status.success(), "{err}");
		// The base's line, then the working tree's.
		let sides: Vec<String> = err
			.lines()
			.filter_map(|line| line.strip_prefix("swole: reused "))
			.map(|line| line.split(" benchmark").next().unwrap().to_owned())
			.collect();
		(out.stdout, sides, err)
	};
	let (fresh, sides, err) = compare(&["--no-cache"]);
	assert!(sides.is_empty(), "{err}");
	// On an empty cache the base counts under Valgrind and the working tree reuses each count.
	let (cold, sides, err) = compare(&[]);
	assert_eq!(sides, ["0 of 3", "3 of 3"], "{err}");
	assert!(err.contains("3 (no kept result)"), "{err}");
	assert_eq!(cold, fresh);
	// A setup fixture that differs, which no build reads, counts its benchmark again at the head
	// alone, and leaves the base's record as it was.
	std::fs::write(repo.join("a/fixture.bin"), [8u8; 64]).unwrap();
	let (changed, sides, err) = compare(&[]);
	assert_eq!(sides, ["3 of 3", "2 of 3"], "{err}");
	assert!(
		err.contains("fixture.bin changed since the other side counted"),
		"{err}"
	);
	// Git replaces the tracked fixture at each checkout. The bytes come back, but its
	// descriptor and stat observations do not. The two benchmarks that never read it stay warm.
	let (repeated, sides, err) = compare(&[]);
	assert_eq!(sides, ["2 of 3", "2 of 3"], "{err}");
	assert_eq!(err.matches("fixture.bin changed").count(), 2, "{err}");
	let (fresh, _, _) = compare(&["--no-cache"]);
	assert_eq!(changed, fresh);
	assert_eq!(repeated, fresh);
}

#[test]
fn doctor_reports_each_check_and_changes_nothing() {
	let dir = scratch("doctor");
	// Its cache is the scratch checkout, which the probes leave as empty as they found it.
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.arg("doctor")
			.args(args)
			.current_dir(&*dir)
			.env("XDG_CACHE_HOME", &*dir)
			.output()
			.unwrap()
	};
	let out = run(&["--json"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let doctor: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(doctor["schema_version"], 1, "{doctor}");
	assert!(doctor["executable"]["path"].is_string(), "{doctor}");
	let checks = doctor["checks"].as_array().unwrap();
	let names: Vec<&str> = checks.iter().map(|check| check["name"].as_str().unwrap()).collect();
	for name in [
		"quick_counters",
		"bench_counters",
		"perf_kernel",
		"sampling",
		"valgrind",
		"valgrind_cpu_features",
		"stack_limit",
		"tmp_exec",
		"objdump",
		"test_sandbox",
		"test_io_uring",
	] {
		assert!(names.contains(&name), "{name}: {doctor}");
	}
	let mut degraded = Vec::new();
	for check in checks {
		let state = check["state"].as_str().unwrap();
		assert!(
			["available", "denied", "unsupported", "indeterminate"].contains(&state),
			"{check}"
		);
		assert!(!check["unlocks"].as_str().unwrap().is_empty(), "{check}");
		// A denied check is one the host can grant, so it says how.
		if state == "denied" {
			assert!(!check["fix"].as_array().unwrap().is_empty(), "{check}");
		}
		if state != "available" {
			degraded.push(check["name"].clone());
		}
	}
	assert_eq!(doctor["degraded"], serde_json::Value::from(degraded), "{doctor}");
	// The dev shell's Valgrind presents its CPU without the cache any count writes.
	let features = checks
		.iter()
		.find(|check| check["name"] == "valgrind_cpu_features")
		.unwrap();
	assert_ne!(features["state"], "indeterminate", "{features}");
	// The text form names every check too.
	let text = run(&[]);
	assert!(text.status.success(), "{}", String::from_utf8_lossy(&text.stderr));
	let text = String::from_utf8(text.stdout).unwrap();
	assert!(names.iter().all(|name| text.contains(name)), "{text}");
	assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
	assert!(!run(&["--yaml"]).status.success());
}

#[test]
fn swolesim_repeats_and_measures_heap_in_one_pass() {
	let repo = scratch("swolesim");
	reader(&repo);
	std::fs::write(
		repo.join("a/benches/e.rs"),
		r#"use std::hint::black_box;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;

type Input = (Option<Vec<u8>>, Option<Vec<u8>>);

fn setup() -> Input {
	let extra = std::env::var("SIM_FIXTURE_EXTRA").map_or(0, |s| s.len());
	let mut size = [0];
	std::fs::File::open("fixture.bin").unwrap().read_exact(&mut size).unwrap();
	let len = usize::from(size[0]) + extra;
	(Some(vec![0; len]), Some(vec![1; len]))
}

#[swole::bench(setup = setup)]
fn dropped(input: &mut Input) -> usize {
	assert_eq!(black_box(2.0_f64) / black_box(3.0), 2.0 / 3.0);
	let data = black_box(input.0.take().or_else(|| input.1.take()).unwrap());
	let len = data.len();
	drop(data);
	let made = black_box(vec![2; 31]);
	black_box(made).len() + len
}

#[swole::bench]
fn getenv() -> Option<String> {
	std::env::var("SIM_UNPINNED").ok()
}

#[swole::bench]
fn direct() -> u8 {
	use std::ffi::{CStr, c_char};
	unsafe extern "C" { static environ: *const *const c_char; }
	// SAFETY: the launch gives the guest at least one NUL-terminated variable.
	unsafe { CStr::from_ptr(*environ).to_bytes()[0] }
}

#[swole::bench]
fn spawn() -> u64 {
	std::thread::spawn(|| 1).join().unwrap()
}

#[swole::bench]
fn exec() {
	let _ = std::process::Command::new("/bin/true").exec();
}

static HANDLED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GUARD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C" {
	fn signal(signal: i32, handler: usize) -> usize;
	fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
	fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
	fn munmap(addr: *mut u8, len: usize) -> i32;
	fn gettid() -> i32;
}

/// Counts each signal, and opens the guard page a store faulted on.
extern "C" fn on_signal(signal: i32, info: *const u64, _: *mut u8) {
	HANDLED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
	if signal == 11 {
		// SAFETY: a SIGSEGV's siginfo holds the faulting address in its third word.
		let addr = unsafe { *info.add(2) } as usize;
		assert_eq!(addr, GUARD.load(std::sync::atomic::Ordering::Relaxed));
		// SAFETY: the guard page is this benchmark's own mapping.
		assert_eq!(unsafe { mprotect(addr as *mut u8, 4096, 3) }, 0);
	}
}

#[swole::bench]
fn signals() {
	use std::sync::atomic::Ordering::Relaxed;
	let (mut sent, mut stored) = ([0u64; 2], [0u64; 2]);
	// SAFETY: the handlers touch only the statics and the guard page, which the call maps and
	// unmaps; each asm block declares what it clobbers.
	unsafe {
		signal(10, on_signal as *const () as usize);
		signal(11, on_signal as *const () as usize);
		let guard = mmap(std::ptr::null_mut(), 4096, 0, 0x22, -1, 0);
		GUARD.store(guard as usize, Relaxed);
		// A raw tkill's SIGUSR1 runs its handler before the next instruction, which finds the
		// registers the handler's frame and its call overwrite as they were.
		std::arch::asm!(
			"mov rdx, 0x5157", "movq xmm1, rdx", "syscall", "mov {kept}, rdx", "movq {vector}, xmm1",
			kept = out(reg) sent[0], vector = out(reg) sent[1],
			inlateout("rax") 200u64 => _, in("rdi") gettid(), in("rsi") 10,
			out("rdx") _, out("rcx") _, out("r11") _, out("xmm1") _,
		);
		// The store faults on the guard page, and runs again once the handler opens it.
		std::arch::asm!(
			"mov rdi, 0x1234", "movq xmm2, rdi", "mov byte ptr [rsi], 7", "mov {kept}, rdi", "movq {vector}, xmm2",
			in("rsi") guard, kept = out(reg) stored[0], vector = out(reg) stored[1],
			out("rdi") _, out("xmm2") _,
		);
		assert_eq!(guard.read_volatile(), 7);
		assert_eq!(munmap(guard, 4096), 0);
		signal(10, 0);
		signal(11, 0);
	}
	assert_eq!((sent, stored), ([0x5157; 2], [0x1234; 2]));
	assert_eq!(HANDLED.swap(0, Relaxed), 2);
}

#[expect(unconditional_recursion)]
fn recurse(depth: u64) -> u64 {
	let frame = black_box([depth; 64]);
	frame[0] + recurse(depth + 1)
}

/// Overflows a small thread stack onto its guard page, which std's handler reports on its
/// alternate stack before it aborts.
#[swole::bench]
fn overflow() -> u64 {
	std::thread::Builder::new().stack_size(64 << 10).spawn(|| recurse(0)).unwrap().join().unwrap()
}

struct Worker {
	send: std::sync::mpsc::Sender<u64>,
	recv: std::sync::mpsc::Receiver<u64>,
}

fn worker() -> Worker {
	let (send, work) = std::sync::mpsc::channel::<u64>();
	let (done, recv) = std::sync::mpsc::channel();
	std::thread::spawn(move || {
		for n in work {
			done.send((0..n).map(black_box).sum()).unwrap();
		}
	});
	Worker { send, recv }
}

#[swole::bench(setup = worker)]
fn handed(worker: &Worker) -> u64 {
	worker.send.send(10_000).unwrap();
	worker.recv.recv().unwrap()
}

#[swole::bench]
fn file() -> bool {
	std::path::Path::new("fixture.bin").exists()
}

#[swole::bench]
fn executable_path() -> std::path::PathBuf {
	std::env::current_exe().unwrap()
}

#[swole::bench]
fn writable_code() {
	unsafe extern "C" {
		fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
		fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
	}
	// SAFETY: this private anonymous page is mapped read-write first.
	unsafe {
		let code = mmap(std::ptr::null_mut(), 4096, 3, 0x22, -1, 0);
		assert_ne!(code as isize, -1);
		mprotect(code, 4096, 5);
	}
}

#[swole::bench]
fn low_mappings() -> u8 {
	unsafe extern "C" {
		fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
		fn munmap(addr: *mut u8, len: usize) -> i32;
	}
	let old_scratch = 0x6000_0000 as *mut u8;
	// SAFETY: both pages are private anonymous mappings; use them only after checking mmap.
	unsafe {
		let fixed = mmap(old_scratch, 4096, 3, 0x32, -1, 0);
		let low = mmap(std::ptr::null_mut(), 4096, 3, 0x62, -1, 0);
		assert_eq!(fixed, old_scratch);
		assert!(low.addr() < 1 << 31 && low != fixed);
		fixed.write_volatile(7);
		low.write_volatile(11);
		let result = fixed.read_volatile() + low.read_volatile();
		assert_eq!(munmap(low, 4096), 0);
		assert_eq!(munmap(fixed, 4096), 0);
		result
	}
}

#[swole::bench]
fn short_loop_branches() {
	let mut result: u32;
	// SAFETY: the loop only changes its declared outputs and flags.
	unsafe {
		std::arch::asm!(
			"xor eax, eax", "mov ecx, 3", "2:", "lea eax, [eax + 1]", "loope 2b",
			"mov ecx, 4", "test ecx, ecx", "3:", "lea eax, [eax + 1]", "loopne 3b",
			out("eax") result, out("ecx") _, options(nomem, nostack),
		);
	}
	assert_eq!(result, 7);
}

#[swole::bench]
fn absolute_sleep() {
	use std::time::{Duration, SystemTime, UNIX_EPOCH};
	unsafe extern "C" {
		fn clock_nanosleep(clock: i32, flags: i32, deadline: *const [i64; 2], remain: *mut [i64; 2]) -> i32;
	}
	let clock = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
	let now = clock();
	let deadline = now + Duration::from_secs(2);
	let sleep = |deadline: Duration| {
		let ts = [deadline.as_secs() as i64, deadline.subsec_nanos() as i64];
		// SAFETY: ts is an initialized Linux x86-64 timespec. Absolute sleep ignores remain.
		let result = unsafe { clock_nanosleep(0, 1, &ts, std::ptr::null_mut()) };
		assert_eq!(result, 0);
	};
	sleep(deadline);
	let later = clock();
	assert_eq!(later - deadline, Duration::from_micros(1));
	sleep(now);
	assert_eq!(clock() - later, Duration::from_micros(1));
}

fn native_only_args() -> Vec<u32> {
	if std::is_x86_feature_detected!("rdrand") { vec![1] } else { vec![] }
}

#[swole::bench(args = native_only_args())]
fn native_only(arg: u32) -> u32 { black_box(arg) }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let exe = env!("CARGO_BIN_EXE_swole");
	let run = |name: &str, translated: bool, aslr: bool, value: &str| {
		let label = format!("a/benches/e.rs::{name}");
		std::fs::write(repo.join("selected"), &label).unwrap();
		let mut command = if aslr {
			Command::new(exe)
		} else {
			let mut command = Command::new("setarch");
			command.args(["x86_64", "--addr-no-randomize", exe]);
			command
		};
		if translated {
			command.env("SWOLE_SIM_BACKEND", "swolesim");
		} else {
			command.env_remove("SWOLE_SIM_BACKEND");
		}
		if name == "low_mappings" {
			command
				.env_remove("CARGO_ENCODED_RUSTFLAGS")
				.env("RUSTFLAGS", "-C relocation-model=static");
		}
		command.args(["sim", "--no-cache", "--report", "report.json"]);
		if !name.is_empty() {
			command.args(["--benchmarks", "selected"]);
		}
		command
			.args(["--", "--bench", "e"])
			.env("SIM_FIXTURE_EXTRA", value)
			.env("SIM_UNPINNED", "yes")
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.current_dir(&*repo);
		if name == "low_mappings" {
			// Scope the relocation model to the guest, leaving host proc macros position independent.
			command.args(["--target", "x86_64-unknown-linux-gnu"]);
		}
		let output = command.output().unwrap();
		let row = if output.status.success() {
			let report: serde_json::Value =
				serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
			Some(report["benchmarks"][&label].clone())
		} else {
			None
		};
		(String::from_utf8_lossy(&output.stderr).into_owned(), row)
	};
	let success = |translated, aslr, value| {
		let (err, row) = run("dropped", translated, aslr, value);
		row.unwrap_or_else(|| panic!("{err}"))
	};

	let first = success(true, true, "abc");
	let repeat = success(true, true, "abc");
	assert_eq!(first["head"], repeat["head"]);
	assert_eq!(first["functions"], repeat["functions"]);
	if Command::new("setarch")
		.args(["x86_64", "--addr-no-randomize", "true"])
		.status()
		.unwrap()
		.success()
	{
		let fixed = success(true, false, "abc");
		assert_eq!(first["head"], fixed["head"]);
		assert_eq!(first["functions"], fixed["functions"]);
	}
	assert_eq!(first["variables"], serde_json::json!(["SIM_FIXTURE_EXTRA"]));
	assert!(
		first["files"]
			.as_array()
			.unwrap()
			.iter()
			.any(|file| file.as_str().unwrap().contains("a/fixture.bin"))
	);

	let native = success(false, true, "abc");
	for name in [
		"alloc_count",
		"alloc_bytes",
		"peak_live_bytes",
		"retained_bytes",
		"setup_bytes",
	] {
		assert_eq!(first["head"][name], native["head"][name], "{name}");
	}
	assert_eq!(first["head"]["retained_bytes"]["value"], -10);
	assert_ne!(first["env"], success(true, true, "longer")["env"]);
	if std::is_x86_feature_detected!("rdrand") {
		let (err, row) = run("", true, true, "abc");
		assert!(
			row.is_none() && err.contains("native_only[1] listed natively, absent under SwoleSim"),
			"{err}"
		);
	}
	for name in ["low_mappings", "short_loop_branches", "absolute_sleep", "signals"] {
		let (err, row) = run(name, true, true, "abc");
		let row = row.unwrap_or_else(|| panic!("{err}"));
		assert_eq!(row["threaded"], false, "{row}");
	}
	// Another thread's work counts, as under Valgrind, and labels the count threaded.
	for name in ["spawn", "handed"] {
		let (err, row) = run(name, true, true, "abc");
		let row = row.unwrap_or_else(|| panic!("{err}"));
		assert_eq!(row["threaded"], true, "{row}");
	}
	let (_, handed) = run("handed", true, true, "abc");
	assert!(
		handed.unwrap()["head"]["instructions"]["value"].as_f64().unwrap() > 10_000.0,
		"the worker's loop counts"
	);

	for (name, expected) in [
		("getenv", "its measured call read the environment variable SIM_UNPINNED"),
		("direct", "its measured call read the environment array"),
		("file", "its measured call called"),
		("executable_path", "its measured call called readlink on /proc/self/exe"),
		("writable_code", "mprotect of executable guest code is unsupported"),
		("overflow", "has overflowed its stack"),
		("overflow", "SwoleSim's guest died of signal 6"),
		// Its first, unmeasured call replaces the harness with /bin/true.
		(
			"exec",
			"SwoleSim should measure a/benches/e.rs::exec alone, but measured []",
		),
	] {
		let (err, row) = run(name, true, true, "abc");
		assert!(row.is_none() && err.contains(expected), "{err}");
	}
}

/// SwoleSim counts what every guest thread runs while a benchmark counts, as Valgrind does, and
/// labels such a count threaded.
#[test]
fn swolesim_counts_other_threads_and_labels_them() {
	let dir = scratch("swolesim-threads");
	let file = "crates/swole/benches/fixture.rs::";
	let list = dir.join("threaded");
	std::fs::write(&list, THREADED.map(|name| format!("{file}{name}\n")).concat()).unwrap();
	let report = dir.join("report.json");
	let out = target(
		"fixture",
		&[
			"sim",
			"--benchmarks",
			list.to_str().unwrap(),
			"--report",
			report.to_str().unwrap(),
		],
	)
	.env("SWOLE_SIM_BACKEND", "swolesim")
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	for name in THREADED {
		let row = &report["benchmarks"][format!("{file}{name}")];
		assert_eq!(row["threaded"], true, "{name}: {row}");
		let count = row["head"]["instructions"]["value"].as_f64().unwrap();
		// Each spins 100,000 times or 10,000 on its other thread, about four instructions a spin.
		let spins = if name == "spawned[10000]" { 10_000.0 } else { 100_000.0 };
		assert!(count > 4.0 * spins, "{name}: {count}");
	}
}

#[test]
fn swolesim_keeps_a_new_thread_alive_when_main_exits() {
	let dir = scratch("swolesim-main-exit");
	let out = command(&dir, "exit-main", "", &["--no-cache"])
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn swolesim_follows_posix_spawn() {
	let dir = scratch("swolesim-spawn");
	let program = format!("{} && {}", program("spawn-command", ""), program("done=1", ""));
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--no-cache", "--program", &program])
		.current_dir(&dir)
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn swolesim_refuses_nonterminal_ioctls() {
	let dir = scratch("swolesim-nonblocking");
	let out = command(&dir, "nonblocking", "", &["--no-cache"])
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("unsupported ioctl request 0x5421"),
		"{err}"
	);
}

/// A program's shell forks and execs `env`, which execs one process, then execs a shell in its
/// own place, which execs another: SwoleSim follows each, counting what every image measured, the same each run.
/// A child's signal to its parent reaches the parent's handler, which names the last.
#[test]
fn swolesim_follows_every_process_a_program_starts() {
	let dir = scratch("swolesim-program");
	let me = std::env::current_exe().unwrap();
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	let program = format!(
		"b=missed; trap b=trapped USR1; sh -c 'kill -USR1 $PPID'; env {FIXTURE}=a=1000 '{me}'; \
		 {FIXTURE}=$b=2000 exec sh -c 'exec \"$0\"' '{me}'"
	);
	let run = || {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--no-cache", "--report", "report.json", "--program", &program])
			.current_dir(&dir)
			.env("SWOLE_SIM_BACKEND", "swolesim")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		["a", "trapped"].map(|name| {
			let row = &report["benchmarks"][name];
			assert_eq!(row["threaded"], false, "{row}");
			row["head"]["instructions"]["value"].as_f64().unwrap()
		})
	};
	let [a, b] = run();
	// The loop dominates each count, so twice the iterations is near twice the count.
	assert!((1.9..2.1).contains(&(b / a)), "{a} {b}");
	assert_eq!(run(), [a, b]);
}

/// A process SwoleSim cannot run fails the run, though the program's shell carries on past it
/// to one that measures.
#[test]
fn swolesim_fails_a_program_whose_process_it_cannot_run() {
	let dir = scratch("swolesim-program-failed");
	let me = std::env::current_exe().unwrap();
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	let program = format!("sh -c 'kill -STOP $$'; {FIXTURE}=a=1000 '{me}'");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--no-cache", "--program", &program])
		.current_dir(&dir)
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{stderr}");
	assert!(stderr.contains("unsupported guest stop by signal 19"), "{stderr}");
}

#[test]
fn swolesim_reports_a_bypassed_allocator() {
	let dir = scratch("swolesim-bypass");
	let path = dir.join("report.json");
	let out = target("bypass", &["sim", "--report", path.to_str().unwrap()])
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("never reaches SwoleSim's libc hooks"), "{err}");
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(
		head["instructions"].is_object() && head.get("alloc_count").is_none(),
		"{head}"
	);
}

#[test]
fn swolesim_attributes_callers_and_allocation_sites_as_callgrind_does() {
	let dir = scratch("swolesim-attribution");
	let file = "crates/swole/benches/allocs.rs::";
	let names = ["vec", "boxes", "string", "aligned", "grown", "dropped", "zero_resize"];
	let list = dir.join("benchmarks");
	std::fs::write(&list, names.map(|name| format!("{file}{name}")).join("\n")).unwrap();
	let report = |translated: bool| {
		let path = dir.join(if translated { "swolesim.json" } else { "valgrind.json" });
		let mut command = target(
			"allocs",
			&[
				"sim",
				"--report",
				path.to_str().unwrap(),
				"--benchmarks",
				list.to_str().unwrap(),
			],
		);
		if translated {
			command.env("SWOLE_SIM_BACKEND", "swolesim");
		} else {
			command.env_remove("SWOLE_SIM_BACKEND");
		}
		let out = command.output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
	};
	let (swolesim, valgrind) = (report(true), report(false));
	// Each hot function of the benchmark's own code, with the callers that called it and how often.
	type Callers = std::collections::BTreeMap<String, std::collections::BTreeSet<(String, u64)>>;
	let callers = |report: &serde_json::Value, label: &str| -> Callers {
		report["benchmarks"][label]["functions"]
			.as_array()
			.unwrap_or_else(|| panic!("{label}: {report}"))
			.iter()
			.filter(|hot| hot["object"] == "allocs" && hot["callers"].as_array().unwrap().len() < 3)
			.map(|hot| {
				let callers = hot["callers"]
					.as_array()
					.unwrap()
					.iter()
					.map(|caller| {
						(
							caller["function"].as_str().unwrap().to_owned(),
							caller["calls"].as_u64().unwrap(),
						)
					})
					.collect();
				(hot["function"].as_str().unwrap().to_owned(), callers)
			})
			.collect()
	};
	let mut compared = 0;
	for name in names {
		let label = format!("{file}{name}");
		let sites = |report: &serde_json::Value| report["benchmarks"][&label]["alloc_sites"]["head"].clone();
		// Taken from the same hooks that count, the sites add up to the count exactly.
		let sited: u64 = sites(&swolesim)
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {swolesim}"))
			.iter()
			.map(|site| site["allocations"].as_u64().unwrap())
			.sum();
		let counted = &swolesim["benchmarks"][&label]["head"]["alloc_count"]["value"];
		assert_eq!(sited, counted.as_u64().unwrap(), "{name}");
		assert_eq!(sites(&swolesim), sites(&valgrind), "{name}");
		// Hot functions both rank, as their self costs inside glibc can differ between simulators.
		let (ours, theirs) = (callers(&swolesim, &label), callers(&valgrind, &label));
		for (function, called) in &ours {
			if let Some(expected) = theirs.get(function) {
				assert_eq!(called, expected, "{name}: {function}");
				compared += usize::from(!called.is_empty());
			}
		}
	}
	assert!(compared >= names.len(), "{compared} caller lists compared");
}

#[test]
fn swolesim_names_the_cpu_features_it_hides() {
	let dir = scratch("swolesim-hidden");
	package(&dir, "fixture", "main", &[]);
	let repo = dir.join("fixture");
	let manifest = repo.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, text + "\n[workspace]\n").unwrap();
	let report = dir.join("report.json");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.current_dir(&repo)
		.args(["sim", "--no-cache", "--report"])
		.arg(&report)
		.args(["--", "--bench", "main"])
		.env("SWOLE_SIM_BACKEND", "swolesim")
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	assert!(report["benchmarks"]["benches/main.rs::spin"]["head"]["instructions"].is_object());
	assert_eq!(report["skipped_by_valgrind"], serde_json::json!([]));
	// SwoleSim names what its pinned CPUID hides: the random sources, and the ISA it can't translate.
	let hidden: Vec<&str> = report["hidden_cpu_features"]
		.as_array()
		.unwrap()
		.iter()
		.map(|feature| feature.as_str().unwrap())
		.collect();
	assert!(
		hidden
			.iter()
			.all(|feature| ["rdrand", "rdseed"].contains(feature) || feature.starts_with("avx512")),
		"{hidden:?}"
	);
	assert_eq!(
		hidden.contains(&"rdrand"),
		std::arch::is_x86_feature_detected!("rdrand"),
		"{hidden:?}"
	);
	assert_eq!(
		hidden.contains(&"avx512f"),
		std::arch::is_x86_feature_detected!("avx512f"),
		"{hidden:?}"
	);
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert_eq!(
		stderr.contains("SwoleSim hides this host's CPU features"),
		!hidden.is_empty(),
		"{stderr}"
	);
}

#[test]
fn swolesim_shares_results_with_matching_setup_inputs() {
	let server = mbx::serve();
	let home = scratch("swolesim-shared");
	package(&home, "fixture", "main", &[]);
	let repo = home.join("fixture");
	let manifest = repo.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, text + "\n[workspace]\n").unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/main.rs"),
		r#"use std::io::Read;

fn setup() -> usize {
	let mut count = [0];
	std::fs::File::open("current/fixture.bin").unwrap().read_exact(&mut count).unwrap();
	usize::from(count[0]) + std::env::var("SWOLESIM_TEST_INPUT").unwrap().len()
}

#[swole::bench(setup = setup)]
fn spin(n: &usize) -> usize { (0..*n).map(std::hint::black_box).sum() }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	std::fs::create_dir(repo.join("first")).unwrap();
	std::fs::create_dir(repo.join("second")).unwrap();
	let current = repo.join("current");
	std::os::unix::fs::symlink("first", &current).unwrap();
	let data = repo.join("first/fixture.bin");
	std::fs::write(&data, [20]).unwrap();
	std::fs::write(repo.join("second/fixture.bin"), [40]).unwrap();
	let key = home.join("key");
	std::fs::write(&key, [7; 32]).unwrap();
	let report = home.join("report.json");
	let run = |cache: &str, target: &str, value: &str, extra: bool| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--report"])
			.arg(&report)
			.args(["--", "--bench", "main"])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", repo.join(target))
			.env("CARGO_NET_OFFLINE", "true")
			.env("XDG_CACHE_HOME", home.join(cache))
			.env("SWOLE_SIM_BACKEND", "swolesim")
			.env("SWOLE_SIM_ENV_KEY_FILE", &key)
			.env("SWOLESIM_TEST_INPUT", value)
			.envs(extra.then_some(("A_SWOLESIM_EXTRA", "1")))
			.env("MBX_REMOTE_URL", &server.url)
			.env("MBX_REMOTE_NAMESPACE", "fixture")
			.env("MBX_REMOTE_TRUST_WRITES", "true")
			.env("MBX_REMOTE_MODE", "read-write")
			.env_remove("MBX_REMOTE_TOKEN")
			.env_remove("MBX_REMOTE_TOKEN_FILE")
			.env_remove("RUSTC_WRAPPER")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		let err = String::from_utf8(out.stderr).unwrap();
		assert!(out.status.success(), "{err}");
		let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		(json["benchmarks"]["benches/main.rs::spin"].clone(), err)
	};
	let (cold, err) = run("cold", "target", "first", false);
	assert_eq!(
		server.state.lock().unwrap().results("swole sim"),
		1,
		"{err}\n{}",
		cold["files"],
	);
	let (replayed, err) = run("warm", "target-at-another-path", "first", false);
	assert!(err.contains("[reused] benches/main.rs::spin"), "{err}");
	assert_eq!(cold["head"], replayed["head"]);
	assert_eq!(cold["functions"], replayed["functions"]);
	assert_eq!(cold["env"], replayed["env"]);
	let (changed_layout, err) = run("changed-layout", "target", "first", true);
	assert!(!err.contains("[reused]"), "{err}");
	assert_ne!(cold["env"], changed_layout["env"]);
	let (changed_env, err) = run("changed-env", "target", "longer-value", false);
	assert!(!err.contains("[reused]"), "{err}");
	assert_ne!(cold["head"], changed_env["head"]);
	std::fs::write(&data, [31]).unwrap();
	let (changed_file, err) = run("changed-file", "target", "first", false);
	assert!(!err.contains("[reused]"), "{err}");
	assert_ne!(cold["head"], changed_file["head"]);
	std::fs::remove_file(&current).unwrap();
	std::os::unix::fs::symlink("second", &current).unwrap();
	let (retargeted, err) = run("retargeted", "target", "first", false);
	assert!(!err.contains("[reused]"), "{err}");
	assert_ne!(changed_file["head"], retargeted["head"]);
}
