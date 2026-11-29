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
					"[package]\nname = \"{package}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n{uses}{bench}"
				),
			);
			write(&root, &format!("{package}/src/lib.rs"), "");
			if package != "shared" {
				write(&root, &format!("{package}/benches/b.rs"), "fn main() {}\n");
			}
		}
		write(&root, "one/src/setup.rs", "pub fn fixture() {}\n");
		write(&root, "one/benches/only.rs", "fn main() {}\n");
		let bin = root.join("bin");
		write(
			&bin,
			"cargo",
			"#!/bin/sh\necho \"$1\" >> \"$SWOLE_RECORD.calls\"\nif [ \"$1\" = bench ]; then printf '%s\\n' \"$@\" > \"$SWOLE_RECORD\"; exit 1; fi\nexec \"$REAL_CARGO\" \"$@\"\n",
		);
		use std::os::unix::fs::PermissionsExt;
		std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
		git(&root, &["init", "-q", "--initial-branch=main"]);
		write(&root, ".gitignore", "bin\nrecord*\ntarget\n");
		git(&root, &["add", "."]);
		git(&root, &["commit", "-qm", "fixture"]);
		let record = root.join("record");
		Self { root, record }
	}

	/// Runs `swole sim --since HEAD`, and returns what it and the `cargo bench` it asked for said.
	fn sim(&self, args: &[&str]) -> (Output, Option<Vec<String>>) {
		let _ = std::fs::remove_file(&self.record);
		let _ = std::fs::remove_file(self.record.with_extension("calls"));
		let path = format!("{}:{}", self.root.join("bin").display(), std::env::var("PATH").unwrap());
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.arg("sim")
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

	/// The packages `cargo bench` was asked to build after `edit` changed the tree, or `None` for all of them.
	fn after(&self, edit: impl Fn(&Path)) -> Option<Vec<String>> {
		git(&self.root, &["reset", "-q", "--hard"]);
		git(&self.root, &["clean", "-qfd"]);
		edit(&self.root);
		let (out, asked) = self.sim(&["--since", "HEAD"]);
		let asked = asked.expect("sim asked for no build");
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(stderr.contains("swole: base: HEAD (--since), merge base "), "{stderr}");
		let packages: Vec<String> = asked
			.windows(2)
			.filter(|pair| pair[0] == "-p")
			.map(|pair| pair[1].clone())
			.collect();
		(!packages.is_empty()).then_some(packages)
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
	assert!(!asked.unwrap().contains(&"-p".to_owned()));
}

#[test]
fn all_builds_the_whole_workspace_and_names_the_scope() {
	let fixture = Fixture::new("scope-all");
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let (out, asked) = fixture.sim(&["--all"]);
	assert!(String::from_utf8_lossy(&out.stderr).contains("scope: the whole workspace (--all)"));
	assert!(!asked.unwrap().contains(&"-p".to_owned()));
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
	// `only` is `one`'s: an edit to `solo` leaves nothing that has it, so nothing builds.
	write(&fixture.root, "solo/src/lib.rs", "pub fn f() {}\n");
	let (out, asked) = fixture.sim(&["--since", "HEAD", "--", "--bench", "only"]);
	assert_eq!(asked, None);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// An edit to `one` builds it, and the target.
	write(&fixture.root, "one/src/lib.rs", "pub fn f() {}\n");
	let (_, asked) = fixture.sim(&["--since", "HEAD", "--", "--bench", "only"]);
	let asked = asked.unwrap().join(" ");
	assert!(asked.contains("-p one") && asked.ends_with("--bench only"), "{asked}");
}
