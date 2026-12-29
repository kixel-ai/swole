//! swole's wall-clock `bench` on Windows end to end: a time for each benchmark, and no counter or
//! allocation measure, which Windows has none of.

#![cfg(windows)]

use std::path::Path;
use std::process::Command;

use crate::common;
use common::scratch;

use serde_json::Value;

#[test]
fn times_the_harness_fixture_alone() {
	let dir = scratch("windows-wall");
	let path = dir.join("report.json");
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	let out = command
		.args(["bench", "--report"])
		.arg(&path)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
		// The target directory the other tests build the harness's fixtures in, apart from this
		// test's own.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"{}\n{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	);
	let report: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 6);
	assert!(report["clock_resolution_ns"].as_f64().unwrap() > 0.0, "{report}");
	let alone = &report["benchmarks"]["crates/swole/benches/fixture.rs::alone"];
	assert_eq!(alone["windows"], serde_json::json!({"head": {"window": "sample"}}));
	let head = &alone["head"];
	assert!(head["time"].is_object(), "{head}");
	// Hardware counters carry a `:u`/`:uk` ring suffix or an `edge ` prefix.
	assert!(
		head.as_object()
			.unwrap()
			.keys()
			.all(|key| { !key.contains(':') && !key.starts_with("edge ") && !key.starts_with("alloc") }),
		"{head}"
	);
}
