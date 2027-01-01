//! `swole test` end to end, on a fixture workspace whose tests hang, crash, fail, and leak state.

#![cfg(unix)]

use crate::common;
#[cfg(all(
	target_os = "linux",
	target_env = "gnu",
	any(target_arch = "x86_64", target_arch = "aarch64")
))]
use crate::common::mbx;

use std::path::Path;
use std::process::{Command, Output};

use common::{Scratch, scratch};

/// The fixture's manifest, whose library its tests call `fx` whatever `package` is named.
fn manifest(package: &str) -> String {
	format!(
		"[package]\nname = \"{package}\"\nedition = \"2024\"\n\n[lib]\nname = \"fx\"\n\n[workspace]\n\n\
		 [[test]]\nname = \"custom\"\nharness = false\n"
	)
}

/// Tests that misbehave when their variable is set: one hangs, leaving a child in its group
/// whose pid it appends to `FX_PIDS`, one aborts, one fails, and one passes only alone.
const LIB: &str = r#"#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
static DIRTY: AtomicBool = AtomicBool::new(false);

pub fn add(a: i32, b: i32) -> i32 {
	a + b
}

/// Aborts without a core dump, which a host's core handler, such as apport, can hold the
/// process for seconds writing.
#[cfg(test)]
fn abort() -> ! {
	#[cfg(target_os = "linux")]
	{
		unsafe extern "C" {
			fn prctl(option: i32, ...) -> i32;
		}
		const PR_SET_DUMPABLE: i32 = 4;
		let zero: std::ffi::c_ulong = 0;
		// SAFETY: takes unsigned longs alone.
		unsafe { prctl(PR_SET_DUMPABLE, zero, zero, zero, zero) };
	}
	std::process::abort()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_passes() {
		assert_eq!(add(1, 2), 3);
	}

	#[test]
	fn b_hangs() {
		if let Some(pids) = std::env::var_os("FX_PIDS") {
			let child = std::process::Command::new("sleep").arg("1000").spawn().unwrap();
			use std::io::Write;
			let mut file = std::fs::OpenOptions::new().append(true).create(true).open(pids).unwrap();
			writeln!(file, "{}", child.id()).unwrap();
			std::mem::forget(child);
			loop {
				std::thread::park();
			}
		}
	}

	#[test]
	fn c_aborts() {
		if std::env::var_os("FX_ABORT").is_some() {
			abort();
		}
	}

	#[test]
	fn d_dirties() {
		DIRTY.store(true, Ordering::SeqCst);
	}

	#[test]
	fn e_needs_clean() {
		assert!(!DIRTY.load(Ordering::SeqCst), "an earlier test left DIRTY set");
	}

	#[test]
	fn f_fails() {
		if std::env::var_os("FX_FAIL").is_some() {
			println!("printed before failing");
			panic!("boom");
		}
	}

	#[test]
	#[ignore]
	fn g_ignored() {}

	#[test]
	fn h_runs_itself() {
		// Its child prints libtest's lines, its own result among them, into the same stdout.
		if std::env::var_os("FX_CHILD").is_none() {
			let status = std::process::Command::new(std::env::current_exe().unwrap())
				.args(["--exact", "tests::h_runs_itself", "tests::i_shows_progress", "--test-threads=1"])
				.env("FX_CHILD", "1")
				.status()
				.unwrap();
			assert!(status.success());
			// Dies after its child's run closed with its name passing.
			if std::env::var_os("FX_LATE").is_some() {
				abort();
			}
		}
	}

	#[test]
	fn i_shows_progress() {
		// A child's progress, unended, on the stderr the test shares.
		let status = std::process::Command::new("sh").args(["-c", "printf 50%% >&2"]).status().unwrap();
		assert!(status.success());
	}

	#[test]
	fn j_runs_a_child_that_dies() {
		// Its child, the binary run again on the same stdout, dies mid-test without closing its run,
		// as a test that checks a signal's default action does.
		if std::env::var_os("FX_DYING").is_some() {
			abort();
		}
		// Fails after its child dies, hidden by it, though its harness lists it failed.
		if std::env::var_os("FX_HIDDEN_FAIL").is_some() {
			assert!(!DIRTY.load(Ordering::SeqCst), "an earlier test left DIRTY set");
		}
		let status = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", "tests::j_runs_a_child_that_dies", "--test-threads=1"])
			.env("FX_DYING", "1")
			.status()
			.unwrap();
		use std::os::unix::process::ExitStatusExt;
		assert_eq!(status.signal(), Some(6));
	}

	#[test]
	fn z_aborts_late() {
		if std::env::var_os("FX_LATE").is_some() {
			abort();
		}
	}
}
"#;

/// The package of the fixture in the scratch directory `name`, unique as that name is. `swole test`
/// shows a binary as `package::target`, which a filter such as `clock::` must not match, so it ends
/// in what no filter here does.
fn package(name: &str) -> String {
	format!("{name}-fx")
}

/// A fresh fixture workspace whose package is named for its scratch directory `name`, so it builds
/// in the [`shared_target`], with `extra` appended to its library.
fn fixture(name: &str, extra: &str) -> Scratch {
	checkout(name, &package(name), extra)
}

/// A fixture workspace of `package` in the scratch directory `name`.
fn checkout(name: &str, package: &str, extra: &str) -> Scratch {
	let dir = scratch(name);
	std::fs::create_dir_all(dir.join("src")).unwrap();
	std::fs::create_dir_all(dir.join("tests")).unwrap();
	std::fs::write(dir.join("Cargo.toml"), manifest(package)).unwrap();
	std::fs::write(dir.join("src/lib.rs"), format!("{LIB}{extra}")).unwrap();
	std::fs::write(
		dir.join("tests/it.rs"),
		"#[test]\nfn integration() {\n\tassert_eq!(fx::add(2, 2), 4);\n}\n",
	)
	.unwrap();
	std::fs::write(
		dir.join("tests/custom.rs"),
		"fn main() {\n\tprintln!(\"custom harness ran\");\n}\n",
	)
	.unwrap();
	dir
}

/// `swole test` in `dir` with `args`, outside any mbx reservation.
fn swole(dir: &Path, args: &[&str]) -> Command {
	// These fixtures intentionally inherit failure switches, write a PID file outside TMPDIR
	// and sleep against a real watchdog.
	let mut flags = vec!["--no-sandbox", "--real-time"];
	flags.extend(args);
	installed(Path::new(env!("CARGO_BIN_EXE_swole")), dir, &flags)
}

/// `swole test` run from `program`, a copy of swole, with a test cache of the fixture's own and
/// no remote one.
fn installed(program: &Path, dir: &Path, args: &[&str]) -> Command {
	isolated(Command::new(program), dir, args)
}

/// `command`, which runs swole, running `swole test` in `dir` with `args`, as [`installed`] does.
fn isolated(mut command: Command, dir: &Path, args: &[&str]) -> Command {
	common::clean_cargo_env(&mut command);
	command.arg("test");
	// Libtest already runs fixtures in parallel. Keep two workers for concurrent batches,
	// unless this test chooses its own count. Options after `--` belong to Cargo.
	if !args
		.iter()
		.take_while(|arg| **arg != "--")
		.any(|arg| *arg == "--jobs" || arg.starts_with("--jobs="))
	{
		command.args(["--jobs", "2"]);
	}
	command
		.args(args)
		.current_dir(dir)
		.env("MBX_SCHED_DISABLE", "1")
		.env("XDG_CACHE_HOME", dir.join("target/swole-cache"))
		.env("MBX_REMOTE_URL", "");
	match shared_target(dir) {
		Some(target) => command.env("CARGO_TARGET_DIR", target),
		None => command.env_remove("CARGO_TARGET_DIR"),
	};
	command
}

/// The target directory that fixtures share, so each dependency compiles once, if the package
/// around `dir` is named for its scratch directory. Cargo does not tell two workspaces' members apart
/// by where the workspace is: under one name, it could run the other's stale binary. Any other
/// workspace, such as two checkouts of one package, builds in a target directory of its own.
fn shared_target(dir: &Path) -> Option<std::path::PathBuf> {
	let root = dir.ancestors().find(|dir| dir.join("Cargo.toml").is_file())?;
	let named = format!("[package]\nname = \"{}\"\n", package(root.file_name()?.to_str()?));
	std::fs::read_to_string(root.join("Cargo.toml"))
		.unwrap()
		.starts_with(&named)
		.then(|| common::target_root().join("test-fixture-target"))
}

fn text(out: &Output) -> String {
	format!(
		"{}{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	)
}

/// The block swole prints for the failed test `name` of `dir`'s package, from its `FAIL` line to
/// the next.
fn failure<'a>(text: &'a str, dir: &Scratch, name: &str) -> &'a str {
	let start = text
		.find(&format!("] {} {name}: ", package(dir.name())))
		.unwrap_or_else(|| panic!("no failure of {name}:\n{text}"));
	let rest = &text[start..];
	&rest[..rest.find("\nFAIL ").unwrap_or(rest.len())]
}

/// Whether the process `pid` still runs: a zombie its new parent has yet to reap is stopped.
fn alive(pid: &str) -> bool {
	let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
	out.status.success() && !out.stdout.trim_ascii().starts_with(b"Z")
}

#[test]
fn runs_the_relinked_test_first_and_stops_dispatching_after_it_fails() {
	let dir = fixture("swole-test-fail-fast", "");
	let run = |flags: &[&str], fail_it: bool| {
		let mut args = vec!["--no-clippy", "--jobs", "1"];
		args.extend(flags);
		args.extend(["--", "--test", "it", "--test", "new"]);
		let mut command = swole(&dir, &args);
		if fail_it {
			command.env("FX_FAIL_OLD", "1");
		}
		let out = command.output().unwrap();
		(out.status.success(), text(&out))
	};
	std::fs::write(
		dir.join("tests/it.rs"),
		"#[test]\nfn old() { assert!(std::env::var_os(\"FX_FAIL_OLD\").is_none()); }\n",
	)
	.unwrap();
	let new = dir.join("tests/new.rs");
	std::fs::write(&new, "#[test]\nfn recent() {}\n").unwrap();
	let (passed, report) = run(&[], false);
	assert!(passed && report.contains("2 passed"), "{report}");

	let (old_failed, new_failed) = (
		format!("{}::it old:", package(dir.name())),
		format!("{}::new recent:", package(dir.name())),
	);
	std::fs::write(&new, "#[test]\nfn recent() { panic!(\"broken edit\"); }\n").unwrap();
	for relinked in [true, false] {
		let (passed, report) = run(&[], true);
		assert_eq!(
			report.contains(&format!("Compiling {} ", package(dir.name()))),
			relinked,
			"{report}"
		);
		assert!(!passed && report.contains("skipped 1 batch"), "{report}");
		assert!(
			report.contains(&new_failed) && !report.contains(&old_failed),
			"{report}"
		);
	}
	let (passed, report) = run(&["--no-fail-fast"], true);
	assert!(
		!passed && report.contains("2 failed") && !report.contains("skipped 1 batch"),
		"{report}"
	);
	assert!(report.contains(&new_failed) && report.contains(&old_failed), "{report}");
}

/// Fixtures built in the shared target directory run their own binaries, even where another's of
/// the same targets is newer than their sources. Two packages of one name there would not, so
/// [`shared_target`] refuses them.
#[test]
fn a_shared_target_never_runs_another_fixtures_binary() {
	let source = |tag: &str| format!("#[test]\nfn tagged() {{\n\tpanic!(\"built from {tag}\");\n}}\n");
	let run = |dir: &Path, target: Option<&Path>| {
		let mut command = swole(dir, &["--no-clippy", "tagged"]);
		if let Some(target) = target {
			command.env("CARGO_TARGET_DIR", target);
		}
		let out = command.output().unwrap();
		assert!(!out.status.success(), "{}", text(&out));
		text(&out)
	};
	// Every source is older than any build here, so file times alone tell Cargo nothing changed.
	let one = fixture("swole-test-share-one", &source("one"));
	let two = fixture("swole-test-share-two", &source("two"));
	let first = checkout("swole-test-same-first", "fx", &source("first"));
	let second = checkout("swole-test-same-second", "fx", &source("second"));
	assert!(shared_target(&one).is_some());
	assert_eq!(shared_target(&one), shared_target(&two));
	for _ in 0..2 {
		for (dir, own, other) in [(&one, "one", "two"), (&two, "two", "one")] {
			let report = run(dir, None);
			assert!(report.contains(&format!("built from {own}")), "{report}");
			assert!(!report.contains(&format!("built from {other}")), "{report}");
		}
	}

	assert_eq!((shared_target(&first), shared_target(&second)), (None, None));
	let target = scratch("swole-test-same-target");
	assert!(run(&first, Some(&target)).contains("built from first"));
	// The control: Cargo takes the first package's binary for the second's.
	let report = run(&second, Some(&target));
	assert!(report.contains("built from first"), "{report}");
	// Left alone, each builds its own.
	assert!(run(&second, None).contains("built from second"));
}

#[test]
fn tests_keep_panic_lines_with_small_debug_info_and_honor_explicit_profiles() {
	let dir = scratch("swole-test-profiles");
	let manifest = "[package]\nname = 'fx_profile'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n";
	let lib = dir.join("src/lib.rs");
	std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
	let run = |i, settings, env: &[(&str, &str)], cargo: &[&str], debug: Option<&str>, checks_build_script| {
		std::fs::write(dir.join("Cargo.toml"), format!("{manifest}{settings}")).unwrap();
		// Make Cargo print a rustc invocation for this case, even when the profile stays the same.
		std::fs::write(&lib, format!("#[test]\nfn broken() {{ panic!(\"broken {i}\"); }}\n")).unwrap();
		if checks_build_script {
			std::fs::write(dir.join("build.rs"), format!("fn main() {{ /* {i} */ }}\n")).unwrap();
		}
		let mut args = vec!["--no-clippy", "--", "-vv"];
		args.extend(cargo);
		let out = swole(&dir, &args)
			.env("RUST_BACKTRACE", "1")
			.env_remove("CARGO_PROFILE_DEV_DEBUG")
			.env_remove("CARGO_PROFILE_TEST_DEBUG")
			.env_remove("CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG")
			.env_remove("CARGO_PROFILE_TEST_BUILD_OVERRIDE_DEBUG")
			.env_remove("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO")
			.env_remove("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO")
			.envs(env.iter().copied())
			.output()
			.unwrap();
		let report = text(&out);
		let rustc = |name| {
			report
				.lines()
				.find(|line| line.contains("Running `") && line.contains(name))
				.unwrap_or_else(|| panic!("no compiler invocation for {name}:\n{report}"))
		};
		let flags = rustc("--crate-name fx_profile");
		assert!(!out.status.success() && report.contains("src/lib.rs:2:"), "{report}");
		assert_eq!(flags.contains("-C debuginfo="), debug.is_some(), "{flags}");
		// macOS packs the line tables beside the binary, where a build cache's remap cannot lose them.
		assert_eq!(
			flags.contains("-C split-debuginfo=packed"),
			cfg!(target_os = "macos") && debug.is_some(),
			"{flags}"
		);
		if let Some(debug) = debug {
			assert!(flags.contains(debug), "{flags}");
			assert!(
				report
					.lines()
					.any(|line| { line.trim_start().starts_with("at ") && line.contains("src/lib.rs:2:") }),
				"{report}"
			);
		}
		if checks_build_script {
			let flags = rustc("--crate-name build_script_build");
			assert!(!flags.contains("-C debuginfo="), "{flags}");
		}
	};
	let tables = Some("-C debuginfo=line-tables-only");
	let full = Some("-C debuginfo=2");
	run(0, "", &[], &[], tables, true);
	run(
		1,
		"[profile.dev]\ndebug = true\n[profile.dev.build-override]\ndebug = true\n",
		&[],
		&[],
		tables,
		true,
	);
	run(2, "", &[("CARGO_PROFILE_DEV_DEBUG", "true")], &[], full, false);
	run(3, "", &[("CARGO_PROFILE_TEST_DEBUG", "true")], &[], full, false);
	run(4, "", &[], &["--config", "profile.dev.debug=true"], full, false);
	run(5, "", &[], &["--release"], None, false);
	run(6, "", &[], &["--profile=release"], None, false);
}

#[test]
fn names_each_broken_test_and_runs_the_rest() {
	let dir = fixture("swole-test-broken", "");
	let pids = dir.join("pids");
	// One batch a binary, so the leaking pair shares a process.
	let out = swole(
		&dir,
		&["--no-clippy", "--timeout", "2s", "--jobs", "1", "--no-fail-fast"],
	)
	.env("FX_PIDS", &pids)
	.env("FX_ABORT", "1")
	.env("FX_FAIL", "1")
	.output()
	.unwrap();
	let text = text(&out);
	assert!(!out.status.success(), "{text}");
	assert!(
		failure(&text, &dir, "tests::b_hangs").contains("ran past 2s, so it was killed"),
		"{text}"
	);
	// A test after the crash still ran, in a fresh process.
	let aborted = failure(&text, &dir, "tests::c_aborts");
	assert!(aborted.contains("crashed: signal 6 (SIGABRT)"), "{text}");
	let leaked = failure(&text, &dir, "tests::e_needs_clean");
	assert!(leaked.contains("it passes alone, so a test before it"), "{text}");
	assert!(leaked.contains("an earlier test left DIRTY set"), "{text}");
	let failed = failure(&text, &dir, "tests::f_fails");
	assert!(failed.contains("it fails alone too"), "{text}");
	assert!(
		failed.contains("printed before failing") && failed.contains("boom"),
		"{text}"
	);
	// a_passes, d_dirties, h_runs_itself, i_shows_progress, j_runs_a_child_that_dies (its result
	// hidden by its child's run, then told by its run alone), z_aborts_late, the integration test,
	// and the custom harness, run whole.
	assert!(text.contains("swole: 8 passed, 4 failed, 1 ignored in "), "{text}");
	// The hung test's child, and the one its run alone left, died with it.
	let pids = std::fs::read_to_string(&pids).unwrap();
	assert_eq!(pids.lines().count(), 2, "{pids}");
	for pid in pids.lines() {
		assert!(!alive(pid), "the hung test's child {pid} outlived it");
	}
}

#[test]
fn recovers_a_failures_output_a_later_crash_lost() {
	let dir = fixture("swole-test-lost", "");
	// f_fails fails, then h_runs_itself aborts in the same process before libtest prints f's
	// output, after a child printed h_runs_itself passing, and z_aborts_late aborts in the next.
	let out = swole(
		&dir,
		&[
			"--no-clippy",
			"--jobs",
			"1",
			"f_fails",
			"h_runs_itself",
			"z_aborts_late",
		],
	)
	.env("FX_FAIL", "1")
	.env("FX_LATE", "1")
	.output()
	.unwrap();
	let text = text(&out);
	assert!(!out.status.success(), "{text}");
	let failed = failure(&text, &dir, "tests::f_fails");
	assert!(
		failed.contains("(from its run alone)") && failed.contains("boom"),
		"{text}"
	);
	assert!(
		failure(&text, &dir, "tests::h_runs_itself").contains("crashed"),
		"{text}"
	);
	assert!(
		failure(&text, &dir, "tests::z_aborts_late").contains("crashed"),
		"{text}"
	);
}

#[test]
fn tells_what_a_test_whose_child_hid_its_result_did() {
	let dir = fixture("swole-test-hidden", "");
	// j_runs_a_child_that_dies passes, hidden by its dying child, and z_aborts_late aborts after it
	// in the same process: the abort is z's alone.
	let out = swole(&dir, &["--no-clippy", "--jobs", "1", "j_runs", "z_aborts_late"])
		.env("FX_LATE", "1")
		.output()
		.unwrap();
	let text = text(&out);
	assert!(!out.status.success(), "{text}");
	assert!(
		failure(&text, &dir, "tests::z_aborts_late").contains("crashed"),
		"{text}"
	);
	assert!(text.contains("swole: 1 passed, 1 failed, 0 ignored in "), "{text}");
	// After d_dirties, it fails, hidden, and passes alone: still a failure, from shared state.
	let out = swole(&dir, &["--no-clippy", "--jobs", "1", "d_dirties", "j_runs"])
		.env("FX_HIDDEN_FAIL", "1")
		.output()
		.unwrap();
	let text = self::text(&out);
	assert!(!out.status.success(), "{text}");
	let hidden = failure(&text, &dir, "tests::j_runs_a_child_that_dies");
	assert!(hidden.contains("it passes alone, so a test before it"), "{text}");
	assert!(text.contains("swole: 1 passed, 1 failed, 0 ignored in "), "{text}");
}

/// Tests that run after `tests::j_runs_a_child_that_dies`, hidden behind its dying child's run.
const LATE: &str = r#"
#[cfg(test)]
mod tests_late {
	use std::sync::atomic::Ordering;

	#[test]
	fn k_needs_clean() {
		assert!(!crate::DIRTY.load(Ordering::SeqCst), "an earlier test left DIRTY set");
	}

	#[test]
	fn l_aborts_if_dirty() {
		if crate::DIRTY.load(Ordering::SeqCst) {
			crate::abort();
		}
	}

	#[test]
	fn m_slow_1() {
		std::thread::sleep(std::time::Duration::from_millis(700));
	}

	#[test]
	fn m_slow_2() {
		std::thread::sleep(std::time::Duration::from_millis(700));
	}

	#[test]
	fn m_slow_3() {
		std::thread::sleep(std::time::Duration::from_millis(700));
	}

	#[test]
	fn m_slow_4() {
		std::thread::sleep(std::time::Duration::from_millis(700));
	}

	#[test]
	fn n_prints_progress() {
		// A child's progress, unended, on the stdout libtest then ends this test's line on.
		let status = std::process::Command::new("sh").args(["-c", "printf 50%%"]).status().unwrap();
		assert!(status.success());
	}
}
"#;

#[test]
fn trusts_the_exit_over_what_a_hidden_run_printed() {
	let dir = fixture("swole-test-trust", LATE);
	let run = |filters: &[&str]| {
		let mut args = vec!["--no-clippy", "--jobs", "1", "--timeout", "2s"];
		args.extend(filters);
		let out = swole(&dir, &args).output().unwrap();
		(out.status.success(), text(&out))
	};
	// After d_dirties, a test hidden behind j's dying child fails: its harness lists it, and it
	// passes alone, so shared state broke it.
	let (passed, text) = run(&["d_dirties", "j_runs", "k_needs_clean"]);
	assert!(!passed, "{text}");
	let leaked = failure(&text, &dir, "tests_late::k_needs_clean");
	assert!(leaked.contains("it passes alone, so a test before it"), "{text}");
	assert!(text.contains("swole: 2 passed, 1 failed, 0 ignored in "), "{text}");
	// One aborts there instead: each passes alone, yet the batch's crash still fails the run.
	let (passed, text) = run(&["d_dirties", "j_runs", "l_aborts_if_dirty"]);
	assert!(!passed, "{text}");
	assert!(
		text.contains(&format!("] {}: its process exited with signal 6 (SIGABRT) while one of tests::j_runs_a_child_that_dies, tests_late::l_aborts_if_dirty ran", package(dir.name()))),
		"{text}"
	);
	assert!(text.contains("swole: 3 passed, 1 failed, 0 ignored in "), "{text}");
	// Tests hidden behind it that outlast the bound together, each within it, pass, as does a test
	// whose result a child's output joined.
	let (passed, text) = run(&["j_runs", "m_slow", "n_prints"]);
	assert!(passed, "{text}");
	assert!(text.contains("swole: 6 passed, 0 failed, 0 ignored in "), "{text}");
}

#[test]
fn lints_before_testing() {
	let dir = fixture("swole-test-lints", "\npub fn one() -> i32 {\n\treturn 1;\n}\n");
	let out = swole(&dir, &[]).output().unwrap();
	let text = text(&out);
	assert!(!out.status.success(), "{text}");
	assert!(text.contains("needless_return"), "{text}");
	assert!(!text.contains("swole: running"), "{text}");
	// Clippy's warning passes when warnings are allowed, and goes unreported without clippy.
	let out = swole(&dir, &["--allow-warnings", "a_passes"]).output().unwrap();
	let allowed = self::text(&out);
	assert!(out.status.success(), "{allowed}");
	assert!(
		allowed.contains("needless_return") && allowed.contains("1 passed"),
		"{allowed}"
	);
	let out = swole(&dir, &["--no-clippy", "a_passes"]).output().unwrap();
	let unlinted = self::text(&out);
	assert!(out.status.success(), "{unlinted}");
	assert!(!unlinted.contains("needless_return"), "{unlinted}");
	// Only the ignored tests, beside the custom harness, which runs whole; and the host's alias.
	let out = swole(&dir, &["--no-clippy", "--ignored", "--", "--target", "host-tuple"])
		.output()
		.unwrap();
	let ignored = self::text(&out);
	assert!(out.status.success(), "{ignored}");
	assert!(
		ignored.contains("swole: 2 passed, 0 failed, 0 ignored in "),
		"{ignored}"
	);
	// A filter that names nothing fails rather than passing having run nothing.
	let out = swole(&dir, &["--no-clippy", "no_such_test"]).output().unwrap();
	assert!(!out.status.success());
	assert!(self::text(&out).contains("no test's name contains no_such_test"));
}

#[test]
fn targets_build_and_lint_benches_and_examples_without_running_benches() {
	let dir = scratch("swole-test-targets");
	let write = |path: &str, text: &str| {
		let path = dir.join(path);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(path, text).unwrap();
	};
	write(
		"Cargo.toml",
		r#"
[workspace]
members = ["app", "extension"]
resolver = "3"
"#,
	);
	write(
		"app/Cargo.toml",
		r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"
[features]
gated = []
[[bench]]
name = "custom"
harness = false
[[bench]]
name = "gated"
required-features = ["gated"]
[[example]]
name = "demo"
harness = false
[[example]]
name = "documented"
test = true
"#,
	);
	write(
		"extension/Cargo.toml",
		r#"
[package]
name = "extension"
version = "0.1.0"
edition = "2024"
[lib]
crate-type = ["cdylib"]
test = false
[features]
gated = []
[[bench]]
name = "gated"
required-features = ["gated"]
"#,
	);
	write(
		"extension/src/lib.rs",
		"#[cfg(test)] compile_error!(\"linked extension as a test\");",
	);
	write("app/src/lib.rs", "#[test] fn library() {}");
	write("app/tests/integration.rs", "#[test] fn integration() {}");
	write("app/benches/custom.rs", "fn main() { panic!(\"custom bench ran\"); }");
	write(
		"app/benches/libtest.rs",
		"#[test] fn runnable() { panic!(\"libtest bench ran\"); }",
	);
	write("app/benches/gated.rs", "compile_error!(\"gated bench was compiled\");");
	write("extension/benches/gated.rs", "");
	write("app/examples/demo.rs", "fn main() { panic!(\"example ran\"); }");
	write("app/examples/documented.rs", "#[test] fn documented() {}");
	let run = |args: &[&str]| {
		let out = swole(&dir, args).output().unwrap();
		(out.status.success(), text(&out))
	};
	let (ok, report) = run(&[]);
	assert!(ok && report.contains("3 passed"), "{report}");
	let (ok, report) = run(&["--", "--offline", "--features", "app/gated"]);
	assert!(ok && report.contains("3 passed"), "{report}");
	let (ok, report) = run(&["--", "--all-features"]);
	assert!(!ok && report.contains("gated bench was compiled"), "{report}");
	let (ok, report) = run(&["--", "-papp", "--features=gated"]);
	assert!(!ok && report.contains("gated bench was compiled"), "{report}");
	let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
	write("Cargo.toml", &format!("{manifest}default-members = [\"app\"]\n"));
	let (ok, report) = run(&["--", "--all"]);
	assert!(ok && report.contains("3 passed"), "{report}");
	write("Cargo.toml", &manifest);
	for (selector, expected) in [
		(&["--", "--bench", "libtest"][..], "libtest bench ran"),
		(&["--", "-p", "app", "--benches"][..], "custom bench ran"),
		(&["--", "--example", "demo"][..], "example ran"),
	] {
		let (ok, report) = run(selector);
		assert!(!ok && report.contains(expected), "{report}");
	}
	write(
		"app/benches/custom.rs",
		"fn main() {}\npub fn lint() -> i32 { return 1; }",
	);
	let (ok, report) = run(&[]);
	assert!(!ok && report.contains("needless_return"), "{report}");
	write("app/benches/custom.rs", "fn main() {}");
	write(
		"app/examples/demo.rs",
		"fn main() {}\npub fn lint() -> i32 { return 1; }",
	);
	let (ok, report) = run(&[]);
	assert!(!ok && report.contains("needless_return"), "{report}");
	for (selector, passed) in [
		(&["--", "-p", "app", "--lib"][..], "1 passed"),
		(&["--", "--tests"][..], "3 passed"),
		(&["--", "--test", "integration"][..], "1 passed"),
	] {
		let (ok, report) = run(selector);
		assert!(ok && report.contains(passed), "{report}");
	}
}

#[test]
fn chains_the_configured_runner_and_signals_through_it() {
	let dir = fixture("swole-test-runner", "");
	let logs = dir.join("runner-logs");
	std::fs::create_dir_all(&logs).unwrap();
	let runner = dir.join("runner.sh");
	// A runner that passes SIGTERM on, as `simctl spawn` does. Each launch logs to its own file,
	// since launches run at once and a long PATH is no atomic append.
	common::script(
		&runner,
		"#!/bin/sh\nFX_LOG=\"$FX_LOG/$$\"\necho \"launch $*\" >> \"$FX_LOG\"\necho \"path $PATH\" >> \"$FX_LOG\"\n\"$@\" &\nchild=$!\ntrap 'echo TERM >> \"$FX_LOG\"; kill -TERM $child' TERM\nwait $child\nstatus=$?\nwait $child 2>/dev/null\nexit $status\n",
	);
	let rustc = Command::new("rustc").arg("-vV").output().unwrap();
	let host = String::from_utf8(rustc.stdout).unwrap();
	let host = host.lines().find_map(|line| line.strip_prefix("host: ")).unwrap();
	// A string, which an array swole set on the command line could not merge with, read from a
	// directory below the workspace's root, as Cargo reads it, beside a PATH Cargo forces on what
	// it runs, which the test gets.
	let path = format!("{}:/swole-forced", std::env::var("PATH").unwrap());
	std::fs::create_dir_all(dir.join(".cargo")).unwrap();
	std::fs::write(
		dir.join(".cargo/config.toml"),
		format!("[target.{host}]\nrunner = \"./runner.sh\"\n\n[env]\nPATH = {{ value = {path:?}, force = true }}\n"),
	)
	.unwrap();
	// Installed under a path with a space, which a string runner cannot hold.
	let installed_at = dir.join("with space/swole");
	std::fs::create_dir_all(installed_at.parent().unwrap()).unwrap();
	// Linked rather than copied: a copy's write descriptor, inherited by a child another test
	// thread forks, makes running it fail with ETXTBSY.
	std::fs::hard_link(env!("CARGO_BIN_EXE_swole"), &installed_at).unwrap();
	let out = installed(
		&installed_at,
		&dir.join("src"),
		&["--no-clippy", "--timeout", "2s", "a_passes", "b_hangs"],
	)
	.env("FX_LOG", &logs)
	.env("FX_PIDS", dir.join("pids"))
	.output()
	.unwrap();
	let text = text(&out);
	assert!(!out.status.success(), "{text}");
	assert!(failure(&text, &dir, "tests::b_hangs").contains("ran past 2s"), "{text}");
	assert!(text.contains("1 passed, 1 failed"), "{text}");
	let log: String = std::fs::read_dir(&logs)
		.unwrap()
		.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
		.collect();
	assert!(log.contains(" --list --format terse\n"), "{log}");
	assert!(
		log.contains(" --test-threads=1 --format=pretty --color=never --exact tests::a_passes\n"),
		"{log}"
	);
	assert!(log.contains(&format!("path {path}\n")), "{log}");
	assert!(
		log.lines().any(|line| line == "TERM"),
		"the runner never got SIGTERM:\n{log}"
	);
}

#[test]
fn shuffles_batch_membership_and_supported_libtest_order_by_seed() {
	let mut source = String::from(
		r#"
#[cfg(test)]
mod order {
	fn record(name: &str) {
		use std::io::Write;
		let path = std::env::var_os("FX_ORDER").unwrap();
		let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
		file.write_all(format!("{} {name}\n", std::process::id()).as_bytes()).unwrap();
	}
"#,
	);
	for name in 'a'..='h' {
		source.push_str(&format!("#[test] fn {name}() {{ record(\"{name}\"); }}\n"));
	}
	source.push('}');
	let dir = fixture("swole-test-shuffle", &source);
	let log = dir.join("order");
	let run = |seed: &str, jobs: &str, unstable: bool| {
		std::fs::write(&log, "").unwrap();
		let mut cmd = swole(&dir, &["--no-clippy", "--jobs", jobs, "--shuffle", seed, "order::"]);
		cmd.env("FX_ORDER", &log).env_remove("RUSTC_BOOTSTRAP");
		if unstable {
			// libtest's runtime switch permits the same -Z flags as the nightly compiler.
			cmd.env("RUSTC_BOOTSTRAP", "1");
		}
		let out = cmd.output().unwrap();
		assert!(out.status.success(), "{}", text(&out));
		let mut groups = std::collections::BTreeMap::<String, String>::new();
		for line in std::fs::read_to_string(&log).unwrap().lines() {
			let (pid, name) = line.split_once(' ').unwrap();
			groups.entry(pid.to_owned()).or_default().push_str(name);
		}
		let mut groups: Vec<_> = groups.into_values().collect();
		groups.sort();
		groups
	};
	let first = run("7", "2", false);
	assert_eq!(first.len(), 2);
	assert_eq!(first, run("7", "2", false));
	assert_ne!(first, run("8", "2", false));
	let one = run("7", "1", true);
	assert_eq!(one, run("7", "1", true));
	assert_ne!(one, run("8", "1", true));
}

#[cfg(any(
	target_os = "macos",
	all(
		target_os = "linux",
		target_env = "gnu",
		any(target_arch = "x86_64", target_arch = "aarch64")
	)
))]
fn check_randomness_and_clock(dir: &Path) {
	let run = |args: &[&str]| {
		let mut flags = vec!["--no-clippy", "--no-sandbox"];
		flags.extend(args);
		installed(Path::new(env!("CARGO_BIN_EXE_swole")), dir, &flags)
	};
	let sample = || {
		let path = dir.join("sample");
		let out = run(&["--shuffle", "7", "random_clock"])
			.env("FX_SAMPLE", &path)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", text(&out));
		std::fs::read_to_string(path).unwrap()
	};
	let fixed = sample();
	assert!(fixed.ends_with(" 1000"), "{fixed}");
	assert_eq!(fixed, sample());
	let batches = run(&["--jobs", "2", "random_batch"])
		.env("FX_BATCH_SAMPLES", dir)
		.output()
		.unwrap();
	assert!(batches.status.success(), "{}", text(&batches));
	assert_ne!(
		std::fs::read(dir.join("a")).unwrap(),
		std::fs::read(dir.join("b")).unwrap()
	);
}

#[cfg(target_os = "macos")]
mod macos {
	use super::*;

	fn strict(dir: &Path, args: &[&str]) -> Command {
		installed(Path::new(env!("CARGO_BIN_EXE_swole")), dir, args)
	}

	/// The test interposer's clock, randomness, and wait checks, on the waits std, tokio, and
	/// libSystem's callers reach; that a runner opts out of it; and that no pass is cached.
	#[test]
	fn rejects_expired_waits_and_allows_ready_io_and_paused_time() {
		let dir = fixture(
			"swole-test-macos-clock",
			r#"
#[cfg(test)]
mod clock {
	use std::cell::UnsafeCell;
	use std::hash::BuildHasher;
	use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
	use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
	const MS: Duration = Duration::from_millis(1);
	const SPAN: libc::timespec = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };

	#[test]
	fn native_sleep() { std::thread::sleep(MS); }

	#[tokio::test]
	async fn async_sleep() { tokio::time::sleep(MS).await; }

	#[tokio::test(start_paused = true)]
	async fn paused() { tokio::time::sleep(Duration::from_secs(3600)).await; }

	#[tokio::test]
	async fn ready_io() {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		tokio::time::timeout(Duration::from_secs(5), async {
			let (client, server) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
			client.unwrap();
			server.unwrap();
		}).await.unwrap();
	}

	#[test]
	fn random_clock() {
		let mut bytes = [0_u8; 8];
		assert_eq!(unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) }, 0);
		assert_eq!(unsafe { libc::getentropy(std::ptr::null_mut(), 16) }, -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EFAULT));
		let mut more = [0_u8; 8];
		unsafe { libc::arc4random_buf(more.as_mut_ptr().cast(), more.len()) };
		let words = unsafe { [libc::arc4random(), libc::arc4random_uniform(1000)] };
		// std's `HashMap` seeds from CCRandomGenerateBytes.
		let hashed = std::collections::hash_map::RandomState::new().hash_one(1_u8);
		let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
		assert_eq!(since.as_secs(), 1767225600);
		let a = Instant::now();
		let b = Instant::now();
		let step = b.duration_since(a).as_nanos();
		assert!(step > 0);
		if let Some(path) = std::env::var_os("FX_SAMPLE") {
			std::fs::write(path, format!("{bytes:?} {more:?} {words:?} {hashed} {step}")).unwrap();
		}
	}

	#[test]
	fn random_batch_a() { batch_sample("a"); }
	#[test]
	fn random_batch_b() { batch_sample("b"); }
	fn batch_sample(name: &str) {
		if let Some(dir) = std::env::var_os("FX_BATCH_SAMPLES") {
			let mut word = 0_u64;
			assert_eq!(unsafe { libc::getentropy((&mut word as *mut u64).cast(), 8) }, 0);
			std::fs::write(std::path::Path::new(&dir).join(name), word.to_le_bytes()).unwrap();
		}
	}

	#[test]
	fn expired_poll() {
		unsafe { libc::poll(std::ptr::null_mut(), 0, 1); }
	}

	fn kqueue() -> i32 {
		let kq = unsafe { libc::kqueue() };
		assert!(kq >= 0);
		kq
	}

	#[test]
	fn expired_kevent() {
		let mut event: libc::kevent = unsafe { std::mem::zeroed() };
		unsafe { libc::kevent(kqueue(), std::ptr::null(), 0, &mut event, 1, &SPAN); }
	}

	#[test]
	fn expired_kevent64() {
		let mut event: libc::kevent64_s = unsafe { std::mem::zeroed() };
		unsafe { libc::kevent64(kqueue(), std::ptr::null(), 0, &mut event, 1, 0, &SPAN); }
	}

	/// A call that only registers changes returns at once, whatever its timeout.
	#[test]
	fn registers_changes() {
		assert_eq!(unsafe { libc::kevent(kqueue(), std::ptr::null(), 0, std::ptr::null_mut(), 0, &SPAN) }, 0);
	}

	#[test]
	fn expired_cond() {
		unsafe {
			let mut cond = libc::PTHREAD_COND_INITIALIZER;
			let mut mutex = libc::PTHREAD_MUTEX_INITIALIZER;
			libc::pthread_mutex_lock(&mut mutex);
			let mut at: libc::timespec = std::mem::zeroed();
			libc::clock_gettime(libc::CLOCK_REALTIME, &mut at);
			libc::pthread_cond_timedwait(&mut cond, &mut mutex, &at);
		}
	}

	/// The deadline is on the virtual clock, months before the host's: a wait for it that another
	/// thread ends passes, rather than expire at once.
	#[test]
	fn woken_cond() {
		struct Shared {
			cond: UnsafeCell<libc::pthread_cond_t>,
			mutex: UnsafeCell<libc::pthread_mutex_t>,
			ready: AtomicBool,
		}
		unsafe impl Sync for Shared {}
		let shared: &'static Shared = Box::leak(Box::new(Shared {
			cond: UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER),
			mutex: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
			ready: AtomicBool::new(false),
		}));
		unsafe {
			libc::pthread_mutex_lock(shared.mutex.get());
			let signaler = std::thread::spawn(move || {
				libc::pthread_mutex_lock(shared.mutex.get());
				shared.ready.store(true, SeqCst);
				libc::pthread_cond_signal(shared.cond.get());
				libc::pthread_mutex_unlock(shared.mutex.get());
			});
			let mut at: libc::timespec = std::mem::zeroed();
			libc::clock_gettime(libc::CLOCK_REALTIME, &mut at);
			at.tv_sec += 30;
			while !shared.ready.load(SeqCst) {
				assert_eq!(libc::pthread_cond_timedwait(shared.cond.get(), shared.mutex.get(), &at), 0);
			}
			libc::pthread_mutex_unlock(shared.mutex.get());
			signaler.join().unwrap();
		}
	}

	#[test]
	fn expired_condvar() {
		let mutex = std::sync::Mutex::new(());
		let condvar = std::sync::Condvar::new();
		let _ = condvar.wait_timeout(mutex.lock().unwrap(), MS).unwrap();
	}

	#[test]
	fn expired_park() { std::thread::park_timeout(MS); }

	#[test]
	fn woken_park() {
		let main = std::thread::current();
		let ready = std::sync::Arc::new(AtomicBool::new(false));
		let flag = ready.clone();
		let unparker = std::thread::spawn(move || {
			flag.store(true, SeqCst);
			main.unpark();
		});
		while !ready.load(SeqCst) {
			std::thread::park_timeout(Duration::from_secs(30));
		}
		unparker.join().unwrap();
	}
}
"#,
		);
		std::fs::copy(
			Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
			dir.join("Cargo.lock"),
		)
		.unwrap();
		std::fs::write(
			dir.join("Cargo.toml"),
			format!("{}\n[dev-dependencies]\nlibc = \"0.2\"\ntokio = {{ version = \"1\", features = [\"rt\", \"macros\", \"net\", \"time\", \"test-util\"] }}\n", manifest(&package(dir.name()))),
		)
		.unwrap();
		let out = strict(&dir, &["--no-clippy", "--jobs", "1", "clock::"])
			.output()
			.unwrap();
		let report = text(&out);
		assert!(!out.status.success(), "{report}");
		for (name, call) in [
			("native_sleep", "nanosleep"),
			("async_sleep", "kevent"),
			("expired_poll", "poll"),
			("expired_kevent", "kevent"),
			("expired_kevent64", "kevent64"),
			("expired_cond", "pthread_cond_timedwait"),
			("expired_condvar", "pthread_cond_timedwait_relative_np"),
			("expired_park", "dispatch_semaphore_wait"),
		] {
			let result = failure(&report, &dir, &format!("clock::{name}"));
			assert!(result.contains(call) && result.contains("--real-time"), "{result}");
		}
		assert!(report.contains("8 passed, 8 failed"), "{report}");
		// The interposer was installed, and no pass was cached: macOS has no sandbox to keep a
		// test from the host's network and files.
		let cache = dir.join("target/swole-cache/swole");
		let installed: Vec<_> = std::fs::read_dir(&cache)
			.unwrap()
			.map(|entry| entry.unwrap().file_name().into_string().unwrap())
			.collect();
		assert!(
			installed
				.iter()
				.any(|name| name.starts_with("test-interpose-") && name.ends_with(".dylib")),
			"{installed:?}"
		);
		assert!(!cache.join("test").exists(), "{installed:?}");
		let out = strict(&dir, &["--no-clippy", "--real-time", "native_sleep", "async_sleep"])
			.output()
			.unwrap();
		assert!(
			out.status.success() && text(&out).contains("2 passed"),
			"{}",
			text(&out)
		);
		check_randomness_and_clock(&dir);
		// A configured runner, as `xcrun simctl spawn` is, may run the test elsewhere, so the test
		// runs without the interposer, and its sleep passes.
		std::fs::create_dir_all(dir.join(".cargo")).unwrap();
		std::fs::write(dir.join("runner.sh"), "#!/bin/sh\nexec \"$@\"\n").unwrap();
		std::fs::set_permissions(
			dir.join("runner.sh"),
			std::os::unix::fs::PermissionsExt::from_mode(0o755),
		)
		.unwrap();
		std::fs::write(
			dir.join(".cargo/config.toml"),
			"[target.'cfg(all())']\nrunner = \"./runner.sh\"\n",
		)
		.unwrap();
		let out = strict(&dir, &["--no-clippy", "native_sleep"]).output().unwrap();
		assert!(
			out.status.success() && text(&out).contains("1 passed"),
			"{}",
			text(&out)
		);
	}
}

#[cfg(all(
	target_os = "linux",
	target_env = "gnu",
	any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod native {
	use super::*;

	fn strict(dir: &Path, args: &[&str]) -> Command {
		installed(Path::new(env!("CARGO_BIN_EXE_swole")), dir, args)
	}

	// Renaming a multicall binary like Nix's coreutils changes what it runs. Build standalone
	// tools so the fixture controls both the exit status and whether the preload can attach.
	fn build_tool(path: &Path, source: &str, static_link: bool) {
		let src = path.with_extension("rs");
		std::fs::write(&src, source).unwrap();
		let mut rustc = Command::new("rustc");
		if static_link {
			rustc.arg("-Ctarget-feature=+crt-static");
			if let Ok(libc) = std::env::var("SWOLE_TEST_STATIC_LIBC")
				&& !libc.is_empty()
			{
				rustc.arg(format!("-Lnative={libc}"));
			}
		}
		let out = rustc.arg(src).arg("-o").arg(path).output().unwrap();
		assert!(out.status.success(), "{}", text(&out));
	}

	#[test]
	fn refuses_static_shebang_and_raw_syscall_execs() {
		let dir = fixture(
			"swole-test-exec-tracing",
			r#"
#[cfg(test)]
mod exec_trace {
	#[test]
	fn static_shebang() {
		let script = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("static.sh");
		assert!(std::process::Command::new(script).status().unwrap().success());
	}

	#[test]
	fn raw_execve() {
		unsafe extern "C" {
			fn fork() -> i32;
			fn syscall(number: i64, ...) -> i64;
			fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
			fn _exit(status: i32) -> !;
		}
		#[cfg(target_arch = "x86_64")]
		const EXECVE: i64 = 59;
		#[cfg(target_arch = "aarch64")]
		const EXECVE: i64 = 221;
		let path = c"./static-tool";
		let argv = [path.as_ptr(), std::ptr::null()];
		// SAFETY: the child either execs or exits, and the argv strings remain live through syscall.
		let pid = unsafe { fork() };
		assert!(pid >= 0);
		if pid == 0 {
			// SAFETY: syscall receives the live C strings and null-terminated argv and environment.
			unsafe {
				syscall(EXECVE, path.as_ptr(), argv.as_ptr(), std::ptr::null::<*const i8>());
				_exit(127);
			}
		}
		let mut status = 0;
		// SAFETY: status points to writable storage and pid is this test's child.
		assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
		assert_eq!(status, 0);
	}

	#[test]
	fn execute_only() {
		let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
		let _ = std::process::Command::new(root.join("execute-only")).status();
	}

	#[test]
	fn truncated_shebang() {
		let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
		let _ = std::process::Command::new(root.join("truncated.sh")).status();
	}

	#[test]
	fn shebang_depth_limit() {
		let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
		let _ = std::process::Command::new(root.join("depth-0.sh")).status();
	}
}
"#,
		);
		let tool = dir.join("static-tool");
		build_tool(&tool, "fn main() {}", true);
		std::fs::write(dir.join("static.sh"), format!("#!{}\n", tool.display())).unwrap();
		std::fs::set_permissions(
			dir.join("static.sh"),
			std::os::unix::fs::PermissionsExt::from_mode(0o755),
		)
		.unwrap();
		build_tool(&dir.join("execute-only"), "fn main() {}", false);
		std::fs::set_permissions(
			dir.join("execute-only"),
			std::os::unix::fs::PermissionsExt::from_mode(0o111),
		)
		.unwrap();
		let mut truncated = b"#!".to_vec();
		truncated.resize(300, b'x');
		std::fs::write(dir.join("truncated.sh"), truncated).unwrap();
		std::fs::set_permissions(
			dir.join("truncated.sh"),
			std::os::unix::fs::PermissionsExt::from_mode(0o755),
		)
		.unwrap();
		for index in 0..=5 {
			let next = if index == 5 {
				"/bin/sh".to_owned()
			} else {
				dir.join(format!("depth-{}.sh", index + 1)).display().to_string()
			};
			let path = dir.join(format!("depth-{index}.sh"));
			std::fs::write(&path, format!("#!{next}\n")).unwrap();
			std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
		}
		for (filter, refused) in [
			("exec_trace::static_shebang", tool.clone()),
			("exec_trace::raw_execve", tool),
			("exec_trace::execute_only", dir.join("execute-only")),
			("exec_trace::truncated_shebang", dir.join("truncated.sh")),
			("exec_trace::shebang_depth_limit", dir.join("depth-4.sh")),
		] {
			let out = strict(&dir, &["--no-clippy", filter]).output().unwrap();
			let report = text(&out);
			if common::sandbox_unavailable(&report) {
				return;
			}
			let refused = refused.to_string_lossy();
			let suffix = refused.rsplit_once('/').map_or(refused.as_ref(), |(_, name)| name);
			assert!(
				!out.status.success() && report.contains(&format!("/{suffix} without the test preload")),
				"{filter}: {report}"
			);
		}
	}

	#[test]
	fn path_shadowing_invalidates_an_execvp_cache_hit() {
		let dir = fixture(
			"swole-test-path-shadow",
			r#"
#[cfg(test)]
mod path_shadow {
	#[test]
	fn finds_tool() {
		assert!(std::process::Command::new("shadow-tool").status().unwrap().success());
	}
}
"#,
		);
		let missing = dir.join("tools/missing");
		let real = dir.join("tools/real");
		std::fs::create_dir_all(&missing).unwrap();
		std::fs::create_dir_all(&real).unwrap();
		build_tool(&real.join("shadow-tool"), "fn main() {}", false);
		let failure = dir.join("failure");
		build_tool(&failure, "fn main() { std::process::exit(1) }", false);
		let path = format!(
			"{}:{}:{}",
			missing.display(),
			real.display(),
			std::env::var("PATH").unwrap()
		);
		let run = |dir: &Path| {
			strict(dir, &["--no-clippy", "path_shadow::"])
				.env("PATH", &path)
				.output()
				.unwrap()
		};
		let first = run(&dir);
		let first_report = text(&first);
		if common::sandbox_unavailable(&first_report) {
			return;
		}
		assert!(first.status.success(), "{first_report}");
		let cached = run(&dir);
		let report = text(&cached);
		assert!(cached.status.success() && report.contains(REPLAYED_ONE), "{report}");
		std::fs::copy(failure, missing.join("shadow-tool")).unwrap();
		let second = run(&dir);
		let second_report = text(&second);
		assert!(
			!second.status.success() && !second_report.contains("replayed"),
			"{second_report}"
		);
	}

	/// A host that blocks unprivileged user namespaces, which the sandbox needs, still runs tests
	/// through a configured runner, which needs none.
	#[test]
	fn runs_through_a_runner_where_user_namespaces_are_blocked() {
		let dir = fixture("swole-test-no-userns", "");
		std::fs::create_dir_all(dir.join(".cargo")).unwrap();
		std::fs::write(
			dir.join(".cargo/config.toml"),
			"[target.'cfg(all())']\nrunner = \"./runner.sh\"\n",
		)
		.unwrap();
		// swole runs as root of a user namespace of its own, which then allows none below it, unless
		// the host already blocks user namespaces or can't set that limit, where it runs directly.
		let block = "echo 0 > /proc/sys/user/max_user_namespaces";
		let blockable = Command::new("unshare")
			.args(["--user", "--map-root-user", "sh", "-c", block])
			.output()
			.unwrap()
			.status
			.success();
		// The shell writes the runner, so no write descriptor of it is open here for another test's
		// fork to inherit, which would fail its exec with ETXTBSY.
		let script = format!(
			"printf '#!/bin/sh\\nexec \"$@\"\\n' > runner.sh && chmod 755 runner.sh && {} && exec \"$@\"",
			if blockable { block } else { "true" }
		);
		let mut command = if blockable {
			let mut unshare = Command::new("unshare");
			unshare.args(["--user", "--map-root-user", "sh"]);
			unshare
		} else {
			Command::new("sh")
		};
		command.args(["-c", &script, "sh", env!("CARGO_BIN_EXE_swole")]);
		let out = isolated(command, &dir, &["--no-clippy", "a_passes"]).output().unwrap();
		let text = text(&out);
		assert!(out.status.success() && text.contains("1 passed"), "{text}");
	}

	#[test]
	fn rejects_expired_waits_and_allows_ready_io_and_paused_time() {
		let dir = fixture(
			"swole-test-clock",
			r#"
#[cfg(test)]
mod clock {
	use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
	const MS: Duration = Duration::from_millis(1);

	#[test]
	fn native_sleep() { std::thread::sleep(MS); }

	/// A span past u64 nanoseconds, which still waits on real time.
	#[test]
	fn endless_sleep() { std::thread::sleep(Duration::MAX); }

	#[tokio::test]
	async fn async_sleep() { tokio::time::sleep(MS).await; }

	#[tokio::test(start_paused = true)]
	async fn paused() { tokio::time::sleep(Duration::from_secs(3600)).await; }

	#[tokio::test]
	async fn ready_io() {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		tokio::time::timeout(Duration::from_secs(5), async {
			let (client, server) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
			client.unwrap();
			server.unwrap();
		}).await.unwrap();
	}

	#[test]
	fn random_clock() {
		let mut bytes = [0_u8; 8];
		assert_eq!(unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) }, 0);
		assert_eq!(unsafe { libc::getentropy(std::ptr::null_mut(), 16) }, -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EFAULT));
		let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
		assert_eq!(since.as_secs(), 1767225600);
		let a = Instant::now();
		let b = Instant::now();
		let step = b.duration_since(a).as_nanos();
		assert!(step > 0);
		if let Some(path) = std::env::var_os("FX_SAMPLE") {
			std::fs::write(path, format!("{bytes:?} {step}")).unwrap();
		}
	}

	#[test]
	fn random_batch_a() { batch_sample("a"); }
	#[test]
	fn random_batch_b() { batch_sample("b"); }
	fn batch_sample(name: &str) {
		if let Some(dir) = std::env::var_os("FX_BATCH_SAMPLES") {
			let mut word = 0_u64;
			assert_eq!(unsafe { libc::getentropy((&mut word as *mut u64).cast(), 8) }, 0);
			std::fs::write(std::path::Path::new(&dir).join(name), word.to_le_bytes()).unwrap();
		}
	}

	#[test]
	fn expired_poll() {
		unsafe { libc::poll(std::ptr::null_mut(), 0, 1); }
	}

	#[test]
	fn expired_epoll_mask() {
		unsafe {
			let fd = libc::epoll_create1(libc::EPOLL_CLOEXEC);
			assert!(fd >= 0);
			let mut event: libc::epoll_event = std::mem::zeroed();
			libc::epoll_pwait(fd, &mut event, 1, 1, std::ptr::null());
		}
	}

	#[test]
	fn clock_sleep() {
		let span = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };
		unsafe { libc::clock_nanosleep(libc::CLOCK_MONOTONIC, 0, &span, std::ptr::null_mut()); }
	}

	#[test]
	fn past_sleep() {
		let at = libc::timespec { tv_sec: 1, tv_nsec: 0 };
		assert_eq!(unsafe { libc::clock_nanosleep(libc::CLOCK_MONOTONIC, libc::TIMER_ABSTIME, &at, std::ptr::null_mut()) }, 0);
	}

	#[test]
	fn expired_semaphore() {
		unsafe {
			let mut sem = std::mem::zeroed();
			assert_eq!(libc::sem_init(&mut sem, 0, 0), 0);
			let mut at = std::mem::zeroed();
			assert_eq!(libc::clock_gettime(libc::CLOCK_REALTIME, &mut at), 0);
			libc::sem_timedwait(&mut sem, &at);
		}
	}

	#[test]
	fn expired_clockwait() {
		unsafe extern "C" {
			fn pthread_cond_clockwait(cond: *mut libc::pthread_cond_t, mutex: *mut libc::pthread_mutex_t,
				clock: libc::clockid_t, at: *const libc::timespec) -> i32;
		}
		unsafe {
			let mut cond = libc::PTHREAD_COND_INITIALIZER;
			let mut mutex = libc::PTHREAD_MUTEX_INITIALIZER;
			libc::pthread_mutex_lock(&mut mutex);
			let mut at: libc::timespec = std::mem::zeroed();
			libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut at);
			pthread_cond_clockwait(&mut cond, &mut mutex, libc::CLOCK_MONOTONIC, &at);
		}
	}

	#[test]
	fn expired_futex() {
		let value = 0_i32;
		let span = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };
		unsafe { libc::syscall(libc::SYS_futex, &value, libc::FUTEX_WAIT, 0, &span, 0, 0); }
	}

	/// The absolute wait std's `Condvar` and `park_timeout` make, its deadline on this clock.
	#[test]
	fn expired_futex_bitset() {
		let value = 0_i32;
		let mut at = libc::timespec { tv_sec: 0, tv_nsec: 0 };
		unsafe {
			assert_eq!(libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut at), 0);
			at.tv_nsec += 1_000_000;
			let op = libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG;
			libc::syscall(libc::SYS_futex, &value, op, 0, &at, 0, libc::FUTEX_BITSET_MATCH_ANY);
		}
	}

	#[test]
	fn armed_timerfd() {
		unsafe {
			let fd = libc::timerfd_create(libc::CLOCK_MONOTONIC, libc::TFD_CLOEXEC);
			assert!(fd >= 0);
			let mut timer: libc::itimerspec = std::mem::zeroed();
			assert_eq!(libc::timerfd_settime(fd, 0, &timer, std::ptr::null_mut()), 0);
			timer.it_value.tv_nsec = 1_000_000;
			libc::timerfd_settime(fd, 0, &timer, std::ptr::null_mut());
		}
	}

	#[test]
	fn armed_timer() {
		unsafe {
			let mut id: libc::timer_t = std::ptr::null_mut();
			assert_eq!(libc::timer_create(libc::CLOCK_MONOTONIC, std::ptr::null_mut(), &mut id), 0);
			let mut timer: libc::itimerspec = std::mem::zeroed();
			timer.it_value.tv_sec = 100;
			libc::timer_settime(id, 0, &timer, std::ptr::null_mut());
		}
	}

	#[test]
	fn expired_cond() {
		unsafe {
			let mut cond = libc::PTHREAD_COND_INITIALIZER;
			let mut mutex = libc::PTHREAD_MUTEX_INITIALIZER;
			libc::pthread_mutex_lock(&mut mutex);
			let mut at: libc::timespec = std::mem::zeroed();
			libc::clock_gettime(libc::CLOCK_REALTIME, &mut at);
			libc::pthread_cond_timedwait(&mut cond, &mut mutex, &at);
		}
	}
}
"#,
		);
		std::fs::copy(
			Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
			dir.join("Cargo.lock"),
		)
		.unwrap();
		std::fs::write(
			dir.join("Cargo.toml"),
			format!("{}\n[dev-dependencies]\nlibc = \"0.2\"\ntokio = {{ version = \"1\", features = [\"rt\", \"macros\", \"net\", \"time\", \"test-util\"] }}\n", manifest(&package(dir.name()))),
		)
		.unwrap();
		let out = strict(&dir, &["--no-clippy", "--no-sandbox", "--jobs", "1", "clock::"])
			.output()
			.unwrap();
		let report = text(&out);
		assert!(!out.status.success(), "{report}");
		for (name, call) in [
			("native_sleep", "nanosleep"),
			("endless_sleep", "nanosleep"),
			("async_sleep", "epoll_"),
			("expired_poll", "poll"),
			("expired_futex", "SYS_FUTEX"),
			("expired_futex_bitset", "SYS_FUTEX"),
			("armed_timerfd", "timerfd_settime"),
			("armed_timer", "timer_settime"),
			("expired_cond", "pthread_cond_timedwait"),
			("expired_clockwait", "pthread_cond_clockwait"),
			("expired_epoll_mask", "epoll_pwait"),
			("clock_sleep", "clock_nanosleep"),
			("expired_semaphore", "sem_timedwait"),
		] {
			let result = failure(&report, &dir, &format!("clock::{name}"));
			assert!(result.contains(call) && result.contains("--real-time"), "{result}");
		}
		assert!(report.contains("6 passed, 13 failed"), "{report}");
		let out = strict(
			&dir,
			&[
				"--no-clippy",
				"--no-sandbox",
				"--real-time",
				"native_sleep",
				"async_sleep",
			],
		)
		.output()
		.unwrap();
		assert!(
			out.status.success() && text(&out).contains("2 passed"),
			"{}",
			text(&out)
		);
		check_randomness_and_clock(&dir);
	}

	#[cfg(target_os = "linux")]
	fn io_uring_unavailable() -> bool {
		let read = |path: &str| std::fs::read_to_string(path).ok().map(|text| text.trim().to_owned());
		match read("/proc/sys/kernel/io_uring_disabled").as_deref() {
			Some("2") => return true,
			Some("1") => {
				let Some(group) = read("/proc/sys/kernel/io_uring_group").and_then(|gid| gid.parse::<u32>().ok())
				else {
					return true;
				};
				// SAFETY: getgroups only writes the caller's supplementary group IDs into the allocated buffer.
				let groups = unsafe {
					let count = libc::getgroups(0, std::ptr::null_mut());
					let mut groups = vec![0; count.max(0) as usize];
					let count = libc::getgroups(count.max(0), groups.as_mut_ptr());
					groups.truncate(count.max(0) as usize);
					groups
				};
				// SAFETY: getegid only reads the process credentials.
				if unsafe { libc::getegid() } != group && !groups.contains(&group) {
					return true;
				}
			}
			_ => {}
		}
		// SAFETY: io_uring_setup writes only within the documented params structure size.
		unsafe {
			let mut params = [0u8; 120];
			let fd = libc::syscall(libc::SYS_io_uring_setup, 1u32, params.as_mut_ptr());
			if fd < 0 {
				true
			} else {
				libc::close(fd as libc::c_int);
				false
			}
		}
	}

	#[test]
	fn detects_an_expired_wait_that_also_submits_io() {
		let dir = fixture("swole-test-ring", include_str!("test/ring.rs.in"));
		std::fs::copy(
			Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
			dir.join("Cargo.lock"),
		)
		.unwrap();
		std::fs::write(
			dir.join("Cargo.toml"),
			format!(
				"{}\n[dev-dependencies]\nlibc = \"0.2\"\nio-uring = \"=0.7.17\"\n",
				manifest(&package(dir.name()))
			),
		)
		.unwrap();
		let out = strict(&dir, &["--no-clippy", "--no-sandbox", "ring::"])
			.output()
			.unwrap();
		let report = text(&out);
		if dir.join("ring-unavailable").exists() {
			let reason = std::fs::read_to_string(dir.join("ring-unavailable")).unwrap();
			assert!(
				io_uring_unavailable() || reason.contains("extended arguments unavailable"),
				"io_uring failed without a kernel or feature refusal: {reason}; {report}"
			);
			assert!(out.status.success() && report.contains("3 passed"), "{report}");
		} else {
			assert!(!io_uring_unavailable(), "io_uring unexpectedly failed: {report}");
			assert!(
				!out.status.success() && report.contains("2 passed, 1 failed"),
				"{report}"
			);
			assert!(
				failure(&report, &dir, "ring::expired").contains("io_uring_enter waited on real time"),
				"{report}"
			);
		}
	}

	#[test]
	fn isolates_the_network_files_and_environment_of_each_batch() {
		let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
		let port = holder.local_addr().unwrap().port();
		let dir = fixture(
			"swole-test-isolation",
			&format!(
				r#"
#[cfg(test)]
mod isolation {{
	fn isolated() {{
		use std::net::{{TcpListener, TcpStream}};
		let _private = TcpListener::bind(("localhost", {port})).unwrap();
		std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap();
		assert!(std::fs::read_dir("/proc/self/fd").unwrap().next().is_some());
		assert_eq!(TcpStream::connect("192.0.2.1:1").unwrap_err().raw_os_error(), Some(101));
		assert!(std::env::var_os("FX_HOST_ONLY").is_none());
		assert_eq!(std::env::var("FX_CAPTURED").unwrap(), "cargo");
		assert_eq!(std::fs::read_to_string("fixture").unwrap(), "read only");
		use std::os::unix::fs::PermissionsExt;
		let denied = |result: std::io::Result<()>| assert!(matches!(result.unwrap_err().raw_os_error(), Some(13 | 30)));
		denied(std::fs::write("fixture", "changed"));
		denied(std::fs::set_permissions("fixture", std::fs::Permissions::from_mode(0o600)));
		denied(std::fs::File::open("fixture").unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH));
		let tmp = std::env::temp_dir();
		let writable = std::fs::File::create_new(tmp.join("batch-private")).unwrap();
		writable.set_permissions(std::fs::Permissions::from_mode(0o600)).unwrap();
		writable.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
		assert_eq!(tmp, std::path::PathBuf::from(std::env::var_os("CARGO_TARGET_TMPDIR").unwrap()));
	}}
	#[test] fn first() {{ isolated(); }}
	#[test] fn second() {{ isolated(); }}
}}
"#
			),
		);
		std::fs::write(dir.join("fixture"), "read only").unwrap();
		let before = std::fs::metadata(dir.join("fixture")).unwrap();
		std::fs::create_dir_all(dir.join(".cargo")).unwrap();
		std::fs::write(dir.join(".cargo/config.toml"), "[env]\nFX_CAPTURED = \"cargo\"\n").unwrap();
		let out = strict(&dir, &["--no-clippy", "--jobs", "2", "isolation::"])
			.env("FX_HOST_ONLY", "private")
			.output()
			.unwrap();
		let report = text(&out);
		// On a distribution that restricts unprivileged user namespaces, verify fail-closed
		// against an independent probe of the kernel, including UID mapping.
		if common::sandbox_unavailable(&report) {
			assert!(!out.status.success() && report.contains("--no-sandbox"), "{report}");
		} else {
			assert!(out.status.success() && report.contains("2 passed"), "{report}");
		}
		assert_eq!(std::fs::read_to_string(dir.join("fixture")).unwrap(), "read only");
		let after = std::fs::metadata(dir.join("fixture")).unwrap();
		assert_eq!(after.permissions(), before.permissions());
		assert_eq!(after.modified().unwrap(), before.modified().unwrap());
	}

	/// A failing test sees the caller's `RUST_BACKTRACE` and `RUST_LOG` but no other variable of
	/// its, and what it logs straight to stderr shows; a pass replays whatever `RUST_BACKTRACE`
	/// says, but only under the `RUST_LOG` it ran with, and neither variable rebuilds.
	#[test]
	fn forwards_the_callers_diagnostics_and_keys_only_rust_log() {
		// One package of one library, so a run whose build inputs match replays without Cargo.
		let dir = scratch("swole-test-diagnostics");
		std::fs::create_dir_all(dir.join("src")).unwrap();
		std::fs::write(
			dir.join("Cargo.toml"),
			"[package]\nname = \"fx\"\nedition = \"2024\"\n\n[workspace]\n",
		)
		.unwrap();
		std::fs::write(
			dir.join("src/lib.rs"),
			r#"
#[cfg(test)]
mod diagnostics {
	#[test] fn passes() {}
	#[test] fn shows() {
		let var = |name| std::env::var(name).unwrap_or_else(|_| "absent".to_owned());
		if var("RUST_LOG") == "fail" {
			// As a logger does, past libtest's capture.
			std::io::Write::write_all(&mut std::io::stderr(), b"logged straight to stderr\n").unwrap();
			panic!("seen backtrace={} log=fail host={}", var("RUST_BACKTRACE"), var("FX_HOST_ONLY"));
		}
	}
}
"#,
		)
		.unwrap();
		// Outside the workspace, whose files it would otherwise move while the first run builds.
		// Each of its two tests is a batch of its own, whatever `--jobs` is.
		let replayed = "2 of 2 batches passed before with the same inputs";
		let cache = scratch("swole-test-diagnostics-cache");
		let run = |env: &[(&str, &str)]| {
			let mut command = strict(&dir, &["--no-clippy", "--jobs", "1", "diagnostics::"]);
			command
				.env("XDG_CACHE_HOME", &*cache)
				.env_remove("RUST_BACKTRACE")
				.env_remove("RUST_LOG")
				.env("FX_HOST_ONLY", "private")
				.envs(env.iter().copied());
			let out = command.output().unwrap();
			(out.status.success(), text(&out))
		};
		let (passed, report) = run(&[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(
			passed && report.contains("2 passed") && !report.contains("replayed"),
			"{report}"
		);

		// The first build of a fresh workspace is not recorded, since files appear in it as it builds.
		let (passed, report) = run(&[]);
		assert!(passed && report.contains(replayed), "{report}");

		// A variable the tests read but no build does leaves the recorded build and pass standing.
		let (passed, report) = run(&[("RUST_BACKTRACE", "1")]);
		assert!(
			passed && report.contains(SKIPPED) && report.contains(replayed),
			"{report}"
		);

		// Another `RUST_LOG` runs the batch again, without rebuilding, and records it apart.
		let (passed, report) = run(&[("RUST_LOG", "debug")]);
		assert!(passed && !report.contains("replayed"), "{report}");
		assert!(!report.contains("Compiling "), "{report}");
		let (passed, report) = run(&[("RUST_LOG", "debug")]);
		assert!(
			passed && report.contains(SKIPPED) && report.contains(replayed),
			"{report}"
		);

		// Both reach a failing test, whose pass under no `RUST_LOG` does not replay, and the
		// caller's other variables do not.
		let (passed, report) = run(&[("RUST_BACKTRACE", "1"), ("RUST_LOG", "fail")]);
		assert!(!passed, "{report}");
		assert!(
			report.contains("seen backtrace=1 log=fail host=absent")
				&& report.contains("stack backtrace")
				&& report.contains("logged straight to stderr"),
			"{report}"
		);
	}

	/// Each of the cache fixture's tests reads the workspace differently: a file's contents, a
	/// path's absence, and a directory's entries.
	const CACHED: &str = r#"
#[cfg(test)]
mod cached {
	fn dir() -> std::path::PathBuf {
		std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("fixtures")
	}
	#[test] fn reads_a_file() { assert_eq!(std::fs::read_to_string(dir().join("data")).unwrap(), "1"); }
	#[test] fn checks_an_absent_path() { assert!(!dir().join("flag").exists()); }
	#[test] fn lists_a_directory() { assert_eq!(std::fs::read_dir(dir().join("list")).unwrap().count(), 1); }
	// What `aws-lc` and `proptest` do, which the cache keys without a host file to read.
	#[test] fn probes_sysgenid() { assert!(std::fs::File::open("/dev/sysgenid").is_err()); }
	#[test] fn probes_ancestors() { assert!(!dir().parent().unwrap().parent().unwrap().join("lib.rs").exists()); }
	#[test] fn counts_cores() { assert!(std::thread::available_parallelism().unwrap().get() >= 1); }
	#[test] #[ignore] fn ignored() {}
}
"#;

	fn cached_fixture(name: &str) -> Scratch {
		// Checkouts of one package, which must build one binary.
		let dir = checkout(name, "fx", CACHED);
		std::fs::create_dir_all(dir.join("fixtures/list")).unwrap();
		std::fs::write(dir.join("fixtures/data"), "1").unwrap();
		std::fs::write(dir.join("fixtures/list/one"), "").unwrap();
		dir
	}

	/// The path fixture's one test is a single batch.
	const REPLAYED_ONE: &str = "1 of 1 batch passed before with the same inputs";

	#[test]
	fn caches_passing_batches_across_checkouts_until_an_input_changes() {
		let server = mbx::serve();
		let dir = cached_fixture("swole-test-cache");
		// Each fixture test, including the ignored one, gets its own batch.
		let batches = 7;
		let totals = format!("{} passed, 0 failed, 1 ignored", batches - 1);
		let replayed = format!("{batches} of {batches} batches passed before with the same inputs");
		let partially_replayed = format!("{} of {batches} batches passed before", batches - 1);
		// A Nix shell entered in each checkout links its binaries with that checkout's `$out/lib`.
		let shell = std::env::var("out").map(|out| format!("{out}/lib"));
		let run_jobs = |dir: &Path, jobs: &str, args: &[&str]| {
			let mut flags = vec!["--no-clippy", "--no-fail-fast", "--jobs", jobs];
			flags.extend(args);
			flags.push("cached::");
			let mut linked = vec![format!("-rpath {}/outputs/out/lib", dir.display())];
			let inherited = std::env::var("NIX_LDFLAGS").unwrap_or_default();
			let mut words = inherited.split_whitespace();
			while let Some(word) = words.next() {
				match (word, words.clone().next()) {
					("-rpath", Some(dir)) if shell.as_deref() == Ok(dir) => _ = words.next(),
					_ => linked.push(word.to_owned()),
				}
			}
			let out = strict(dir, &flags)
				.env("NIX_LDFLAGS", linked.join(" "))
				.env("MBX_REMOTE_URL", &server.url)
				.env("MBX_REMOTE_NAMESPACE", "fx")
				.env("MBX_REMOTE_TRUST_WRITES", "true")
				.env_remove("MBX_REMOTE_TOKEN")
				.env_remove("MBX_REMOTE_TOKEN_FILE")
				.env("MBX_REMOTE_MODE", "read-write")
				// mbx's rustc cache keys no linker flags, so it would hand back a binary another
				// run linked with its own checkout's rpath, which this test checks swole drops.
				.env_remove("RUSTC_WRAPPER")
				.output()
				.unwrap();
			(out.status.success(), text(&out))
		};
		let run = |dir: &Path, args: &[&str]| run_jobs(dir, "1", args);
		let results = || server.state.lock().unwrap().results("swole test");
		let (passed, report) = run(&dir, &[]);
		if common::sandbox_unavailable(&report) {
			// The sandbox's own test covers a host without it; nothing here runs cached.
			return;
		}
		assert!(
			passed && report.contains(&totals) && !report.contains("replayed"),
			"{report}"
		);
		assert_eq!(results(), batches, "{report}");
		let (passed, report) = run(&dir, &[]);
		assert!(
			passed && report.contains(&replayed) && report.contains(&totals),
			"{report}"
		);
		// A host with more cores, or another `--jobs`, replays the same batches rather than
		// splitting the tests afresh.
		let (passed, report) = run_jobs(&dir, "4", &[]);
		assert!(passed && report.contains(&replayed), "{report}");
		assert_eq!(results(), batches);

		// Another checkout at another path, with a cache of its own, finds the pass remotely: its
		// build remapped the checkout's path, so it built the same binary.
		let other = cached_fixture("swole-test-cache-other");
		let (passed, report) = run(&other, &[]);
		assert!(passed && report.contains(&replayed), "{report}");
		assert_eq!(results(), batches);

		// An edited file, a path that appeared, and a new directory entry each run the one batch
		// that read it again, whose test then fails, so nothing is recorded and the other batches replay;
		// restoring each replays the pass.
		// Each path either holds a file the test reads, edited, or is one that appears.
		for (path, edited) in [
			("fixtures/data", true),
			("fixtures/flag", false),
			("fixtures/list/two", false),
		] {
			let path = other.join(path);
			std::fs::write(&path, "2").unwrap();
			let (passed, report) = run(&other, &[]);
			assert!(
				!passed && report.contains("1 failed") && report.contains(&partially_replayed),
				"{report}"
			);
			match edited {
				true => std::fs::write(&path, "1").unwrap(),
				false => std::fs::remove_file(&path).unwrap(),
			}
			let (passed, report) = run(&other, &[]);
			assert!(passed && report.contains(&replayed), "{report}");
		}
		assert_eq!(results(), batches);

		// A stricter timeout is another key, recorded apart.
		let (passed, report) = run_jobs(&other, "8", &["--timeout", "30s"]);
		assert!(passed && !report.contains("replayed"), "{report}");
		// The new actions reuse input blobs. Both 409 and 412 must still let them publish.
		assert!(server.state.lock().unwrap().duplicate_blobs >= 2, "{report}");
		assert_eq!(results(), 2 * batches);

		// A host with fewer cores replays what one with more recorded.
		let (passed, report) = run(&other, &["--timeout", "30s"]);
		assert!(passed && report.contains(&replayed), "{report}");
		assert_eq!(results(), 2 * batches);

		// Runs whose results the host can move neither replay nor record.
		let writes = || server.state.lock().unwrap().requests.len();
		let before = writes();
		for args in [
			&["--no-cache"][..],
			&["--no-sandbox"],
			&["--real-time"],
			&["--shuffle", "1"],
		] {
			let (passed, report) = run(&other, args);
			assert!(passed && !report.contains("replayed"), "{args:?}: {report}");
		}
		assert_eq!(writes(), before);
	}

	#[test]
	fn caches_a_workspace_target_reached_through_deleted_tmp_link() {
		let dir = fixture(
			"swole-test-cache-tmp-link",
			r#"
#[cfg(test)]
mod tmp_link {
	#[test]
	fn reads_link() {
		let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
		let inner = std::path::PathBuf::from(std::env::var("CARGO_TARGET_TMPDIR").unwrap()).join("inner");
		std::fs::create_dir(&inner).unwrap();
		std::os::unix::fs::symlink(root.join("fixtures/data"), inner.join("data")).unwrap();
		assert_eq!(std::fs::read_to_string(inner.join("data")).unwrap(), "1");
		std::os::unix::fs::symlink(root.join("fixtures"), inner.join("fixtures")).unwrap();
		let _ = std::fs::symlink_metadata(inner.join("fixtures/lstat-appears"));
		let _ = std::fs::read_to_string(inner.join("fixtures/appears"));
		std::fs::remove_dir_all(inner).unwrap();
	}
}
"#,
		);
		std::fs::create_dir_all(dir.join("fixtures")).unwrap();
		std::fs::write(dir.join("fixtures/data"), "1").unwrap();
		let first = strict(&dir, &["--no-clippy", "tmp_link::"]).output().unwrap();
		let first_report = text(&first);
		if common::sandbox_unavailable(&first_report) {
			return;
		}
		assert!(
			first.status.success() && !first_report.contains("replayed"),
			"{first_report}"
		);
		std::fs::write(dir.join("fixtures/lstat-appears"), "2").unwrap();
		let second = strict(&dir, &["--no-clippy", "tmp_link::"]).output().unwrap();
		let second_report = text(&second);
		assert!(
			second.status.success() && !second_report.contains("replayed"),
			"{second_report}"
		);
	}

	#[test]
	fn notes_a_binary_holding_the_checkouts_path_and_replays_it_here() {
		let dir = fixture(
			"swole-test-cache-path",
			r#"
#[cfg(test)]
mod embeds {
	#[test] fn compiled_in() { assert!(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).is_dir()); }
}
"#,
		);
		let out = strict(&dir, &["--no-clippy", "embeds::"]).output().unwrap();
		let report = text(&out);
		if common::sandbox_unavailable(&report) {
			return;
		}
		let note = &format!("{} holds the checkout's path", package(dir.name()));
		assert!(
			out.status.success() && report.contains(note) && report.contains("1 passed"),
			"{report}"
		);
		let out = strict(&dir, &["--no-clippy", "embeds::"]).output().unwrap();
		let report = text(&out);
		assert!(
			out.status.success() && report.contains(note) && report.contains(REPLAYED_ONE),
			"{report}"
		);
	}

	/// A workspace of two packages, `app` depending on `lib` by path, whose builds read what Cargo
	/// reruns on each way it does: sources, a file `include_str!` reads, a variable `option_env!`
	/// reads, a build script's `rerun-if-changed` file and `rerun-if-env-changed` variable, and a
	/// build script that names nothing, which reruns on its whole package. Its member glob lists
	/// `crates`. With `warns`, `app` holds an unused variable.
	fn packages_fixture(name: &str, warns: bool) -> Scratch {
		let dir = scratch(name);
		let write = |path: &str, text: &str| {
			let path = dir.join(path);
			std::fs::create_dir_all(path.parent().unwrap()).unwrap();
			std::fs::write(path, text).unwrap();
		};
		write(
			"Cargo.toml",
			"[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n",
		);
		write("README.md", "a workspace\n");
		write(
			"crates/app/Cargo.toml",
			"[package]\nname = \"app\"\nedition = \"2024\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n\n[features]\nextra = []\n",
		);
		write(
			"crates/app/build.rs",
			"fn main() {\n\tprintln!(\"cargo::rerun-if-changed=build.rs\");\n\tprintln!(\"cargo::rerun-if-changed=gen.txt\");\n\tprintln!(\"cargo::rerun-if-env-changed=FX_SCRIPT\");\n}\n",
		);
		write("crates/app/gen.txt", "generated\n");
		write("crates/app/data.txt", "data\n");
		write(
			"crates/app/src/lib.rs",
			&format!(
				"pub const DATA: &str = include_str!(\"../data.txt\");\npub const BUILT: Option<&str> = option_env!(\"FX_BUILT\");\n{}\n#[test]\nfn app() {{ assert!(lib::one() == 1 && !DATA.is_empty()); }}\n",
				if warns {
					"pub fn warns() { let unused = 1; }"
				} else {
					""
				}
			),
		);
		write(
			"crates/lib/Cargo.toml",
			"[package]\nname = \"lib\"\nedition = \"2024\"\n",
		);
		write("crates/lib/build.rs", "fn main() {}\n");
		write("crates/lib/notes.txt", "notes\n");
		write(
			"crates/lib/src/lib.rs",
			"pub fn one() -> usize { 1 }\n\n#[test]\nfn lib() { assert_eq!(one(), 1); }\n",
		);
		dir
	}

	/// `swole test` of the packages fixture `dir` with `args`, the test cache in `cache`, and
	/// `env` set, whether it passed, and what it printed.
	fn packages_run(dir: &Path, cache: &Path, args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
		let mut command = strict(dir, args);
		command
			.env("XDG_CACHE_HOME", cache)
			.env_remove("FX_BUILT")
			.env_remove("FX_SCRIPT")
			.envs(env.iter().copied());
		let out = command.output().unwrap();
		(out.status.success(), text(&out))
	}

	const SKIPPED: &str = "so Cargo did not run";

	#[test]
	fn target_sources_invalidate_a_cached_build() {
		let dir = root_fixture("swole-test-cache-target-sources", false);
		let bench = dir.join("benches/b.rs");
		let example = dir.join("examples/e.rs");
		for (path, source) in [(&bench, ""), (&example, "fn main() {}")] {
			std::fs::create_dir_all(path.parent().unwrap()).unwrap();
			std::fs::write(path, source).unwrap();
		}
		let run = || packages_run(&dir, &dir.join("cache"), &["--no-clippy"], &[]);
		let (passed, report) = run();
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed, "{report}");
		let (passed, report) = run();
		assert!(passed && report.contains(SKIPPED), "{report}");
		for (path, source) in [(&bench, ""), (&example, "fn main() {}")] {
			std::fs::write(path, "compile_error!(\"edited a lint-only target\");").unwrap();
			let (passed, report) = run();
			assert!(!passed && report.contains("edited a lint-only target"), "{report}");
			std::fs::write(path, source).unwrap();
		}
	}

	#[test]
	fn a_reverted_target_plan_cannot_replay_packages_from_the_other_plan() {
		let dir = root_fixture("swole-test-cache-reverted-plan", false);
		let root = dir.join("Cargo.toml");
		let manifest = std::fs::read_to_string(&root).unwrap();
		std::fs::write(
			root,
			format!("{manifest}members = [\"extension\"]\nresolver = \"3\"\n[features]\ngated = []\n[[bench]]\nname = \"gated\"\nrequired-features = [\"gated\"]\n"),
		).unwrap();
		let extension = r#"
[package]
name = "extension"
version = "0.1.0"
edition = "2024"
[lib]
crate-type = ["cdylib"]
test = false
[features]
gated = []
[[bench]]
name = "gated"
"#;
		for subdir in ["benches", "extension/benches", "extension/src"] {
			std::fs::create_dir_all(dir.join(subdir)).unwrap();
		}
		let extension_manifest = dir.join("extension/Cargo.toml");
		std::fs::write(&extension_manifest, extension).unwrap();
		std::fs::write(
			dir.join("extension/src/lib.rs"),
			"#[cfg(test)] compile_error!(\"built extension test\");",
		)
		.unwrap();
		std::fs::write(dir.join("extension/benches/gated.rs"), "").unwrap();
		let bench = dir.join("benches/gated.rs");
		std::fs::write(&bench, "").unwrap();
		let run = || {
			packages_run(
				&dir,
				&dir.join("cache"),
				&["--no-clippy", "--", "--workspace", "--features", "root/gated"],
				&[],
			)
		};
		let (passed, report) = run();
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed && !report.contains("changed while"), "{report}");
		let (passed, report) = run();
		assert!(passed && report.contains(SKIPPED), "{report}");
		std::fs::write(
			&extension_manifest,
			format!("{extension}required-features = [\"gated\"]\n"),
		)
		.unwrap();
		let (passed, report) = run();
		assert!(passed && !report.contains(SKIPPED), "{report}");
		let (passed, report) = run();
		assert!(passed && report.contains(SKIPPED), "{report}");

		// The second plan's root package record did not read this source. Once the other
		// manifest is reverted, only a record from the first plan can cover this benchmark.
		std::fs::write(bench, "compile_error!(\"bench selected by the reverted plan\");").unwrap();
		std::fs::write(extension_manifest, extension).unwrap();
		let (passed, report) = run();
		assert!(
			!passed && report.contains("bench selected by the reverted plan"),
			"{report}"
		);
	}

	#[test]
	fn caches_a_dispatched_pass_beside_a_failed_batch() {
		let dir = root_fixture("swole-test-fail-fast-cache", false);
		let cache = dir.join("target/swole-cache");
		std::fs::create_dir(dir.join("tests")).unwrap();
		let pass = dir.join("tests/pass.rs");
		std::fs::write(&pass, "#[test] fn passing_batch() {}\n").unwrap();
		std::fs::write(
			dir.join("tests/fail.rs"),
			"#[test] fn failing_batch() { panic!(\"batch failure\"); }\n",
		)
		.unwrap();
		std::fs::write(dir.join("src/lib.rs"), "").unwrap();
		let run = |filter: &str| packages_run(&dir, &cache, &["--no-clippy", "--jobs", "2", filter], &[]);
		let (passed, report) = run("passing_batch");
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed, "{report}");

		// The rebuilt pass has the first queue slot, so it is dispatched by the time the
		// untouched failure returns. The previous pass cannot supply this binary's result.
		std::fs::write(&pass, "#[test] fn passing_batch() { std::hint::black_box(27); }\n").unwrap();
		let (passed, report) = run("_batch");
		assert!(
			!passed && report.contains("1 passed, 1 failed") && !report.contains("passed before"),
			"{report}"
		);
		let (passed, report) = run("passing_batch");
		assert!(passed && report.contains(SKIPPED), "{report}");
	}

	#[test]
	fn records_and_replays_builds_in_custom_target_directories() {
		let scratch = scratch("swole-test-custom-target");
		let outside = scratch.join("outside");
		std::fs::create_dir(&outside).unwrap();
		let outside_arg = format!("--target-dir={}", outside.display());
		for (name, args, target) in [
			("relative", &["--target-dir", "custom"][..], Path::new("custom")),
			("outside", &[outside_arg.as_str()][..], outside.as_path()),
			(
				"config",
				&["--config", "build.target-dir='custom'"][..],
				Path::new("custom"),
			),
		] {
			let dir = root_fixture(&format!("swole-test-custom-target-{name}"), false);
			std::fs::write(
				dir.join("build.rs"),
				r#"fn main() {
	println!("cargo::rerun-if-changed=build.rs");
	let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
	std::fs::write(out.join("value.txt"), "generated").unwrap();
}
"#,
			)
			.unwrap();
			std::fs::write(
				dir.join("src/lib.rs"),
				r#"#[test]
fn reads_generated() {
	assert_eq!(include_str!(concat!(env!("OUT_DIR"), "/value.txt")), "generated");
}
"#,
			)
			.unwrap();
			let cache = scratch.join(format!("{name}-cache"));
			let mut flags = vec!["--no-clippy", "--"];
			flags.extend_from_slice(args);
			let (passed, report) = packages_run(&dir, &cache, &flags, &[]);
			if common::sandbox_unavailable(&report) {
				return;
			}
			assert!(
				passed && !report.contains("changed while this one built"),
				"{name}: {report}"
			);
			// The generated file was a build output, so replay does not need it or the binary.
			let target = dir.join(target);
			std::fs::remove_dir_all(&target).unwrap();
			let (passed, report) = packages_run(&dir, &cache, &flags, &[]);
			assert!(passed && report.contains(SKIPPED), "{name}: {report}");
			assert!(!target.exists(), "{name}: {report}");
		}
	}

	#[test]
	fn rebuilds_when_a_source_in_the_target_directory_changes() {
		let dir = root_fixture("swole-test-target-source", false);
		let cache = scratch("swole-test-target-source-cache");
		let source = dir.join("custom/schema.txt");
		std::fs::create_dir(source.parent().unwrap()).unwrap();
		std::fs::write(&source, "original").unwrap();
		std::fs::write(
			dir.join("src/lib.rs"),
			r#"#[test]
fn reads_schema() {
	assert_eq!(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/custom/schema.txt")), "original");
}
"#,
		)
		.unwrap();
		let flags = ["--no-clippy", "--", "--target-dir", "custom"];
		let (passed, report) = packages_run(&dir, &cache, &flags, &[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed, "{report}");
		let (passed, report) = packages_run(&dir, &cache, &flags, &[]);
		assert!(passed && report.contains(SKIPPED), "{report}");

		std::fs::write(source, "changed").unwrap();
		let (passed, report) = packages_run(&dir, &cache, &flags, &[]);
		assert!(
			!passed && report.contains("reads_schema") && !report.contains(SKIPPED),
			"{report}"
		);
	}

	#[test]
	fn replays_a_build_without_cargo_from_another_checkout_for_the_same_request_alone() {
		let dir = packages_fixture("swole-test-packages", true);
		let cache = dir.join("cache");
		let run = |dir: &Path, args: &[&str]| packages_run(dir, &cache, args, &[]);
		let (passed, report) = run(&dir, &["--no-clippy", "--allow-warnings"]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(
			passed && report.contains("2 passed") && !report.contains(SKIPPED),
			"{report}"
		);
		let (passed, report) = run(&dir, &["--no-clippy", "--allow-warnings"]);
		assert!(
			passed && report.contains(SKIPPED) && report.contains("2 passed"),
			"{report}"
		);

		// Another checkout of the same files and lockfile, with no target directory, replays the
		// build.
		let other = packages_fixture("swole-test-packages-other", true);
		std::fs::copy(dir.join("Cargo.lock"), other.join("Cargo.lock")).unwrap();
		let (passed, report) = run(&other, &["--no-clippy", "--allow-warnings"]);
		assert!(passed && report.contains(SKIPPED), "{report}");
		assert!(!other.join("target").exists());

		// Denying warnings, as a plain run does, is another request: its build fails.
		let (passed, report) = run(&other, &["--no-clippy"]);
		assert!(!passed && !report.contains(SKIPPED), "{report}");
		// So is another feature selection, which builds.
		let (passed, report) = run(
			&other,
			&["--no-clippy", "--allow-warnings", "--", "--features", "app/extra"],
		);
		assert!(passed && !report.contains(SKIPPED), "{report}");

		for name in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
			let (passed, report) =
				packages_run(&other, &cache, &["--no-clippy", "--allow-warnings"], &[(name, "true")]);
			assert!(passed && !report.contains(SKIPPED), "{report}");
		}
		let (passed, report) = run(
			&other,
			&[
				"--no-clippy",
				"--allow-warnings",
				"--",
				"--config",
				"profile.dev.debug=true",
			],
		);
		assert!(passed && !report.contains(SKIPPED), "{report}");
	}

	/// A workspace whose root is a package with one test and no `benches` directory, so the
	/// recorded build keys that directory's absence by the root's own change time. With `script`, a
	/// build script creates and removes it during the build.
	fn root_fixture(name: &str, script: bool) -> Scratch {
		let dir = scratch(name);
		let write = |path: &str, text: &str| {
			let path = dir.join(path);
			std::fs::create_dir_all(path.parent().unwrap()).unwrap();
			std::fs::write(path, text).unwrap();
		};
		write(
			"Cargo.toml",
			"[package]\nname = \"root\"\nedition = \"2024\"\n\n[workspace]\n",
		);
		write("src/lib.rs", "#[test]\nfn root() {}\n");
		if script {
			write(
				"build.rs",
				"fn main() {\n\tstd::fs::create_dir(\"benches\").unwrap();\n\tstd::fs::remove_dir(\"benches\").unwrap();\n}\n",
			);
		}
		dir
	}

	/// Cargo's own first-run writes to the workspace root, a missing `Cargo.lock` and a target
	/// directory inside it, are not edits: the first build of a fresh checkout records and replays.
	#[test]
	fn records_the_first_build_of_a_fresh_checkout() {
		let probe = root_fixture("swole-test-first-probe", false);
		let (passed, report) = packages_run(&probe, &probe.join("cache"), &["--no-clippy"], &[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed, "{report}");
		for (name, lock, target) in [
			("swole-test-first-fresh", false, false),
			("swole-test-first-no-target", true, false),
			("swole-test-first-no-lock", false, true),
		] {
			let dir = root_fixture(name, false);
			if lock {
				let mut command = Command::new("cargo");
				common::clean_cargo_env(&mut command);
				let status = command.arg("generate-lockfile").current_dir(&dir).status().unwrap();
				assert!(status.success());
			}
			if target {
				std::fs::create_dir(dir.join("target")).unwrap();
			}
			let cache = dir.join("cache");
			let (passed, report) = packages_run(&dir, &cache, &["--no-clippy"], &[]);
			assert!(passed && !report.contains("changed while"), "{name}: {report}");
			let (passed, report) = packages_run(&dir, &cache, &["--no-clippy"], &[]);
			assert!(passed && report.contains(SKIPPED), "{name}: {report}");
		}
	}

	/// Where Cargo may not write the lockfile, it fails the build itself, and no run writes one.
	#[test]
	fn leaves_a_missing_lockfile_to_a_locked_build() {
		let dir = root_fixture("swole-test-first-locked", false);
		let (passed, report) = packages_run(&dir, &dir.join("cache"), &["--no-clippy", "--", "--locked"], &[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(!passed && report.contains("--locked"), "{report}");
		assert!(!dir.join("Cargo.lock").exists());
	}

	/// An absent input that appears and disappears while Cargo builds is still an edit, even in
	/// a checkout with the lockfile and target directory Cargo would otherwise write.
	#[test]
	fn does_not_record_a_build_whose_absent_input_flickered() {
		let dir = root_fixture("swole-test-first-flicker", true);
		let cache = dir.join("cache");
		let (passed, report) = packages_run(&dir, &cache, &["--no-clippy"], &[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed && report.contains("changed while this one built"), "{report}");
		let (passed, report) = packages_run(&dir, &cache, &["--no-clippy"], &[]);
		assert!(passed && !report.contains(SKIPPED), "{report}");
	}

	/// What an edit is called, the edit, the variables and arguments its run takes, and whether
	/// Cargo leaves the build fresh.
	type Case = (
		&'static str,
		Edit,
		&'static [(&'static str, &'static str)],
		&'static [&'static str],
		bool,
	);

	/// A change to a workspace, which `apply` makes or undoes.
	enum Edit {
		None,
		/// Text appended to a file.
		Append(&'static str, &'static str),
		/// A directory created with files.
		Create(&'static str, &'static [(&'static str, &'static str)]),
	}

	impl Edit {
		fn apply(&self, dir: &Path, apply: bool) {
			match (self, apply) {
				(Edit::None, _) => {}
				(Edit::Append(path, text), _) => {
					let path = dir.join(path);
					let now = std::fs::read_to_string(&path).unwrap();
					let edited = match apply {
						true => format!("{now}{text}"),
						false => now.strip_suffix(text).unwrap().to_owned(),
					};
					std::fs::write(&path, edited).unwrap();
				}
				(Edit::Create(path, files), true) => {
					for (name, text) in *files {
						let file = dir.join(path).join(name);
						std::fs::create_dir_all(file.parent().unwrap()).unwrap();
						std::fs::write(file, text).unwrap();
					}
				}
				(Edit::Create(path, _), false) => std::fs::remove_dir_all(dir.join(path)).unwrap(),
			}
		}
	}

	/// Each edit Cargo rebuilds on also misses the recorded build, which a real Cargo build
	/// decides: after each, a run that skipped Cargo is checked against Cargo's own freshness, by a
	/// run with an empty test cache from a target directory built for the unedited workspace.
	#[test]
	fn misses_the_recorded_build_whenever_cargo_rebuilds() {
		let dir = packages_fixture("swole-test-packages-differential", false);
		let cache = dir.join("cache");
		let oracle = dir.join("oracle-cache");
		let args = ["--no-clippy"];
		let run = |env: &[(&str, &str)], args: &[&str]| packages_run(&dir, &cache, args, env);
		// Cargo's own run, with no recorded build to skip it, which builds what is stale.
		let cargo = |env: &[(&str, &str)], args: &[&str]| {
			let _ = std::fs::remove_dir_all(&oracle);
			let (passed, report) = packages_run(&dir, &oracle, args, env);
			assert!(passed && !report.contains(SKIPPED), "{report}");
			report.contains("Compiling ")
		};
		let (passed, report) = run(&[], &args);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(passed, "{report}");
		// Each edit, the variables and arguments it runs with, and whether Cargo leaves the build
		// fresh, which the recorded build should then match.
		let edits: [Case; 14] = [
			("nothing", Edit::None, &[], &[], true),
			(
				"a file outside every package",
				Edit::Append("README.md", "more\n"),
				&[],
				&[],
				true,
			),
			(
				"a source",
				Edit::Append("crates/app/src/lib.rs", "// more\n"),
				&[],
				&[],
				false,
			),
			(
				"an included file",
				Edit::Append("crates/app/data.txt", "!"),
				&[],
				&[],
				false,
			),
			(
				"a dependency's source",
				Edit::Append("crates/lib/src/lib.rs", "// more\n"),
				&[],
				&[],
				false,
			),
			(
				"a rerun-if-changed file",
				Edit::Append("crates/app/gen.txt", "more\n"),
				&[],
				&[],
				false,
			),
			(
				"a file of a package whose script names none",
				Edit::Append("crates/lib/notes.txt", "more\n"),
				&[],
				&[],
				false,
			),
			(
				"a manifest",
				Edit::Append("crates/app/Cargo.toml", "default = [\"extra\"]\n"),
				&[],
				&[],
				false,
			),
			(
				"a new member",
				Edit::Create(
					"crates/new",
					&[
						("Cargo.toml", "[package]\nname = \"new\"\nedition = \"2024\"\n"),
						("src/lib.rs", "#[test]\nfn new() {}\n"),
					],
				),
				&[],
				&[],
				false,
			),
			(
				"a config file",
				Edit::Create(
					".cargo",
					&[(
						"config.toml",
						"[target.'cfg(all())']\nrustflags = [\"--cfg\", \"fx\"]\n",
					)],
				),
				&[],
				&[],
				false,
			),
			(
				"a new test target",
				Edit::Create("crates/app/tests", &[("new.rs", "#[test]\nfn new() {}\n")]),
				&[],
				&[],
				false,
			),
			("an option_env! variable", Edit::None, &[("FX_BUILT", "1")], &[], false),
			(
				"a rerun-if-env-changed variable",
				Edit::None,
				&[("FX_SCRIPT", "1")],
				&[],
				false,
			),
			("a feature", Edit::None, &[], &["--", "--features", "app/extra"], false),
		];
		let mut matched = 0;
		for (what, edit, env, extra, fresh) in edits {
			let all: Vec<&str> = args.iter().chain(extra).copied().collect();
			edit.apply(&dir, true);
			let (passed, report) = run(env, &all);
			assert!(passed, "{what}: {report}");
			let skipped = report.contains(SKIPPED);
			// A run that built is Cargo's own verdict; one that skipped it is checked against Cargo's.
			let rebuilt = match skipped {
				true => cargo(env, &all),
				false => report.contains("Compiling "),
			};
			assert!(
				!(skipped && rebuilt),
				"{what}: the recorded build matched where Cargo rebuilt"
			);
			assert_eq!(
				!rebuilt,
				fresh,
				"{what}: Cargo {} the build",
				if rebuilt { "rebuilt" } else { "kept" }
			);
			matched += usize::from(skipped);
			edit.apply(&dir, false);
			// Leaves the target directory built for the unedited workspace.
			cargo(&[], &args);
		}
		// Only the edits Cargo ignores matched.
		assert_eq!(matched, 2);
	}

	#[test]
	fn caches_loaded_elf_and_validates_self_exe_reads() {
		let dir = scratch("swole-test-elf-digest");
		std::fs::create_dir_all(dir.join("src/bin")).unwrap();
		std::fs::create_dir_all(dir.join("tests")).unwrap();
		std::fs::write(
			dir.join("Cargo.toml"),
			"[package]\nname = \"fx\"\nedition = \"2024\"\n\n[workspace]\n",
		)
		.unwrap();
		std::fs::write(dir.join("src/lib.rs"), "pub fn val() -> i32 { 42 }\n").unwrap();
		std::fs::write(
			dir.join("src/bin/helper.rs"),
			"fn main() {\n\tlet bytes = std::fs::read(\"/proc/self/exe\").unwrap();\n\tassert!(bytes.starts_with(b\"\\x7fELF\"));\n}\n",
		)
		.unwrap();
		let suite = r#"#[test]
fn plain() {
	assert_eq!(fx::val(), 42);
}

#[test]
fn reads_current_exe_link() {
	let exe = std::env::current_exe().unwrap();
	assert!(!exe.as_os_str().is_empty());
}

#[test]
fn probes_and_relaunches_own_exe() {
	let exe = std::env::current_exe().unwrap();
	assert!(std::fs::metadata(&exe).unwrap().is_file());
	let listed = std::process::Command::new(exe).arg("--list").output().unwrap();
	assert!(listed.status.success());
}

#[test]
fn opens_proc_self_exe() {
	let bytes = std::fs::read("/proc/self/exe").unwrap();
	assert!(bytes.starts_with(b"\x7fELF"));
}

#[test]
fn opens_proc_thread_self_exe() {
	let bytes = std::fs::read("/proc/thread-self/exe").unwrap();
	assert!(bytes.starts_with(b"\x7fELF"));
}

#[test]
fn opens_own_binary_path() {
	let bytes = std::fs::read(std::env::current_exe().unwrap()).unwrap();
	assert!(bytes.starts_with(b"\x7fELF"));
}

#[test]
fn spawns_child_opening_proc_self_exe() {
	let helper = std::env::var("CARGO_BIN_EXE_helper").unwrap();
	let status = std::process::Command::new(helper).status().unwrap();
	assert!(status.success());
}
"#;
		std::fs::write(dir.join("tests/elf_digest.rs"), suite).unwrap();

		let cache = dir.join("cache");
		let run = |args: &[&str]| {
			let mut flags = vec!["--no-clippy"];
			flags.extend_from_slice(args);
			flags.extend_from_slice(&["--", "--test", "elf_digest"]);
			packages_run(&dir, &cache, &flags, &[])
		};

		let (passed, report) = run(&[]);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(
			passed && report.contains("7 passed") && !report.contains("replayed"),
			"{report}"
		);

		// A batch that recorded `self:exe` always misses pre-build replay (even with nothing edited),
		// then hits the post-build batch cache while the binary is unchanged.
		let (passed, report) = run(&["opens_proc_self_exe"]);
		assert!(
			passed && !report.contains(SKIPPED) && report.contains(REPLAYED_ONE),
			"{report}"
		);

		// Link probes, stats and relaunches do not record `self:exe`. A child opening
		// `/proc/self/exe` records its own binary. These batches all replay before Cargo.
		let (passed, report) = run(&[
			"plain",
			"reads_current_exe_link",
			"probes_and_relaunches_own_exe",
			"spawns_child",
		]);
		assert!(
			passed && report.contains(SKIPPED) && report.contains("4 of 4 batches passed before"),
			"{report}"
		);

		// Strip debuginfo from the built `elf_digest` test binary (keeping an unstripped copy on
		// disk beside it): `e_shoff`/`e_shnum`/`e_shstrndx` move, yet `PT_LOAD` is unchanged.
		let deps = dir.join("target/debug/deps");
		let mut found = Vec::new();
		for entry in std::fs::read_dir(&deps).unwrap() {
			let path = entry.unwrap().path();
			let name = path.file_name().unwrap().to_string_lossy();
			if name.starts_with("elf_digest-") && !name.contains('.') && path.is_file() {
				found.push(path);
			}
		}
		assert_eq!(found.len(), 1, "expected one elf_digest test binary: {found:?}");
		let binary = &found[0];
		let backup = deps.join("elf_digest-unstripped");
		std::fs::copy(binary, &backup).unwrap();
		let stripped = deps.join("elf_digest-stripped");
		let status = Command::new("objcopy")
			.args(["--strip-debug"])
			.arg(binary)
			.arg(&stripped)
			.status()
			.unwrap();
		assert!(status.success(), "objcopy --strip-debug failed");
		assert_ne!(std::fs::read(binary).unwrap(), std::fs::read(&stripped).unwrap());
		std::fs::rename(&stripped, binary).unwrap();

		// The three `self:exe` batches miss after the full-file digest changes, and the stat
		// and relaunch batch misses because its path observation holds that digest too.
		let (passed, report) = run(&[]);
		assert!(
			passed
				&& !report.contains(SKIPPED)
				&& report.contains("3 of 7 batches passed before")
				&& report.contains("7 passed"),
			"{report}"
		);

		// Now that the stripped binary's passes are recorded, all batches hit on post-build
		// lookup (while pre-build replay still skips Cargo only when no `self:exe` batch runs).
		let (passed, report) = run(&[]);
		assert!(
			passed && !report.contains(SKIPPED) && report.contains("7 of 7 batches passed before"),
			"{report}"
		);

		// Modifying the child binary invalidates `spawns_child_opening_proc_self_exe` (proving the
		// child's `/proc/self/exe` open recorded the child binary, not the parent test binary).
		// Overwrite `helper` in place so Cargo's hardlink to `deps/helper-<hash>` stays updated
		// rather than being relinked back to the unstripped copy when Cargo checks freshness.
		let helper = dir.join("target/debug/helper");
		let helper_stripped = dir.join("target/debug/helper-stripped");
		let status = Command::new("objcopy")
			.args(["--strip-debug"])
			.arg(&helper)
			.arg(&helper_stripped)
			.status()
			.unwrap();
		assert!(status.success(), "objcopy --strip-debug on helper failed");
		let stripped_helper_bytes = std::fs::read(&helper_stripped).unwrap();
		assert_ne!(std::fs::read(&helper).unwrap(), stripped_helper_bytes);
		std::fs::remove_file(&helper_stripped).unwrap();
		std::fs::write(&helper, &stripped_helper_bytes).unwrap();
		for entry in std::fs::read_dir(&deps).unwrap() {
			let path = entry.unwrap().path();
			let name = path.file_name().unwrap().to_string_lossy();
			if name.starts_with("helper-") && !name.contains('.') && path.is_file() {
				std::fs::write(&path, &stripped_helper_bytes).unwrap();
			}
		}
		let (passed, report) = run(&["spawns_child_opening_proc_self_exe"]);
		assert!(
			passed && !report.contains(SKIPPED) && !report.contains("replayed"),
			"{report}"
		);

		// Shifting `line!()` in `.rodata` (prepending a blank line) changes the loaded-ELF digest
		// and misses the cache for `plain`.
		std::fs::write(dir.join("tests/elf_digest.rs"), format!("\n{suite}")).unwrap();
		let (passed, report) = run(&["plain"]);
		assert!(
			passed && !report.contains(SKIPPED) && !report.contains("replayed"),
			"{report}"
		);

		// Removing the selected binary from disk causes pre-build replay to miss for `self:exe`
		// batches (falling back to Cargo).
		std::fs::remove_dir_all(dir.join("target")).unwrap();
		let (passed, report) = run(&["opens_proc_self_exe"]);
		assert!(passed && !report.contains(SKIPPED), "{report}");
	}

	/// A per-launch `MBX_CARGO_SHIM_NOTE` injected by Cargo's shim neither reaches the sandboxed
	/// test nor splits its cached batch key when Cargo runs again, while an ordinary launch
	/// variable injected the same way still splits the key.
	#[test]
	fn strips_mbx_cargo_shim_note_from_cached_batch_keys() {
		let dir = root_fixture("swole-test-mbx-shim-note", false);
		std::fs::write(
			dir.join("src/lib.rs"),
			"#[test]\nfn root() {\n\tassert!(std::env::var_os(\"MBX_CARGO_SHIM_NOTE\").is_none());\n}\n",
		)
		.unwrap();
		let cache = scratch("swole-test-mbx-shim-note-cache");
		let shim_dir = scratch("swole-test-mbx-shim-bin");
		let shim = shim_dir.join("cargo");
		// Resolve the toolchain's own cargo binary directly so a host `mbx` shim cannot overwrite
		// or strip the synthetic `MBX_CARGO_SHIM_NOTE` this test injects.
		let sysroot = Command::new("rustc").args(["--print", "sysroot"]).output().unwrap();
		assert!(sysroot.status.success());
		let real_cargo = std::path::PathBuf::from(String::from_utf8(sysroot.stdout).unwrap().trim()).join("bin/cargo");
		let real_cargo = if real_cargo.is_file() {
			real_cargo.into_os_string()
		} else {
			std::env::var_os("CARGO").expect("cargo sets CARGO for tests")
		};
		let script = "#!/bin/sh\n\
			if [ -n \"${SWOLE_TEST_SHIM_NOTE+x}\" ]; then export MBX_CARGO_SHIM_NOTE=\"$SWOLE_TEST_SHIM_NOTE\"; fi\n\
			if [ -n \"${SWOLE_TEST_EXTRA_VAR+x}\" ]; then export SWOLE_TEST_LAUNCH_EXTRA=\"$SWOLE_TEST_EXTRA_VAR\"; fi\n\
			exec \"$SWOLE_TEST_REAL_CARGO\" \"$@\"\n";
		let status = Command::new("sh")
			.args(["-c", "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh", script])
			.arg(&shim)
			.status()
			.unwrap();
		assert!(status.success());
		let mut paths = vec![shim_dir.to_path_buf()];
		if let Some(existing) = std::env::var_os("PATH") {
			paths.extend(std::env::split_paths(&existing));
		}
		let path = std::env::join_paths(paths).unwrap();
		let run = |note: &str, extra: Option<&str>| {
			let mut command = strict(&dir, &["--no-clippy"]);
			command
				.env("PATH", &path)
				.env("XDG_CACHE_HOME", &*cache)
				.env("SWOLE_TEST_REAL_CARGO", &real_cargo)
				.env("SWOLE_TEST_SHIM_NOTE", note)
				.env_remove("MBX_CARGO_SHIM_NOTE")
				.env_remove("MBX_SESSION_RESTORE")
				.env_remove("MBX_SESSION_PATH")
				.env_remove("SWOLE_TEST_LAUNCH_EXTRA")
				.env_remove("SWOLE_TEST_EXTRA_VAR");
			if let Some(extra) = extra {
				command.env("SWOLE_TEST_EXTRA_VAR", extra);
			}
			let out = command.output().unwrap();
			(out.status.success(), text(&out))
		};
		let manifest = dir.join("Cargo.toml");
		let bump_manifest = |tag: &str| {
			let mut text = std::fs::read_to_string(&manifest).unwrap();
			text.push_str(&format!("# {tag}\n"));
			std::fs::write(&manifest, text).unwrap();
		};

		let (passed, report) = run("note-1", None);
		if common::sandbox_unavailable(&report) {
			return;
		}
		assert!(
			passed && report.contains("1 passed") && !report.contains("passed before"),
			"{report}"
		);

		// A manifest comment forces Cargo to run again without changing the test binary; a new
		// `MBX_CARGO_SHIM_NOTE` must still hit the cached batch.
		bump_manifest("run-2");
		let (passed, report) = run("note-2", None);
		assert!(
			passed && !report.contains(SKIPPED) && report.contains(REPLAYED_ONE),
			"{report}"
		);

		// Negative control: an ordinary variable injected by the launcher is kept and splits the
		// batch cache key, while a new `MBX_CARGO_SHIM_NOTE` with that same variable replays.
		bump_manifest("run-3");
		let (passed, report) = run("note-3", Some("v1"));
		assert!(
			passed && !report.contains(SKIPPED) && !report.contains("passed before"),
			"{report}"
		);
		bump_manifest("run-4");
		let (passed, report) = run("note-4", Some("v1"));
		assert!(
			passed && !report.contains(SKIPPED) && report.contains(REPLAYED_ONE),
			"{report}"
		);
		bump_manifest("run-5");
		let (passed, report) = run("note-5", Some("v2"));
		assert!(
			passed && !report.contains(SKIPPED) && !report.contains("passed before"),
			"{report}"
		);
	}
}
