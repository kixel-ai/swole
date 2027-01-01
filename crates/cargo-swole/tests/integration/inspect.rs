//! `swole inspect` end to end under SwoleSim: comparing hot code and diagnosing inputs.

// SwoleSim, and the fingerprint, are x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common;
use common::scratch;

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

fn swole(dir: &Path) -> Command {
	let mut command = common::fixture();
	command
		.current_dir(dir.join("repo"))
		.env("XDG_CACHE_HOME", dir.join("cache"));
	command
}

/// Test explicit target paths and checkout behavior with unmodified Cargo settings.
fn isolated(dir: &Path) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	command
		.current_dir(dir.join("repo"))
		// The base's worktree and the working tree's build products stay outside the repository.
		.env("XDG_CACHE_HOME", dir.join("cache"))
		.env("CARGO_TARGET_DIR", dir.join("target"))
		.env("CARGO_NET_OFFLINE", "true");
	command
}

/// Give swole only its build and checkout tools, without objdump. Cargo and rustc still need
/// their own PATH to find the host linker and its helpers.
fn without_objdump(dir: &Path) -> impl Fn() -> Command + '_ {
	let bin = dir.join("bin");
	std::fs::create_dir(&bin).unwrap();
	for tool in ["cargo", "rustc", "git", "cp"] {
		common::script(
			&bin.join(tool),
			&format!("#!/bin/sh\nPATH=\"$CARGO_TARGET_DIR/bin:$FIXTURE_PATH\" exec {tool} \"$@\"\n"),
		);
	}
	move || {
		let mut command = swole(dir);
		command.env("PATH", &bin);
		command
	}
}

fn workspace(repo: &Path, package: &str) {
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"{package}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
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
}

fn commit_base(repo: &Path) {
	std::fs::write(repo.join(".gitignore"), "/target\n").unwrap();
	git(repo, &["init", "--quiet"]);
	git(repo, &["add", "."]);
	git(
		repo,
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
}

#[test]
fn linked_worktrees_share_one_compare_checkout_and_target() {
	let dir = scratch("compare-shared");
	let repo = dir.join("repo");
	workspace(&repo.join("rs"), "loops");
	std::fs::write(repo.join("rs/benches/loops.rs"), target(false)).unwrap();
	std::fs::create_dir(repo.join("other")).unwrap();
	std::fs::write(repo.join("other/input"), "data").unwrap();
	commit_base(&repo);
	let first = dir.join("first");
	let second = dir.join("second");
	for caller in [&first, &second] {
		git(&repo, &["worktree", "add", "--detach", caller.to_str().unwrap()]);
	}
	git(&first, &["sparse-checkout", "set", "--cone", "rs"]);

	let compare = |caller: &Path, args: &[&str], cargo: &[&str]| {
		let mut command = isolated(&dir);
		command
			.current_dir(caller.join("rs"))
			.env_remove("CARGO_TARGET_DIR")
			.env_remove("CARGO_BUILD_TARGET_DIR")
			.args(args)
			.args(["HEAD", "--", "--manifest-path"])
			.arg(caller.join("rs/Cargo.toml"))
			.args(cargo);
		let out = common::non_timing(command);
		assert!(
			out.status.success(),
			"{args:?}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
	};
	compare(&first, &["sim"], &[]);
	let cache = dir.join("cache/swole").canonicalize().unwrap();
	let cached = || {
		git(&repo, &["worktree", "list", "--porcelain", "-z"])
			.split('\0')
			.filter_map(|entry| entry.strip_prefix("worktree "))
			.map(PathBuf::from)
			.filter(|path| path.starts_with(&cache))
			.collect::<Vec<_>>()
	};
	let trees = cached();
	let [tree] = trees.as_slice() else { panic!("{trees:?}") };
	assert!(tree.file_name().unwrap().to_str().unwrap().starts_with("repo-"));
	// The first caller's sparse checkout cannot hide files from later callers.
	assert!(!first.join("other/input").exists());
	assert!(tree.join("other/input").is_file());
	let marker = tree.join("target/release/kept");
	std::fs::write(&marker, "warm").unwrap();
	// A caller can still isolate instruction builds with an explicit Cargo target.
	let target = dir.join("instructions");
	let custom = ["--target-dir", target.to_str().unwrap()];
	compare(&second, &["sim"], &custom);
	assert!(target.join("release").is_dir());
	compare(&second, &["inspect", "sum"], &custom);
	compare(&repo, &["bench"], &custom);
	assert_eq!(cached(), trees);
	assert!(marker.exists());
	// An explicit Cargo config can opt back into the nested workspace's own target.
	let nested = tree.join("rs/target/release");
	assert!(!nested.exists());
	compare(&second, &["sim"], &["--config", "build.target-dir='target'"]);
	assert!(nested.is_dir());
	// The same setting in the working tree only applies once sim checks out the snapshot.
	std::fs::rename(&nested, dir.join("previous-release")).unwrap();
	std::fs::create_dir_all(second.join("rs/.cargo")).unwrap();
	std::fs::write(second.join("rs/.cargo/config.toml"), "build.target-dir = 'target'\n").unwrap();
	compare(&second, &["sim"], &[]);
	assert!(nested.is_dir());

	// A compare started inside its own cache would force-checkout over the caller's changes.
	let source = tree.join("rs/benches/loops.rs");
	std::fs::write(&source, "unsaved").unwrap();
	let mut command = isolated(&dir);
	command.current_dir(tree).args(["bench", "HEAD"]);
	let out = common::non_timing(command);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("inside the cached worktree"),
		"{err}"
	);
	assert_eq!(std::fs::read_to_string(source).unwrap(), "unsaved");

	// Moving the cache and leaving a link behind must still protect the same edits.
	let moved = dir.join("moved");
	git(
		&repo,
		&["worktree", "move", tree.to_str().unwrap(), moved.to_str().unwrap()],
	);
	std::os::unix::fs::symlink(&moved, tree).unwrap();
	let mut command = isolated(&dir);
	command.current_dir(&moved).args(["bench", "HEAD"]);
	let out = common::non_timing(command);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("inside the cached worktree"),
		"{err}"
	);
	assert_eq!(
		std::fs::read_to_string(moved.join("rs/benches/loops.rs")).unwrap(),
		"unsaved"
	);
}

#[test]
fn linked_worktree_refuses_a_compare_cache_in_either_checkout() {
	let dir = scratch("compare-inside");
	let repo = dir.join("repo");
	std::fs::create_dir(&repo).unwrap();
	commit_base(&repo);
	let caller = dir.join("caller");
	git(&repo, &["worktree", "add", "--detach", caller.to_str().unwrap()]);
	for checkout in [&caller, &repo] {
		let out = isolated(&dir)
			.current_dir(&caller)
			.env("XDG_CACHE_HOME", checkout.join("cache"))
			.args(["sim", "HEAD"])
			.output()
			.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains("inside the repository"), "{err}");
	}
}

#[test]
fn names_the_lines_instructions_and_code_a_change_moved_without_objdump() {
	let dir = scratch("inspect");
	let repo = dir.join("repo");
	workspace(&repo, dir.name());
	std::fs::write(repo.join("benches/loops.rs"), target(false)).unwrap();
	commit_base(&repo);
	std::fs::write(repo.join("benches/loops.rs"), target(true)).unwrap();

	// A part of a name is enough when it names one benchmark.
	let inspect = without_objdump(&dir);
	let alone = inspect().args(["inspect", "sum"]).output().unwrap();
	let stderr = String::from_utf8_lossy(&alone.stderr);
	assert!(alone.status.success(), "{stderr}");
	let out = String::from_utf8(alone.stdout).unwrap();
	assert!(out.starts_with("benches/loops.rs::sum: "), "{out}");
	assert!(!out.contains("input-dependent"), "{out}");
	// The loop's line is the hottest in the repository's own source, with its text.
	assert!(out.contains("| benches/loops.rs:8 | `if *x % 7 == 3 { total"), "{out}");
	assert!(out.contains("| loops::sum |"), "{out}");
	assert!(out.contains("loops::sum ("), "{out}");

	let paired = inspect()
		.args(["inspect", "benches/loops.rs::sum", "HEAD"])
		.output()
		.unwrap();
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

	// Both profiles use the resolved name and the same code sizes as the Markdown diff.
	let profile = |args: &[&str]| {
		let out = swole(&dir).arg("inspect").args(args).output().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(
			out.status.success() && err.contains("profiling benches/loops.rs::sum"),
			"{err}"
		);
		let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
		assert_eq!(doc["schema_version"], 2);
		assert_eq!(doc["mode"], "sim");
		assert_eq!(doc["benchmark"], "benches/loops.rs::sum");
		assert!(doc["head"]["instructions"].as_u64().unwrap() > 0);
		assert_eq!(doc["head"]["threaded"], false);
		assert!(
			doc["lines"]
				.as_array()
				.unwrap()
				.iter()
				.any(|row| row["file"] == "benches/loops.rs"
					&& row["line"] == 8
					&& row["source"].as_str().unwrap().starts_with("if *x % 7 == 3"))
		);
		doc
	};
	let alone = profile(&["--json", "sum", "--", "--bench", "loops"]);
	assert_eq!(alone.get("base"), Some(&serde_json::Value::Null));
	let compared = profile(&["sum", "HEAD", "--json"]);
	assert_eq!(alone["head"], compared["head"]);
	let sum = |doc: &serde_json::Value, key: &str| {
		doc[key]
			.as_array()
			.unwrap()
			.iter()
			.find(|row| row["function"] == "loops::sum")
			.unwrap()
			.clone()
	};
	let function = sum(&compared, "functions");
	assert_eq!(function["status"], "paired");
	assert_eq!(function["base"]["code_bytes"], was);
	assert_eq!(function["head"]["code_bytes"], now);
	assert_eq!(function["delta"]["code_bytes"], now - was);
	let listing = sum(&alone, "disassembly");
	assert_eq!(listing["kind"], "listing");
	assert!(listing["entries"].as_array().unwrap().iter().any(|entry| {
		let insn = &entry["head"];
		insn["file"] == "benches/loops.rs"
			&& insn["line"] == 8
			&& insn["instructions"].as_u64().unwrap() > 0
			&& insn["address"].as_str().unwrap().starts_with("0x")
			&& !insn["text"].as_str().unwrap().is_empty()
	}));
	let diff = sum(&compared, "disassembly");
	assert_eq!(diff["kind"], "diff");
	assert!(
		diff["entries"]
			.as_array()
			.unwrap()
			.iter()
			.any(|entry| entry["base"].is_null() && entry["head"].is_object())
	);

	// A compare builds both sides where the other did, so each side's code size is read as it
	// ran: the branch grows what the base's `.text` held.
	let report = dir.join("report.json");
	let compared = swole(&dir)
		.args(["sim", "HEAD", "--json", "--report", report.to_str().unwrap()])
		.output()
		.unwrap();
	assert!(
		compared.status.success(),
		"{}",
		String::from_utf8_lossy(&compared.stderr)
	);
	assert_eq!(compared.stdout, std::fs::read(&report).unwrap());
	let report: serde_json::Value = serde_json::from_slice(&compared.stdout).unwrap();
	assert_eq!(report["schema_version"], 4);
	assert_eq!(report["base"], git(&repo, &["rev-parse", "HEAD"]));
	let text = &report["benchmarks"]["benches/loops.rs::sum"]["text_bytes"];
	let (base, head) = (text["base"].as_u64().unwrap(), text["head"].as_u64().unwrap());
	assert!(head > base, "{text}");

	// A benchmark that is none fails, and names what it could be.
	let none = swole(&dir).args(["inspect", "--json", "nothing"]).output().unwrap();
	assert!(!none.status.success());
	assert!(none.stdout.is_empty());
	assert!(String::from_utf8_lossy(&none.stderr).contains("has no benchmark nothing"));
}

#[test]
fn profiles_a_prepared_base_in_place() {
	let dir = scratch("inspect-prepared");
	let repo = dir.join("repo");
	let base = dir.join("prepared tree");
	workspace(&repo.join("rs"), "loops");
	workspace(&base.join("rs"), "loops");
	let manifest = repo.join("rs/Cargo.toml");
	let mut head = std::fs::read_to_string(&manifest).unwrap();
	head.push_str("\n[features]\nnew = []\n");
	std::fs::write(&manifest, head).unwrap();
	std::fs::write(repo.join("rs/benches/loops.rs"), target(true)).unwrap();
	commit_base(&repo);
	// The base has no Git checkout. Its build needs an input supplied outside the source tree.
	std::fs::write(
		base.join("rs/benches/loops.rs"),
		target(false).replace("4096u32", "include!(\"../../fetched.in\")"),
	)
	.unwrap();
	std::fs::write(base.join("fetched.in"), "1024u32").unwrap();
	let run = || {
		let mut cmd = isolated(&dir);
		cmd.args(["inspect", "sum", "-p", "loops", "--bench", "loops", "--features", "new"]);
		cmd
	};
	let out = run()
		.args(["--base-dir", "../prepared tree", "--manifest-path"])
		.arg(&manifest)
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.lines().any(|l| l == "swole: building ../prepared tree"), "{err}");
	assert!(err.contains("../prepared tree has no feature new"), "{err}");
	let text = String::from_utf8(out.stdout).unwrap();
	assert!(text.contains("Base: ../prepared tree → working tree"), "{text}");
	assert!(text.contains("```diff"), "{text}");
	assert!(base.join("target/release").is_dir());
	assert!(dir.join("target/release").is_dir());
	assert!(!base.join(".git").exists());
	assert_eq!(
		git(&repo, &["worktree", "list", "--porcelain"])
			.matches("worktree ")
			.count(),
		1
	);

	// With an explicit target too, only the head builds there.
	std::fs::rename(base.join("target"), dir.join("previous")).unwrap();
	let out = run()
		.args([
			"--base-dir=../prepared tree",
			"--json",
			"--manifest-path=rs/Cargo.toml",
			"--",
			"--target-dir",
			"../target",
		])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(doc["base_dir"], "../prepared tree");
	assert!(doc["base"]["instructions"].as_u64().unwrap() < doc["head"]["instructions"].as_u64().unwrap());
	assert!(
		doc["lines"]
			.as_array()
			.unwrap()
			.iter()
			.any(|row| row["file"] == "rs/benches/loops.rs"
				&& row["line"] == 8
				&& row["base"]["instructions"].as_u64().unwrap() > 0
				&& row["head"]["instructions"].as_u64().unwrap() > 0),
		"{doc}"
	);
	assert!(base.join("target/release").is_dir());
	assert_eq!(std::fs::read_to_string(base.join("fetched.in")).unwrap(), "1024u32");

	// Even when the user's target is the base's target, never replace the head executable.
	let out = run()
		.args(["--base-dir=../prepared tree", "--manifest-path=rs/Cargo.toml"])
		.env("CARGO_TARGET_DIR", base.join("target"))
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("choose a separate --target-dir"),
		"{err}"
	);
	assert!(out.stdout.is_empty());
}

#[test]
fn rejects_invalid_prepared_bases_before_building() {
	let dir = scratch("inspect-invalid-base");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("empty")).unwrap();
	std::fs::write(repo.join("Cargo.toml"), "invalid").unwrap();
	for (args, expected) in [
		(&["--base-dir", "missing"][..], "cannot read --base-dir missing"),
		(&["--base-dir=Cargo.toml"], "cannot read --base-dir Cargo.toml"),
		(&["--base-dir=empty"], "cannot resolve --base-dir manifest"),
		(
			&["--base-dir=empty", "--manifest-path=../Cargo.toml"],
			"outside --base-dir",
		),
		(&["HEAD", "--base-dir=missing"], "cannot combine --base-dir with <base>"),
		(
			&["--native", "--base-dir", "missing"],
			"cannot combine --base-dir with <base> or --native",
		),
	] {
		let out = isolated(&dir).args(["inspect", "sum"]).args(args).output().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && out.stdout.is_empty(), "{args:?}: {err}");
		assert!(err.contains(expected) && !err.contains("building"), "{args:?}: {err}");
	}
}

#[test]
fn swolesim_costs_each_line_and_instruction_the_same_each_run() {
	let dir = scratch("inspect-swolesim");
	let repo = dir.join("repo");
	workspace(&repo, dir.name());
	std::fs::write(repo.join("benches/loops.rs"), target(true)).unwrap();
	commit_base(&repo);
	let inspect = || {
		let out = swole(&dir).args(["inspect", "sum"]).output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		String::from_utf8(out.stdout).unwrap()
	};
	let (swolesim, again) = (inspect(), inspect());
	assert!(swolesim.contains("simulated by one run under SwoleSim"), "{swolesim}");
	assert!(!swolesim.contains("swole::__private"), "{swolesim}");
	// The benchmark's own lines, by instructions.
	let lines = |out: &str| -> Vec<(String, String)> {
		out.lines()
			.filter(|line| line.starts_with("| benches/loops.rs:"))
			.map(|line| {
				let cells: Vec<&str> = line.split(" | ").collect();
				(
					cells[0].to_owned(),
					cells.last().unwrap().trim_end_matches(" |").to_owned(),
				)
			})
			.collect()
	};
	assert!(!lines(&swolesim).is_empty(), "{swolesim}");
	assert_eq!(lines(&swolesim), lines(&again));
	// And the function's listing executes each instruction as often.
	let listing = |out: &str| -> Vec<String> {
		let body = out.split("loops::sum (").nth(1).unwrap_or_else(|| panic!("{out}"));
		body.split("```")
			.nth(1)
			.unwrap()
			.lines()
			.filter_map(|line| {
				let cells: Vec<&str> = line.split_whitespace().collect();
				(cells.len() > 2 && u64::from_str_radix(cells[0], 16).is_ok())
					.then(|| format!("{} {}", cells[0], cells[1]))
			})
			.collect()
	};
	assert!(!listing(&swolesim).is_empty(), "{swolesim}");
	assert_eq!(listing(&swolesim), listing(&again));
}

#[test]
fn fails_on_a_read_of_the_host_inside_the_measured_call() {
	let dir = scratch("inspect-inputs");
	let repo = dir.join("repo");
	workspace(&repo, dir.name());
	let source = include_str!("inspect/trace.rs.in");
	let target = repo.join("benches/loops.rs");
	std::fs::write(&target, source).unwrap();
	commit_base(&repo);
	std::fs::write(&target, source.replace("INSPECT_VAR", "INSPECT_HEAD_VAR")).unwrap();
	// SwoleSim fails a count whose measured call reads the host, as `sim` does, naming the read.
	// Comparing with the base fails on whichever side profiles first.
	for args in [&["inspect", "reads"][..], &["inspect", "reads", "HEAD"]] {
		let out = swole(&dir).args(args).output().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{args:?}: {err}");
		assert!(
			err.contains("its measured call read the environment variable INSPECT_HEAD_VAR")
				|| args.len() == 3 && err.contains("its measured call read the environment variable INSPECT_VAR"),
			"{args:?}: {err}"
		);
		assert!(out.stdout.is_empty(), "{args:?} printed a profile");
	}
}

#[test]
fn inspects_just_the_call_with_a_borrowed_step() {
	let dir = scratch("inspect-each");
	let repo = dir.join("repo");
	workspace(&repo, dir.name());
	std::fs::write(repo.join("benches/loops.rs"), include_str!("inspect/each.rs.in")).unwrap();
	commit_base(&repo);
	for args in [
		&["inspect", "body"][..],
		&["inspect", "moved"],
		&["inspect", "--native", "body"],
	] {
		let result = swole(&dir).args(args).output().unwrap();
		let err = String::from_utf8_lossy(&result.stderr);
		if !result.status.success()
			&& args.contains(&"--native")
			&& err.contains("swole: swole inspect --native samples ")
		{
			eprintln!("this host takes no precise samples: {err}");
			continue;
		}
		assert!(result.status.success(), "{err}");
		let out = String::from_utf8(result.stdout).unwrap();
		assert!(out.contains(&format!("| loops::{} |", args.last().unwrap())), "{out}");
		assert!(!out.contains("| loops::outside |"), "{out}");
		if args.contains(&"--native") {
			assert!(out.contains("Its clock brackets each call alone"), "{out}");
		}
	}
}

/// A benchmark target whose loop stalls on a dependent 64-bit divide among dependent adds.
const DIVIDE: &str = "use std::hint::black_box;\n\
                      use swole::bench;\n\
                      #[bench]\n\
                      fn divide() -> u64 {\n\
                      \tlet d = black_box(7u64);\n\
                      \tlet mut x = black_box(u64::MAX);\n\
                      \tfor _ in 0..10_000 {\n\
                      \t\tx = x / d;\n\
                      \t\tx = x.wrapping_add(1).wrapping_add(2).wrapping_add(3) | (1 << 63);\n\
                      \t}\n\
                      \tx\n\
                      }\n\
                      fn main() { swole::main(); }\n";

/// A pointer chase through a 128 MiB cycle in an order no prefetcher follows, each load missing to
/// DRAM: built in setup, and carried on from where the last call left off, so no call revisits
/// what the last one cached.
const CHASE: &str = "use swole::bench;\n\
                     struct Chain { next: Vec<usize>, at: usize }\n\
                     fn chain() -> Chain {\n\
                     \tlet mut next: Vec<usize> = (0..1 << 24).collect();\n\
                     \tlet mut x = 0x9e37_79b9_7f4a_7c15u64;\n\
                     \tfor i in (1..next.len()).rev() {\n\
                     \t\tx ^= x << 13; x ^= x >> 7; x ^= x << 17;\n\
                     \t\tnext.swap(i, (x % i as u64) as usize);\n\
                     \t}\n\
                     \tChain { next, at: 0 }\n\
                     }\n\
                     #[bench(setup = chain)]\n\
                     fn chase(chain: &mut Chain) -> usize {\n\
                     \tlet mut at = chain.at;\n\
                     \tfor _ in 0..1_000 {\n\
                     \t\tat = chain.next[at];\n\
                     \t}\n\
                     \tchain.at = at;\n\
                     \tat\n\
                     }\n\
                     fn main() { swole::main(); }\n";

#[test]
fn samples_a_stall_on_the_instruction_that_stalls() {
	let dir = scratch("inspect-native");
	let repo = dir.join("repo");
	workspace(&repo, dir.name());
	// IBS weighs each sample by its op's latency, which a DRAM miss shows best; PEBS lands a
	// divide's samples on it.
	let ibs = Path::new("/sys/bus/event_source/devices/ibs_op").exists();
	let (bench, source) = if ibs { ("chase", CHASE) } else { ("divide", DIVIDE) };
	std::fs::write(repo.join("benches/loops.rs"), source).unwrap();
	// Its own repository, so its paths show from it even where the scratch directory is in swole's.
	commit_base(&repo);
	let inspect = without_objdump(&dir);
	let native = inspect().args(["inspect", "--native", bench]).output().unwrap();
	let stderr = String::from_utf8_lossy(&native.stderr);
	// A host with no precise sampling, or none a user may take, is refused rather than sampled imprecisely.
	if !stderr.contains("swole: sampling with cycles:pp by ") {
		assert!(!native.status.success(), "{stderr}");
		assert!(stderr.contains("swole: swole inspect --native samples "), "{stderr}");
		eprintln!("this host takes no precise samples, so none is inspected here: {stderr}");
		return;
	}
	assert!(native.status.success(), "{stderr}");
	let out = String::from_utf8(native.stdout).unwrap();
	assert!(out.starts_with(&format!("benches/loops.rs::{bench}: ")), "{out}");
	assert!(out.contains("so they are one run's, not exact."), "{out}");
	let share = |line: &str| -> f64 {
		let cell = line.rsplit('|').nth(1).unwrap_or_else(|| panic!("{line}"));
		cell.trim().trim_end_matches('%').parse().unwrap()
	};
	let listing = out.split("\n```\n").nth(1).unwrap_or_else(|| panic!("{out}"));
	// Each listed instruction's share and text.
	let listed: Vec<(f64, &str)> = listing
		.lines()
		.filter_map(|line| {
			let mut fields = line.split_whitespace();
			let share: f64 = fields.nth(1)?.strip_suffix('%')?.parse().ok()?;
			Some((share, line))
		})
		.collect();
	if ibs {
		assert!(
			out.contains(", each weighted by its op's tag-to-complete latency, "),
			"{out}"
		);
		assert!(out.contains("Each share is of the sampled ops' latency"), "{out}");
		let function = out
			.lines()
			.find(|line| line.starts_with("| loops::chase | loops |"))
			.unwrap_or_else(|| panic!("{out}"));
		assert!(share(function) > 50.0, "{out}");
		// The loads that miss to DRAM wait longest, though the bounds check that reads each one's
		// result waits about as long, so it takes a share of their latency.
		let loads: f64 = listed
			.iter()
			.filter(|(_, line)| line.contains(" mov ") && line.contains(",8),"))
			.map(|(share, _)| share)
			.sum();
		assert!(loads > 25.0, "{listing}");
	} else {
		// PEBS puts the stall's samples on the divide's line, and in the listing on a `div`.
		let line = out
			.lines()
			.find(|line| line.starts_with("| benches/loops.rs:8 | `x = x / d;` |"))
			.unwrap_or_else(|| panic!("{out}"));
		assert!(share(line) > 50.0, "{out}");
		let hottest = listed
			.iter()
			.max_by(|a, b| a.0.total_cmp(&b.0))
			.unwrap_or_else(|| panic!("{out}"));
		assert!(hottest.1.contains(" div "), "{listing}");
	}
	// A base is a compare, which a native sample of one tree takes none of.
	let based = swole(&dir)
		.args(["inspect", "--native", "divide", "HEAD"])
		.output()
		.unwrap();
	assert!(!based.status.success());
	assert!(String::from_utf8_lossy(&based.stderr).contains("takes no <base> (HEAD)"));
}
