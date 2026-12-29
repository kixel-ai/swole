use std::process::Command;

use super::{checkout, executable, scratch, swole};

/// The same harness on its wire and through both runners. A throughput function reads
/// one file per case, so the input trace also tells us which arguments it ran on.
#[test]
fn throughput_is_local_to_the_selected_case() {
	let dir = scratch("throughput");
	checkout(&dir, "a");
	std::fs::write(dir.join("a/first"), "abcd").unwrap();
	std::fs::write(dir.join("a/second"), "other").unwrap();
	std::fs::write(
		dir.join("a/benches/x.rs"),
		r#"#![deny(warnings)]
use swole::{bench, with_items, WithThroughput};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::OnceLock;

fn spin() -> u64 {
	static WORK: swole::Counter = swole::Counter::new("work");
	WORK.add(192);
	(0..1000u64).map(std::hint::black_box).sum()
}

#[bench(args = ["first", "second"], bytes = |s| {
	assert!(std::env::var_os("SWOLE_LIST").is_none());
	static CALLED: AtomicBool = AtomicBool::new(false);
	assert!(!CALLED.swap(true, Relaxed));
	assert!(!s.is_empty());
	std::fs::read(s).unwrap().len()
})]
fn file(_: &str) -> u64 { spin() }

#[bench(args = [1, 2], bytes = 64)]
fn constant(_: usize) -> u64 { spin() }

const COUNT: usize = 8;
#[bench(args = [1], items = COUNT)]
fn named(_: u8) -> u64 { spin() }

#[bench(args = &["abc"], bytes = str::len)]
fn word(_: &str) -> u64 { spin() }

#[bench(args = ["corpus"], bytes = |_| {
	static CORPUS: OnceLock<Box<[u8]>> = OnceLock::new();
	CORPUS.get_or_init(|| vec![0; 4096].into_boxed_slice()).len()
})]
fn corpus(_: &str) -> u64 { spin() }

fn fixture() -> WithThroughput<Vec<u8>> {
	static BUILT: AtomicBool = AtomicBool::new(false);
	assert!(!BUILT.swap(true, Relaxed));
	let data = vec![1; 4];
	let len = data.len();
	with_items(data, len)
}

#[bench(setup = fixture)]
fn shared(data: &[u8]) -> u64 { spin() + data.len() as u64 }

fn prepare(data: &mut [u8]) -> std::slice::Iter<'_, u8> { data.iter() }

#[bench(setup = fixture, each = prepare)]
fn prepared(input: std::slice::Iter<'_, u8>) -> u64 { spin() + input.count() as u64 }

#[bench(setup = fixture, self_timed)]
fn timed(data: &[u8], runs: swole::Iterations) -> std::time::Duration {
    let start = std::time::Instant::now();
    for _ in runs { std::hint::black_box(spin() + data.len() as u64); }
    start.elapsed()
}

#[bench(setup = fixture, before = Vec::clear, after = Vec::clear)]
fn changed(data: &mut Vec<u8>) -> u64 {
	data.push(1);
	spin()
}

fn fresh(n: i32) -> WithThroughput<i32> { with_items(n, n) }

#[bench(args = [0, 3], setup = fresh)]
fn moved(n: i32) -> u64 { spin() + n as u64 }

fn packet() -> WithThroughput<Vec<u8>> { swole::with_bytes(vec![0; 6], 6) }

#[bench(setup = packet)]
fn bytes(data: &[u8]) -> u64 { spin() + data.len() as u64 }

#[bench(setup = Default::default, items = { assert!(std::env::var_os("SWOLE_LIST").is_none()); 2 })]
fn inferred(n: usize) -> u64 { spin() + n as u64 }

#[bench(args = [1], items = |_| { assert!(std::env::var_os("SWOLE_LIST").is_none()); -1 })]
fn invalid(_: usize) { panic!("called") }

#[bench(args = [0, -1], setup = |n| swole::with_bytes(0u64, n))]
fn invalid_setup(_: u64) { panic!("called") }

#[bench(setup = {
	let mut n = 0;
	move || { n += 1; with_items(n, n) }
})]
fn changing(n: i32) -> i32 { n }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let prefix = "a/benches/x.rs::";
	let valid = [
		("file[first]", "byte", 4.0),
		("constant[1]", "byte", 64.0),
		("named[1]", "item", 8.0),
		("word[abc]", "byte", 3.0),
		("corpus[corpus]", "byte", 4096.0),
		("shared", "item", 4.0),
		("prepared", "item", 4.0),
		("timed", "item", 4.0),
		("changed", "item", 4.0),
		("moved[3]", "item", 3.0),
		("bytes", "byte", 6.0),
		("inferred", "item", 2.0),
	];
	let names: String = valid.iter().map(|(name, ..)| format!("{prefix}{name}\n")).collect();
	std::fs::write(dir.join("list"), names).unwrap();
	for mode in ["sim", "bench"] {
		let out = swole(&dir, &[mode, "--benchmarks", "list", "--report", "report.json"]);
		assert!(out.status.success(), "{mode}: {}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		let rows = &report["benchmarks"];
		for (name, unit, amount) in valid {
			let head = &rows[format!("{prefix}{name}")]["head"];
			// 192 is divisible by each amount, so the report represents every ratio exactly.
			assert_eq!(
				head[format!("work/{unit}")]["value"].as_f64(),
				Some(192.0 / amount),
				"{name}: {head}"
			);
			if mode == "bench" && name == "timed" {
				// The declared amount still divides counters, but an own timer needn't measure wall time.
				assert!(head.get("throughput").is_none(), "{name}: {head}");
			} else if mode == "bench" {
				assert_eq!(head["throughput"]["unit"], format!("{unit}s/s"), "{name}: {head}");
				let rate = head["throughput"]["value"].as_f64().unwrap();
				let time = head["time"]["value"].as_f64().unwrap();
				assert_eq!((rate * time / 1e9).round(), amount, "{name}: {head}");
			}
		}
		if mode == "sim" {
			// Neither the displayed argument nor the builder belongs to the fixture.
			assert_eq!(rows[format!("{prefix}moved[3]")]["head"]["setup_bytes"]["value"], 0);
			assert_eq!(
				rows[format!("{prefix}corpus[corpus]")]["head"]["setup_bytes"]["value"],
				0
			);
			assert_eq!(rows[format!("{prefix}shared")]["head"]["setup_bytes"]["value"], 4);
			let files = &rows[format!("{prefix}file[first]")]["files"];
			assert!(files.to_string().contains("a/first"), "{files}");
			assert!(!files.to_string().contains("a/second"), "{files}");
		}
	}

	let harness = |key: &str, value: &str| {
		Command::new(executable(&dir))
			.current_dir(dir.join("a"))
			.env("SWOLE_PROTOCOL", "3")
			.env(key, value)
			.output()
			.unwrap()
	};
	let listing = harness("SWOLE_LIST", "1");
	assert!(listing.status.success(), "{}", String::from_utf8_lossy(&listing.stderr));
	let listing = String::from_utf8(listing.stdout).unwrap();
	let mut lines = listing.trim().lines();
	assert_eq!(lines.next(), Some("swole protocol 3"));
	assert!(
		lines.all(|line| line.starts_with(&format!("swole ran {prefix}"))),
		"{listing}"
	);
	for (name, reason) in [
		("moved[0]", "throughput must be positive, got 0"),
		("invalid_setup[0]", "throughput must be positive, got 0"),
		("invalid_setup[-1]", "negative or out-of-range value"),
		("changing", "setup changed throughput between calls"),
		(
			"invalid[1]",
			"throughput must be a positive integer (got negative or out-of-range value)",
		),
	] {
		let name = format!("{prefix}{name}");
		assert!(listing.contains(&name), "{listing}");
		let out = harness("SWOLE_BENCH", &name);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(
			out.status.code() == Some(1) && err.contains(&name) && err.contains(reason) && !err.contains("panicked"),
			"{err}"
		);
	}
}

/// Build all the invalid declarations together and check the compiler's guidance
/// for each. Even listing a benchmark must catch these mistakes.
#[test]
fn rejects_invalid_benchmarks_before_listing() {
	let dir = scratch("bench-guards");
	checkout(&dir, "a");
	std::fs::write(
		dir.join("a/benches/x.rs"),
		r#"use std::{future::{Future, Ready, ready}, pin::Pin};
use swole::{bench, with_bytes, with_items};

#[bench]
fn opaque() -> impl Future<Output = ()> { async {} }

#[bench]
fn concrete() -> Ready<u64> { ready(1) }

#[bench(setup = String::new)]
fn borrowed(s: &str) -> Pin<Box<dyn Future<Output = usize> + '_>> {
	Box::pin(async move { s.len() })
}

#[bench(bytes = 8, setup = || with_bytes(0u64, 8))]
fn kept(_: &u64) {}

#[bench(items = 1, setup = || with_bytes(0u64, 8))]
fn owned(_: u64) {}

fn prepare(n: &u64) -> u64 { *n }
#[bench(bytes = 8, setup = || with_items(0u64, 1), each = prepare)]
fn prepared(_: u64) {}

#[bench(bytes = 0)]
fn zero() {}

#[bench(items = -1)]
fn negative() {}

fn main() { swole::main() }
"#,
	)
	.unwrap();
	let out = swole(&dir, &["list"]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	for (diagnostic, times) in [
		("cannot return an unpolled `Future`", 3),
		("tokio::runtime::Builder::new_current_thread()", 3),
		("rt.block_on(...)", 3),
		("throughput is already declared on `#[bench]`", 3),
		("remove `with_bytes`/`with_items` from `setup`", 3),
		("bytes must be a positive integer", 1),
		("items must be a positive integer", 1),
	] {
		assert_eq!(err.matches(diagnostic).count(), times, "{diagnostic}: {err}");
	}
}
