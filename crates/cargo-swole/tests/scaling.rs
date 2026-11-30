//! `swole sim` end to end on sweeps of numeric args: the complexity class each fits in a scratch
//! repository, then a `<base>` compare after a linear scan becomes a quadratic one, under the
//! Valgrind on PATH.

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

/// A benchmark target with a sweep of each class, `scan` being the one the compare changes: a
/// pass over the input, or with `nested`, a pass over it for each of its words. The data is
/// read from a `black_box`ed vector and mixed with a multiply, so the optimizer finds no closed
/// form for any loop.
fn target(nested: bool) -> String {
	let scan = if nested {
		"for x in data.iter() {\n\t\tfor y in data.iter() {\n\t\t\ttotal = total.wrapping_mul(31).wrapping_add(x ^ y);\n\t\t}\n\t}"
	} else {
		"for x in data.iter() {\n\t\ttotal = total.wrapping_mul(31).wrapping_add(*x);\n\t}"
	};
	format!(
		"use std::hint::black_box;\n\
		 use swole::bench;\n\
		 const SIZES: [usize; 4] = [16, 64, 256, 1024];\n\
		 fn words(n: usize) -> Vec<u32> {{\n\
		 \tlet mut state = 12345u32;\n\
		 \t(0..n).map(|_| {{ state = state.wrapping_mul(1664525).wrapping_add(1013904223); state >> 8 }}).collect()\n\
		 }}\n\
		 #[bench(args = SIZES, setup = words)]\n\
		 fn scan(data: &Vec<u32>) -> u32 {{\n\
		 \tlet data = black_box(data);\n\
		 \tlet mut total = 0u32;\n\
		 \t{scan}\n\
		 \ttotal\n\
		 }}\n\
		 #[bench(args = SIZES, setup = words)]\n\
		 fn peek(data: &Vec<u32>) -> u32 {{\n\
		 \tblack_box(data)[black_box(data.len() / 2)]\n\
		 }}\n\
		 #[bench(args = SIZES, setup = words)]\n\
		 fn sort(data: Vec<u32>) -> Vec<u32> {{\n\
		 \tlet mut data = black_box(data);\n\
		 \tdata.sort_unstable();\n\
		 \tdata\n\
		 }}\n\
		 fn main() {{ swole::main(); }}\n"
	)
}

fn sim(repo: &Path, cache: &Path, target_dir: &Path, args: &[&str]) -> Output {
	Command::new(env!("CARGO_BIN_EXE_swole"))
		.arg("sim")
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
fn fits_each_sweeps_class_and_flags_a_scan_that_turned_quadratic() {
	let dir = scratch("scaling");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"sweeps\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {:?} }}\n\n[[bench]]\nname = \"sweeps\"\nharness = false\n",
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
	std::fs::write(repo.join("benches/sweeps.rs"), target(false)).unwrap();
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
	let cache = dir.join("cache");
	let target_dir = dir.join("target");

	let alone = sim(&repo, &cache, &target_dir, &[]);
	let stderr = String::from_utf8_lossy(&alone.stderr);
	assert!(alone.status.success(), "{stderr}");
	let out = String::from_utf8(alone.stdout).unwrap();
	assert!(
		out.contains("| benches/sweeps.rs::scan | instructions | O(n) | 4 |"),
		"{out}"
	);
	assert!(
		out.contains("| benches/sweeps.rs::sort | instructions | O(n log n) | 4 |"),
		"{out}"
	);
	assert!(
		out.contains("| benches/sweeps.rs::peek | instructions | O(1) | 4 |"),
		"{out}"
	);

	std::fs::write(repo.join("benches/sweeps.rs"), target(true)).unwrap();
	let paired = sim(&repo, &cache, &target_dir, &["HEAD"]);
	let stderr = String::from_utf8_lossy(&paired.stderr);
	assert!(paired.status.success(), "{stderr}");
	let out = String::from_utf8(paired.stdout).unwrap();
	assert!(
		out.contains("| benches/sweeps.rs::scan | instructions | O(n) → O(n²) | regressed |"),
		"{out}"
	);
	assert!(
		out.contains("| benches/sweeps.rs::scan | estimated cycles | O(n) → O(n²) | regressed |"),
		"{out}"
	);
	assert!(
		out.contains("4 measures of 2 sweeps of numeric args held their complexity class."),
		"{out}"
	);
}
