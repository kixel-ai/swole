//! `swole inspect` end to end: a scratch repository's loop, then the same loop with a branch added,
//! inspected against its base commit under the Valgrind on PATH.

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
	let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A benchmark target summing 4,096 words, and with `branch`, adding a data-dependent branch to
/// each iteration, which the optimizer cannot vectorize away.
fn target(branch: bool) -> String {
	let body = if branch {
		"if *x % 7 == 3 { total = total.wrapping_mul(*x); }\n\t\ttotal = total.wrapping_add(*x ^ 3);"
	} else {
		"total = total.wrapping_add(*x ^ 3);"
	};
	format!(
		"use std::hint::black_box;\n\
		 use swole::bench;\n\
		 #[bench]\n\
		 fn sum() -> u32 {{\n\
		 \tlet data = black_box((0..4096u32).collect::<Vec<_>>());\n\
		 \tlet mut total = 0u32;\n\
		 \tfor x in data.iter() {{\n\
		 \t\t{body}\n\
		 \t}}\n\
		 \ttotal\n\
		 }}\n\
		 fn main() {{ swole::main(); }}\n"
	)
}

fn inspect(repo: &Path, cache: &Path, target_dir: &Path, args: &[&str]) -> Output {
	Command::new(env!("CARGO_BIN_EXE_swole"))
		.arg("inspect")
		.args(args)
		.current_dir(repo)
		// The base's worktree, outside the scratch repository, and one target directory both
		// sides share, so the harness builds once.
		.env("XDG_CACHE_HOME", cache)
		.env("CARGO_TARGET_DIR", target_dir)
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap()
}

#[test]
fn names_the_lines_instructions_and_code_a_change_moved() {
	let dir = scratch("inspect");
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
	// The runner's own lock, so the scratch workspace resolves the harness's dependencies offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(repo.join("benches/loops.rs"), target(false)).unwrap();
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(
		&repo,
		&[
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--quiet",
			"-m",
			"base",
		],
	);
	std::fs::write(repo.join("benches/loops.rs"), target(true)).unwrap();

	let cache = dir.join("cache");
	let target_dir = dir.join("target");
	// A part of a name is enough when it names one benchmark.
	let alone = inspect(&repo, &cache, &target_dir, &["sum"]);
	let stderr = String::from_utf8_lossy(&alone.stderr);
	assert!(alone.status.success(), "{stderr}");
	let out = String::from_utf8(alone.stdout).unwrap();
	assert!(out.starts_with("benches/loops.rs::sum: "), "{out}");
	// The loop's line is the hottest in the repository's own source, with its text.
	assert!(out.contains("| benches/loops.rs:8 | `if *x % 7 == 3 { total"), "{out}");
	assert!(out.contains("| loops::sum |"), "{out}");
	assert!(out.contains("loops::sum ("), "{out}");

	let paired = inspect(&repo, &cache, &target_dir, &["benches/loops.rs::sum", "HEAD"]);
	let stderr = String::from_utf8_lossy(&paired.stderr);
	assert!(paired.status.success(), "{stderr}");
	let out = String::from_utf8(paired.stdout).unwrap();
	// The line the change added costs what it did not before.
	let line = out
		.lines()
		.find(|line| line.starts_with("| benches/loops.rs:8 |"))
		.unwrap_or_else(|| panic!("{out}"));
	assert!(line.contains("if *x % 7 == 3"), "{line}");
	assert!(line.contains(" → "), "{line}");
	// The function's code grew by the instructions the branch took.
	let row = out
		.lines()
		.find(|line| line.starts_with("| loops::sum |"))
		.unwrap_or_else(|| panic!("{out}"));
	let bytes: Vec<u64> = row
		.rsplit('|')
		.nth(1)
		.unwrap()
		.trim()
		.split(" → ")
		.map(|n| n.split(' ').next().unwrap().replace(',', "").parse().unwrap())
		.collect();
	let [was, now] = bytes[..] else { panic!("{row}") };
	assert!(now > was, "{row}");
	// And the diff names an instruction each side has alone.
	let diff = out.split("```diff").nth(1).unwrap_or_else(|| panic!("{out}"));
	assert!(diff.lines().any(|line| line.starts_with("+ ")), "{diff}");
	assert!(
		diff.lines().any(|line| line.contains("cycles, benches/loops.rs:8")),
		"{diff}"
	);

	// A compare builds both sides where the other did, so each side's code size is read as it
	// ran: the branch grows what the base's `.text` held.
	let report = dir.join("report.json");
	let compared = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "HEAD", "--report", report.to_str().unwrap()])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.env("CARGO_TARGET_DIR", &target_dir)
		.env("CARGO_NET_OFFLINE", "true")
		.output()
		.unwrap();
	assert!(
		compared.status.success(),
		"{}",
		String::from_utf8_lossy(&compared.stderr)
	);
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let text = &report["benchmarks"]["benches/loops.rs::sum"]["text_bytes"];
	let (base, head) = (text["base"].as_u64().unwrap(), text["head"].as_u64().unwrap());
	assert!(head > base, "{text}");

	// A benchmark that is none fails, and names what it could be.
	let none = inspect(&repo, &cache, &target_dir, &["nothing"]);
	assert!(!none.status.success());
	assert!(String::from_utf8_lossy(&none.stderr).contains("has no benchmark nothing"));
}
