//! Which benchmarks a plain `sim` builds after an edit, end to end up to the build: a fixture
//! workspace in a scratch repository, and a `cargo` that answers metadata queries as the real one
//! does but records the `cargo bench` it is asked for, and fails it, so nothing is measured.

// The sim counter probes Valgrind, which is x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn write(root: &Path, path: &str, text: &str) {
	let path = root.join(path);
	std::fs::create_dir_all(path.parent().unwrap()).unwrap();
	std::fs::write(path, text).unwrap();
}

fn git(root: &Path, args: &[&str]) {
	let out = Command::new("git")
		.args([
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
		])
		.args(args)
		.current_dir(root)
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"git {args:?}: {}",
		String::from_utf8_lossy(&out.stderr)
	);
}

/// A benchmark target that runs one call.
const BENCH: &str = "#[swole::bench]\nfn spin() -> u64 {\n\t(0..1000u64).map(std::hint::black_box).sum()\n}\n\nfn main() {\n\tswole::main();\n}\n";

/// Two independent packages and a shared one, `one` and `two` using `shared`, and `solo` using
/// nothing; `one`'s benchmark calls a helper that only its untimed setup runs.
struct Fixture {
	root: PathBuf,
	record: PathBuf,
}

impl Fixture {
	fn new(name: &str) -> Self {
		let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
		let _ = std::fs::remove_dir_all(&root);
		std::fs::create_dir_all(&root).unwrap();
		write(
			&root,
			"Cargo.toml",
			"[workspace]\nmembers = [\"shared\", \"one\", \"two\", \"solo\"]\nresolver = \"2\"\n",
		);
		write(&root, "README.md", "fixture\n");
		let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
		// The runner's own lockfile, so the workspace resolves the harness's dependencies offline.
		std::fs::copy(
			Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
			root.join("Cargo.lock"),
		)
		.unwrap();
		for (package, uses) in [
			("shared", ""),
			("one", "shared = { path = \"../shared\" }\n"),
			("two", "shared = { path = \"../shared\" }\n"),
			("solo", ""),
		] {
			let bench = match package {
				"shared" => "",
				// One bench target only it has.
				"one" => "\n[[bench]]\nname = \"b\"\nharness = false\n\n[[bench]]\nname = \"only\"\nharness = false\n",
				_ => "\n[[bench]]\nname = \"b\"\nharness = false\n",
			};
			write(
				&root,
				&format!("{package}/Cargo.toml"),
				&format!(
					"[package]\nname = \"{package}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{uses}\n\
					 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n{bench}"
				),
			);
			write(&root, &format!("{package}/src/lib.rs"), "");
			if package != "shared" {
				write(&root, &format!("{package}/benches/b.rs"), BENCH);
			}
		}
		write(&root, "one/src/setup.rs", "pub fn fixture() {}\n");
		write(&root, "one/benches/only.rs", BENCH);
		let bin = root.join("bin");
		write(
			&bin,
			"cargo",
			"#!/bin/sh\necho \"$1\" >> \"$SWOLE_RECORD.calls\"\nif [ \"$1\" = bench ]; then printf '%s\\n' \"$@\" > \"$SWOLE_RECORD\"; exit 1; fi\nexec \"$REAL_CARGO\" \"$@\"\n",
		);
		use std::os::unix::fs::PermissionsExt;
		std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
		git(&root, &["init", "-q", "--initial-branch=main"]);
		write(&root, ".gitignore", "bin\nrecord*\ntarget\ncache\n");
		git(&root, &["add", "."]);
		git(&root, &["commit", "-qm", "fixture"]);
		let record = root.join("record");
		let fixture = Self { root, record };
		fixture.warm(&[]);
		// Cargo resolved the fixture's own packages into the lockfile.
		git(&fixture.root, &["add", "Cargo.lock"]);
		git(&fixture.root, &["commit", "-qm", "lock"]);
		fixture
	}

	/// An earlier full run with the Cargo `args`, which leaves each target's dep-info and the
	/// record of what that build built.
	fn warm(&self, cargo: &[&str]) {
		let out = self
			.command("sim")
			.args(["--all", "--jobs", "1", "--"])
			.args(cargo)
			.current_dir(&self.root)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	}

	/// swole, in the environment every run of the fixture shares, which names one build.
	fn command(&self, mode: &str) -> Command {
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		command
			.arg(mode)
			.env("XDG_CACHE_HOME", self.root.join("cache"))
			.env(
				"CARGO_TARGET_DIR",
				Path::new(env!("CARGO_TARGET_TMPDIR")).join("scope-fixture-target"),
			)
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.env_remove("QUEST_BASE");
		command
	}

	/// Runs `swole sim --since HEAD`, and returns what it and the `cargo bench` it asked for said.
	fn sim(&self, args: &[&str]) -> (Output, Option<Vec<String>>) {
		let _ = std::fs::remove_file(&self.record);
		let _ = std::fs::remove_file(self.record.with_extension("calls"));
		let path = format!("{}:{}", self.root.join("bin").display(), std::env::var("PATH").unwrap());
		let out = self
			.command("sim")
			.args(args)
			.current_dir(&self.root)
			.env("PATH", path)
			.env(
				"REAL_CARGO",
				std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()),
			)
			.env("SWOLE_RECORD", &self.record)
			.env_remove("QUEST_BASE")
			.output()
			.unwrap();
		let asked = std::fs::read_to_string(&self.record)
			.ok()
			.map(|text| text.lines().map(str::to_owned).collect());
		(out, asked)
	}

	/// The packages the scope chose after `edit` changed the tree, or `None` for the whole suite.
	fn after(&self, edit: impl Fn(&Path)) -> Option<Vec<String>> {
		git(&self.root, &["reset", "-q", "--hard"]);
		git(&self.root, &["clean", "-qfd", "-e", "target"]);
		edit(&self.root);
		let (out, asked) = self.sim(&["--since", "HEAD"]);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(stderr.contains("swole: base: HEAD (--since), merge base "), "{stderr}");
		// The whole suite builds as it was asked, with every target of it listed and run.
		let (_, scope) = stderr.split_once("swole: scope: ").expect("sim named no scope");
		let scope = scope.lines().next().unwrap();
		assert!(asked.is_some() || scope.contains("0 of"), "{scope}");
		if scope.starts_with("the whole") {
			return None;
		}
		Some(
			scope
				.split_once("skipped by the package graph: ")
				.map(|(_, names)| names.split(", ").map(str::to_owned).collect())
				.unwrap_or_default(),
		)
	}
}

#[test]
fn an_edit_builds_only_the_packages_it_reaches() {
	let fixture = Fixture::new("scope-fixture");
	// An independent package runs alone.
	assert_eq!(
		fixture.after(|root| write(root, "solo/src/lib.rs", "pub fn f() {}\n")),
		Some(vec!["solo".to_owned()])
	);
	// A shared one runs everything that depends on it, and itself only if it has a benchmark.
	assert_eq!(
		fixture.after(|root| write(root, "shared/src/lib.rs", "pub fn f() {}\n")),
		Some(vec!["one".to_owned(), "two".to_owned()])
	);
	// A helper only the untimed setup runs, in the package of the benchmark that calls it.
	assert_eq!(
		fixture.after(|root| write(root, "one/src/setup.rs", "pub fn fixture() { let _ = 1; }\n")),
		Some(vec!["one".to_owned()])
	);
	// A file Git does not track yet, such as a new benchmark Cargo discovers.
	assert_eq!(
		fixture.after(|root| write(root, "two/benches/new.rs", "fn main() {}\n")),
		Some(vec!["two".to_owned()])
	);
	// A change nothing confines runs the whole suite, as does no change.
	assert_eq!(fixture.after(|root| write(root, "Cargo.lock", "# changed\n")), None);
	assert_eq!(fixture.after(|root| write(root, "data/x.json", "{}\n")), None);
	assert_eq!(fixture.after(|_| {}), None);
}

#[test]
fn a_change_no_benchmark_reaches_builds_nothing_unless_a_file_is_asked_for() {
	let fixture = Fixture::new("scope-nothing");
	write(&fixture.root, "README.md", "changed\n");
	let (out, asked) = fixture.sim(&["--since", "HEAD"]);
	assert_eq!(asked, None);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("0 of 4 benchmark targets"), "{err}");
	// A metrics.json is written from a benchmark, so one asked for runs them all.
	let (out, asked) = fixture.sim(&["--since", "HEAD", "--out", "metrics.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("measuring them all"), "{err}");
	assert!(asked.is_some());
}

#[test]
fn all_builds_the_whole_workspace_and_names_the_scope() {
	let fixture = Fixture::new("scope-all");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let (out, asked) = fixture.sim(&["--all"]);
	assert!(String::from_utf8_lossy(&out.stderr).contains("scope: the whole workspace (--all)"));
	assert!(asked.is_some());
}

#[test]
fn a_branch_without_a_base_fails_before_cargo_runs() {
	let fixture = Fixture::new("scope-no-base");
	// No upstream, and then one that does not exist here.
	for setup in [&[][..], &["config", "branch.main.remote", "origin"][..]] {
		if !setup.is_empty() {
			git(&fixture.root, setup);
			git(&fixture.root, &["config", "branch.main.merge", "refs/heads/main"]);
		}
		let (out, asked) = fixture.sim(&[]);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success());
		assert!(stderr.contains("--all") && stderr.contains("--since"), "{stderr}");
		assert_eq!(asked, None);
		// Not even a metadata query.
		assert!(!fixture.record.with_extension("calls").exists());
	}
}

#[test]
fn a_named_bench_target_the_chosen_packages_lack_is_left_out() {
	let fixture = Fixture::new("scope-bench");
	// The build the runs below share: a record of another one's says nothing of it.
	fixture.warm(&["--bench", "only"]);
	// `only` is `one`'s: an edit to `solo` leaves nothing that has it, so nothing builds.
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let (out, asked) = fixture.sim(&["--since", "HEAD", "--", "--bench", "only"]);
	assert_eq!(asked, None);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// An edit to `one` runs it, though Cargo builds as it was asked.
	write(&fixture.root, "one/src/lib.rs", "pub fn f() {}\n");
	let (out, asked) = fixture.sim(&["--since", "HEAD", "--", "--bench", "only"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("1 of 1 benchmark target in 1 of 1 package"), "{err}");
	assert!(asked.unwrap().join(" ").ends_with("--bench only"));
}

#[test]
fn without_an_earlier_build_a_change_in_one_package_may_reach_another() {
	let fixture = Fixture::new("scope-cold");
	std::fs::remove_dir_all(fixture.root.join("cache")).unwrap();
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let (out, _) = fixture.sim(&["--since", "HEAD"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("the whole suite: no earlier build of"), "{err}");
}

#[test]
fn a_file_an_earlier_run_wrote_is_no_change() {
	let fixture = Fixture::new("scope-out");
	write(&fixture.root, "metrics.json", "{}\n");
	let (out, _) = fixture.sim(&["--since", "HEAD", "--out", "metrics.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("nothing differs from the base"), "{err}");
}

#[test]
fn a_tracked_file_named_as_the_output_is_still_a_change() {
	let fixture = Fixture::new("scope-out-tracked");
	write(&fixture.root, "metrics.json", "{}\n");
	git(&fixture.root, &["add", "-f", "metrics.json"]);
	git(&fixture.root, &["commit", "-qm", "metrics"]);
	write(&fixture.root, "metrics.json", "{\"a\":1}\n");
	let (out, _) = fixture.sim(&["--since", "HEAD", "--out", "metrics.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!err.contains("nothing differs from the base"), "{err}");
}

#[test]
fn a_directory_watch_does_not_confine_a_file_outside_every_package() {
	let fixture = Fixture::new("scope-watch");
	assert_eq!(fixture.after(|root| write(root, "fixtures/table.bin", "x")), None);
}

#[test]
fn a_build_of_other_features_shows_nothing_of_this_ones() {
	let fixture = Fixture::new("scope-features");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	// The fixture was built without `--features`, so its dep-info shows nothing under them.
	let (out, asked) = fixture.sim(&["--since", "HEAD", "--", "--features", "solo/x"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("the whole suite: no earlier build of"), "{err}");
	assert!(asked.is_some());
}

#[test]
fn a_target_cargo_disabled_does_not_make_every_run_the_whole_suite() {
	let fixture = Fixture::new("scope-disabled");
	let manifest = std::fs::read_to_string(fixture.root.join("two/Cargo.toml")).unwrap();
	write(
		&fixture.root,
		"two/Cargo.toml",
		&format!(
			"{manifest}\n[features]\ngpu = []\n\n[[bench]]\nname = \"gpu\"\nharness = false\nrequired-features = [\"gpu\"]\n"
		),
	);
	write(&fixture.root, "two/benches/gpu.rs", BENCH);
	git(&fixture.root, &["add", "-A"]);
	git(&fixture.root, &["commit", "-qm", "gpu"]);
	fixture.warm(&[]);
	assert_eq!(
		fixture.after(|root| write(root, "solo/src/lib.rs", "pub fn f() {}\n")),
		Some(vec!["solo".to_owned()])
	);
}
