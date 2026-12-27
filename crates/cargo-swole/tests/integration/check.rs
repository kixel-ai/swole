//! `swole check` end to end: it builds and lints what `swole test` builds, runs none of it, and
//! leaves `swole test` nothing to compile.

use crate::common;

use std::path::Path;
use std::process::{Command, Output};

use common::{Scratch, scratch};

/// A workspace whose every test, bench and example aborts if anything runs it, and whose library
/// opts out of tests and fails to compile as one, as `swole test`'s defaults must honor.
fn fixture(name: &str, test: &str) -> Scratch {
	let dir = scratch(name);
	let write = |path: &str, text: &str| {
		let path = dir.join(path);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(path, text).unwrap();
	};
	write(
		"Cargo.toml",
		r#"[package]
name = "fx"
edition = "2024"

[workspace]

[lib]
test = false

[[bench]]
name = "custom"
harness = false

[[example]]
name = "demo"
harness = false
"#,
	);
	write(
		"src/lib.rs",
		"#[cfg(test)]\ncompile_error!(\"built the library as a test\");\n\npub fn add(a: i32, b: i32) -> i32 {\n\ta + b\n}\n",
	);
	write("tests/it.rs", test);
	write("benches/custom.rs", "fn main() {\n\tstd::process::abort();\n}\n");
	write(
		"benches/libtest.rs",
		"#[test]\nfn bench() {\n\tstd::process::abort();\n}\n",
	);
	write("examples/demo.rs", "fn main() {\n\tstd::process::abort();\n}\n");
	dir
}

/// A test that aborts, so a check that ran it fails.
const ABORTS: &str = "#[test]\nfn it() {\n\tstd::process::abort();\n}\n";

/// `swole <command>` in `dir` with `args`, with a test cache of the fixture's own and no remote
/// one, outside any mbx reservation.
fn swole(dir: &Path, command: &str, args: &[&str]) -> Command {
	let mut swole = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut swole);
	swole
		.arg(command)
		.args(args)
		.current_dir(dir)
		.env("MBX_SCHED_DISABLE", "1")
		.env("XDG_CACHE_HOME", dir.join("target/swole-cache"))
		.env("MBX_REMOTE_URL", "")
		.env_remove("CARGO_TARGET_DIR");
	swole
}

fn text(out: &Output) -> String {
	format!(
		"{}{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	)
}

fn run(dir: &Path, command: &str, args: &[&str]) -> (bool, String) {
	let out = swole(dir, command, args).output().unwrap();
	(out.status.success(), text(&out))
}

#[test]
fn builds_and_lints_every_target_without_running_any() {
	let dir = fixture("swole-check-targets", ABORTS);
	let (ok, report) = run(&dir, "check", &[]);
	assert!(ok && report.contains("running none"), "{report}");
	let lint = "\npub fn lint() -> i32 {\n\treturn 1;\n}\n";
	for target in ["benches/custom.rs", "examples/demo.rs", "tests/it.rs"] {
		let path = dir.join(target);
		let source = std::fs::read_to_string(&path).unwrap();
		std::fs::write(&path, format!("{source}{lint}")).unwrap();
		let (ok, report) = run(&dir, "check", &[]);
		assert!(!ok && report.contains("needless_return"), "{target}: {report}");
		let (ok, report) = run(&dir, "check", &["--allow-warnings"]);
		assert!(ok && report.contains("needless_return"), "{target}: {report}");
		let (ok, report) = run(&dir, "check", &["--no-clippy"]);
		assert!(ok && !report.contains("needless_return"), "{target}: {report}");
		std::fs::write(&path, source).unwrap();
	}
	// `--no-run` is what check does anyway.
	let (ok, report) = run(&dir, "check", &["--", "--no-run"]);
	assert!(ok, "{report}");
}

#[test]
fn refuses_what_it_cannot_build() {
	let dir = fixture("swole-check-refuses", ABORTS);
	for (args, says) in [
		(&["--bogus"][..], "unknown argument --bogus"),
		(&["--cross"], "unknown argument --cross"),
		(&["it"], "unknown argument it"),
		(&["--", "--doc"], "doc tests"),
		(&["--", "--", "--nocapture"], "runs no test binary"),
	] {
		let (ok, report) = run(&dir, "check", args);
		assert!(!ok && report.contains(says), "{args:?}: {report}");
		assert!(!report.contains("Compiling"), "{args:?}: {report}");
	}
}

#[cfg(unix)]
#[test]
fn refuses_a_configured_workspace_wrapper_before_running_it() {
	let dir = fixture("swole-check-wrapper", ABORTS);
	std::fs::create_dir_all(dir.join(".cargo")).unwrap();
	let wrapper = dir.join("wrapper");
	std::fs::write(&wrapper, "#!/bin/sh\nshift\nexec rustc \"$@\"\n").unwrap();
	use std::os::unix::fs::PermissionsExt;
	std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
	std::fs::write(
		dir.join(".cargo/config.toml"),
		format!("[build]\nrustc-workspace-wrapper = {:?}\n", wrapper),
	)
	.unwrap();
	let (ok, report) = run(&dir, "check", &[]);
	assert!(!ok && report.contains("already wraps rustc in"), "{report}");
}

/// What Cargo prints for each crate it compiles.
#[cfg(unix)]
const COMPILING: &str = "Compiling ";

/// A test that passes, in or out of swole test's sandbox.
#[cfg(unix)]
const PASSES: &str = "#[test]\nfn it() {\n\tassert_eq!(fx::add(2, 2), 4);\n}\n";

#[cfg(unix)]
#[test]
fn leaves_an_uncached_test_nothing_to_compile() {
	let dir = fixture("swole-check-uncached", PASSES);
	let (ok, report) = run(&dir, "check", &["--no-cache"]);
	assert!(ok && report.contains(COMPILING), "{report}");
	let (ok, report) = run(&dir, "test", &["--no-cache", "--no-sandbox", "--real-time"]);
	assert!(
		ok && report.contains("1 passed") && !report.contains(COMPILING),
		"{report}"
	);
}

#[cfg(all(
	target_os = "linux",
	target_env = "gnu",
	any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn shares_cached_tests_build_both_ways() {
	const SKIPPED: &str = "so Cargo did not run";
	let dir = fixture("swole-check-cached", PASSES);
	let (ok, report) = run(&dir, "check", &[]);
	assert!(
		ok && report.contains(COMPILING) && !report.contains(SKIPPED),
		"{report}"
	);
	let (ok, report) = run(&dir, "test", &[]);
	assert!(!report.contains(COMPILING), "{report}");
	// Only a test that ran in the sandbox records its build.
	if report.contains("cannot set up the test namespaces") || report.contains("cannot restrict the test filesystem") {
		return;
	}
	assert!(ok && report.contains("1 passed"), "{report}");
	// The test recorded its build, which holds, so check skips Cargo.
	let (ok, report) = run(&dir, "check", &[]);
	assert!(ok && report.contains(SKIPPED), "{report}");
	// An edit misses the record; check's build leaves test nothing to compile, and a test with
	// another timeout records a build check still finds.
	let lib = dir.join("src/lib.rs");
	let source = std::fs::read_to_string(&lib).unwrap();
	std::fs::write(
		&lib,
		format!("{source}\npub fn sub(a: i32, b: i32) -> i32 {{\n\ta - b\n}}\n"),
	)
	.unwrap();
	let (ok, report) = run(&dir, "check", &[]);
	assert!(
		ok && report.contains(COMPILING) && !report.contains(SKIPPED),
		"{report}"
	);
	let (ok, report) = run(&dir, "test", &["--timeout", "30s"]);
	assert!(
		ok && report.contains("1 passed") && !report.contains(COMPILING),
		"{report}"
	);
	let (ok, report) = run(&dir, "check", &[]);
	assert!(ok && report.contains(SKIPPED), "{report}");
	// --no-cache runs Cargo whatever the record holds.
	let (ok, report) = run(&dir, "check", &["--no-cache"]);
	assert!(
		ok && !report.contains(SKIPPED) && report.contains("running none"),
		"{report}"
	);
}
