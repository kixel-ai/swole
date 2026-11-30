//! `swole bisect` end to end: a scratch repository of eight commits, the fifth doubling a
//! benchmark's loop, bisected under the Valgrind on PATH.

// Valgrind, and the fingerprint, are x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
	let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	dir
}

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

/// A benchmark target spinning `rounds` times.
fn target(rounds: u64) -> String {
	format!(
		"use swole::bench;\n\
		 #[bench]\n\
		 fn spin() -> u64 {{\n\
		 \t(0..{rounds}u64).map(std::hint::black_box).sum()\n\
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

#[test]
fn names_the_commit_that_doubled_a_loop() {
	let dir = scratch("bisect");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"loops\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"loops\"\nharness = false\n",
			harness.to_str().unwrap()
		),
	)
	.unwrap();
	// The runner's own lock, so each step resolves the harness's dependencies offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(&repo, &["init", "--quiet"]);
	// Only the fifth commit changes what the benchmark runs; the others change a note, which
	// no build reads, so each step after the first compiles nothing.
	for n in 1..=8 {
		std::fs::write(repo.join("benches/loops.rs"), target(if n < 5 { 1000 } else { 2000 })).unwrap();
		std::fs::write(repo.join("notes.txt"), format!("{n}\n")).unwrap();
		git(&repo, &["add", "."]);
		git(&repo, &["commit", "--quiet", "-m", &format!("commit {n}")]);
	}
	let culprit = git(&repo, &["rev-parse", "HEAD~3"]);
	assert_eq!(git(&repo, &["log", "-1", "--format=%s", &culprit]), "commit 5");
	let status = git(&repo, &["status", "--porcelain"]);

	let cache = dir.join("cache");
	let out = bisect(&repo, &cache, &["HEAD~7", "HEAD"]);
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
	let out = bisect(&repo, &cache, &["HEAD~3", "HEAD"]);
	assert!(!out.status.success());
	assert!(
		String::from_utf8_lossy(&out.stderr).contains("nothing regressed"),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
}
