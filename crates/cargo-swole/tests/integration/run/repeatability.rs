//! Inputs that can move counts despite identical sources or executables.

use super::{allocs, common, exact, executable, git, member, scratch};
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::path::Path;

/// The six probes from docs/sim-compare-worktree.md. Both builds and both launches
/// must see the same checkout, even when only its last component matters.
#[test]
fn identical_sources_compare_exactly_even_when_paths_affect_the_work() {
	let dir = scratch("sim-path-probes");
	let repo = dir.join("probe");
	member(&repo, dir.name(), "paths", &[]);
	let manifest = repo.join("Cargo.toml");
	let package = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(
		manifest,
		package + "\n[workspace]\n[[bench]]\nname = 'derived'\nharness = false\n",
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	// The derived target contains no path literal. A cached probe-<hash> and a live
	// probe produce different vectors even when their absolute paths have equal length.
	std::fs::write(
		repo.join("build.rs"),
		r#"fn main() {
	let dir = std::env::current_dir().unwrap();
	println!("cargo:rustc-env=BAKED={}", dir.display());
	println!("cargo:rustc-env=IS_PROBE={}", dir.ends_with("probe"));
}
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/paths.rs"),
		r#"fn here() -> String { std::env::current_dir().unwrap().display().to_string() }
fn manifest() -> String { std::env::var("CARGO_MANIFEST_DIR").unwrap() }

#[swole::bench(setup = here)]
fn cwd(path: &str) -> String { path.to_owned() }
#[swole::bench(setup = manifest)]
fn runtime(path: &str) -> String { path.to_owned() }
#[swole::bench]
fn compile_manifest() -> String { env!("CARGO_MANIFEST_DIR").to_owned() }
#[swole::bench]
fn compile_out() -> String { env!("OUT_DIR").to_owned() }
#[swole::bench]
fn build_script() -> String { env!("BAKED").to_owned() }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/derived.rs"),
		r#"#[swole::bench]
fn derived() -> Vec<u8> { vec![0; if env!("IS_PROBE") == "true" { 8 } else { 64 }] }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "probe"]);
	let mut command = common::fixture();
	command
		.args(["sim", "HEAD", "--json"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", dir.join("cache"))
		.env_remove("GITHUB_STEP_SUMMARY");
	let out = common::non_timing(command);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	exact(std::str::from_utf8(&out.stdout).unwrap());
	let report: Value = serde_json::from_slice(&out.stdout).unwrap();
	let rows = report["benchmarks"].as_object().unwrap();
	assert_eq!(rows.len(), 6);
	for name in [
		"paths.rs::cwd",
		"paths.rs::runtime",
		"paths.rs::compile_manifest",
		"paths.rs::compile_out",
		"paths.rs::build_script",
		"derived.rs::derived",
	] {
		let row = &rows[&format!("benches/{name}")];
		assert_eq!(row["base"], row["head"], "{name}");
		assert_eq!(row["alloc_sites"]["base"], row["alloc_sites"]["head"], "{name}");
		assert!(row.get("base_env").is_none(), "{name}: {row}");
		let (heap, sampled) = allocs(&row["head"]);
		assert!(!sampled && heap[1] > 0, "{name}: {heap:?}");
	}
}

/// Check the contents before comparing complete JSON reports, so two missing profiles
/// or a missing event cannot pass as an exact match.
pub(super) fn check_argv(json: &str, dir: &Path) -> Value {
	exact(json);
	let report: Value = serde_json::from_str(json).unwrap();
	assert!(report["fingerprint"].is_string());
	let row = &report["benchmarks"]["a/benches/x.rs::argv"];
	assert!(row["env"].is_string());
	assert!(!row["functions"].as_array().unwrap().is_empty());
	assert!(!row["alloc_sites"]["head"].as_array().unwrap().is_empty());
	let head = &row["head"];
	for event in [
		"instructions",
		"data reads",
		"data writes",
		"I1 misses",
		"D1 read misses",
		"D1 write misses",
		"LL instruction misses",
		"LL read misses",
		"LL write misses",
		"conditional branches",
		"conditional mispredicts",
		"indirect branches",
		"indirect mispredicts",
	] {
		assert!(head[event]["value"].is_u64(), "{event}: {head}");
	}
	// The measured call clones argv[0] once. Only the file name survives the launch alias.
	let (heap, sampled) = allocs(head);
	let path = Path::new("/tmp/swole-0000000000000000").join(executable(dir).file_name().unwrap());
	assert!(!sampled && heap[4] > 0, "{heap:?}");
	assert_eq!(heap[1] as usize, path.as_os_str().len());
	report
}

/// Reuse the already built checkout. Use env to append the names in argument order,
/// since Command::env sorts them before exec.
pub(super) fn perturb(dir: &Path) {
	assert_ne!(
		std::fs::read_to_string("/proc/sys/kernel/randomize_va_space")
			.unwrap()
			.trim(),
		"0"
	);
	let simulate = |vars: &[&str], flags: i32| {
		let mut command = std::process::Command::new("env");
		common::clean_cargo_env(&mut command);
		command
			.env_remove("SIM_PAD")
			.env_remove("SIM_UNUSED")
			.env_remove("SIM_EXTRA")
			.env_remove("GITHUB_STEP_SUMMARY")
			.env("CARGO_NET_OFFLINE", "true")
			.current_dir(dir)
			.args(vars)
			.arg(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--json", "--filter", "argv"]);
		// SAFETY: only the forked child changes personality, using the Linux syscall before exec.
		unsafe {
			command.pre_exec(move || {
				if libc::personality(flags as libc::c_ulong) == -1 {
					return Err(std::io::Error::last_os_error());
				}
				Ok(())
			});
		}
		let out = common::non_timing(command);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		String::from_utf8(out.stdout).unwrap()
	};
	let (pad, unused) = ("SIM_PAD=x", "SIM_UNUSED=y");
	let baseline = simulate(&[pad, unused], 0);
	let report = check_argv(&baseline, dir);
	assert_eq!(
		simulate(&[pad, unused], libc::ADDR_NO_RANDOMIZE),
		baseline,
		"ASLR disabled"
	);
	let padded = format!("SIM_PAD={}", "x".repeat(16 * 1024));
	assert_eq!(simulate(&[&padded, unused], 0), baseline, "long value");
	assert_eq!(simulate(&[unused, pad], 0), baseline, "reordered");
	let extra = check_argv(&simulate(&[pad, unused, "SIM_EXTRA=z"], 0), dir);
	let name = "a/benches/x.rs::argv";
	assert_ne!(report["benchmarks"][name]["env"], extra["benchmarks"][name]["env"]);
}
