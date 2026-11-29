//! A Cargo workspace's benchmarks, written with swole's harness or CodSpeed's
//! compatibility crates.
//!
//! A harness target runs each benchmark once, printing `swole ran <name>` after it, or
//! with `SWOLE_BENCH` set to a name, that benchmark alone. With `SWOLE_LIST=1` it prints each
//! `swole ran <name>` without running any, so only CodSpeed's crates run to list.
//!
//! Built with `--cfg codspeed`, as `cargo codspeed build` builds them, a target of CodSpeed's
//! crates runs each benchmark once around CodSpeed's instrument hooks, printing
//! `Checked: <name>` where nothing measures it. With `CODSPEED_ISOLATED_BENCHMARK` set to a
//! name it runs that benchmark alone, and with `CODSPEED_PROCESS_ISOLATION=false` it runs every
//! benchmark in its own process rather than one child each.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::Job;

/// The cfg CodSpeed's compatibility crates take to run each benchmark once around its hooks.
const CFG: &str = "--cfg=codspeed";

/// The hidden argument that runs this executable as `cargo bench`'s runner, recording how
/// Cargo launches each benchmark target instead of running it.
pub const CAPTURE: &str = "__capture";

/// Where the capturing runner writes each launch, set on the `cargo bench` it runs under.
const CAPTURE_DIR: &str = "SWOLE_CAPTURE";

/// What a harness target prints after each benchmark it ran, before the benchmark's name.
const HARNESS_RAN: &str = "swole ran ";

/// The variable naming the one benchmark a harness target runs.
const HARNESS_ONLY: &str = "SWOLE_BENCH";

/// The variable that has a harness target time the benchmark `SWOLE_BENCH` names, which a launch
/// sets only to time.
pub const HARNESS_TIME: &str = "SWOLE_TIME";

/// The variable that has a harness target print its benchmarks' names without running any.
const HARNESS_LIST: &str = "SWOLE_LIST";

/// What a target of CodSpeed's crates prints for each benchmark it ran unmeasured.
const CODSPEED_CHECKED: &str = "Checked: ";

/// What a target of CodSpeed's crates prints first, before the crate's name and version.
const CODSPEED_HARNESS: &str = "Harness: codspeed-";

/// What a target of CodSpeed's crates prints for each benchmark it leaves out, such as one of
/// custom iterations.
const CODSPEED_SKIPPED: &str = "Skipping: ";

/// The variable naming the one benchmark a target of CodSpeed's crates runs.
const CODSPEED_ONLY: &str = "CODSPEED_ISOLATED_BENCHMARK";

/// What a benchmark target is written with, which says how to run one of its benchmarks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Harness {
	/// swole's `#[bench]` functions.
	Swole,
	/// CodSpeed's compatibility crates.
	CodSpeed,
}

impl Harness {
	/// The variable that names the one benchmark a target runs.
	fn only(self) -> &'static str {
		match self {
			Harness::Swole => HARNESS_ONLY,
			Harness::CodSpeed => CODSPEED_ONLY,
		}
	}
}

/// A benchmark target cargo built.
struct Target {
	name: String,
	executable: PathBuf,
	/// The target's root source file, as Cargo names it.
	src: PathBuf,
	/// The directory of the manifest of the package Cargo built it for, which its source file may lie outside.
	package: PathBuf,
}

/// How Cargo launches a benchmark target: its directory and its whole environment, with
/// `[env]`, `CARGO_MANIFEST_DIR`, and the library path Cargo sets. Its arguments are kept
/// only to check they are Cargo's own, which neither harness takes.
#[derive(Clone)]
struct Launch {
	args: Vec<String>,
	dir: PathBuf,
	env: BTreeMap<String, String>,
}

impl Launch {
	/// `executable` as Cargo launches it, counting rather than timing, whatever the environment
	/// says.
	fn command(&self, executable: &Path, root: &Path) -> Command {
		let mut command = Command::new(executable);
		command
			.current_dir(&self.dir)
			.envs(&self.env)
			.env_remove(HARNESS_TIME)
			.env_remove(HARNESS_LIST)
			.env_remove("SWOLE_PROFILE")
			.env("CODSPEED_CARGO_WORKSPACE_ROOT", root)
			// Only a native count sets them, on a job whose counters swole opened.
			.env_remove(crate::perf::COUNTERS)
			.env_remove(crate::perf::INHERIT)
			.env_remove(crate::perf::ITERATIONS);
		command
	}
}

/// Runs as `cargo bench`'s runner: records the target it is handed, as JSON in the directory
/// `CAPTURE_DIR` names, and exits without running it.
pub fn capture(args: &[String]) -> Result<(), String> {
	let (executable, args) = args
		.split_first()
		.ok_or("the capturing runner takes the target to launch")?;
	let out = std::env::var_os(CAPTURE_DIR).ok_or(format!("the capturing runner needs {CAPTURE_DIR}"))?;
	let dir = std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
	let mut env = serde_json::Map::new();
	for (key, value) in std::env::vars_os() {
		let (Some(key), Some(value)) = (key.to_str(), value.to_str()) else {
			return Err(format!("cargo set {} to a value not UTF-8", key.to_string_lossy()));
		};
		if key != CAPTURE_DIR {
			env.insert(key.to_owned(), value.into());
		}
	}
	let launch = serde_json::json!({
		"executable": executable,
		"args": args,
		"dir": dir.to_str().ok_or("the target's directory is not UTF-8")?,
		"env": env,
	});
	let path = Path::new(&out).join(format!("{}.json", std::process::id()));
	use std::io::Write;
	use std::os::unix::fs::OpenOptionsExt;
	std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(&path)
		.and_then(|mut file| file.write_all(launch.to_string().as_bytes()))
		.map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A private directory for the capturing runner's launches, removed when dropped.
struct Captures(PathBuf);

impl Captures {
	fn create() -> Result<Self, String> {
		use std::os::unix::fs::DirBuilderExt;
		let dir = std::env::temp_dir().join(format!("swole-launches-{}", std::process::id()));
		// A directory already there may be another user's, so it is never reused.
		std::fs::DirBuilder::new()
			.mode(0o700)
			.create(&dir)
			.map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
		Ok(Self(dir))
	}
}

impl Drop for Captures {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// The launches the capturing runner recorded in `dir`, by executable.
fn launches(dir: &Path) -> Result<BTreeMap<PathBuf, Launch>, String> {
	let mut launches = BTreeMap::new();
	for entry in std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))? {
		let path = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?.path();
		let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let value: Value = serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
		let field = |name: &str| {
			value[name]
				.as_str()
				.map(PathBuf::from)
				.ok_or(format!("{} has no {name}", path.display()))
		};
		let env = value["env"]
			.as_object()
			.ok_or(format!("{} has no env", path.display()))?
			.iter()
			.map(|(key, value)| {
				Ok((
					key.clone(),
					value
						.as_str()
						.ok_or(format!("{} has a value not a string", path.display()))?
						.to_owned(),
				))
			})
			.collect::<Result<_, String>>()?;
		let args = value["args"]
			.as_array()
			.ok_or(format!("{} has no args", path.display()))?
			.iter()
			.map(|arg| {
				arg.as_str()
					.map(str::to_owned)
					.ok_or(format!("{} has an arg not a string", path.display()))
			})
			.collect::<Result<_, String>>()?;
		launches.insert(
			field("executable")?,
			Launch {
				args,
				dir: field("dir")?,
				env,
			},
		);
	}
	Ok(launches)
}

/// How to build a workspace's benchmarks.
pub struct Build<'a> {
	/// What to pass `cargo bench`.
	pub args: &'a [String],
	/// Flags rustc takes after the profile's own, beside the cfg CodSpeed's crates take.
	pub rustflags: &'a [&'a str],
}

/// A benchmark target that lists benchmarks, and what it is written with.
struct Listed {
	target: Target,
	launch: Launch,
	harness: Harness,
	names: Vec<String>,
}

/// What one `cargo bench` build of a workspace's benchmark targets produced.
pub struct Built {
	root: PathBuf,
	targets: Vec<(Target, Launch)>,
	/// The dep-info and build script outputs of every unit this build compiled or reused.
	pub units: Units,
}

/// The files this build's units left that say what they read, by the paths Cargo reported.
#[derive(Default)]
pub struct Units {
	/// Each unit's dep-info, which lists every source file rustc read, with the directory of the
	/// manifest of the package the unit built.
	pub dep_info: Vec<(PathBuf, PathBuf)>,
	/// Each build script's output, which holds its `rerun-if-changed` lines.
	pub outputs: Vec<PathBuf>,
}

impl Units {
	/// Notes the unit a cargo `message` reports built, or the build script it reports run.
	fn read(&mut self, message: &Value) {
		match message["reason"].as_str() {
			Some("compiler-artifact") => {
				let kinds: Vec<&str> = message["target"]["kind"]
					.as_array()
					.into_iter()
					.flatten()
					.filter_map(Value::as_str)
					.collect();
				let manifest = message["manifest_path"].as_str().map(Path::new).and_then(Path::parent);
				let files = message["filenames"]
					.as_array()
					.into_iter()
					.flatten()
					.filter_map(Value::as_str);
				// Each name comes from the artifact's own file, whatever the target's kind or name.
				let dep_info = files.map(Path::new).find_map(|file| {
					let name = file.file_name()?.to_str()?;
					let (stem, extension) = match name.rsplit_once('.') {
						Some((stem, extension)) => (stem, Some(extension)),
						None => (name, None),
					};
					if kinds.contains(&"custom-build") {
						// A compiled build script's file is `build/<package>-<hash>/build-script-<stem>`,
						// beside `build_script_<stem>-<hash>.d`.
						let hash = file.parent()?.file_name()?.to_str()?.rsplit_once('-')?.1;
						return Some(file.with_file_name(format!("{}-{hash}.d", stem.replace('-', "_"))));
					}
					if file.parent()?.file_name()? != "deps" {
						return None;
					}
					// A library's file is `lib<name>-<hash>.rlib`, and its dep-info `<name>-<hash>.d`; an
					// executable has no extension and no prefix to strip, even when its crate is named `libcodec`.
					let stem = match extension {
						Some("rlib" | "rmeta" | "so" | "dylib" | "a") => stem.strip_prefix("lib").unwrap_or(stem),
						_ => name,
					};
					Some(file.with_file_name(format!("{stem}.d")))
				});
				if let Some(dep_info) = dep_info
					&& let Some(manifest) = manifest
				{
					self.dep_info.push((dep_info, manifest.to_owned()));
				}
			}
			Some("build-script-executed") => {
				if let Some(dir) = message["out_dir"].as_str().and_then(|out| Path::new(out).parent()) {
					self.outputs.push(dir.join("output"));
				}
			}
			_ => {}
		}
	}
}

impl Built {
	/// The root source file of each benchmark target this build produced, with the directory of the
	/// package it was built for.
	pub fn sources(&self) -> Vec<(&Path, &Path)> {
		self.targets
			.iter()
			.map(|(target, _)| (target.src.as_path(), target.package.as_path()))
			.collect()
	}
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says.
pub fn build_all(dir: &Path, how: &Build) -> Result<Built, String> {
	let root = codspeed_root(&workspace_root(dir, how.args)?)?;
	let (targets, units) = build(dir, how.args, how.rustflags)?;
	Ok(Built { root, targets, units })
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and lists the
/// benchmarks each has, with the workspace's root. A target that lists none, such as one whose
/// benchmarks are all compiled out on this host, is left out, and named on stderr: whoever
/// measures the jobs fails a run left with no benchmark.
fn discover(dir: &Path, how: &Build) -> Result<(PathBuf, Vec<Listed>), String> {
	list_built(build_all(dir, how)?, None)
}

/// Lists the benchmarks of the targets `built` holds, only those of `only`, by root source file,
/// when given.
fn list_built(built: Built, only: Option<&BTreeSet<PathBuf>>) -> Result<(PathBuf, Vec<Listed>), String> {
	let Built { root, mut targets, .. } = built;
	if let Some(only) = only {
		targets.retain(|(target, _)| only.contains(&target.src));
	}
	if targets.is_empty() {
		eprintln!("swole: cargo built no benchmark target");
		return Ok((root, Vec::new()));
	}
	// Every target lists its benchmarks at once: a harness target only evaluates their args,
	// and one of CodSpeed's crates runs each natively, far faster than under Valgrind.
	let listed = std::thread::scope(|scope| {
		let handles: Vec<_> = targets
			.iter()
			.map(|(target, launch)| scope.spawn(|| list(target, launch, &root)))
			.collect();
		handles
			.into_iter()
			.map(|h| h.join().expect("a listing thread panicked"))
			.collect::<Vec<_>>()
	});
	let mut seen = BTreeSet::new();
	let mut found = Vec::new();
	for ((target, launch), listed) in targets.into_iter().zip(listed) {
		let Some((harness, names)) = listed? else {
			eprintln!(
				"swole: benchmark target {} lists no benchmark through swole or CodSpeed's crates, so adds none",
				target.name
			);
			continue;
		};
		if names.is_empty() {
			// Only a CodSpeed target that skipped each benchmark lists none.
			eprintln!(
				"swole: benchmark target {} has only benchmarks CodSpeed's crates skip, such as iter_custom's, \
				 so adds none",
				target.name
			);
		}
		for name in &names {
			if !seen.insert(name.clone()) {
				return Err(format!("two benchmarks are named {name}"));
			}
		}
		found.push(Listed {
			target,
			launch,
			harness,
			names,
		});
	}
	Ok((root, found))
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and lists the
/// benchmarks each has as a job, one benchmark a process.
pub fn jobs(dir: &Path, how: &Build) -> Result<Vec<Job>, String> {
	jobs_of(build_all(dir, how)?, None)
}

/// The jobs of the benchmarks of the targets `built` holds, only those of `only`, by root source
/// file, when given.
pub fn jobs_of(built: Built, only: Option<&BTreeSet<PathBuf>>) -> Result<Vec<Job>, String> {
	let (root, listed) = list_built(built, only)?;
	let mut jobs = Vec::new();
	for Listed {
		target,
		launch,
		harness,
		names,
	} in listed
	{
		for name in names {
			let mut command = launch.command(&target.executable, &root);
			command.env(harness.only(), &name);
			jobs.push(Job {
				label: name.clone(),
				command,
				expect: Some(name),
				codspeed: harness == Harness::CodSpeed,
			});
		}
	}
	Ok(jobs)
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and names the
/// benchmarks they have, sorted, without running any but CodSpeed's crates'.
pub fn names(dir: &Path, how: &Build) -> Result<Vec<String>, String> {
	let (_, listed) = discover(dir, how)?;
	let mut names: Vec<String> = listed.into_iter().flat_map(|listed| listed.names).collect();
	names.sort();
	Ok(names)
}

/// The root of the workspace in `dir`, which CodSpeed's crates name each benchmark's file
/// relative to.
fn workspace_root(dir: &Path, args: &[String]) -> Result<PathBuf, String> {
	let out = workspace(
		dir,
		args,
		&["locate-project", "--workspace", "--message-format", "plain"],
	)?;
	let manifest = String::from_utf8(out).map_err(|_| "cargo located a manifest at a path not UTF-8")?;
	let manifest = Path::new(manifest.trim());
	Ok(manifest
		.parent()
		.ok_or("cargo located a manifest with no directory")?
		.to_owned())
}

/// The members of a workspace, as a build selects among them.
#[derive(Clone, Default)]
pub struct Members {
	/// Each member by name, with the names of its benchmark targets.
	pub benches: BTreeMap<String, BTreeSet<String>>,
	/// The members a build selects without `-p` or `--workspace`: the workspace's default
	/// members from its root, or else the package of the manifest the build finds.
	pub default: BTreeSet<String>,
	/// Each member by name, with the names its manifest calls its dependencies, which a
	/// `--features dependency/feature` may name.
	pub dependencies: BTreeMap<String, BTreeSet<String>>,
	/// Whether the workspace uses Cargo's resolver 1, which applies `--features` to the current
	/// package too.
	pub legacy: bool,
	/// Each member by name, with what a change under it can reach.
	pub packages: BTreeMap<String, Package>,
	/// The workspace's root directory.
	pub root: PathBuf,
}

/// A workspace member, as a change to a file selects benchmarks by it.
#[derive(Clone, Default)]
pub struct Package {
	/// Its directory.
	pub dir: PathBuf,
	/// The members it depends on, of any kind, by their names.
	pub uses: BTreeSet<String>,
	/// Its build script, when it has one.
	pub build_script: Option<PathBuf>,
	/// Whether it is a procedural macro, which runs in the build of every package using it.
	pub proc_macro: bool,
}

/// The members of the workspace the build `args` select from `dir`.
pub fn members(dir: &Path, args: &[String]) -> Result<Members, String> {
	let out = workspace(dir, args, &["metadata", "--format-version", "1", "--no-deps"])?;
	let metadata: Value =
		serde_json::from_slice(&out).map_err(|e| format!("cargo metadata printed something not JSON: {e}"))?;
	let packages = metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?;
	let out = workspace(dir, args, &["locate-project", "--message-format", "plain"])?;
	let located = String::from_utf8(out).map_err(|_| "cargo located a manifest at a path not UTF-8")?;
	let resolve = |path: &str| {
		Path::new(path)
			.canonicalize()
			.map_err(|e| format!("cannot resolve {path}: {e}"))
	};
	let located = resolve(located.trim())?;
	let root = resolve(
		metadata["workspace_root"]
			.as_str()
			.ok_or("cargo metadata named no workspace root")?,
	)?
	.join("Cargo.toml");
	// The package whose manifest is `manifest`, if any.
	let package = |manifest: &Path| -> Result<Option<&Value>, String> {
		for package in packages {
			if let Some(path) = package["manifest_path"].as_str()
				&& resolve(path)? == manifest
			{
				return Ok(Some(package));
			}
		}
		Ok(None)
	};
	let current = package(&located)?
		.and_then(|package| package["name"].as_str())
		.map(str::to_owned);
	let default = if located == root {
		let ids = metadata["workspace_default_members"]
			.as_array()
			.ok_or("cargo metadata listed no default members: it needs Cargo 1.71 or later")?;
		packages
			.iter()
			.filter(|package| ids.contains(&package["id"]))
			.filter_map(|package| package["name"].as_str().map(str::to_owned))
			.collect()
	} else {
		current.iter().cloned().collect()
	};
	// Cargo's metadata names no resolver, so it comes from the root manifest, else from the root
	// package's edition; a virtual workspace without one takes resolver 1.
	let manifest: toml::Table = std::fs::read_to_string(&root)
		.map_err(|e| format!("cannot read {}: {e}", root.display()))?
		.parse()
		.map_err(|e| format!("cannot parse {}: {e}", root.display()))?;
	let resolver = ["workspace", "package"]
		.into_iter()
		.find_map(|table| manifest.get(table)?.get("resolver")?.as_str());
	let legacy = match resolver {
		Some(resolver) => resolver == "1",
		None => package(&root)?.is_none_or(|package| matches!(package["edition"].as_str(), Some("2015" | "2018"))),
	};
	let (mut benches, mut dependencies) = (BTreeMap::new(), BTreeMap::new());
	let members: BTreeSet<&str> = packages.iter().filter_map(|package| package["name"].as_str()).collect();
	let mut described = BTreeMap::new();
	for package in packages {
		let name = package["name"]
			.as_str()
			.ok_or("cargo metadata listed a package without a name")?;
		let targets = package["targets"]
			.as_array()
			.ok_or(format!("cargo metadata listed package {name} without targets"))?
			.iter()
			.filter(|target| {
				target["kind"]
					.as_array()
					.is_some_and(|kinds| kinds.iter().any(|kind| kind == "bench"))
			})
			.map(|target| {
				target["name"]
					.as_str()
					.map(str::to_owned)
					.ok_or(format!("cargo metadata listed a target of {name} without a name"))
			})
			.collect::<Result<_, String>>()?;
		let named = package["dependencies"]
			.as_array()
			.ok_or(format!("cargo metadata listed package {name} without dependencies"))?
			.iter()
			.map(|dependency| {
				dependency["rename"]
					.as_str()
					.or(dependency["name"].as_str())
					.map(str::to_owned)
					.ok_or(format!("cargo metadata listed a dependency of {name} without a name"))
			})
			.collect::<Result<_, String>>()?;
		let kind = |wanted: &'static str| {
			package["targets"]
				.as_array()
				.into_iter()
				.flatten()
				.filter(move |target| {
					target["kind"]
						.as_array()
						.is_some_and(|kinds| kinds.iter().any(|kind| kind == wanted))
				})
		};
		let manifest = package["manifest_path"]
			.as_str()
			.ok_or(format!("cargo metadata listed package {name} without a manifest"))?;
		let dir = resolve(manifest)?
			.parent()
			.ok_or(format!("package {name}'s manifest has no directory"))?
			.to_owned();
		let build_script = match kind("custom-build")
			.next()
			.and_then(|target| target["src_path"].as_str())
		{
			Some(path) => Some(resolve(path)?),
			None => None,
		};
		let uses = package["dependencies"]
			.as_array()
			.into_iter()
			.flatten()
			.filter_map(|dependency| dependency["name"].as_str())
			.filter(|dependency| members.contains(dependency))
			.map(str::to_owned)
			.collect();
		described.insert(
			name.to_owned(),
			Package {
				dir,
				uses,
				build_script,
				proc_macro: kind("proc-macro").next().is_some(),
			},
		);
		benches.insert(name.to_owned(), targets);
		dependencies.insert(name.to_owned(), named);
	}
	Ok(Members {
		benches,
		default,
		dependencies,
		legacy,
		packages: described,
		root: resolve(
			metadata["workspace_root"]
				.as_str()
				.ok_or("cargo metadata named no workspace root")?,
		)?,
	})
}

/// The stdout of `cargo <command>` on the workspace the build `args` select from `dir`: their
/// manifest, and their configs, since a config may move the workspace.
fn workspace(dir: &Path, args: &[String], command: &[&str]) -> Result<Vec<u8>, String> {
	let mut cargo = Command::new("cargo");
	cargo.args(command);
	if let Some(manifest) = manifest_path(args) {
		cargo.args(["--manifest-path", manifest]);
	}
	let mut rest = args.iter();
	while let Some(arg) = rest.next() {
		if arg == "--" {
			break;
		}
		if arg == "--config" {
			cargo.arg(arg).args(rest.next());
		} else if arg.starts_with("--config=") {
			cargo.arg(arg);
		}
	}
	let out = cargo
		.current_dir(dir)
		.stderr(Stdio::inherit())
		.output()
		.map_err(|e| format!("cannot run cargo: {e}"))?;
	if !out.status.success() {
		return Err(format!("cargo {} failed ({})", command.join(" "), out.status));
	}
	Ok(out.stdout)
}

/// The workspace at `root` as CodSpeed's crates take it: relative to its Git repository, which
/// they name each benchmark's file from. Given relative, it resolves to no file from a job's
/// directory, so CodSpeed takes the name as it stands instead of resolving the checkout's path,
/// whose length moves what the heap holds and so the count after it. A package at the
/// repository's root still resolves, and so still moves with the path's length. Outside a
/// repository CodSpeed names each file by its absolute path, so the root stays absolute.
fn codspeed_root(root: &Path) -> Result<PathBuf, String> {
	let root = root
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", root.display()))?;
	// Where CodSpeed looks for the repository: the nearest directory up holding `.git`.
	Ok(match root.ancestors().find(|dir| dir.join(".git").exists()) {
		Some(repo) => root
			.strip_prefix(repo)
			.expect("an ancestor prefixes its descendant")
			.to_owned(),
		None => root,
	})
}

/// A setting [`configured`] looks for.
#[derive(Clone, Copy)]
enum Key {
	/// Rustflags, anywhere Cargo takes them.
	Rustflags,
	/// A runner, for any target: which targets a build is for follows Cargo's own precedence
	/// across every config source, so any is refused rather than that re-implemented.
	Runner,
}

/// Where Cargo's configuration sets `key`, if anywhere: its environment `env`, a `--config`
/// among `args`, or the config file it reads from `dir` up, or from Cargo's home, following
/// each file's `include`s.
fn configured(dir: &Path, args: &[String], env: &BTreeMap<String, String>, key: Key) -> Result<Option<String>, String> {
	for name in env.keys() {
		let found = match key {
			Key::Rustflags => {
				name == "CARGO_BUILD_RUSTFLAGS"
					|| ((name.starts_with("CARGO_TARGET_") || name.starts_with("CARGO_HOST_"))
						&& name.ends_with("_RUSTFLAGS"))
			}
			Key::Runner => name.starts_with("CARGO_TARGET_") && name.ends_with("_RUNNER"),
		};
		if found {
			return Ok(Some(format!("the environment's {name}")));
		}
	}
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			break;
		}
		let config = if arg == "--config" {
			args.next().map(String::as_str)
		} else {
			arg.strip_prefix("--config=")
		};
		let Some(config) = config else {
			continue;
		};
		// Cargo reads a relative path from its own directory, which is `dir`.
		let path = dir.join(config);
		let found = if path.is_file() {
			config_file(&path, key, &mut Vec::new())?
		} else {
			let table: toml::Table = config
				.parse()
				.map_err(|e| format!("cannot parse --config {config}: {e}"))?;
			config_table(&table, key, &dir, &format!("--config {config}"), &mut Vec::new())?
		};
		if found.is_some() {
			return Ok(found);
		}
	}
	let home = env
		.get("CARGO_HOME")
		.map(PathBuf::from)
		.or_else(|| env.get("HOME").map(|home| Path::new(home).join(".cargo")));
	let dirs = dir.ancestors().map(|dir| dir.join(".cargo")).chain(home);
	for cargo in dirs {
		// Where both are, Cargo reads `config` alone.
		let Some(path) = ["config", "config.toml"]
			.into_iter()
			.map(|name| cargo.join(name))
			.find(|path| path.is_file())
		else {
			continue;
		};
		if let Some(found) = config_file(&path, key, &mut Vec::new())? {
			return Ok(Some(found));
		}
	}
	Ok(None)
}

/// Where the config file at `path`, or one it includes, sets `key`, if anywhere.
/// `including` holds the files whose includes led here, so a cycle fails instead of recursing.
fn config_file(path: &Path, key: Key, including: &mut Vec<PathBuf>) -> Result<Option<String>, String> {
	let canonical = path
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
	if including.contains(&canonical) {
		return Err(format!("{} includes itself", path.display()));
	}
	let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
	let table: toml::Table = text
		.parse()
		.map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
	let base = path.parent().expect("a config file has a directory");
	including.push(canonical);
	let found = config_table(&table, key, base, &path.display().to_string(), including);
	including.pop();
	found
}

/// Where one config table, from `source`, sets `key`, if anywhere, reading the files it
/// includes relative to `base`.
fn config_table(
	table: &toml::Table,
	key: Key,
	base: &Path,
	source: &str,
	including: &mut Vec<PathBuf>,
) -> Result<Option<String>, String> {
	// `target.<triple or cfg>.<name>` for any target.
	let per = |name: &str, key: &str| {
		table
			.get(name)
			.and_then(toml::Value::as_table)
			.is_some_and(|tables| tables.values().any(|table| table.get(key).is_some()))
	};
	let found = match key {
		Key::Rustflags => {
			let build = table.get("build").and_then(|build| build.get("rustflags")).is_some();
			// `target.<triple>.rustflags`, and the unstable host config's `host.rustflags` and
			// `host.<triple>.rustflags`.
			let host = table.get("host").and_then(|host| host.get("rustflags")).is_some();
			build || host || per("target", "rustflags") || per("host", "rustflags")
		}
		Key::Runner => per("target", "runner"),
	};
	if found {
		return Ok(Some(source.to_owned()));
	}
	// `include` is a path, or an array of paths or of tables with a `path`.
	let includes = match table.get("include") {
		None => Vec::new(),
		Some(toml::Value::Array(items)) => items.iter().collect(),
		Some(item) => vec![item],
	};
	for item in includes {
		let path = match item {
			toml::Value::String(path) => path,
			toml::Value::Table(item) => item
				.get("path")
				.and_then(toml::Value::as_str)
				.ok_or_else(|| format!("{source} includes a table without a path"))?,
			_ => return Err(format!("{source} includes something not a path")),
		};
		let path = base.join(path);
		// An optional include may be absent; Cargo itself fails a required one.
		if path.is_file()
			&& let Some(found) = config_file(&path, key, including)?
		{
			return Ok(Some(found));
		}
	}
	Ok(None)
}

/// The manifest Cargo args select, when they name one.
pub fn manifest_path(args: &[String]) -> Option<&str> {
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			break;
		}
		if arg == "--manifest-path" {
			return args.next().map(String::as_str);
		}
		if let Some(path) = arg.strip_prefix("--manifest-path=") {
			return Some(path);
		}
	}
	None
}

/// Builds every benchmark target with CodSpeed's cfg, as `cargo codspeed build` does, and
/// returns each with how Cargo launches it: `cargo bench` runs each through this executable as
/// its runner, which records the launch rather than running it.
fn build(dir: &Path, args: &[String], rustflags: &[&str]) -> Result<(Vec<(Target, Launch)>, Units), String> {
	let exe = crate::perf::helper()?;
	let exe = exe.to_str().ok_or("swole's own path is not UTF-8")?;
	// A launch's environment holds whatever secrets the caller exported, so it goes to a
	// directory only this user can read, removed once read.
	let env: BTreeMap<String, String> = std::env::vars_os()
		.map(|(key, value)| (key.to_string_lossy().into_owned(), value.to_string_lossy().into_owned()))
		.collect();
	// Cargo would run a runner a config sets for the target instead of swole's, so any
	// is refused before anything builds or runs.
	if let Some(source) = configured(dir, args, &env, Key::Runner)? {
		return Err(format!(
			"{source} sets a runner, which could run the benchmarks in place of swole's own"
		));
	}
	let captures = Captures::create()?;
	let captures = captures.0.as_path();
	let runner = format!(
		"target.'cfg(all())'.runner=[{}, {}]",
		toml::Value::from(exe),
		toml::Value::from(CAPTURE)
	);
	let mut cargo = Command::new("cargo");
	cargo.args(["bench", "--message-format=json-render-diagnostics", "--config", &runner]);
	cargo.env(CAPTURE_DIR, captures);
	// Every benchmark target, unless the caller names some or already asks for every one, which
	// Cargo refuses twice.
	if !args
		.iter()
		.take_while(|arg| *arg != "--")
		.any(|arg| arg == "--bench" || arg == "--benches" || arg.starts_with("--bench="))
	{
		cargo.arg("--benches");
	}
	cargo.args(args).current_dir(dir).stdout(Stdio::piped());
	// Cargo takes one source of rustflags and ignores the rest, so the cfg joins the flags the
	// environment sets, or else is the only flags there are: a config that sets its own is
	// refused before anything builds, rather than one source silently replacing another.
	// Rustc takes the last of a codegen flag given twice, so these follow the profile's.
	let ours: Vec<&str> = std::iter::once(CFG).chain(rustflags.iter().copied()).collect();
	if let Ok(flags) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
		let ours = ours.join("\x1f");
		let flags = if flags.is_empty() {
			ours
		} else {
			format!("{flags}\x1f{ours}")
		};
		cargo.env("CARGO_ENCODED_RUSTFLAGS", flags);
	} else if let Ok(flags) = std::env::var("RUSTFLAGS") {
		cargo.env("RUSTFLAGS", format!("{flags} {}", ours.join(" ")));
	} else {
		if let Some(source) = configured(dir, args, &env, Key::Rustflags)? {
			return Err(format!(
				"{source} sets rustflags, which the cfg CodSpeed's crates take would replace or be replaced by: \
				 set RUSTFLAGS to the flags the build needs, and swole adds the cfg to them"
			));
		}
		cargo.env("CARGO_ENCODED_RUSTFLAGS", ours.join("\x1f"));
	}
	eprintln!("swole: building benchmarks in {}", dir.display());
	let mut child = cargo.spawn().map_err(|e| format!("cannot run cargo: {e}"))?;
	let stdout = child.stdout.take().expect("stdout is piped");
	let built = (|| {
		let mut targets = Vec::new();
		let mut units = Units::default();
		for line in BufReader::new(stdout).lines() {
			let line = line.map_err(|e| format!("cannot read cargo's output: {e}"))?;
			let message: Value =
				serde_json::from_str(&line).map_err(|e| format!("cargo printed a line not JSON ({e}): {line}"))?;
			units.read(&message);
			if let Some(target) = bench(&message)? {
				targets.push(target);
			}
		}
		Ok::<_, String>((targets, units))
	})();
	let (built, units) = match built {
		Ok(built) => built,
		Err(err) => {
			// Stop the build rather than leave it writing the target directory the next step uses.
			let _ = child.kill();
			let _ = child.wait();
			return Err(err);
		}
	};
	let status = child.wait().map_err(|e| format!("cannot wait for cargo: {e}"))?;
	if !status.success() {
		return Err(format!("cargo bench failed ({status})"));
	}
	let mut launches = launches(captures)?;
	// The fingerprint reads GLIBC_TUNABLES from swole's environment, so a Cargo `[env]`
	// that sets another would count under a label that does not describe it.
	let tunables = std::env::var("GLIBC_TUNABLES").ok();
	for launch in launches.values() {
		if launch.env.get("GLIBC_TUNABLES") != tunables.as_ref() {
			return Err(
				"a Cargo [env] sets GLIBC_TUNABLES, which the fingerprint would not see: set it in the environment instead"
					.to_owned(),
			);
		}
	}
	let targets: Result<Vec<_>, String> = built
		.into_iter()
		.map(|target| {
			let launch = launches.remove(&target.executable).ok_or(format!(
				"cargo launched benchmark target {} through a runner other than swole's: \
				 a config or the environment sets one",
				target.name
			))?;
			// Arguments after `cargo bench`'s `--` would choose what a harness runs, but neither
			// takes any beyond a filter, which `--benchmarks` stands in for. Cargo's
			// own `--bench`, and `--quiet` under `cargo -q`, are left out of every launch.
			if let Some(arg) = launch
				.args
				.iter()
				.find(|arg| !["--bench", "--quiet"].contains(&arg.as_str()))
			{
				return Err(format!(
					"cargo passed benchmark target {} {arg}: swole takes no arguments for the targets \
					 after cargo's --; name benchmarks with --benchmarks",
					target.name
				));
			}
			Ok((target, launch))
		})
		.collect();
	Ok((targets?, units))
}

/// The benchmark target a cargo message reports built, if it reports one.
fn bench(message: &Value) -> Result<Option<Target>, String> {
	if message["reason"] != "compiler-artifact" {
		return Ok(None);
	}
	let kinds = message["target"]["kind"]
		.as_array()
		.ok_or("cargo reported an artifact without a target kind")?;
	if !kinds.iter().any(|kind| kind == "bench") {
		return Ok(None);
	}
	let field = |value: &Value, what: &str| {
		value
			.as_str()
			.map(str::to_owned)
			.ok_or(format!("cargo reported a benchmark without {what}"))
	};
	let name = field(&message["target"]["name"], "a name")?;
	let executable = PathBuf::from(field(&message["executable"], "an executable")?);
	let src = PathBuf::from(field(&message["target"]["src_path"], "a source file")?);
	let manifest = PathBuf::from(field(&message["manifest_path"], "a manifest")?);
	let package = manifest.parent().map(Path::to_owned).unwrap_or_default();
	Ok(Some(Target {
		name,
		executable,
		src,
		package,
	}))
}

/// What `target` is written with and the benchmarks it runs, as it names them when nothing
/// measures it, or `None` when it ran none.
fn list(target: &Target, launch: &Launch, root: &Path) -> Result<Option<(Harness, Vec<String>)>, String> {
	let out = launch
		.command(&target.executable, root)
		.env("CODSPEED_PROCESS_ISOLATION", "false")
		// A harness target lists without running any benchmark; a target of CodSpeed's crates
		// ignores it, and runs each once, which its listing is.
		.env(HARNESS_LIST, "1")
		.env_remove(CODSPEED_ONLY)
		.env_remove(HARNESS_ONLY)
		.stdin(Stdio::null())
		.output()
		.map_err(|e| format!("cannot run benchmark target {}: {e}", target.name))?;
	if !out.status.success() {
		return Err(format!(
			"benchmark target {} failed listing its benchmarks ({}):\n{}{}",
			target.name,
			out.status,
			String::from_utf8_lossy(&out.stdout),
			String::from_utf8_lossy(&out.stderr)
		));
	}
	ran(&String::from_utf8_lossy(&out.stdout)).map_err(|err| format!("benchmark target {}: {err}", target.name))
}

/// What a target's output says it is written with, and the benchmarks it ran unmeasured, or
/// `None` when it ran none. A target of CodSpeed's crates that skipped every benchmark it has
/// runs none, but is still CodSpeed's.
fn ran(stdout: &str) -> Result<Option<(Harness, Vec<String>)>, String> {
	let names = |prefix: &str| -> Vec<String> {
		stdout
			.lines()
			.filter_map(|line| line.strip_prefix(prefix))
			.map(str::to_owned)
			.collect()
	};
	let (harness, codspeed) = (names(HARNESS_RAN), names(CODSPEED_CHECKED));
	// A benchmark's own `Skipping:` line is not CodSpeed's, which follows CodSpeed's header.
	let starts = |prefix: &str| stdout.lines().any(|line| line.starts_with(prefix));
	let is_codspeed = !codspeed.is_empty() || (starts(CODSPEED_HARNESS) && starts(CODSPEED_SKIPPED));
	match (harness.is_empty(), is_codspeed) {
		(true, false) => Ok(None),
		(false, false) => Ok(Some((Harness::Swole, harness))),
		(true, true) => Ok(Some((Harness::CodSpeed, codspeed))),
		(false, true) => Err("it ran benchmarks through both swole and CodSpeed's crates".to_owned()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lists_each_benchmark_a_target_ran() {
		let out = "Harness: codspeed-criterion-compat v6.0.0\nChecked: benches/a.rs::g::f[1]\nSkipping: benches/a.rs::c (CodSpeed doesn't support custom iterations)\nChecked: benches/a.rs::g::h\n";
		let (harness, names) = ran(out).unwrap().unwrap();
		assert_eq!(harness, Harness::CodSpeed);
		assert_eq!(names, ["benches/a.rs::g::f[1]", "benches/a.rs::g::h"]);
		let out = "a benchmark's own line\nswole ran benches/a.rs::f[1]\nswole ran benches/a.rs::m::g\nlast time swole ran this benchmark\n";
		let (harness, names) = ran(out).unwrap().unwrap();
		assert_eq!(harness, Harness::Swole);
		assert_eq!(names, ["benches/a.rs::f[1]", "benches/a.rs::m::g"]);
		assert_eq!(ran("Harness: codspeed-criterion-compat v6.0.0\n").unwrap(), None);
		let skipped = "Harness: codspeed-criterion-compat v6.0.0\nSkipping: benches/a.rs::c (CodSpeed doesn't support custom iterations)\n";
		assert_eq!(ran(skipped).unwrap(), Some((Harness::CodSpeed, Vec::new())));
		let own = "Skipping: a warm-up\nswole ran benches/a.rs::f\n";
		assert_eq!(
			ran(own).unwrap(),
			Some((Harness::Swole, vec!["benches/a.rs::f".to_owned()]))
		);
		let both = "swole ran benches/a.rs::f\nChecked: benches/a.rs::g\n";
		assert!(ran(both).unwrap_err().contains("both"));
	}

	#[test]
	fn names_the_workspace_from_its_repository() {
		let repo = std::env::temp_dir().join(format!("swole-root-{}", std::process::id()));
		std::fs::create_dir_all(repo.join(".git")).unwrap();
		std::fs::create_dir_all(repo.join("sub/ws")).unwrap();
		let found = (codspeed_root(&repo), codspeed_root(&repo.join("sub/ws")));
		std::fs::remove_dir_all(repo.join(".git")).unwrap();
		let outside = codspeed_root(&repo.join("sub/ws"));
		let canonical = repo.join("sub/ws").canonicalize().unwrap();
		// A temporary directory inside a checkout still has that checkout's repository above it.
		let expected = match canonical.ancestors().find(|dir| dir.join(".git").exists()) {
			Some(above) => canonical.strip_prefix(above).unwrap().to_owned(),
			None => canonical.clone(),
		};
		std::fs::remove_dir_all(&repo).unwrap();
		assert_eq!(found.0.unwrap(), Path::new(""));
		assert_eq!(found.1.unwrap(), Path::new("sub/ws"));
		assert_eq!(outside.unwrap(), expected);
	}

	#[test]
	fn finds_where_a_config_sets_rustflags_or_a_runner() {
		let scratch = Captures::create().unwrap();
		let root = &scratch.0;
		let inner = root.join("ws/crate");
		std::fs::create_dir_all(&inner).unwrap();
		std::fs::create_dir_all(root.join(".cargo")).unwrap();
		let config = root.join(".cargo/config.toml");
		// A Cargo home of its own, so this host's configuration never reaches the lookup.
		let home = root.join("home");
		std::fs::create_dir_all(&home).unwrap();
		let env = BTreeMap::from([("CARGO_HOME".to_owned(), home.to_str().unwrap().to_owned())]);
		let configured_rustflags = |dir: &Path, args: &[String]| configured(dir, args, &env, Key::Rustflags);
		for (text, sets) in [
			("[build]\nrustflags = \"--cfg=foo\"\n", true),
			("[build]\nrustflags = [\"--cfg=foo\"]\n", true),
			(
				"[target.x86_64-unknown-linux-gnu]\nrustflags = [\"-Ctarget-cpu=native\"]\n",
				true,
			),
			("[target.'cfg(unix)']\nrustflags = []\n", true),
			("[host]\nrustflags = []\n", true),
			("[host.x86_64-unknown-linux-gnu]\nrustflags = []\n", true),
			("[build]\njobs = 4\n", false),
		] {
			std::fs::write(&config, text).unwrap();
			// Found through the canonical path, as target/ may be a link.
			let config = config.canonicalize().unwrap();
			let found = configured_rustflags(&inner, &[]).unwrap();
			assert_eq!(found.as_deref(), sets.then_some(config.to_str().unwrap()), "{text}");
		}
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		std::fs::remove_file(&config).unwrap();
		let found = configured_rustflags(&inner, &args(&["--config", "build.rustflags=['-Cdebuginfo=2']"])).unwrap();
		assert_eq!(found.as_deref(), Some("--config build.rustflags=['-Cdebuginfo=2']"));

		// An include, in each of its forms, read relative to the including file.
		let flags = root.join(".cargo/flags.toml");
		std::fs::write(&flags, "[build]\nrustflags = [\"--cfg=foo\"]\n").unwrap();
		let flags = flags.canonicalize().unwrap();
		for text in [
			"include = \"flags.toml\"\n",
			"include = [\"absent.toml\", \"flags.toml\"]\n",
			"include = [{ path = \"flags.toml\", optional = true }]\n",
		] {
			std::fs::write(&config, text).unwrap();
			let found = configured_rustflags(&inner, &[]).unwrap();
			assert_eq!(found.as_deref(), Some(flags.to_str().unwrap()), "{text}");
		}
		std::fs::remove_file(&config).unwrap();

		// A relative --config file is the build directory's, not the runner's.
		std::fs::write(inner.join("extra.toml"), "include = \"../../.cargo/flags.toml\"\n").unwrap();
		let found = configured_rustflags(&inner, &args(&["--config", "extra.toml"])).unwrap();
		let found = Path::new(&found.unwrap()).canonicalize().unwrap();
		assert_eq!(found, flags);
		std::fs::remove_file(inner.join("extra.toml")).unwrap();
		std::fs::remove_file(&flags).unwrap();

		// Where both files are, Cargo reads `config` alone.
		let legacy = root.join(".cargo/config");
		std::fs::write(&legacy, "[build]\njobs = 4\n").unwrap();
		std::fs::write(&config, "[build]\nrustflags = []\n").unwrap();
		assert_eq!(configured_rustflags(&inner, &[]).unwrap(), None);
		std::fs::write(&legacy, "[build]\nrustflags = []\n").unwrap();
		let legacy = legacy.canonicalize().unwrap();
		let found = configured_rustflags(&inner, &[]).unwrap();
		assert_eq!(found.as_deref(), Some(legacy.to_str().unwrap()));
		std::fs::remove_file(&legacy).unwrap();
		std::fs::remove_file(&config).unwrap();

		// Cargo's home is read last.
		std::fs::write(home.join("config.toml"), "[build]\nrustflags = []\n").unwrap();
		let found = configured_rustflags(&inner, &[]).unwrap();
		assert!(found.unwrap().ends_with("home/config.toml"));
		std::fs::remove_file(home.join("config.toml")).unwrap();

		// The environment's keys.
		for key in [
			"CARGO_BUILD_RUSTFLAGS",
			"CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
		] {
			let env = BTreeMap::from([(key.to_owned(), String::new())]);
			let found = configured(&inner, &[], &env, Key::Rustflags).unwrap();
			assert_eq!(found, Some(format!("the environment's {key}")));
		}

		// A runner, for any target.
		let runner = |env: &BTreeMap<String, String>| configured(&inner, &[], env, Key::Runner).unwrap();
		for text in [
			"[target.x86_64-unknown-linux-gnu]\nrunner = \"wrap\"\n",
			"[target.wasm32-unknown-unknown]\nrunner = \"w\"\n",
			"[target.'cfg(unix)']\nrunner = [\"w\"]\n",
		] {
			std::fs::write(&config, text).unwrap();
			let config = config.canonicalize().unwrap();
			assert_eq!(runner(&env).as_deref(), Some(config.to_str().unwrap()), "{text}");
		}
		std::fs::write(&config, "[target.wasm32-unknown-unknown]\nlinker = \"l\"\n").unwrap();
		assert_eq!(runner(&env), None);
		let key = "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER";
		let found = runner(&BTreeMap::from([(key.to_owned(), "w".to_owned())]));
		assert_eq!(found, Some(format!("the environment's {key}")));
		std::fs::remove_file(&config).unwrap();

		// An include cycle is refused rather than followed forever.
		std::fs::write(&config, "include = \"config.toml\"\n").unwrap();
		let err = configured_rustflags(&inner, &[]).unwrap_err();
		assert!(err.ends_with("includes itself"), "{err}");
		std::fs::remove_file(&config).unwrap();
	}

	#[test]
	fn finds_the_manifest_the_build_args_select() {
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		assert_eq!(
			manifest_path(&args(&["-p", "a", "--manifest-path", "x/Cargo.toml"])),
			Some("x/Cargo.toml")
		);
		assert_eq!(
			manifest_path(&args(&["--manifest-path=y/Cargo.toml"])),
			Some("y/Cargo.toml")
		);
		assert_eq!(manifest_path(&args(&["--bench", "v"])), None);
	}

	#[test]
	fn reads_a_built_benchmark_target() {
		let message = serde_json::json!({
			"reason": "compiler-artifact",
			"manifest_path": "/w/rs/net/Cargo.toml",
			"target": {"name": "varint", "kind": ["bench"], "src_path": "/w/rs/net/benches/varint.rs"},
			"executable": "/w/target/release/deps/varint-0123",
		});
		let target = bench(&message).unwrap().unwrap();
		assert_eq!(target.name, "varint");
		assert_eq!(target.src, Path::new("/w/rs/net/benches/varint.rs"));
		assert_eq!(target.executable, Path::new("/w/target/release/deps/varint-0123"));
	}

	#[test]
	fn reads_the_dep_info_and_outputs_of_the_units_a_build_made() {
		let mut units = Units::default();
		for message in [
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/net/Cargo.toml", "target": {"kind": ["lib"]},
				"filenames": ["/t/release/deps/libnet-aa.rlib", "/t/release/deps/libnet-aa.rmeta"]}),
			// A crate named `libcodec`: its library keeps one `lib`, and its test executable, with
			// no extension, keeps its whole name.
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/codec/Cargo.toml", "target": {"kind": ["lib"]},
				"filenames": ["/t/release/deps/liblibcodec-ff.rlib"]}),
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/codec/Cargo.toml", "target": {"kind": ["lib"]},
				"filenames": ["/t/release/deps/libcodec-gg"], "executable": "/t/release/deps/libcodec-gg"}),
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/derive/Cargo.toml", "target": {"kind": ["proc-macro"]},
				"filenames": ["/t/release/deps/libderive-bb.so"]}),
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/net/Cargo.toml", "target": {"kind": ["bench"]},
				"filenames": ["/t/release/deps/varint-cc"], "executable": "/t/release/deps/varint-cc"}),
			serde_json::json!({"reason": "compiler-artifact", "manifest_path": "/w/net/Cargo.toml", "target": {"name": "build-script-configure", "kind": ["custom-build"]},
				"filenames": ["/t/release/build/net-ee/build-script-configure"]}),
			serde_json::json!({"reason": "build-script-executed", "out_dir": "/t/release/build/net-dd/out"}),
			serde_json::json!({"reason": "build-finished", "success": true}),
		] {
			units.read(&message);
		}
		assert_eq!(
			units.dep_info,
			[
				("/t/release/deps/net-aa.d", "/w/net"),
				("/t/release/deps/libcodec-ff.d", "/w/codec"),
				("/t/release/deps/libcodec-gg.d", "/w/codec"),
				("/t/release/deps/derive-bb.d", "/w/derive"),
				("/t/release/deps/varint-cc.d", "/w/net"),
				("/t/release/build/net-ee/build_script_configure-ee.d", "/w/net"),
			]
			.map(|(file, package)| (PathBuf::from(file), PathBuf::from(package)))
		);
		assert_eq!(units.outputs, [PathBuf::from("/t/release/build/net-dd/output")]);
	}

	#[test]
	fn skips_what_is_no_benchmark_target() {
		let lib = serde_json::json!({"reason": "compiler-artifact", "target": {"name": "net", "kind": ["lib"]}});
		assert!(bench(&lib).unwrap().is_none());
		let done = serde_json::json!({"reason": "build-finished", "success": true});
		assert!(bench(&done).unwrap().is_none());
	}

	#[test]
	fn tells_a_workspace_under_resolver_1() {
		let dir = std::env::temp_dir().join(format!("swole-resolver-{}", std::process::id()));
		let member = dir.join("a");
		std::fs::create_dir_all(member.join("src")).unwrap();
		std::fs::write(member.join("src/lib.rs"), "").unwrap();
		let legacy = |root: Option<&str>, package: &str| {
			match root {
				Some(root) => std::fs::write(dir.join("Cargo.toml"), root).unwrap(),
				None => {
					let _ = std::fs::remove_file(dir.join("Cargo.toml"));
				}
			}
			std::fs::write(member.join("Cargo.toml"), format!("[package]\nname = \"a\"\n{package}")).unwrap();
			members(&member, &[]).unwrap().legacy
		};
		let edition = "edition = \"2021\"\n";
		// A virtual workspace without a resolver takes 1, whatever its members' editions.
		assert!(legacy(Some("[workspace]\nmembers = [\"a\"]\n"), edition));
		assert!(!legacy(
			Some("[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n"),
			edition
		));
		// A package that is its own workspace takes its edition's resolver, unless it names one.
		assert!(legacy(None, "edition = \"2018\"\n"));
		assert!(!legacy(None, edition));
		assert!(legacy(None, "edition = \"2021\"\nresolver = \"1\"\n"));
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
