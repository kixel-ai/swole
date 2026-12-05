//! `swole bisect` end to end: a scratch repository of eight commits, the fifth doubling a
//! benchmark's loop, bisected under Valgrind and, where available, native perf counters.

// Valgrind, and the fingerprint, are x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::Path;
use std::process::{Command, Output};

mod common;
use common::scratch;

fn git(dir: &Path, args: &[&str]) -> String {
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
		.current_dir(dir)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A benchmark target allocating once a round.
fn target(rounds: u64) -> String {
	format!(
		"use swole::bench;\n\
		 #[inline(never)]\n\
		 fn allocate(value: u64) -> u64 {{\n\
		 \t*std::hint::black_box(Box::new(value))\n\
		 }}\n\
		 #[bench]\n\
		 fn spin() -> u64 {{\n\
		 \t(0..{rounds}u64).map(allocate).sum()\n\
		 }}\n\
		 fn main() {{ swole::main(); }}\n"
	)
}

fn bisect(repo: &Path, cache: &Path, args: &[&str]) -> Output {
	Command::new(env!("CARGO_BIN_EXE_swole"))
		.arg("bisect")
		.args(args)
		.current_dir(repo)
		// The worktree every step builds in, outside the scratch repository.
		.env("XDG_CACHE_HOME", cache)
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap()
}

fn loop_history(repo: &Path) {
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	let manifest = |version| {
		format!(
			"[package]\nname = \"loops\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"loops\"\nharness = false\n",
			harness.to_str().unwrap()
		)
	};
	std::fs::write(repo.join("Cargo.toml"), manifest("0.0.0")).unwrap();
	// The runner's own lock, so each step resolves the harness's dependencies offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(repo, &["init", "--quiet"]);
	// Commit 4 adds one round, so the culprit's predecessor differs from the good endpoint.
	// Commit 5 changes the loop enough to cross to the bad side.
	for n in 1..=8 {
		let (version, rounds) = match n {
			1..=3 => ("0.0.0", 1000),
			4 => ("0.0.1", 1001),
			_ => ("0.0.2", 2000),
		};
		// Give each executable version a distinct build path so all results can stay cached.
		std::fs::write(repo.join("Cargo.toml"), manifest(version)).unwrap();
		std::fs::write(repo.join("benches/loops.rs"), target(rounds)).unwrap();
		std::fs::write(repo.join("notes.txt"), format!("{n}\n")).unwrap();
		git(repo, &["add", "."]);
		git(repo, &["commit", "--quiet", "-m", &format!("commit {n}")]);
	}
}

#[test]
fn names_the_commit_that_doubled_a_loop() {
	let dir = scratch("bisect");
	let repo = dir.join("repo");
	loop_history(&repo);
	let culprit = git(&repo, &["rev-parse", "HEAD~3"]);
	assert_eq!(git(&repo, &["log", "-1", "--format=%s", &culprit]), "commit 5");
	let status = git(&repo, &["status", "--porcelain"]);

	let cache = dir.join("cache");
	let report_path = dir.join("reports/bisect.json");
	let out = bisect(
		&repo,
		&cache,
		&["HEAD~7", "HEAD", "--report", report_path.to_str().unwrap()],
	);
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	let out = String::from_utf8(out.stdout).unwrap();
	assert!(
		out.starts_with(&format!("first bad commit {culprit} commit 5\n")),
		"{out}"
	);
	// The two ends and the midpoints between them: 4, then 6, then 5.
	for n in 1..=8 {
		let probed = out.contains(&format!("| commit {n} |"));
		assert_eq!(probed, matches!(n, 1 | 4 | 5 | 6 | 8), "commit {n}: {out}");
	}
	assert!(out.contains("| commit 4 | ") && out.contains("| good |"), "{out}");
	let (table, functions) = out.split_once("Functions behind each change").unwrap();
	assert!(table.contains("| commit 8 |"), "{out}");
	let (functions, sites) = functions.split_once("Sites behind each allocation change").unwrap();
	assert!(functions.contains("`loops::allocate`"), "{out}");
	assert!(
		sites.contains("`loops::allocate` →") && sites.contains("| 1001 | 2000 | +999"),
		"{out}"
	);

	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report_path).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 1);
	assert_eq!(report["mode"], "bisect");
	assert_eq!(report["count_mode"], "sim");
	assert_eq!(report["culprit"], culprit);
	assert_eq!(report["predecessor"], git(&repo, &["rev-parse", "HEAD~4"]));
	assert_eq!(report["benchmark"], "benches/loops.rs::spin");
	let steps = report["steps"].as_array().unwrap();
	let subjects: Vec<_> = steps.iter().map(|step| step["subject"].as_str().unwrap()).collect();
	assert_eq!(subjects, ["commit 1", "commit 8", "commit 4", "commit 6", "commit 5"]);
	assert_eq!(steps[2]["verdict"], "good");
	assert_eq!(steps[4]["verdict"], "bad");
	let measure = report["measure"].as_str().unwrap();
	assert_eq!(
		steps[2]["reading"]["value"].as_f64(),
		report["base"][measure]["value"].as_f64()
	);
	assert_eq!(
		steps[4]["reading"]["value"].as_f64(),
		report["head"][measure]["value"].as_f64()
	);
	let attribution = &report["attribution"];
	assert!(
		attribution["functions"]["changes"]
			.as_array()
			.unwrap()
			.iter()
			.any(|row| {
				row["function"] == "loops::allocate" && row["head"].as_u64().unwrap() > row["base"].as_u64().unwrap()
			}),
		"{report}"
	);
	assert!(
		attribution["alloc_sites"]["changes"]
			.as_array()
			.unwrap()
			.iter()
			.any(|row| { row["function"] == "loops::allocate" && row["base"] == 1001 && row["head"] == 2000 }),
		"{report}"
	);
	// Three midpoints, each in the one worktree the compare machinery keeps.
	assert_eq!(stderr.matches("swole: counted ").count(), 5, "{stderr}");
	// The caller's working tree, index, and stash are as they were.
	assert_eq!(git(&repo, &["status", "--porcelain"]), status);
	assert_eq!(git(&repo, &["stash", "list"]), "");

	// A good commit that is not before the bad one has no commit to bisect.
	let out = bisect(&repo, &cache, &["HEAD", "HEAD~7"]);
	assert!(!out.status.success());
	assert!(
		String::from_utf8_lossy(&out.stderr).contains("there is no commit to bisect"),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	// A span without a regression names none.
	let out = bisect(&repo, &cache, &["HEAD~3", "HEAD", "--report", "failed.json"]);
	assert!(!out.status.success());
	assert!(!repo.join("failed.json").exists());
	assert!(
		String::from_utf8_lossy(&out.stderr).contains("nothing regressed"),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
}

#[test]
fn quick_confirms_both_commits_with_fresh_counts() {
	let dir = scratch("bisect-quick");
	let repo = dir.join("repo");
	loop_history(&repo);
	let cache = dir.join("cache");
	let report_path = dir.join("quick.json");
	let args = [
		"HEAD~7",
		"HEAD",
		"--mode",
		"quick",
		"--report",
		report_path.to_str().unwrap(),
	];
	let cold = bisect(&repo, &cache, &args);
	let stderr = String::from_utf8_lossy(&cold.stderr);
	if !cold.status.success() && stderr.contains("quick counts with perf counters, and") {
		return;
	}
	assert!(cold.status.success(), "{stderr}");

	let warm = bisect(&repo, &cache, &args);
	let stderr = String::from_utf8_lossy(&warm.stderr);
	assert!(warm.status.success(), "{stderr}");
	let culprit = git(&repo, &["rev-parse", "HEAD~3"]);
	let stdout = String::from_utf8(warm.stdout).unwrap();
	assert!(
		stdout.starts_with(&format!("first bad commit {culprit} commit 5\n")),
		"{stdout}"
	);
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report_path).unwrap()).unwrap();
	assert_eq!(report["count_mode"], "quick");
	assert_eq!(report["measure"], "instructions:u");
	assert_eq!(report["attribution"], serde_json::json!({}));
	let steps = report["steps"].as_array().unwrap();
	for (side, rev) in [("base", "predecessor"), ("head", "culprit")] {
		let step = steps.iter().find(|step| step["commit"] == report[rev]).unwrap();
		assert_eq!(step["reading"]["sampled"], true);
		for field in ["value", "lower", "upper"] {
			assert_eq!(
				step["reading"][field].as_f64(),
				report[side]["instructions:u"][field].as_f64(),
				"{side} {field}: {report}"
			);
		}
	}

	let measurements: Vec<_> = stderr.lines().filter(|line| line.starts_with("swole: [")).collect();
	assert_eq!(measurements.len(), 7, "{stderr}");
	// The endpoints and three midpoints reuse their results. Only confirmation launches jobs.
	for line in &measurements[..5] {
		assert!(line.starts_with("swole: [reused] "), "{stderr}");
	}
	for line in &measurements[5..] {
		assert!(line.starts_with("swole: [1/1] "), "{stderr}");
	}
}
