//! `swole inspect` end to end under the Valgrind on PATH: comparing hot code and diagnosing inputs.

// Valgrind, and the fingerprint, are x86_64 Linux's here.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::path::Path;
use std::process::Command;

mod common;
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
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.current_dir(dir.join("repo"))
		// The base's worktree, outside the scratch repository, and one target directory both
		// sides share, so the harness builds once.
		.env("XDG_CACHE_HOME", dir.join("cache"))
		.env("CARGO_TARGET_DIR", dir.join("target"))
		.env("CARGO_NET_OFFLINE", "true");
	command
}

fn workspace(repo: &Path) {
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
fn names_the_lines_instructions_and_code_a_change_moved() {
	let dir = scratch("inspect");
	let repo = dir.join("repo");
	workspace(&repo);
	std::fs::write(repo.join("benches/loops.rs"), target(false)).unwrap();
	commit_base(&repo);
	std::fs::write(repo.join("benches/loops.rs"), target(true)).unwrap();

	// A part of a name is enough when it names one benchmark.
	let alone = swole(&dir).args(["inspect", "sum"]).output().unwrap();
	let stderr = String::from_utf8_lossy(&alone.stderr);
	assert!(alone.status.success(), "{stderr}");
	let out = String::from_utf8(alone.stdout).unwrap();
	assert!(out.starts_with("benches/loops.rs::sum: "), "{out}");
	assert!(!out.contains("input-dependent"), "{out}");
	// The loop's line is the hottest in the repository's own source, with its text.
	assert!(out.contains("| benches/loops.rs:8 | `if *x % 7 == 3 { total"), "{out}");
	assert!(out.contains("| loops::sum |"), "{out}");
	assert!(out.contains("loops::sum ("), "{out}");

	let paired = swole(&dir)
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

	// A compare builds both sides where the other did, so each side's code size is read as it
	// ran: the branch grows what the base's `.text` held.
	let report = dir.join("report.json");
	let compared = swole(&dir)
		.args(["sim", "HEAD", "--report", report.to_str().unwrap()])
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
	let none = swole(&dir).args(["inspect", "nothing"]).output().unwrap();
	assert!(!none.status.success());
	assert!(String::from_utf8_lossy(&none.stderr).contains("has no benchmark nothing"));
}

#[test]
fn diagnoses_input_dependent_profiles_and_refuses_invalid_traces() {
	let dir = scratch("inspect-inputs");
	let repo = dir.join("repo");
	workspace(&repo);
	std::fs::create_dir(repo.join("benches/support")).unwrap();
	let source = include_str!("inspect/trace.rs.in");
	let target = repo.join("benches/loops.rs");
	std::fs::write(&target, source).unwrap();
	std::fs::write(
		repo.join("benches/support/callgrind.rs"),
		include_str!("common/callgrind.rs"),
	)
	.unwrap();
	commit_base(&repo);
	std::fs::write(&target, source.replace("INSPECT_VAR", "INSPECT_HEAD_VAR")).unwrap();
	let inspect = |mode: &str| {
		swole(&dir)
			.args(["inspect", "reads"])
			.env("INSPECT_TRACE", mode)
			.output()
			.unwrap()
	};

	let reads = swole(&dir)
		.args(["inspect", "reads", "HEAD"])
		.env("INSPECT_TRACE", "complete")
		.output()
		.unwrap();
	assert!(reads.status.success(), "{}", String::from_utf8_lossy(&reads.stderr));
	let out = String::from_utf8(reads.stdout).unwrap();
	let (banner, profile) = out.split_once("\nHottest functions").unwrap();
	let (base, head) = banner.split_once("Warning (working tree): ").unwrap();
	assert!(
		base.contains("Warning (base): these counts are input-dependent"),
		"{base}"
	);
	assert!(head.starts_with("these counts are input-dependent"), "{head}");
	for (side, variable) in [(base, "INSPECT_VAR"), (head, "INSPECT_HEAD_VAR")] {
		assert!(
			side.contains(&format!("read the environment variable {variable}")),
			"{side}"
		);
		assert!(side.contains("on /swole-inspect-fixture"), "{side}");
		assert!(!side.contains("INSPECT_TRACE"), "{side}");
	}
	assert!(!base.contains("INSPECT_HEAD_VAR"), "{base}");
	assert!(!head.contains("INSPECT_VAR"), "{head}");
	assert!(profile.contains("Whole executable `.text`:"), "{profile}");

	let no_window = inspect("missing-window");
	assert!(
		no_window.status.success(),
		"{}",
		String::from_utf8_lossy(&no_window.stderr)
	);
	let out = String::from_utf8(no_window.stdout).unwrap();
	let (banner, _) = out.split_once("\nHottest functions").unwrap();
	assert!(banner.contains("input-dependent"), "{banner}");
	assert!(banner.contains("never said which call it measured"), "{banner}");

	let unwatched = inspect("unwatched");
	assert!(
		unwatched.status.success(),
		"{}",
		String::from_utf8_lossy(&unwatched.stderr)
	);
	let out = String::from_utf8(unwatched.stdout).unwrap();
	assert!(out.contains("does not say whether another thread ran"), "{out}");
	assert!(!out.contains("input-dependent"), "{out}");

	for (mode, error) in [
		("corrupt", "holds a line swole cannot read"),
		("full", "its trace is partial"),
		("exit", "left no trace of what it read"),
	] {
		let invalid = inspect(mode);
		let stderr = String::from_utf8_lossy(&invalid.stderr);
		assert!(!invalid.status.success(), "{mode}: {stderr}");
		assert!(stderr.contains(error), "{mode}: {stderr}");
		assert!(invalid.stdout.is_empty(), "{mode} printed a profile");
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

#[test]
fn samples_a_stall_on_the_instruction_that_stalls() {
	let dir = scratch("inspect-native");
	let repo = dir.join("repo");
	workspace(&repo);
	std::fs::write(repo.join("benches/loops.rs"), DIVIDE).unwrap();
	// Its own repository, so its paths show from it even where the scratch directory is in swole's.
	commit_base(&repo);
	let native = swole(&dir).args(["inspect", "--native", "divide"]).output().unwrap();
	let stderr = String::from_utf8_lossy(&native.stderr);
	// An AMD host is refused until its IBS samples are weighted by latency.
	if Path::new("/sys/bus/event_source/devices/ibs_op").exists() {
		assert!(!native.status.success(), "{stderr}");
		assert!(stderr.contains("samples Intel's PEBS alone for now"), "{stderr}");
		return;
	}
	// So is a host with no precise sampling, or none a user may take, rather than sampled imprecisely.
	if !stderr.contains("swole: sampling with cycles:pp by PEBS") {
		assert!(!native.status.success(), "{stderr}");
		assert!(stderr.contains("swole: swole inspect --native samples "), "{stderr}");
		eprintln!("this host takes no precise samples, so none is inspected here: {stderr}");
		return;
	}
	assert!(native.status.success(), "{stderr}");
	let out = String::from_utf8(native.stdout).unwrap();
	assert!(out.starts_with("benches/loops.rs::divide: "), "{out}");
	assert!(out.contains("so they are one run's, not exact."), "{out}");
	let share = |line: &str| -> f64 {
		let cell = line.rsplit('|').nth(1).unwrap_or_else(|| panic!("{line}"));
		cell.trim().trim_end_matches('%').parse().unwrap()
	};
	// PEBS puts the stall's samples on the divide's line, and in the listing on a `div`.
	let line = out
		.lines()
		.find(|line| line.starts_with("| benches/loops.rs:8 | `x = x / d;` |"))
		.unwrap_or_else(|| panic!("{out}"));
	assert!(share(line) > 50.0, "{out}");
	let listing = out.split("\n```\n").nth(1).unwrap_or_else(|| panic!("{out}"));
	let hottest = listing
		.lines()
		.filter_map(|line| {
			let mut fields = line.split_whitespace();
			let share: f64 = fields.nth(1)?.strip_suffix('%')?.parse().ok()?;
			Some((share, line))
		})
		.max_by(|a, b| a.0.total_cmp(&b.0))
		.unwrap_or_else(|| panic!("{out}"));
	assert!(hottest.1.contains(" div "), "{listing}");
	// A base is a compare, which a native sample of one tree takes none of.
	let based = swole(&dir)
		.args(["inspect", "--native", "divide", "HEAD"])
		.output()
		.unwrap();
	assert!(!based.status.success());
	assert!(String::from_utf8_lossy(&based.stderr).contains("takes no <base> (HEAD)"));
}
