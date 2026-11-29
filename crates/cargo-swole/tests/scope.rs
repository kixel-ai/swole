//! Which benchmarks a plain `sim` runs after an edit, end to end: a fixture workspace in a scratch
//! repository, built by the real Cargo into one shared target directory, and measured by the real
//! `sim`. One test puts a `cargo` that fails any build on the path, for what must happen before it.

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
		git(&root, &["init", "-q", "--initial-branch=main"]);
		write(&root, ".gitignore", "target\ncache\n");
		git(&root, &["add", "."]);
		git(&root, &["commit", "-qm", "fixture"]);
		let fixture = Self { root };
		fixture.warm();
		// Cargo resolved the fixture's own packages into the lockfile.
		git(&fixture.root, &["add", "Cargo.lock"]);
		git(&fixture.root, &["commit", "-qm", "lock"]);
		fixture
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
			.env_remove("QUEST_BASE")
			.current_dir(&self.root);
		command
	}

	/// A full run, which leaves the shared target directory built for the runs after it.
	fn warm(&self) {
		let out = self.command("sim").args(["--all", "--jobs", "1"]).output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	}

	/// Runs `swole sim --since HEAD` with the `args` after it.
	fn sim(&self, args: &[&str]) -> Output {
		self.command("sim")
			.args(["--since", "HEAD", "--jobs", "1"])
			.args(args)
			.output()
			.unwrap()
	}

	/// The packages the scope chose after `edit` changed the tree, or `None` for the whole suite.
	fn after(&self, edit: impl Fn(&Path)) -> Option<Vec<String>> {
		git(&self.root, &["reset", "-q", "--hard"]);
		git(&self.root, &["clean", "-qfd", "-e", "target"]);
		edit(&self.root);
		let out = self.sim(&[]);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(out.status.success(), "{stderr}");
		assert!(stderr.contains("swole: base: HEAD (--since), merge base "), "{stderr}");
		let (_, scope) = stderr.split_once("swole: scope: ").expect("sim named no scope");
		let scope = scope.lines().next().unwrap();
		if scope.starts_with("the whole") {
			return None;
		}
		Some(
			scope
				.split_once("; running ")
				.map(|(_, names)| names.split(", ").map(str::to_owned).collect())
				.unwrap_or_default(),
		)
	}
}

#[test]
fn an_edit_runs_only_the_packages_it_reaches() {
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
		fixture.after(|root| write(root, "two/benches/new.rs", BENCH)),
		Some(vec!["two".to_owned()])
	);
	// A change nothing confines runs the whole suite, as does no change.
	assert_eq!(fixture.after(|root| write(root, "Cargo.lock", "# changed\n")), None);
	assert_eq!(fixture.after(|root| write(root, "data/x.json", "{}\n")), None);
	assert_eq!(fixture.after(|_| {}), None);
}

#[test]
fn a_run_measures_the_benchmarks_of_the_packages_it_names_and_no_others() {
	let fixture = Fixture::new("scope-measured");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.sim(&[]);
	let stdout = String::from_utf8_lossy(&out.stdout);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(stdout.contains("solo/benches/"), "{stdout}");
	assert!(
		!stdout.contains("one/benches/") && !stdout.contains("two/benches/"),
		"{stdout}"
	);
}

#[test]
fn a_change_no_benchmark_reaches_measures_nothing_unless_a_file_is_asked_for() {
	let fixture = Fixture::new("scope-nothing");
	write(&fixture.root, "README.md", "changed\n");
	let out = fixture.sim(&[]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("0 of 4 benchmark targets"), "{err}");
	assert!(err.contains("nothing to measure"), "{err}");
	// A metrics.json is written from a benchmark, so one asked for runs them all.
	let out = fixture.sim(&["--out", "metrics.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("measuring them all"), "{err}");
	assert!(fixture.root.join("metrics.json").exists());
}

#[test]
fn all_runs_the_whole_workspace_and_names_the_scope() {
	let fixture = Fixture::new("scope-all");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.command("sim").args(["--all", "--jobs", "1"]).output().unwrap();
	assert!(String::from_utf8_lossy(&out.stderr).contains("scope: the whole workspace (--all)"));
	let stdout = String::from_utf8_lossy(&out.stdout);
	assert!(
		stdout.contains("one/benches/") && stdout.contains("two/benches/") && stdout.contains("solo/benches/"),
		"{stdout}"
	);
}

#[test]
fn a_branch_without_a_base_fails_before_cargo_runs() {
	let fixture = Fixture::new("scope-no-base");
	// A `cargo` that records each call and fails it.
	let bin = fixture.root.join("bin");
	write(&bin, "cargo", "#!/bin/sh\necho \"$1\" >> \"$SWOLE_CALLS\"\nexit 1\n");
	use std::os::unix::fs::PermissionsExt;
	std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
	let calls = fixture.root.join("calls");
	let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
	// No upstream, and then one that does not exist here.
	for setup in [&[][..], &["config", "branch.main.remote", "origin"][..]] {
		if !setup.is_empty() {
			git(&fixture.root, setup);
			git(&fixture.root, &["config", "branch.main.merge", "refs/heads/main"]);
		}
		let out = fixture
			.command("sim")
			.env("PATH", &path)
			.env("SWOLE_CALLS", &calls)
			.output()
			.unwrap();
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success());
		assert!(stderr.contains("--all") && stderr.contains("--since"), "{stderr}");
		// Not even a metadata query.
		assert!(!calls.exists());
	}
}

#[test]
fn a_named_bench_target_the_chosen_packages_lack_is_left_out() {
	let fixture = Fixture::new("scope-bench");
	// `only` is `one`'s: an edit to `solo` leaves nothing that has it, so nothing runs.
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.sim(&["--", "--bench", "only"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("0 of 1 benchmark target"), "{err}");
	// An edit to `one` runs it, though Cargo builds as it was asked.
	write(&fixture.root, "one/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.sim(&["--", "--bench", "only"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("1 of 1 benchmark target in 1 of 1 package"), "{err}");
}

#[test]
fn a_file_an_earlier_run_wrote_is_no_change() {
	let fixture = Fixture::new("scope-out");
	write(&fixture.root, "metrics.json", "{}\n");
	let out = fixture.sim(&["--out", "metrics.json"]);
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
	let out = fixture.sim(&["--out", "metrics.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!err.contains("nothing differs from the base"), "{err}");
}

#[test]
fn a_directory_watch_does_not_confine_a_file_outside_every_package() {
	let fixture = Fixture::new("scope-watch");
	assert_eq!(fixture.after(|root| write(root, "fixtures/table.bin", "x")), None);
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
	assert_eq!(
		fixture.after(|root| write(root, "solo/src/lib.rs", "pub fn f() {}\n")),
		Some(vec!["solo".to_owned()])
	);
}

#[test]
fn a_target_belongs_to_the_package_cargo_built_it_for() {
	let fixture = Fixture::new("scope-owner");
	let manifest = std::fs::read_to_string(fixture.root.join("two/Cargo.toml")).unwrap();
	// `two` has a benchmark whose source lies in `solo`'s directory.
	write(
		&fixture.root,
		"two/Cargo.toml",
		&format!("{manifest}\n[[bench]]\nname = \"far\"\npath = \"../solo/benches/far.rs\"\nharness = false\n"),
	);
	write(&fixture.root, "solo/benches/far.rs", BENCH);
	git(&fixture.root, &["add", "-A"]);
	git(&fixture.root, &["commit", "-qm", "far"]);
	write(&fixture.root, "two/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.sim(&[]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("2 of 6 benchmark targets in 1 of 3 packages"), "{err}");
}

#[test]
fn a_file_only_a_build_script_reads_selects_its_package() {
	let fixture = Fixture::new("scope-script");
	write(&fixture.root, "tools/helper.rs", "pub fn f() {}\n");
	// A build script under a name of its own.
	let manifest = std::fs::read_to_string(fixture.root.join("one/Cargo.toml")).unwrap();
	write(
		&fixture.root,
		"one/Cargo.toml",
		&manifest.replace("edition = \"2024\"", "edition = \"2024\"\nbuild = \"configure.rs\""),
	);
	write(
		&fixture.root,
		"one/configure.rs",
		"#[path = \"../tools/helper.rs\"]\nmod helper;\nfn main() {\n\thelper::f();\n}\n",
	);
	git(&fixture.root, &["add", "-A"]);
	git(&fixture.root, &["commit", "-qm", "script"]);
	assert_eq!(
		fixture.after(|root| write(root, "tools/helper.rs", "pub fn f() { let _ = 1; }\n")),
		Some(vec!["one".to_owned()])
	);
}

#[test]
fn a_manifest_change_runs_the_whole_suite() {
	let fixture = Fixture::new("scope-manifest");
	assert_eq!(
		fixture.after(|root| {
			let manifest = std::fs::read_to_string(root.join("solo/Cargo.toml")).unwrap();
			write(root, "solo/Cargo.toml", &format!("{manifest}\n[features]\nx = []\n"));
		}),
		None
	);
}

#[test]
fn a_metrics_file_an_earlier_run_wrote_is_no_change_to_a_later_run() {
	let fixture = Fixture::new("scope-earlier-out");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	// The untracked file this run leaves, which no later run's `--out` names.
	let out = fixture
		.command("sim")
		.args(["--all", "--jobs", "1", "--out", "metrics.json"])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(fixture.root.join("metrics.json").exists());
	let out = fixture.sim(&[]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("; running solo"), "{err}");
}

#[test]
fn a_library_named_with_a_lib_prefix_does_not_widen_a_run() {
	let fixture = Fixture::new("scope-libname");
	// `--all-targets` builds each library's test executable, which has no extension.
	write(&fixture.root, "libcodec/src/lib.rs", "");
	write(
		&fixture.root,
		"libcodec/Cargo.toml",
		"[package]\nname = \"libcodec\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
	);
	let manifest = std::fs::read_to_string(fixture.root.join("Cargo.toml")).unwrap();
	write(
		&fixture.root,
		"Cargo.toml",
		&manifest.replace("\"solo\"]", "\"solo\", \"libcodec\"]"),
	);
	git(&fixture.root, &["add", "-A"]);
	git(&fixture.root, &["commit", "-qm", "libcodec"]);
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let out = fixture.sim(&["--", "--all-targets"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("; running solo"), "{err}");
}
