//! swole's wall-clock `bench` on Windows end to end: a time for each benchmark, and no counter or
//! allocation measure, which Windows has none of.

#![cfg(windows)]

use std::path::Path;
use std::process::Command;

use crate::common;
use common::scratch;

use serde_json::Value;

/// Where both tests of the harness's fixture build it, apart from this test's own target.
fn harness_target() -> std::path::PathBuf {
	common::tmpdir().join("harness-target")
}

#[test]
fn times_the_harness_fixture_alone() {
	let dir = scratch("windows-wall");
	let path = dir.join("report.json");
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	let out = command
		.args(["bench", "--filter", "::alone", "--report"])
		.arg(&path)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
		.env("CARGO_TARGET_DIR", harness_target())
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

#[test]
fn times_a_paired_harness_fixture() {
	let dir = scratch("windows-paired");
	let report = dir.join("paired.json");
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	let out = command
		.args(["bench", "HEAD", "--filter", "::alone", "--report"])
		.arg(&report)
		.args(["--", "-p", "swole", "--bench", "fixture"])
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
		.env("CARGO_TARGET_DIR", harness_target())
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	assert_eq!(report["mode"], "bench");
	assert_eq!(report["base"].as_str().map(str::len), Some(40));
}

#[test]
fn refuses_duplicate_names_after_path_normalization() {
	let dir = scratch("windows-duplicate");
	std::fs::write(
		dir.join("Cargo.toml"),
		r#"[package]
name = "duplicate-paths"
version = "0.0.0"
edition = "2024"

[workspace]

[[bench]]
name = "forward"
harness = false

[[bench]]
name = "backward"
harness = false
"#,
	)
	.unwrap();
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	for name in ["forward", "backward"] {
		let path = if name == "forward" {
			"benches/a.rs::f"
		} else {
			r"benches\\a.rs::f"
		};
		std::fs::write(
			dir.join("benches").join(format!("{name}.rs")),
			format!("fn main() {{ println!(\"swole protocol 3\\nswole ran {path}\"); }}\n"),
		)
		.unwrap();
	}
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["list", "--", "--manifest-path", "Cargo.toml", "--benches"])
		.current_dir(&dir)
		.output()
		.unwrap();
	assert!(!out.status.success(), "duplicate path spelling must be refused");
	assert!(
		String::from_utf8_lossy(&out.stderr).contains("which are the same with `/` separating their file"),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
}

#[test]
fn doctor_is_json_and_test_refusals_are_explicit() {
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["doctor", "--json"])
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let doctor: Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(doctor["schema_version"], 4);
	let refused = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["test", "--no-sandbox"])
		.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
		.output()
		.unwrap();
	assert!(!refused.status.success());
	assert!(String::from_utf8_lossy(&refused.stderr).contains("needs Unix process groups"));
}
