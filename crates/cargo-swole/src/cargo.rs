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
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::fingerprint::HostFlags;
use crate::{Job, inputs};

/// The cfg CodSpeed's compatibility crates take to run each benchmark once around its hooks.
const CFG: &str = "--cfg=codspeed";

/// The hidden argument that runs this executable as `cargo bench`'s runner, recording how
/// Cargo launches each benchmark target instead of running it.
pub const CAPTURE: &str = "__capture";

/// Where the capturing runner writes each launch, set on the `cargo bench` it runs under.
pub(crate) const CAPTURE_DIR: &str = "SWOLE_CAPTURE";

/// What a harness target prints after each benchmark it ran, before the benchmark's name.
const HARNESS_RAN: &str = "swole ran ";

/// The variable naming the one benchmark a harness target runs.
const HARNESS_ONLY: &str = "SWOLE_BENCH";

/// The variable that has a harness target time the benchmark `SWOLE_BENCH` names, which a launch
/// sets only to time.
pub const HARNESS_TIME: &str = "SWOLE_TIME";

/// The variable that has a harness target print its benchmarks' names without running any.
const HARNESS_LIST: &str = "SWOLE_LIST";

/// The variable passing a harness target the runner's crate version, which it refuses to run
/// under unless it is its own.
const HARNESS_VERSION: &str = "SWOLE_VERSION";

/// What a harness target's listing prints before the crate version it was built with.
const HARNESS_LISTED_VERSION: &str = "swole version ";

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
pub(crate) struct Target {
	pub(crate) name: String,
	pub(crate) executable: PathBuf,
}

/// How Cargo launches a benchmark target: its directory and its whole environment, with
/// `[env]`, `CARGO_MANIFEST_DIR`, and the library path Cargo sets. Its arguments are kept
/// only to check they are Cargo's own, which neither harness takes.
#[derive(Clone)]
pub(crate) struct Launch {
	pub(crate) args: Vec<String>,
	pub(crate) dir: PathBuf,
	pub(crate) env: BTreeMap<String, String>,
	/// The target triple the runner was configured for, when the build named it.
	#[cfg(unix)]
	pub(crate) target: Option<String>,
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
			.env(HARNESS_VERSION, env!("CARGO_PKG_VERSION"))
			// Only a native count sets them, on a job whose counters swole opened.
			.env_remove(crate::perf::COUNTERS)
			.env_remove(crate::perf::INHERIT)
			.env_remove(crate::perf::ITERATIONS)
			// Only a `sim` count sets it, on a process it pinned.
			.env_remove(crate::ONE_CPU);
		command
	}
}

/// Verifies that the benchmark uses the tunables named by swole's fingerprint.
pub(crate) fn check_tunables(actual: Option<&str>, inherited: Option<&str>) -> Result<(), String> {
	if actual != inherited {
		return Err(
			"a Cargo [env] sets GLIBC_TUNABLES, which the fingerprint would not see: set it in the environment instead"
				.to_owned(),
		);
	}
	Ok(())
}

/// Runs as `cargo bench`'s or `cargo test`'s runner: records the target it is handed, as JSON in
/// the directory `CAPTURE_DIR` names, and exits without running it. A leading `--target <triple>`
/// names the triple the runner was configured for.
pub fn capture(args: &[String]) -> Result<(), String> {
	let (target, args) = match args {
		[flag, triple, rest @ ..] if flag == "--target" => (Some(triple.as_str()), rest),
		_ => (None, args),
	};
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
		"target": target,
	});
	let path = Path::new(&out).join(format!("{}.json", std::process::id()));
	use std::io::Write;
	let mut options = std::fs::OpenOptions::new();
	#[cfg(unix)]
	std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
	options
		.write(true)
		.create_new(true)
		.open(&path)
		.and_then(|mut file| file.write_all(launch.to_string().as_bytes()))
		.map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A private directory, for the capturing runner's launches or a probe's crate, removed when
/// dropped.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
	pub(crate) fn create() -> Result<Self, String> {
		#[cfg(unix)]
		let parent = std::env::temp_dir();
		#[cfg(windows)]
		let parent = crate::windows::capture_parent()?;
		Self::in_dir(&parent)
	}

	/// Creates scratch that only SYSTEM and Administrators may open, under a directory only they may
	/// replace entries of, as an elevated process's files must be, out of an unelevated run's reach.
	#[cfg(windows)]
	pub(crate) fn administrators() -> Result<Self, String> {
		Self::made(
			&crate::windows::system_temp()?,
			crate::windows::administrators_directory,
		)
	}

	/// Creates scratch under the given parent.
	pub(crate) fn in_dir(parent: &Path) -> Result<Self, String> {
		#[cfg(unix)]
		let create = |dir: &Path| std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(dir);
		#[cfg(windows)]
		let create = crate::windows::private_directory;
		Self::made(parent, create)
	}

	/// Creates scratch under `parent` with `create`.
	fn made(parent: &Path, create: impl Fn(&Path) -> std::io::Result<()>) -> Result<Self, String> {
		static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
		// A directory already there may be another user's, or one a killed run left to a process
		// whose ID this one now has, so it is never reused, and the next name is tried instead.
		let mut last = PathBuf::new();
		for _ in 0..64 {
			let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
			let dir = parent.join(format!("swole-scratch-{}-{n}", std::process::id()));
			match create(&dir) {
				Ok(()) => return Ok(Self(dir)),
				Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = dir,
				Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
			}
		}
		Err(format!(
			"cannot create a scratch directory: 64 names, up to {}, already exist",
			last.display()
		))
	}
}

impl Drop for Scratch {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// The launches the capturing runner recorded in `dir`, by executable.
pub(crate) fn launches(dir: &Path) -> Result<BTreeMap<PathBuf, Launch>, String> {
	let mut launches = BTreeMap::new();
	for entry in std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))? {
		let path = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?.path();
		// Each launch is a JSON file; `swole test` also links swole itself here.
		if path.extension().is_none_or(|extension| extension != "json") {
			continue;
		}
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
				#[cfg(unix)]
				target: value["target"].as_str().map(str::to_owned),
			},
		);
	}
	Ok(launches)
}

/// Where the workspace's path is recorded as, whichever checkout built it, so a binary's bytes
/// and debuginfo do not move with the path. It is the name mbx's own remap of the workspace root
/// gives it, which comes after ours where a host turns that on, so a host with it and one without
/// build the same bytes.
pub(crate) const WORKSPACE: &str = "${workspace}";

/// The rustc flags every benchmark of every mode builds with after the environment's, so one
/// build serves them all: the cfg CodSpeed's crates take, and the symbols and debuginfo a profile
/// names inlined functions by (`line-tables-only` drops the function entries that hold an inlined
/// frame's name), which leave the code it times as it is, kept whatever its Cargo profile strips
/// and the environment sets. As flags rather than the profile's settings, they leave what Cargo
/// tells build scripts of the profile, such as `DEBUG`, as it is.
const FLAGS: &[&str] = &[CFG, "-Cdebuginfo=limited", "-Cstrip=none"];

/// The flags that record the workspace at `root` as [`WORKSPACE`] in everything rustc writes, so
/// binaries built from two checkout paths are the same bytes: one for the path Cargo names it by
/// and one for its canonical path, where they differ. Paths outside the workspace, such as a
/// registry's under Cargo's home, and what a build script bakes in with `env!`, stay as they are.
pub(crate) fn remap(root: &Path) -> Result<Vec<String>, String> {
	let canonical = root
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", root.display()))?;
	let mut flags = Vec::new();
	for path in [root, canonical.as_path()] {
		let path = path.to_str().ok_or("the workspace's path is not UTF-8")?;
		let flag = format!("--remap-path-prefix={path}={WORKSPACE}");
		if !flags.contains(&flag) {
			flags.push(flag);
		}
	}
	Ok(flags)
}

/// `path` as the filesystem resolves it: its longest existing ancestor canonicalized, with the
/// components past it as they are.
#[cfg(unix)]
pub(crate) fn resolve(path: &Path) -> PathBuf {
	let mut rest = Vec::new();
	let mut existing = path;
	loop {
		if let Ok(canonical) = existing.canonicalize() {
			return rest.iter().rev().fold(canonical, |path, part| path.join(part));
		}
		match (existing.parent(), existing.file_name()) {
			(Some(parent), Some(name)) => {
				rest.push(name.to_owned());
				existing = parent;
			}
			_ => return path.to_owned(),
		}
	}
}

/// The Nix linker flag variables (`NIX_LDFLAGS` and its per-target `NIX_LDFLAGS_*`) whose
/// `-rpath` into the workspace at `root` names no directory, with that rpath dropped. A Nix
/// shell's setup links every binary with its own `$out/lib`, which lies in the checkout the shell
/// was entered from and holds nothing, so binaries would move with the checkout's path for
/// nothing. An rpath that exists stays, and the test cache's checkout scan refuses its binaries.
#[cfg(unix)]
pub(crate) fn unused_rpaths(env: &BTreeMap<String, String>, root: &Path) -> Result<BTreeMap<String, String>, String> {
	let canonical = root
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", root.display()))?;
	// The rpath may reach the workspace through a link, such as a target directory's.
	let unused = |dir: &str| {
		let dir = Path::new(dir);
		(dir.starts_with(root) || dir.starts_with(&canonical) || resolve(dir).starts_with(&canonical)) && !dir.exists()
	};
	let mut changed = BTreeMap::new();
	for (name, value) in env {
		if name != "NIX_LDFLAGS" && !name.starts_with("NIX_LDFLAGS_") {
			continue;
		}
		let mut kept = Vec::new();
		let mut words = value.split_whitespace();
		while let Some(word) = words.next() {
			match word.strip_prefix("-rpath") {
				Some("") => match words.next() {
					Some(dir) if unused(dir) => {}
					Some(dir) => kept.extend([word, dir]),
					None => kept.push(word),
				},
				Some(rest) if rest.strip_prefix('=').is_some_and(unused) => {}
				_ => kept.push(word),
			}
		}
		let kept = kept.join(" ");
		if kept.split_whitespace().ne(value.split_whitespace()) {
			changed.insert(name.clone(), kept);
		}
	}
	Ok(changed)
}

/// Gives `launch` back each linker variable `set` changed for the build, where the launch still
/// holds the value the build got, at its value in `restore`: what the launch would have held
/// without the change.
#[cfg(unix)]
fn unlink(launch: &mut BTreeMap<String, String>, restore: &BTreeMap<String, String>, set: &BTreeMap<String, String>) {
	for (name, value) in set {
		if launch.get(name) != Some(value) {
			continue;
		}
		match restore.get(name) {
			Some(value) => launch.insert(name.clone(), value.clone()),
			None => launch.remove(name),
		};
	}
}

/// The rustflags a build gives Cargo, around those the environment sets.
pub(crate) struct Flags {
	/// Flags before the environment's, which they give way to: rustc takes the last remap that
	/// matches a path, so a remap here is only a default the caller's own overrides.
	pub fallback: Vec<String>,
	/// Flags after the environment's, which they override: rustc takes the last of a codegen flag
	/// given twice.
	pub last: Vec<String>,
}

impl Flags {
	/// The flags in the order rustc reads them, around the environment's `env`.
	fn around(&self, env: Vec<String>) -> Vec<String> {
		[self.fallback.clone(), env, self.last.clone()].concat()
	}
}

/// Gives `cargo` the rustflags `flags` around those the build otherwise gets: Cargo takes one
/// source of rustflags and ignores the rest, so they join the first that sets any, in Cargo's own
/// order (the environment's `CARGO_ENCODED_RUSTFLAGS`, then its `RUSTFLAGS`, then what Cargo's
/// configuration gives the build's target, which Cargo itself says, through [`probe`]), or else
/// are the only flags there are.
///
/// Every flag goes in `CARGO_ENCODED_RUSTFLAGS`, which splits on `\x1f` instead of spaces, since
/// a path with a space would otherwise split a remap in two.
///
/// Returns the flags the host gave the build (the ones that are not `flags`), which can move a
/// count and so enter its fingerprint, with what `rustc` resolves them to.
pub(crate) fn rustflags(
	cargo: &mut Command,
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
	flags: &Flags,
) -> Result<HostFlags, String> {
	rustflags_with_probe(cargo, dir, args, env, flags, None)
}

fn rustflags_with_probe(
	cargo: &mut Command,
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
	flags: &Flags,
	mut probed: Option<Vec<Probed>>,
) -> Result<HostFlags, String> {
	let existing: Vec<String> = if let Some(existing) = env.get("CARGO_ENCODED_RUSTFLAGS") {
		existing
			.split('\x1f')
			.filter(|flag| !flag.is_empty())
			.map(str::to_owned)
			.collect()
	} else if let Some(existing) = env.get("RUSTFLAGS") {
		// As Cargo splits it: on spaces only, so a tab or newline inside a flag stays in it.
		existing
			.split(' ')
			.map(str::trim)
			.filter(|flag| !flag.is_empty())
			.map(str::to_owned)
			.collect()
	} else if sets_rustflags(dir, args, env)? {
		let found = match probed.take() {
			Some(probed) => probed,
			None => probe(dir, args, env)?,
		};
		let flags = one_set(&found)?;
		probed = Some(found);
		flags
	} else {
		Vec::new()
	};
	// rustc reads more flags from an `@file`, which the fingerprint cannot see.
	if let Some(flag) = existing.iter().find(|flag| flag.starts_with('@')) {
		return Err(format!(
			"the rustflags hold {flag}, a response file whose flags swole cannot fingerprint: give them directly"
		));
	}
	cargo.env("CARGO_ENCODED_RUSTFLAGS", flags.around(existing.clone()).join("\x1f"));
	let resolved = if names_cpu_or_features(&existing) {
		let probed = match probed {
			Some(probed) => probed,
			None => probe(dir, args, env)?,
		};
		resolved(&probed, &existing, dir, env)?
	} else {
		Vec::new()
	};
	Ok(HostFlags {
		flags: without_workspace_remaps(&existing, &flags.fallback),
		resolved,
	})
}

/// Adds `flags` to the rustflags every target of a `cargo test` of `args` in `dir` builds with,
/// joining whichever source Cargo takes them from without collapsing them into one set, as
/// [`rustflags`] does for a fingerprint: the environment's, then the configuration's, through a
/// `--config` Cargo merges or joins with the configured keys rather than one that shadows them.
///
/// Returns the `CARGO_ENCODED_RUSTFLAGS` it set, which Cargo also hands each test it launches,
/// where the caller's own belongs.
#[cfg(unix)]
pub(crate) fn add_rustflags(
	cargo: &mut Command,
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
	flags: &[String],
) -> Result<Option<String>, String> {
	let split = |text: &str, sep: char| -> Vec<String> {
		text.split(sep)
			.map(|flag| if sep == ' ' { flag.trim() } else { flag })
			.filter(|flag| !flag.is_empty())
			.map(str::to_owned)
			.collect()
	};
	let mut set = |existing: Vec<String>| {
		let value = [existing, flags.to_vec()].concat().join("\x1f");
		cargo.env("CARGO_ENCODED_RUSTFLAGS", &value);
		Ok(Some(value))
	};
	// Cargo's order: the first of these that is set is the only one it reads.
	if let Some(existing) = env.get("CARGO_ENCODED_RUSTFLAGS") {
		return set(split(existing, '\x1f'));
	}
	if let Some(existing) = env.get("RUSTFLAGS") {
		return set(split(existing, ' '));
	}
	let config = config(dir, args, env)?;
	let sources = || config.files.iter().chain(&config.cli);
	let target = env
		.keys()
		.any(|name| name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS"))
		|| sources().any(|source| sets_per(&source.table, "target", "rustflags"));
	// The variable overrides every file's `build.rustflags`.
	let build = match env.get("CARGO_BUILD_RUSTFLAGS") {
		Some(_) => Some("the environment's CARGO_BUILD_RUSTFLAGS".to_owned()),
		None => sources()
			.filter(|source| {
				source
					.table
					.get("build")
					.is_some_and(|build| build.get("rustflags").is_some())
			})
			.map(|source| source.name.clone())
			.next_back(),
	};
	if let Some(build) = &build {
		if target {
			return Err(format!(
				"{build} sets build.rustflags and Cargo's configuration also sets a target's, so swole cannot tell which \
				 a target builds with to add its path remap to: set one, or pass --no-cache"
			));
		}
		if let Some(existing) = env.get("CARGO_BUILD_RUSTFLAGS") {
			return set(split(existing, ' '));
		}
		if let Some(source) = sources().find(|source| {
			source
				.table
				.get("build")
				.and_then(|build| build.get("rustflags"))
				.is_some_and(toml::Value::is_str)
		}) {
			return Err(format!(
				"{} sets build.rustflags as a string, which Cargo merges with no list such as swole's path remap: \
				 write it as an array, or pass --no-cache",
				source.name
			));
		}
	}
	let list = toml::Value::Array(flags.iter().map(|flag| toml::Value::from(flag.as_str())).collect());
	// Every target key that matches joins this one, where one would shadow `build.rustflags`.
	let key = if target {
		"target.'cfg(all())'.rustflags"
	} else {
		"build.rustflags"
	};
	cargo.arg("--config").arg(format!("{key}={list}"));
	Ok(None)
}

/// What Cargo gave the probe's build script for one target of a build.
#[derive(Clone, Debug, PartialEq)]
struct Probed {
	target: String,
	/// `CARGO_ENCODED_RUSTFLAGS`: the rustflags Cargo gives rustc for the target.
	flags: Vec<String>,
	/// `CARGO_CFG_TARGET_FEATURE`: the target features rustc enables for them.
	features: Vec<String>,
	/// `RUSTC`: the compiler Cargo builds with.
	rustc: PathBuf,
	launch: BTreeMap<String, String>,
}

/// Cargo's view of a build before compiling its benchmark targets.
pub(crate) struct ArtifactBuild {
	pub(crate) cargo: String,
	pub(crate) compilers: BTreeMap<String, String>,
	pub(crate) flags: HostFlags,
	pub(crate) features: Vec<String>,
	pub(crate) config: Vec<(String, String)>,
	pub(crate) launch: BTreeMap<String, String>,
	pub(crate) sysroot: PathBuf,
	pub(crate) workspace: PathBuf,
	pub(crate) packages: BTreeMap<PathBuf, BTreeSet<String>>,
}

/// Probes Cargo's configuration, compiler and launch environment without building the workspace.
pub(crate) fn artifact_build(
	dir: &Path,
	args: &[String],
	repo: &Path,
	source_repo: &Path,
) -> Result<ArtifactBuild, String> {
	let workspace = workspace_root(dir, args)?;
	let lockfile = workspace.join("Cargo.lock");
	let tracked = lockfile
		.strip_prefix(repo)
		.map_err(|_| "the Cargo workspace is outside the checkout")?;
	let tracked = tracked.to_str().ok_or("the Cargo.lock path is not UTF-8")?;
	crate::compare::git(repo, &["ls-files", "--error-unmatch", "--", tracked])
		.map_err(|_| "saved builds require a tracked Cargo.lock".to_owned())?;
	let metadata = workspace_metadata(dir, args)?;
	let mut packages = BTreeMap::new();
	for package in metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?
	{
		if package["source"].is_null() {
			let manifest = package["manifest_path"]
				.as_str()
				.ok_or("cargo metadata omitted a package manifest")?;
			let resolved = Path::new(manifest)
				.canonicalize()
				.map_err(|e| format!("cannot resolve {manifest}: {e}"))?;
			let relative = resolved
				.strip_prefix(repo)
				.map_err(|_| format!("workspace package {manifest} is outside the checkout"))?;
			let targets = package["targets"]
				.as_array()
				.ok_or("cargo metadata omitted package targets")?;
			packages.insert(
				relative.parent().ok_or("package manifest has no directory")?.to_owned(),
				targets
					.iter()
					.filter(|target| {
						target["kind"]
							.as_array()
							.is_some_and(|kinds| kinds.iter().any(|kind| kind == "bench"))
					})
					.filter_map(|target| target["name"].as_str().map(str::to_owned))
					.collect(),
			);
		}
	}
	let env = variables(std::env::vars_os());
	if let Some(source) = configured_runner(dir, args, &env)? {
		return Err(format!("{source} sets a runner in place of swole's"));
	}
	let config = config(dir, args, &env)?;
	let sources: Vec<_> = config.files.iter().chain(&config.cli).collect();
	let mut names = BTreeSet::from(["CARGO".to_owned()]);
	for source in &sources {
		if Path::new(&source.name)
			.canonicalize()
			.is_ok_and(|path| path.starts_with(source_repo))
		{
			return Err("saved builds cannot read Cargo configuration from the original working tree".to_owned());
		}
		if let Some(table) = source.table.get("env").and_then(toml::Value::as_table) {
			for name in table.keys() {
				if name.contains(['\r', '\n', '=']) || library_path() == name {
					return Err(format!("saved builds cannot reconstruct Cargo's [env] {name:?}"));
				}
				names.insert(name.clone());
			}
		}
	}
	let found = probe_with_env(dir, args, &env, &names.into_iter().collect::<Vec<_>>())?;
	let first = &found[0];
	let mut flags_command = Command::new("cargo");
	let flags = rustflags_with_probe(
		&mut flags_command,
		dir,
		args,
		&env,
		&bench_flags(&workspace)?,
		Some(found.clone()),
	)?;
	let mut launch = first.launch.clone();
	for (key, value) in flags_command.get_envs() {
		if let Some(value) = value {
			launch.insert(key.to_string_lossy().into_owned(), value.to_string_lossy().into_owned());
		}
	}
	let features = resolved(&found, &flags.flags, dir, &env)?;
	let cargo = command(Path::new("cargo"), dir, &env, &["-vV"])?;
	let compilers = found
		.iter()
		.map(|target| Ok((target.target.clone(), command(&target.rustc, dir, &env, &["-vV"])?)))
		.collect::<Result<_, String>>()?;
	let sysroot = PathBuf::from(command(&first.rustc, dir, &env, &["--print", "sysroot"])?.trim());
	Ok(ArtifactBuild {
		cargo,
		compilers,
		flags,
		features,
		sysroot,
		workspace,
		packages,
		config: sources
			.into_iter()
			.map(|source| (source.name.clone(), source.table.to_string()))
			.collect(),
		launch,
	})
}

/// Cargo's choice of dynamic library search variable for a native launch.
pub(crate) fn library_path() -> &'static str {
	if cfg!(target_os = "macos") {
		"DYLD_FALLBACK_LIBRARY_PATH"
	} else {
		"LD_LIBRARY_PATH"
	}
}

/// Cargo's workspace metadata without resolving dependencies.
pub(crate) fn workspace_metadata(dir: &Path, args: &[String]) -> Result<Value, String> {
	let mut command = vec!["metadata", "--format-version", "1", "--no-deps"];
	command.extend(reach(args));
	let out = workspace(dir, args, &command)?;
	serde_json::from_slice(&out).map_err(|e| format!("cargo metadata printed something not JSON: {e}"))
}

/// The workspace and target directory selected by the Cargo build request.
#[cfg(all(unix, any(test, all(target_os = "linux", target_arch = "x86_64"))))]
pub(crate) fn workspace_layout(dir: &Path, args: &[String]) -> Result<(PathBuf, PathBuf), String> {
	metadata_layout(dir, args, &workspace_metadata(dir, args)?)
}

#[cfg(unix)]
pub(crate) fn metadata_layout(dir: &Path, args: &[String], metadata: &Value) -> Result<(PathBuf, PathBuf), String> {
	let path = |name: &str| {
		metadata[name]
			.as_str()
			.map(PathBuf::from)
			.ok_or_else(|| format!("cargo metadata returned no {name}"))
	};
	let target = match arg_value(args, "--target-dir") {
		// Cargo preserves the argument's spelling in OUT_DIR.
		Some(target) => std::path::absolute(dir)
			.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?
			.join(target),
		None => path("target_directory")?,
	};
	Ok((path("workspace_root")?, target))
}

/// The caller's explicit target selection leaves Cargo's other targets out.
#[cfg(unix)]
pub(crate) fn test_target_flag(arg: &str) -> bool {
	matches!(
		arg.split('=').next().unwrap_or(arg),
		"--lib"
			| "--bin" | "--bins"
			| "--test"
			| "--tests"
			| "--bench"
			| "--benches"
			| "--example"
			| "--examples"
			| "--all-targets"
	)
}

/// Adds benches without making Cargo link a library or binary whose manifest disabled tests.
#[cfg(unix)]
pub(crate) fn default_test_targets(dir: &Path, args: &[String], metadata: &Value) -> Result<Vec<String>, String> {
	let mut targets = vec!["--tests".to_owned(), "--examples".to_owned()];
	let packages = metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?;
	let mut guarded = BTreeSet::new();
	for package in packages {
		// Cargo metadata reports the normalized test bit, but does not expose the bench bit.
		if !package["targets"].as_array().is_some_and(|targets| {
			targets.iter().any(|target| {
				target["test"] == false
					&& !matches!(
						target["kind"][0].as_str(),
						Some("example" | "bench" | "test" | "custom-build")
					)
			})
		}) {
			continue;
		}
		let path = package["manifest_path"]
			.as_str()
			.ok_or("cargo metadata named no manifest")?;
		let table: toml::Table = std::fs::read_to_string(path)
			.map_err(|e| format!("cannot read {path}: {e}"))?
			.parse()
			.map_err(|e| format!("cannot parse {path}: {e}"))?;
		let opts_out = |value: &toml::Value| {
			value.get("test").and_then(toml::Value::as_bool) == Some(false)
				&& value.get("bench").and_then(toml::Value::as_bool) != Some(false)
		};
		if table.get("lib").is_some_and(opts_out)
			|| table
				.get("bin")
				.and_then(toml::Value::as_array)
				.is_some_and(|bins| bins.iter().any(opts_out))
		{
			guarded.insert(
				package["name"]
					.as_str()
					.ok_or("cargo metadata listed an unnamed package")?,
			);
		}
	}
	if guarded.is_empty() {
		targets.push("--benches".to_owned());
		return Ok(targets);
	}

	// Cargo tree resolves the same package selectors and features (metadata cannot accept
	// -p or --exclude). A target name must work for every selected package that defines it.
	let mut selectors = Vec::new();
	let mut rest = args.iter();
	while let Some(arg) = rest.next() {
		match arg.as_str() {
			"--" => break,
			"-p" | "--package" | "--exclude" | "-F" | "--features" | "--target" => {
				selectors.push(arg.clone());
				selectors.extend(rest.next().cloned());
			}
			"--all" => selectors.push("--workspace".to_owned()),
			"--workspace" | "--all-features" | "--no-default-features" => selectors.push(arg.clone()),
			_ if ["-p", "-F", "--package=", "--exclude=", "--features=", "--target="]
				.iter()
				.any(|prefix| arg.starts_with(prefix)) =>
			{
				selectors.push(arg.clone())
			}
			_ => {}
		}
	}
	let features = enabled(dir, args, &selectors)?;
	if guarded.iter().all(|name| !features.contains_key(*name)) {
		targets.push("--benches".to_owned());
		return Ok(targets);
	}
	let mut benches = BTreeMap::<&str, bool>::new();
	for package in packages {
		let name = package["name"]
			.as_str()
			.ok_or("cargo metadata listed an unnamed package")?;
		let Some(rows) = features.get(name) else { continue };
		let units = package["targets"]
			.as_array()
			.ok_or("cargo metadata listed a package without targets")?;
		for bench in units.iter().filter(|target| target["kind"][0] == "bench") {
			let name = bench["name"].as_str().ok_or("cargo metadata listed an unnamed bench")?;
			let ready = bench["required-features"].as_array().is_none_or(|required| {
				rows.iter().all(|row| {
					required
						.iter()
						.all(|feature| feature.as_str().is_some_and(|feature| row.contains(feature)))
				})
			});
			*benches.entry(name).or_insert(true) &= ready;
		}
	}
	for (bench, ready) in benches {
		if ready {
			targets.extend(["--bench".to_owned(), bench.to_owned()]);
		}
	}
	Ok(targets)
}

/// Whether the default linker can be attested by the shared sim index.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn sim_default_linker(dir: &Path, args: &[String]) -> Result<bool, String> {
	let env = variables(std::env::vars_os());
	if env
		.keys()
		.any(|name| name.starts_with("CARGO_TARGET_") && name.ends_with("_LINKER"))
	{
		return Ok(false);
	}
	let config = config(dir, args, &env)?;
	Ok(!config.files.iter().chain(&config.cli).any(|source| {
		sets_per(&source.table, "target", "linker")
			|| sets_per(&source.table, "host", "linker")
			|| source
				.table
				.get("env")
				.and_then(toml::Value::as_table)
				.is_some_and(|env| env.keys().any(|name| crate::sim_cache::native_override(name)))
	}))
}

/// The flags of a sim build, without building its benchmarks.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn sim_flags(dir: &Path, args: &[String], workspace: &Path) -> Result<HostFlags, String> {
	rustflags(
		&mut Command::new("cargo"),
		dir,
		args,
		&variables(std::env::vars_os()),
		&bench_flags(workspace)?,
	)
}

/// What a throwaway crate's build script reads, one file each in its `OUT_DIR`.
const PROBE: &str = r#"fn main() {
	println!("cargo:rerun-if-env-changed=SWOLE_PROBE");
	let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
	for key in ["SWOLE_PROBE", "TARGET", "CARGO_ENCODED_RUSTFLAGS", "CARGO_CFG_TARGET_FEATURE", "RUSTC"] {
		std::fs::write(out.join(key), std::env::var(key).unwrap_or_default()).unwrap();
	}
	for (i, name) in std::env::var("SWOLE_PROBE_ENV").unwrap_or_default().lines().enumerate() {
		if let Some(value) = std::env::var_os(name) {
			std::fs::write(out.join(format!("env-{i}")), value.as_encoded_bytes()).unwrap();
		}
	}
}
"#;

/// Asks Cargo what it gives a build of `args` in `dir`: checks a throwaway crate there, with
/// the build's `--config`s and `--target`s and its environment, and reads what Cargo hands the
/// crate's build script, once per target. Cargo resolves its own configuration (the files, their
/// includes, the environment's keys, each `--config`, `cfg()` keys, `build.target`) so swole
/// never models it. The crate has no dependencies, so it needs no network, and is built in a
/// directory of its own, so the script always runs; and each run's own `SWOLE_PROBE` value, which
/// the script reads back, tells a dump of this run from one a cache of Cargo's (a configured
/// `build.build-dir`, mbx) kept from another.
fn probe(dir: &Path, args: &[String], env: &BTreeMap<String, String>) -> Result<Vec<Probed>, String> {
	probe_with_env(dir, args, env, &[])
}

fn probe_with_env(
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
	names: &[String],
) -> Result<Vec<Probed>, String> {
	let scratch = Scratch::create()?;
	let root = scratch.0.as_path();
	let manifest = "[package]\nname = \"swole-probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n";
	std::fs::create_dir(root.join("src")).map_err(|e| format!("cannot create the probe's directory: {e}"))?;
	for (name, text) in [
		("Cargo.toml", manifest),
		("src/lib.rs", "#![no_std]\n"),
		("build.rs", PROBE),
	] {
		std::fs::write(root.join(name), text).map_err(|e| format!("cannot write the probe's {name}: {e}"))?;
	}
	let nonce = format!(
		"{}-{}",
		root.display(),
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map_or(0, |since| since.as_nanos())
	);
	let mut cargo = Command::new("cargo");
	cargo
		.args(["check", "--message-format=json-render-diagnostics", "--manifest-path"])
		.arg(root.join("Cargo.toml"))
		.arg("--target-dir")
		.arg(root.join("target"));
	let mut rest = args.iter();
	while let Some(arg) = rest.next() {
		if arg == "--" {
			break;
		}
		// What Cargo reads its configuration and targets from: the rest of the arguments choose
		// what builds, which the probe's crate is not.
		if arg == "--config" || arg == "--target" {
			cargo.arg(arg).args(rest.next());
		} else if arg.starts_with("--config=") || arg.starts_with("--target=") {
			cargo.arg(arg);
		}
	}
	let out = cargo
		.current_dir(dir)
		.env_clear()
		.envs(env)
		.env("SWOLE_PROBE", &nonce)
		.env("SWOLE_PROBE_ENV", names.join("\n"))
		.stdin(Stdio::null())
		.output()
		.map_err(|e| format!("cannot run cargo: {e}"))?;
	if !out.status.success() {
		return Err(format!(
			"cargo could not check the crate that asks it for the build's rustflags ({}), \
			 which the build would fail on too:\n{}",
			out.status,
			String::from_utf8_lossy(&out.stderr).trim()
		));
	}
	let mut probed = Vec::new();
	for line in String::from_utf8_lossy(&out.stdout).lines() {
		let Ok(message) = serde_json::from_str::<Value>(line) else {
			continue;
		};
		if message["reason"] != "build-script-executed" {
			continue;
		}
		let out_dir = message["out_dir"]
			.as_str()
			.ok_or("cargo reported a build script without an out_dir")?;
		let read = |name: &str| {
			std::fs::read_to_string(Path::new(out_dir).join(name))
				.map_err(|e| format!("the probe wrote no {name}: {e}"))
		};
		if read("SWOLE_PROBE")? != nonce {
			return Err(format!(
				"the probe's build script output in {out_dir} is another run's: Cargo replayed it instead of running it"
			));
		}
		let list = |text: String, sep: char| -> Vec<String> {
			text.split(sep)
				.filter(|item| !item.is_empty())
				.map(str::to_owned)
				.collect()
		};
		let mut launch = BTreeMap::new();
		for (i, name) in names.iter().enumerate() {
			let path = Path::new(out_dir).join(format!("env-{i}"));
			match std::fs::read_to_string(&path) {
				Ok(value) => {
					launch.insert(name.clone(), value);
				}
				Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
				Err(err) => return Err(format!("cannot read the probe's {name}: {err}")),
			}
		}
		probed.push(Probed {
			target: read("TARGET")?,
			flags: list(read("CARGO_ENCODED_RUSTFLAGS")?, '\x1f'),
			features: list(read("CARGO_CFG_TARGET_FEATURE")?, ','),
			rustc: PathBuf::from(read("RUSTC")?),
			launch,
		});
	}
	// Cargo builds a target once, however it is spelled.
	probed.sort_by(|a, b| a.target.cmp(&b.target));
	probed.dedup_by(|a, b| a.target == b.target);
	if probed.is_empty() {
		return Err("cargo ran no build script for the crate that asks it for the build's rustflags".to_owned());
	}
	Ok(probed)
}

/// The one set of rustflags `probed`'s targets share. Swole gives Cargo one set for every target,
/// so a build whose targets get different flags is refused.
fn one_set(probed: &[Probed]) -> Result<Vec<String>, String> {
	let (first, rest) = probed.split_first().expect("a probe found a target");
	if let Some(other) = rest.iter().find(|other| other.flags != first.flags) {
		return Err(format!(
			"the build's targets get different rustflags from Cargo ({} and {}), but swole gives one set to \
			 every target: build for one",
			first.target, other.target
		));
	}
	Ok(first.flags.clone())
}

/// `flags` less the remaps that repeat one of swole's own `fallback`, which mbx gives for the
/// workspace root where it is on: they build the bytes swole's does, so a host with one and a host
/// without, or two checkouts at different paths, share a fingerprint. A repeat stays once another
/// remap precedes it, since rustc takes the last remap that matches a path and the repeat would
/// override that one where swole's own, first, does not. Any other remap stays, a relative one
/// such as `benches=${workspace}` included, which can change what `file!()` records.
fn without_workspace_remaps(flags: &[String], fallback: &[String]) -> Vec<String> {
	const REMAP: &str = "--remap-path-prefix";
	let own: Vec<&str> = fallback
		.iter()
		.filter_map(|flag| flag.strip_prefix(REMAP)?.strip_prefix('='))
		.collect();
	let mut kept = Vec::new();
	let mut other = false;
	let mut rest = flags.iter();
	while let Some(flag) = rest.next() {
		let (value, second) = if flag == REMAP {
			let value = rest.next();
			(value.map(String::as_str), value)
		} else {
			(flag.strip_prefix(REMAP).and_then(|value| value.strip_prefix('=')), None)
		};
		let Some(value) = value else {
			kept.push(flag.clone());
			kept.extend(second.cloned());
			continue;
		};
		if !other && own.contains(&value) {
			continue;
		}
		other = true;
		kept.push(flag.clone());
		kept.extend(second.cloned());
	}
	kept
}

/// An option's name and value as `rustc` reads a codegen flag: `-C target_cpu` is `-C target-cpu`,
/// so only the name is normalized, and `--codegen=X` is `-C X`.
fn option(flag: &str) -> (String, String) {
	let flag = flag.strip_prefix("--codegen=").unwrap_or(flag);
	let (name, value) = flag.split_once('=').unwrap_or((flag, ""));
	(name.replace('_', "-"), value.to_owned())
}

/// Whether `flags` set a `target-cpu` or `target-feature`.
fn names_cpu_or_features(flags: &[String]) -> bool {
	flags
		.iter()
		.map(|flag| option(flag))
		.any(|(name, _)| name.ends_with("target-cpu") || name.ends_with("target-feature"))
}

/// What `rustc` makes of host-given `flags` that a count can depend on but the flags' text does
/// not say: the target features it enables, which Cargo reports as it probed them, and, for
/// `-C target-cpu=native`, the CPU it names. Both are read from the real CPU, which Valgrind's CPUID
/// (the fingerprint's `cpu`) only partly presents (no AVX-512, for one); `rustc` runs outside
/// Valgrind, as the build does. With several targets, an entry says whose it is.
fn resolved(
	probed: &[Probed],
	flags: &[String],
	dir: &Path,
	env: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
	let native = flags
		.iter()
		.map(|flag| option(flag))
		.any(|(name, value)| name.ends_with("target-cpu") && value == "native");
	let mut resolved = Vec::new();
	for one in probed {
		let mut found: Vec<String> = one
			.features
			.iter()
			.map(|feature| format!("target_feature=\"{feature}\""))
			.collect();
		found.sort();
		if native {
			// `native - Select the CPU of the current host (currently znver4).`
			let cpus = command(
				&one.rustc,
				dir,
				env,
				&["--print", "target-cpus", "--target", &one.target],
			)?;
			let cpu = cpus
				.lines()
				.find_map(|line| line.split("(currently ").nth(1)?.strip_suffix(").")?.into())
				.ok_or("rustc --print target-cpus names no CPU for native")?;
			found.insert(0, format!("target-cpu={cpu}"));
		}
		if probed.len() == 1 {
			resolved = found;
		} else {
			resolved.extend(found.into_iter().map(|line| format!("{}:{line}", one.target)));
		}
	}
	Ok(resolved)
}

/// How to build a workspace's benchmarks.
pub struct Build<'a> {
	/// What to pass `cargo bench`.
	pub args: &'a [String],
}

/// A benchmark target that lists benchmarks, and what it is written with.
pub(crate) struct Listed {
	pub(crate) target: Target,
	pub(crate) launch: Launch,
	harness: Harness,
	pub(crate) names: Vec<String>,
	valgrind_only: BTreeSet<String>,
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	native_names: Option<Vec<String>>,
}

/// What [`discover`] found.
pub(crate) struct Discovered {
	pub(crate) root: PathBuf,
	pub(crate) listed: Vec<Listed>,
	/// What the build read and wrote.
	read: Read,
	/// The rustflags the host gave the build, which the benchmarks' counts depend on.
	pub(crate) rustflags: HostFlags,
	/// Whether one of Cargo's targets failed to identify its harness.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) unlisted: bool,
}

impl Discovered {
	/// The environment Cargo's compilation units report reading.
	pub(crate) fn build_env(&self) -> &BTreeSet<String> {
		&self.read.env
	}

	/// Native library directories belonging to the host rather than the checkout or build.
	pub(crate) fn native_paths(&self) -> &BTreeSet<PathBuf> {
		&self.read.native_paths
	}

	/// Build script declarations concerning pkg-config and its search directories.
	pub(crate) fn pkg_config_scripts(&self) -> &[PkgConfigScript] {
		&self.read.pkg_config_scripts
	}

	/// One runnable job per listed benchmark.
	pub(crate) fn jobs(&self) -> Vec<Job> {
		let mut jobs = Vec::new();
		for listed in &self.listed {
			jobs.extend(listed.jobs(&self.root, &self.read, &self.rustflags));
		}
		jobs
	}
}

/// What a target lists under Valgrind: its benchmarks, or none for a target that keeps its native listing.
type Relisted = Result<Option<Vec<String>>, String>;

impl Discovered {
	/// Lists each harness target again under the Valgrind `sim` counts under, whose CPU lacks
	/// features the host's has, so a benchmark whose args check one lists differently. `sim`
	/// counts what Valgrind lists; this returns the benchmarks only the host lists, which it skips.
	/// A target of CodSpeed's crates runs every benchmark to list, so it keeps its native listing.
	pub(crate) fn under_valgrind(&mut self) -> Result<BTreeSet<String>, String> {
		let preload = crate::preload::sim()?;
		self.relist("Valgrind", |native, label| {
			crate::under_valgrind(native, label, &preload)?
				.output()
				.map_err(|e| format!("cannot run benchmark target {label} under Valgrind: {e}"))
		})
	}

	/// Uses the names each harness target lists on the selected guest CPU.
	pub(crate) fn relist(
		&mut self,
		backend: &str,
		run: impl Fn(&Command, &str) -> Result<std::process::Output, String> + Sync,
	) -> Result<BTreeSet<String>, String> {
		let root = &self.root;
		let listed = &self.listed;
		let relist = |listed: &Listed| -> Relisted {
			if listed.harness != Harness::Swole {
				return Ok(None);
			}
			let native = list_command(&listed.target, &listed.launch, root);
			let out = run(&native, &listed.target.name)?;
			match listed_output(&listed.target, out, &format!(" under {backend}"))? {
				Some((Harness::Swole, names)) => Ok(Some(names)),
				_ => Err(format!(
					"benchmark target {} lists through swole's harness natively, and not under {backend}",
					listed.target.name
				)),
			}
		};
		// As many at once as counts run, each Valgrind loading a whole target's debug info.
		let workers = std::thread::available_parallelism()
			.map_or(1, usize::from)
			.min(listed.len());
		let next = std::sync::atomic::AtomicUsize::new(0);
		let mut relisted: Vec<(usize, Relisted)> = std::thread::scope(|scope| {
			let handles: Vec<_> = (0..workers)
				.map(|_| {
					scope.spawn(|| {
						let mut done = Vec::new();
						loop {
							let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
							let Some(one) = listed.get(i) else { break done };
							done.push((i, relist(one)));
						}
					})
				})
				.collect();
			handles
				.into_iter()
				.flat_map(|h| h.join().expect("a listing thread panicked"))
				.collect()
		});
		relisted.sort_by_key(|(i, _)| *i);
		let relisted = relisted.into_iter().map(|(_, relisted)| relisted);
		let mut skipped = BTreeSet::new();
		let mut seen = BTreeMap::new();
		for (listed, relisted) in self.listed.iter_mut().zip(relisted) {
			if let Some(names) = relisted? {
				skipped.extend(listed.names.iter().filter(|name| !names.contains(name)).cloned());
				listed.valgrind_only = names
					.iter()
					.filter(|name| !listed.names.contains(name))
					.cloned()
					.collect();
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				if listed.names != names {
					listed.native_names = Some(listed.names.clone());
				}
				listed.names = names;
			}
			for name in &listed.names {
				claim(&mut seen, name, key)?;
			}
		}
		Ok(skipped)
	}
}

impl Listed {
	/// Whether the target can be timed by the swole harness.
	pub(crate) fn swole(&self) -> bool {
		self.harness == Harness::Swole
	}

	/// How Cargo runs this target to list it, before swole wraps it in Valgrind.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn list_command(&self, root: &Path) -> Command {
		list_command(&self.target, &self.launch, root)
	}

	/// The original listing command and the names to match when tracing its inputs.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn attest(
		&self,
		root: &Path,
		guest: bool,
		preload: &Path,
		trace: &Path,
	) -> Option<crate::inputs::Trace> {
		let native = self.list_command(root);
		let (mut command, names) = if guest {
			(
				crate::under_valgrind(&native, &self.target.name, preload).ok()?,
				&self.names,
			)
		} else {
			let mut command = native;
			command.env("LD_PRELOAD", preload);
			(command, self.native_names.as_ref().unwrap_or(&self.names))
		};
		command.env(crate::inputs::DIR, trace);
		let out = command.output().ok()?;
		let ran = ran(std::str::from_utf8(&out.stdout).ok()?).ok()??;
		if !out.status.success() || ran.0 != Harness::Swole || &ran.1 != names {
			return None;
		}
		let trace = crate::inputs::Trace::read(trace, &[], &self.target.name).ok()?;
		(trace.processes == 1).then_some(trace)
	}

	/// Lists a saved target using the same harness check as a fresh build.
	pub(crate) fn saved(target: Target, launch: Launch, root: &Path, names: &[String]) -> Result<Self, String> {
		match list(&target, &launch, root)? {
			Some((Harness::Swole, listed)) if listed == names => Ok(Self {
				target,
				launch,
				harness: Harness::Swole,
				names: listed,
				valgrind_only: BTreeSet::new(),
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				native_names: None,
			}),
			_ => Err(format!("{} listed different benchmarks than the manifest", target.name)),
		}
	}

	/// One native job per benchmark in the target.
	pub(crate) fn saved_jobs(self, root: &Path, rustflags: &HostFlags) -> Vec<Job> {
		self.jobs(root, &Read::default(), rustflags).collect()
	}

	fn jobs(&self, root: &Path, read: &Read, rustflags: &HostFlags) -> impl Iterator<Item = Job> {
		self.names.iter().cloned().map(move |name| {
			let mut command = self.launch.command(&self.target.executable, root);
			command.env(self.harness.only(), &name);
			Job {
				label: name.clone(),
				command,
				valgrind_only: self.valgrind_only.contains(&name),
				expect: Some(name),
				codspeed: self.harness == Harness::CodSpeed,
				// Cargo's messages carry no unit's dependencies, so every variable the build read
				// is each benchmark's.
				build: read.env.clone(),
				owned: read.owned.clone(),
				scratch: read.scratch.clone(),
				rustflags: rustflags.clone(),
			}
		})
	}
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and lists the
/// benchmarks each has, with the workspace's root. A target that lists none, such as one whose
/// benchmarks are all compiled out on this host, is left out, and named on stderr: whoever
/// measures the jobs fails a run left with no benchmark.
pub(crate) fn discover(
	dir: &Path,
	how: &Build,
	export_root: Option<&Path>,
	note: impl FnMut(&Value) -> Result<(), String>,
) -> Result<Discovered, String> {
	let args = how.args;
	let workspace = workspace_root(dir, args)?;
	let root = codspeed_root(&workspace)?;
	let (targets, mut read, rustflags) = build(dir, args, &workspace, export_root, note)?;
	let canonical = workspace.canonicalize().unwrap_or_else(|_| workspace.clone());
	// The whole checkout, not only the workspace: a nested one reads its repository's fixtures.
	read.owned.insert(canonical.clone(), "workspace".to_owned());
	if let Some(repo) = canonical.ancestors().find(|dir| dir.join(".git").exists()) {
		read.owned.insert(repo.to_owned(), "checkout".to_owned());
	}
	if targets.is_empty() {
		eprintln!("swole: cargo built no benchmark target");
		return Ok(Discovered {
			root,
			listed: Vec::new(),
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			unlisted: false,
			read,
			rustflags,
		});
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
	let mut seen = BTreeMap::new();
	let mut found = Vec::new();
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	let mut unlisted = false;
	for ((target, launch), listed) in targets.into_iter().zip(listed) {
		let Some((harness, names)) = listed? else {
			if export_root.is_some() {
				return Err(format!(
					"cannot export {}: the target did not identify a benchmark harness",
					target.name
				));
			}
			eprintln!(
				"swole: benchmark target {} lists no benchmark through swole or CodSpeed's crates, so adds none",
				target.name
			);
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			{
				unlisted = true;
			}
			continue;
		};
		if names.is_empty() {
			eprintln!("swole: benchmark target {} lists no benchmarks", target.name);
			// A harness target is kept, which may list some under `sim`'s Valgrind, as one whose
			// benchmarks need a CPU feature the host lacks and a fallback has.
			if export_root.is_none() && harness != Harness::Swole {
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				{
					unlisted = true;
				}
				continue;
			}
		}
		for name in &names {
			claim(&mut seen, name, key)?;
		}
		found.push(Listed {
			target,
			launch,
			harness,
			names,
			valgrind_only: BTreeSet::new(),
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			native_names: None,
		});
	}
	Ok(Discovered {
		root,
		listed: found,
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		unlisted,
		read,
		rustflags,
	})
}

/// Records `name` in `seen` under its `key`, failing naming both when another benchmark has it.
fn claim(seen: &mut BTreeMap<String, String>, name: &str, key: fn(&str) -> String) -> Result<(), String> {
	match seen.insert(key(name), name.to_owned()) {
		None => Ok(()),
		Some(other) if other == name => Err(format!("two benchmarks are named {name}")),
		Some(other) => Err(format!(
			"two benchmarks are named {other} and {name}, which are the same with `/` separating their file"
		)),
	}
}

/// The name a benchmark is selected and paired by: on Windows, its file separated by `/`, as a
/// harness older than Windows support does not, so a base it builds pairs with the head and
/// `--benchmarks` names match on every host.
pub(crate) fn key(name: &str) -> String {
	if cfg!(windows) { portable(name) } else { name.to_owned() }
}

/// `name` with its file, before the first `::`, separated by `/`.
fn portable(name: &str) -> String {
	match name.split_once("::") {
		Some((file, rest)) => format!("{}::{rest}", file.replace('\\', "/")),
		None => name.to_owned(),
	}
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and lists the
/// benchmarks each has as a job, one benchmark a process.
pub fn jobs(dir: &Path, how: &Build) -> Result<Vec<Job>, String> {
	Ok(discover(dir, how, None, |_| Ok(()))?.jobs())
}

/// Builds the benchmark targets of the workspace in `dir` as `how` says, and names the
/// benchmarks they have, sorted, without running any but CodSpeed's crates'.
pub fn names(dir: &Path, how: &Build) -> Result<Vec<String>, String> {
	let mut names: Vec<String> = discover(dir, how, None, |_| Ok(()))?
		.listed
		.into_iter()
		.flat_map(|listed| listed.names)
		.collect();
	names.sort();
	Ok(names)
}

/// The root of the workspace in `dir`, which CodSpeed's crates name each benchmark's file
/// relative to.
pub(crate) fn workspace_root(dir: &Path, args: &[String]) -> Result<PathBuf, String> {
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
#[derive(Default)]
pub struct Members {
	/// Each member by name.
	pub packages: BTreeMap<String, Member>,
	/// The members a build selects without `-p` or `--workspace`: the workspace's default
	/// members from its root, or else the package of the manifest the build finds.
	pub default: BTreeSet<String>,
	/// Whether the workspace uses Cargo's resolver 1, which applies `--features` to the current
	/// package too.
	pub legacy: bool,
}

/// One workspace member, as a build selects its targets and features.
#[derive(Default)]
pub struct Member {
	/// Each benchmark target by name, with its `required-features`.
	pub benches: BTreeMap<String, Vec<String>>,
	/// Each feature with what it enables, as Cargo lists them: the manifest's own and each
	/// optional dependency's implicit one that no `dep:` suppresses.
	pub features: BTreeMap<String, Vec<String>>,
	/// Each dependency by the name its manifest calls it, which a `--features dependency/feature`
	/// may name.
	pub dependencies: BTreeMap<String, Dependency>,
}

/// A member's dependency, as a `--features dependency/feature` resolves it.
pub struct Dependency {
	/// The package's own name.
	pub package: String,
	/// Whether it is a path dependency, which may be another member.
	pub path: bool,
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
	let mut members = BTreeMap::new();
	for package in packages {
		let name = package["name"]
			.as_str()
			.ok_or("cargo metadata listed a package without a name")?;
		let strings = |value: &Value, what: &str| -> Result<Vec<String>, String> {
			value
				.as_array()
				.ok_or(format!("cargo metadata listed {what} of {name} that is no list"))?
				.iter()
				.map(|item| {
					item.as_str()
						.map(str::to_owned)
						.ok_or(format!("cargo metadata listed {what} of {name} that is no string"))
				})
				.collect()
		};
		let mut benches = BTreeMap::new();
		for target in package["targets"]
			.as_array()
			.ok_or(format!("cargo metadata listed package {name} without targets"))?
			.iter()
			.filter(|target| {
				target["kind"]
					.as_array()
					.is_some_and(|kinds| kinds.iter().any(|kind| kind == "bench"))
			}) {
			let bench = target["name"]
				.as_str()
				.ok_or(format!("cargo metadata listed a target of {name} without a name"))?;
			// Cargo omits the key for a target that requires none.
			let required = match &target["required-features"] {
				Value::Null => Vec::new(),
				required => strings(required, "a target's required features")?,
			};
			benches.insert(bench.to_owned(), required);
		}
		let features = package["features"]
			.as_object()
			.ok_or(format!("cargo metadata listed package {name} without features"))?
			.iter()
			.map(|(feature, enables)| Ok((feature.clone(), strings(enables, "a feature")?)))
			.collect::<Result<_, String>>()?;
		let dependencies = package["dependencies"]
			.as_array()
			.ok_or(format!("cargo metadata listed package {name} without dependencies"))?
			.iter()
			.map(|dependency| {
				let package = dependency["name"]
					.as_str()
					.ok_or(format!("cargo metadata listed a dependency of {name} without a name"))?;
				let called = dependency["rename"].as_str().unwrap_or(package);
				let path = dependency["path"].is_string();
				Ok((
					called.to_owned(),
					Dependency {
						package: package.to_owned(),
						path,
					},
				))
			})
			.collect::<Result<_, String>>()?;
		members.insert(
			name.to_owned(),
			Member {
				benches,
				features,
				dependencies,
			},
		);
	}
	Ok(Members {
		packages: members,
		default,
		legacy,
	})
}

/// A member's resolved dependency, as Cargo's whole metadata lists it.
pub struct Edge {
	/// The package's own name.
	pub package: String,
	/// The name the member's code calls it, a `-` in it a `_`.
	pub called: String,
	/// The features the package declares.
	pub features: BTreeSet<String>,
}

/// Each member's dependencies of the workspace the build `args` select from `dir`, as Cargo
/// resolves them with every feature on, from its whole metadata: so only a
/// `--features dependency/feature` naming one outside the workspace reads it.
pub fn dependencies(dir: &Path, args: &[String]) -> Result<BTreeMap<String, Vec<Edge>>, String> {
	let mut command = vec!["metadata", "--format-version", "1", "--all-features"];
	command.extend(reach(args));
	let out = workspace(dir, args, &command)?;
	let metadata: Value =
		serde_json::from_slice(&out).map_err(|e| format!("cargo metadata printed something not JSON: {e}"))?;
	let packages: BTreeMap<&str, &Value> = metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?
		.iter()
		.map(|package| {
			Ok((
				package["id"]
					.as_str()
					.ok_or("cargo metadata listed a package without an ID")?,
				package,
			))
		})
		.collect::<Result<_, String>>()?;
	let name = |package: &Value| -> Result<String, String> {
		package["name"]
			.as_str()
			.map(str::to_owned)
			.ok_or("cargo metadata listed a package without a name".to_owned())
	};
	let members = metadata["workspace_members"]
		.as_array()
		.ok_or("cargo metadata listed no workspace members")?;
	let mut edges = BTreeMap::new();
	for node in metadata["resolve"]["nodes"]
		.as_array()
		.ok_or("cargo metadata listed no resolved nodes")?
	{
		if !members.contains(&node["id"]) {
			continue;
		}
		let member = packages
			.get(node["id"].as_str().unwrap_or_default())
			.ok_or("cargo metadata resolved a member it does not list")?;
		let mut found = Vec::new();
		for dependency in node["deps"]
			.as_array()
			.ok_or("cargo metadata resolved a node without deps")?
		{
			let package = packages
				.get(dependency["pkg"].as_str().unwrap_or_default())
				.ok_or("cargo metadata resolved a dependency it does not list")?;
			found.push(Edge {
				package: name(package)?,
				called: dependency["name"]
					.as_str()
					.ok_or("cargo metadata resolved a dependency without a name")?
					.to_owned(),
				features: package["features"]
					.as_object()
					.ok_or("cargo metadata listed a package without features")?
					.keys()
					.cloned()
					.collect(),
			});
		}
		edges.insert(name(member)?, found);
	}
	Ok(edges)
}

/// The features of each root row `cargo tree` prints for each member it builds of the workspace
/// from `dir`, as the build `args` select it and `tree`, the selectors of one side, narrow it.
/// A member's target build holds the features its dependencies, dev-dependencies included, unify
/// into it, but a member a build script or proc macro also uses is rooted again for its host
/// build, and `cargo tree` names neither row's kind, so a caller trusts only what every row agrees on.
pub fn enabled(
	dir: &Path,
	args: &[String],
	tree: &[String],
) -> Result<BTreeMap<String, BTreeSet<BTreeSet<String>>>, String> {
	let mut command = vec!["tree", "--depth", "0", "--color", "never", "--format", "{p}|{f}"];
	command.extend(reach(args));
	command.extend(tree.iter().map(String::as_str));
	let out = workspace(dir, args, &command)?;
	let out = String::from_utf8(out).map_err(|_| "cargo tree printed something not UTF-8".to_owned())?;
	Ok(roots(&out))
}

/// The distinct feature sets of each path package's root rows in `out`, what
/// `cargo tree --depth 0 --format {p}|{f}` printed.
fn roots(out: &str) -> BTreeMap<String, BTreeSet<BTreeSet<String>>> {
	let mut roots: BTreeMap<String, BTreeSet<BTreeSet<String>>> = BTreeMap::new();
	for line in out.lines() {
		let Some((package, features)) = line.split_once('|') else {
			continue;
		};
		// A member is a path package, named `name v1.0.0 (/path)`; a registry's or Git's source
		// is a URL.
		let mut words = package.splitn(3, ' ');
		let (Some(name), Some(_), Some(source)) = (words.next(), words.next(), words.next()) else {
			continue;
		};
		if !source.starts_with('(') || source.contains("://") {
			continue;
		}
		let features = features
			.split(',')
			.filter(|f| !f.is_empty())
			.map(str::to_owned)
			.collect();
		roots.entry(name.to_owned()).or_default().insert(features);
	}
	roots
}

/// The flags of the build `args` that bound what Cargo may fetch, so a lookup reaches no further
/// than the build may.
fn reach(args: &[String]) -> Vec<&'static str> {
	["--locked", "--offline", "--frozen"]
		.into_iter()
		.filter(|flag| args.iter().take_while(|arg| *arg != "--").any(|arg| arg == flag))
		.collect()
}

/// The crates of the workspace the build `args` select from `dir`, as rustc names them in its
/// symbols: each target of each member, a `-` in its name a `_`.
pub fn crates(dir: &Path, args: &[String]) -> Result<BTreeSet<String>, String> {
	let out = workspace(dir, args, &["metadata", "--format-version", "1", "--no-deps"])?;
	let metadata: Value =
		serde_json::from_slice(&out).map_err(|e| format!("cargo metadata printed something not JSON: {e}"))?;
	let mut crates = BTreeSet::new();
	for package in metadata["packages"]
		.as_array()
		.ok_or("cargo metadata listed no packages")?
	{
		for target in package["targets"]
			.as_array()
			.ok_or("cargo metadata listed a package without targets")?
		{
			let name = target["name"]
				.as_str()
				.ok_or("cargo metadata listed a target without a name")?;
			crates.insert(name.replace('-', "_"));
		}
	}
	Ok(crates)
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
pub(crate) fn codspeed_root(root: &Path) -> Result<PathBuf, String> {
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

/// One source of Cargo's configuration: a config file, or a `--config`.
struct Source {
	/// What an error calls it: a path, `--config <arg>`, or the environment.
	name: String,
	/// The file it was read from, if any.
	path: Option<PathBuf>,
	table: toml::Table,
}

/// Cargo's configuration for a build, lowest precedence first.
struct Config {
	/// The config files, from Cargo's home down to the build directory's, a file's includes
	/// before it since it overrides them.
	files: Vec<Source>,
	/// The `--config`s, in the order given. They override the environment, which overrides the
	/// files.
	cli: Vec<Source>,
}

/// Reads Cargo's explicit `--config` overrides, including files and their includes.
fn cli_config(dir: &Path, args: &[String]) -> Result<Vec<Source>, String> {
	let mut cli = Vec::new();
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
		if path.is_file() {
			add_file(&path, &mut cli, &mut Vec::new())?;
		} else {
			let table: toml::Table = config
				.parse()
				.map_err(|e| format!("cannot parse --config {config}: {e}"))?;
			add_table(table, dir, format!("--config {config}"), &mut cli, &mut Vec::new())?;
		}
	}
	Ok(cli)
}

/// Reads the configuration Cargo has for a build of `args` in `dir`: every config file it reads
/// from Cargo's home and from `dir` up, following each file's `include`s, and each `--config`.
fn config(dir: &Path, args: &[String], env: &BTreeMap<String, String>) -> Result<Config, String> {
	let dir = dir
		.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))?;
	let cli = cli_config(&dir, args)?;
	// As Cargo finds its home: an empty CARGO_HOME is unset, a relative one is from `dir`, since
	// Cargo runs there, and without HOME it is the account's.
	let home = env
		.get("CARGO_HOME")
		.filter(|home| !home.is_empty())
		.map(|home| dir.join(home))
		.or_else(|| {
			env.get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
				.filter(|value| !value.is_empty())
				.map(PathBuf::from)
				.or_else(std::env::home_dir)
				.map(|home| home.join(".cargo"))
		});
	let dirs: Vec<PathBuf> = dir.ancestors().map(|dir| dir.join(".cargo")).collect();
	// The nearer a directory is to the build's, the higher its precedence; Cargo's home is lowest,
	// and read once: where it is also one of the directories, as `~/.cargo` is for a workspace
	// under `~`, it keeps that place.
	let home = home.filter(|home| {
		let home = home.canonicalize().unwrap_or_else(|_| home.clone());
		!dirs.iter().any(|dir| dir.canonicalize().is_ok_and(|dir| dir == home))
	});
	let mut files = Vec::new();
	for cargo in home.into_iter().chain(dirs.into_iter().rev()) {
		// Where both are, Cargo reads `config` alone.
		let Some(path) = ["config", "config.toml"]
			.into_iter()
			.map(|name| cargo.join(name))
			.find(|path| path.is_file())
		else {
			continue;
		};
		add_file(&path, &mut files, &mut Vec::new())?;
	}
	Ok(Config { files, cli })
}

/// Every config file Cargo reads for a build of `args` in `dir`, includes and `--config` files
/// among them, and the names their `[env]` tables and `--config`s set.
#[cfg(unix)]
pub(crate) fn config_files(
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
) -> Result<(Vec<PathBuf>, BTreeSet<String>), String> {
	let config = config(dir, args, env)?;
	let sources = config.files.iter().chain(&config.cli);
	let files = sources.clone().filter_map(|source| source.path.clone()).collect();
	let names = sources
		.filter_map(|source| source.table.get("env")?.as_table())
		.flat_map(|table| table.keys().cloned())
		.collect();
	Ok((files, names))
}

/// Names that Cargo's files and command-line options explicitly pass to launched programs.
#[cfg(unix)]
pub(crate) fn launch_env_keys(
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>, String> {
	Ok(config_files(dir, args, env)?.1)
}

/// Adds the config file at `path`, and the files it includes before it, to `out`.
/// `including` holds the files whose includes led here, so a cycle fails instead of recursing.
fn add_file(path: &Path, out: &mut Vec<Source>, including: &mut Vec<PathBuf>) -> Result<(), String> {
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
	let added = add_table(table, base, path.display().to_string(), out, including);
	including.pop();
	added?;
	// The table itself is the last one `add_table` pushed, after its includes.
	out.last_mut().expect("add_table adds the table").path = Some(path.to_owned());
	Ok(())
}

/// Adds one config table, called `name`, and the files it includes before it to `out`, reading
/// them relative to `base`.
fn add_table(
	table: toml::Table,
	base: &Path,
	name: String,
	out: &mut Vec<Source>,
	including: &mut Vec<PathBuf>,
) -> Result<(), String> {
	// `include` is a path, or an array of paths or of tables with a `path`.
	let includes = match table.get("include") {
		None => Vec::new(),
		Some(toml::Value::Array(items)) => items.iter().collect(),
		Some(item) => vec![item],
	};
	let mut paths = Vec::new();
	for item in includes {
		let path = match item {
			toml::Value::String(path) => path,
			toml::Value::Table(item) => item
				.get("path")
				.and_then(toml::Value::as_str)
				.ok_or_else(|| format!("{name} includes a table without a path"))?,
			_ => return Err(format!("{name} includes something not a path")),
		};
		paths.push(base.join(path));
	}
	for path in paths {
		// An optional include may be absent; Cargo itself fails a required one.
		if path.is_file() {
			add_file(&path, out, including)?;
		}
	}
	out.push(Source {
		name,
		path: None,
		table,
	});
	Ok(())
}

/// Whether a config table sets `key` under a table of its own below `name`, as in
/// `target.<triple or cfg>.<key>`, for any.
fn sets_per(table: &toml::Table, name: &str, key: &str) -> bool {
	table
		.get(name)
		.and_then(toml::Value::as_table)
		.is_some_and(|tables| tables.values().any(|table| table.get(key).is_some()))
}

/// Where Cargo's configuration sets an `[env]` entry for any of `names`, which Cargo gives build
/// scripts by its own precedence and options (`force`, `relative`), refused rather than
/// re-implemented.
fn configured_env(
	dir: &Path,
	args: &[String],
	env: &BTreeMap<String, String>,
	names: &BTreeSet<String>,
) -> Result<Option<String>, String> {
	let config = config(dir, args, env)?;
	Ok(config.files.iter().chain(&config.cli).find_map(|source| {
		let set = source
			.table
			.get("env")
			.and_then(toml::Value::as_table)?
			.keys()
			.find(|name| names.contains(*name))?;
		Some(format!("{}'s [env] {set}", source.name))
	}))
}

/// Where Cargo's configuration sets a runner, for any target, if anywhere: which targets a build
/// is for follows Cargo's own precedence across every config source, so any is refused rather
/// than that re-implemented. It looks in the environment `env`, a `--config` among `args`, and
/// the config files Cargo reads for a build in `dir`.
fn configured_runner(dir: &Path, args: &[String], env: &BTreeMap<String, String>) -> Result<Option<String>, String> {
	for name in env.keys() {
		if name.starts_with("CARGO_TARGET_") && name.ends_with("_RUNNER") {
			return Ok(Some(format!("the environment's {name}")));
		}
	}
	let config = config(dir, args, env)?;
	Ok(config
		.cli
		.iter()
		.rev()
		.chain(config.files.iter().rev())
		.find(|source| sets_per(&source.table, "target", "runner"))
		.map(|source| source.name.clone()))
}

/// A setting [`configured_cli`] looks for.
#[derive(Clone, Copy)]
#[cfg(any(unix, test))]
pub(crate) enum Setting {
	/// A runner, for any target.
	Runner,
	/// The `build.target` the build is for.
	Target,
}

/// Which `--config` among Cargo's `args`, run from `dir`, sets `setting`, if any: what
/// cargo-config2, reading the files and the environment, cannot see.
#[cfg(any(unix, test))]
pub(crate) fn configured_cli(dir: &Path, args: &[String], setting: Setting) -> Result<Option<String>, String> {
	let config = config(dir, args, &BTreeMap::new())?;
	Ok(config
		.cli
		.iter()
		.rev()
		.find(|source| match setting {
			Setting::Runner => sets_per(&source.table, "target", "runner"),
			Setting::Target => source
				.table
				.get("build")
				.is_some_and(|build| build.get("target").is_some()),
		})
		.map(|source| source.name.clone()))
}

/// Supplies line tables for test backtraces while keeping build dependencies debugless.
#[cfg(unix)]
pub(crate) fn test_profile_defaults(dir: &Path, args: &mut Vec<String>) -> Result<(), String> {
	let mut cargo_args = args.iter().take_while(|arg| *arg != "--");
	while let Some(arg) = cargo_args.next() {
		let profile = match arg.as_str() {
			"--release" | "-r" => return Ok(()),
			"--profile" => cargo_args.next().map(String::as_str),
			"--config" => {
				cargo_args.next();
				continue;
			}
			_ => arg.strip_prefix("--profile="),
		};
		if profile.is_some_and(|name| !matches!(name, "dev" | "test")) {
			return Ok(());
		}
	}
	let cli = cli_config(dir, args)?;
	let sets = |path: &[&str], env: &str| {
		std::env::var_os(env).is_some()
			|| cli.iter().any(|source| {
				let mut value = source.table.get(path[0]);
				for key in &path[1..] {
					value = value.and_then(|value| value.get(key));
				}
				value.is_some()
			})
	};
	let dev = sets(&["profile", "dev", "debug"], "CARGO_PROFILE_DEV_DEBUG");
	let test = sets(&["profile", "test", "debug"], "CARGO_PROFILE_TEST_DEBUG");
	let build = sets(
		&["profile", "dev", "build-override", "debug"],
		"CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG",
	) || sets(
		&["profile", "test", "build-override", "debug"],
		"CARGO_PROFILE_TEST_BUILD_OVERRIDE_DEBUG",
	);
	for (explicit, default) in [
		(dev, r#"profile.dev.debug="line-tables-only""#),
		(dev || test, r#"profile.test.debug="line-tables-only""#),
		(build, "profile.dev.build-override.debug=false"),
	] {
		if !explicit {
			args.extend(["--config".to_owned(), default.to_owned()]);
		}
	}
	Ok(())
}

/// Whether the config file Cargo reads from `dir` that decides `triple`'s runner sets it as a
/// string, which only a string `--config` for the same key overrides; the environment's never
/// conflicts.
#[cfg(any(unix, test))]
pub(crate) fn string_runner(dir: &Path, env: &BTreeMap<String, String>, triple: &str) -> Result<bool, String> {
	let config = config(dir, &[], env)?;
	Ok(config
		.files
		.iter()
		.rev()
		.find_map(|source| source.table.get("target")?.get(triple)?.get("runner"))
		.is_some_and(toml::Value::is_str))
}

/// Whether Cargo's configuration or environment sets rustflags for a build of `args` in `dir`,
/// where neither `RUSTFLAGS` nor `CARGO_ENCODED_RUSTFLAGS` does, which Cargo then gives it:
/// which is for [`probe`] to say, so where nothing sets any, nothing runs. Refuses the unstable
/// `host` config's rustflags, which swole would not merge.
fn sets_rustflags(dir: &Path, args: &[String], env: &BTreeMap<String, String>) -> Result<bool, String> {
	let config = config(dir, args, env)?;
	let sources = || config.files.iter().chain(&config.cli);
	if let Some(name) = env
		.keys()
		.find(|name| name.starts_with("CARGO_HOST_") && name.ends_with("_RUSTFLAGS"))
	{
		return Err(format!(
			"the environment's {name} sets host rustflags, which swole does not merge"
		));
	}
	if let Some(source) = sources().find(|source| {
		let host = source.table.get("host").and_then(toml::Value::as_table);
		host.is_some_and(|host| host.contains_key("rustflags")) || sets_per(&source.table, "host", "rustflags")
	}) {
		return Err(format!(
			"{} sets host rustflags, which swole does not merge",
			source.name
		));
	}
	Ok(env.keys().any(|name| {
		name == "CARGO_BUILD_RUSTFLAGS" || (name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS"))
	}) || sources().any(|source| {
		let build = source.table.get("build");
		build.is_some_and(|build| build.get("rustflags").is_some()) || sets_per(&source.table, "target", "rustflags")
	}))
}

/// The environment, by the names Cargo reads it by: on Windows, which matches a name in any case,
/// each in upper case, so `Path` or a `cargo_home` is found as `PATH` and `CARGO_HOME`.
fn variables(vars: impl Iterator<Item = (OsString, OsString)>) -> BTreeMap<String, String> {
	vars.map(|(key, value)| {
		let key = key.to_string_lossy();
		let key = if cfg!(windows) {
			key.to_uppercase()
		} else {
			key.into_owned()
		};
		(key, value.to_string_lossy().into_owned())
	})
	.collect()
}

/// What `program` prints on stdout for `args`, run in `dir`, looked up on `env`'s `PATH`.
fn command(program: &Path, dir: &Path, env: &BTreeMap<String, String>, args: &[&str]) -> Result<String, String> {
	let mut command = Command::new(program);
	if let Some(path) = env.get("PATH") {
		command.env("PATH", path);
	}
	let output = command
		.args(args)
		.current_dir(dir)
		.output()
		.map_err(|e| format!("cannot run {}: {e}", program.display()))?;
	if !output.status.success() {
		return Err(format!(
			"{} {} failed ({}): {}",
			program.display(),
			args.join(" "),
			output.status,
			String::from_utf8_lossy(&output.stderr).trim()
		));
	}
	String::from_utf8(output.stdout).map_err(|_| format!("{} printed output not UTF-8", program.display()))
}

/// The manifest Cargo args select, when they name one.
pub fn manifest_path(args: &[String]) -> Option<&str> {
	arg_value(args, "--manifest-path")
}

fn arg_value<'a>(args: &'a [String], option: &str) -> Option<&'a str> {
	let mut args = args.iter();
	while let Some(arg) = args.next() {
		if arg == "--" {
			break;
		}
		if arg == option {
			return args.next().map(String::as_str);
		}
		if let Some(path) = arg.strip_prefix(option).and_then(|arg| arg.strip_prefix('=')) {
			return Some(path);
		}
	}
	None
}

/// Builds every benchmark target with CodSpeed's cfg, as `cargo codspeed build` does, and
/// returns each with how Cargo launches it: `cargo bench` runs each through this executable as
/// its runner, which records the launch rather than running it. And each variable the build read,
/// as [`inputs::Units::env`] names it, and the rustflags the host gave it.
fn build(
	dir: &Path,
	args: &[String],
	workspace: &Path,
	export_root: Option<&Path>,
	mut note: impl FnMut(&Value) -> Result<(), String>,
) -> Result<Built, String> {
	let exe = crate::perf::helper()?;
	let exe = exe.to_str().ok_or("swole's own path is not UTF-8")?;
	// A launch's environment holds whatever secrets the caller exported, so it goes to a
	// directory only this user can read, removed once read.
	let env = variables(std::env::vars_os());
	// Cargo would run a runner a config sets for the target instead of swole's, so any
	// is refused before anything builds or runs.
	if let Some(source) = configured_runner(dir, args, &env)? {
		return Err(format!(
			"{source} sets a runner, which could run the benchmarks in place of swole's own"
		));
	}
	let captures = Scratch::create()?;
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
	// The linker variables changed for the build, at the values the build got, which a launch
	// gets back as the caller set them.
	#[cfg(unix)]
	let mut relinked: BTreeMap<String, String> = BTreeMap::new();
	// A Nix shell's empty `$out/lib` rpath would bake the checkout's path into each benchmark. The
	// shell's `$out` is `<dir>/outputs/out` under the directory it was entered from, which a base
	// `bench` builds in another worktree shares with the working tree's build, so both drop it.
	#[cfg(unix)]
	{
		let shell = env
			.get("out")
			.and_then(|out| Path::new(out).parent()?.parent())
			.filter(|dir| dir.is_dir());
		let mut linked = env.clone();
		for root in std::iter::once(workspace).chain(shell) {
			let changed = unused_rpaths(&linked, root)?;
			relinked.extend(changed.clone());
			linked.extend(changed.clone());
			cargo.envs(changed);
		}
	}
	let rustflags = rustflags(&mut cargo, dir, args, &env, &bench_flags(workspace)?)?;
	eprintln!("swole: building benchmarks in {}", dir.display());
	let mut child = cargo.spawn().map_err(|e| format!("cannot run cargo: {e}"))?;
	let stdout = child.stdout.take().expect("stdout is piped");
	let mut units = inputs::Units::default();
	let mut native = NativeInputs::default();
	let built = (|| {
		let mut targets = Vec::new();
		for line in BufReader::new(stdout).lines() {
			let line = line.map_err(|e| format!("cannot read cargo's output: {e}"))?;
			let message: Value =
				serde_json::from_str(&line).map_err(|e| format!("cargo printed a line not JSON ({e}): {line}"))?;
			note(&message)?;
			if let Some(root) = export_root {
				check_package(&message, root)?;
				native.note(&message)?;
			}
			units.note(&message)?;
			if let Some(target) = bench(&message)? {
				targets.push(target);
			}
		}
		Ok::<_, String>(targets)
	})();
	let built = match built {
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
	let (native_paths, pkg_config_scripts) = native.resolve(export_root.unwrap_or(dir), workspace)?;
	let mut launches = launches(captures)?;
	#[cfg(unix)]
	if !relinked.is_empty() {
		// A launch holds the caller's value, unless a Cargo `[env]` names the variable: Cargo then
		// resolves it by rules swole leaves to Cargo, so a probe with the caller's environment says
		// what the launch would have held.
		let configured = launch_env_keys(dir, args, &env)?;
		let overlap: Vec<String> = relinked
			.keys()
			.filter(|name| configured.contains(*name))
			.cloned()
			.collect();
		let mut restore = env.clone();
		if !overlap.is_empty() {
			let probed = probe_with_env(dir, args, &env, &overlap)?;
			let first = probed.first().ok_or("cargo ran no build script for the probe")?;
			for name in &overlap {
				match first.launch.get(name) {
					Some(value) => restore.insert(name.clone(), value.clone()),
					None => restore.remove(name),
				};
			}
		}
		for launch in launches.values_mut() {
			unlink(&mut launch.env, &restore, &relinked);
		}
	}
	// The fingerprint reads GLIBC_TUNABLES from swole's environment, so a Cargo `[env]`
	// that sets another would count under a label that does not describe it.
	let tunables = std::env::var("GLIBC_TUNABLES").ok();
	for launch in launches.values() {
		check_tunables(
			launch.env.get("GLIBC_TUNABLES").map(String::as_str),
			tunables.as_deref(),
		)?;
	}
	let reruns = units.reruns()?;
	if let Some(source) = configured_env(dir, args, &env, &reruns)? {
		return Err(format!(
			"{source} sets a variable a build script reruns on, whose value swole cannot tell from Cargo's \
			 configuration: export it instead, so swole hashes it into each benchmark's series"
		));
	}
	let read = Read {
		env: units.env(&env, &reruns)?,
		owned: units.outputs(),
		scratch: units.scratch(),
		native_paths,
		pkg_config_scripts,
	};
	let built = built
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
		.collect::<Result<_, String>>()?;
	Ok((built, read, rustflags))
}

fn check_package(message: &Value, root: &Path) -> Result<(), String> {
	if message["reason"] != "compiler-artifact" {
		return Ok(());
	}
	let id = message["package_id"]
		.as_str()
		.ok_or("cargo reported an artifact without a package id")?;
	// A lockfile pins registry and Git dependencies. Cargo's build messages identify the path
	// dependencies that the actual selectors activated, including those beyond the default features.
	if id.starts_with("path+") {
		let manifest = message["manifest_path"]
			.as_str()
			.ok_or("cargo reported a path package without a manifest")?;
		let resolved = Path::new(manifest)
			.canonicalize()
			.map_err(|e| format!("cannot resolve {manifest}: {e}"))?;
		if !resolved.starts_with(root) {
			return Err(format!("path dependency {manifest} is outside the checkout"));
		}
	}
	Ok(())
}

/// A build script that reports using pkg-config, and the inputs it declares to Cargo.
#[derive(Clone)]
pub(crate) struct PkgConfigScript {
	pub(crate) package: PathBuf,
	pub(crate) variables: BTreeSet<String>,
	pub(crate) watched: BTreeSet<PathBuf>,
}

#[derive(Default)]
struct NativeInputs {
	packages: BTreeMap<String, PathBuf>,
	scripts: Vec<Value>,
}

impl NativeInputs {
	fn note(&mut self, message: &Value) -> Result<(), String> {
		match message["reason"].as_str() {
			Some("compiler-artifact") if message["target"]["kind"][0] == "custom-build" => {
				let id = message["package_id"]
					.as_str()
					.ok_or("cargo omitted a build script's package id")?;
				let manifest = message["manifest_path"]
					.as_str()
					.ok_or("cargo omitted a build script's manifest")?;
				let package = Path::new(manifest)
					.parent()
					.ok_or("build script manifest has no package directory")?;
				self.packages.insert(id.to_owned(), package.to_owned());
			}
			Some("build-script-executed") => self.scripts.push(message.clone()),
			_ => {}
		}
		Ok(())
	}

	fn resolve(self, root: &Path, workspace: &Path) -> Result<(BTreeSet<PathBuf>, Vec<PkgConfigScript>), String> {
		let mut paths = BTreeSet::new();
		let mut pkg_config = Vec::new();
		for message in self.scripts {
			let id = message["package_id"]
				.as_str()
				.ok_or("cargo omitted a build script's package id")?;
			let package = self
				.packages
				.get(id)
				.ok_or_else(|| format!("cargo omitted the build script artifact for {id}"))?;
			let out = message["out_dir"]
				.as_str()
				.ok_or("cargo reported a build script without OUT_DIR")?;
			let (_, text) = inputs::build_script_output(Path::new(out))?;
			let out = Path::new(out)
				.canonicalize()
				.map_err(|e| format!("cannot resolve {out}: {e}"))?;
			let mut variables = BTreeSet::new();
			let mut watched = BTreeSet::new();
			for line in text.lines().map(str::trim) {
				let directive = line.strip_prefix("cargo::").or_else(|| line.strip_prefix("cargo:"));
				match directive.and_then(|line| line.split_once('=')) {
					Some(("rerun-if-env-changed", name)) if pkg_config_var(name) => {
						variables.insert(name.to_owned());
					}
					Some(("rerun-if-changed", path)) => {
						watched.insert(package.join(path));
					}
					_ => {}
				}
			}
			if !variables.is_empty() {
				pkg_config.push(PkgConfigScript {
					package: package.clone(),
					variables,
					watched,
				});
			}
			let linked = message["linked_paths"]
				.as_array()
				.ok_or("cargo reported a build script without linked paths")?;
			for entry in linked {
				let entry = entry.as_str().ok_or("cargo reported a non-string link path")?;
				let path = match entry.split_once('=') {
					Some(("native" | "all", path)) => path,
					Some(("dependency" | "crate" | "framework", _)) => continue,
					_ => entry,
				};
				// Cargo invokes rustc from the workspace, even when a build script runs in its package.
				let lookup = Path::new(path);
				let path = workspace.join(lookup);
				let resolved = match path.canonicalize() {
					Ok(resolved) => resolved,
					Err(err) if err.kind() == std::io::ErrorKind::NotFound => path.clone(),
					Err(err) => return Err(format!("cannot resolve link path {}: {err}", path.display())),
				};
				if !resolved.starts_with(root) && !resolved.starts_with(&out) {
					paths.insert(path.strip_prefix(workspace).unwrap_or(lookup).to_owned());
				}
			}
		}
		Ok((paths, pkg_config))
	}
}

/// A variable that controls pkg-config, including the Rust pkg-config crate's targeted forms.
pub(crate) fn pkg_config_var(name: &str) -> bool {
	let base = name
		.strip_prefix("HOST_")
		.or_else(|| name.strip_prefix("TARGET_"))
		.unwrap_or(name);
	base == "PKG_CONFIG" || base.starts_with("PKG_CONFIG_") || name.ends_with("_NO_PKG_CONFIG")
}

fn bench_flags(workspace: &Path) -> Result<Flags, String> {
	Ok(Flags {
		fallback: remap(workspace)?,
		last: FLAGS.iter().map(|flag| (*flag).to_owned()).collect(),
	})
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
	Ok(Some(Target { name, executable }))
}

/// The benchmark targets a build made, each with how Cargo launches it, what it read and wrote,
/// and the rustflags the host gave it.
type Built = (Vec<(Target, Launch)>, Read, HostFlags);

/// What a build read and wrote.
#[derive(Clone, Default)]
struct Read {
	/// Each variable it read, as [`inputs::Units::env`] names it.
	env: BTreeSet<String>,
	/// Each directory whose paths belong to the checkout or the build, not the host: the
	/// workspace's root, whichever directory swole runs in, and what [`inputs::Units::outputs`]
	/// names.
	owned: BTreeMap<PathBuf, String>,
	/// Where its benchmarks' setup writes scratch files, as [`inputs::Units::scratch`] names it.
	scratch: BTreeSet<PathBuf>,
	/// External native library directories reported by Cargo's build scripts during an export.
	native_paths: BTreeSet<PathBuf>,
	pkg_config_scripts: Vec<PkgConfigScript>,
}

/// What `target` is written with and the benchmarks it runs, as it names them when nothing
/// measures it, or `None` when it ran none.
fn list(target: &Target, launch: &Launch, root: &Path) -> Result<Option<(Harness, Vec<String>)>, String> {
	run_list(target, &mut list_command(target, launch, root), "")
}

/// The command that has `target` list its benchmarks.
fn list_command(target: &Target, launch: &Launch, root: &Path) -> Command {
	let mut command = launch.command(&target.executable, root);
	command
		.env("CODSPEED_PROCESS_ISOLATION", "false")
		// A harness target lists without running any benchmark; a target of CodSpeed's crates
		// ignores it, and runs each once, which its listing is.
		.env(HARNESS_LIST, "1")
		.env_remove(CODSPEED_ONLY)
		.env_remove(HARNESS_ONLY)
		.stdin(Stdio::null());
	command
}

/// Runs `command`, `target`'s listing, `under` whatever it runs under, and reads what it listed.
fn run_list(target: &Target, command: &mut Command, under: &str) -> Result<Option<(Harness, Vec<String>)>, String> {
	let out = command
		.output()
		.map_err(|e| format!("cannot run benchmark target {}{under}: {e}", target.name))?;
	listed_output(target, out, under)
}

fn listed_output(
	target: &Target,
	out: std::process::Output,
	under: &str,
) -> Result<Option<(Harness, Vec<String>)>, String> {
	if !out.status.success() {
		return Err(format!(
			"benchmark target {} failed listing its benchmarks{under} ({}):\n{}{}",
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
	let release = stdout
		.lines()
		.rev()
		.find_map(|line| line.strip_prefix(HARNESS_LISTED_VERSION));
	// A benchmark's own `Skipping:` line is not CodSpeed's, which follows CodSpeed's header.
	let starts = |prefix: &str| stdout.lines().any(|line| line.starts_with(prefix));
	let is_codspeed = !codspeed.is_empty() || (starts(CODSPEED_HARNESS) && starts(CODSPEED_SKIPPED));
	match (!harness.is_empty() || release.is_some(), is_codspeed) {
		(false, false) => Ok(None),
		(true, false) => {
			// The last, which the harness prints right before its names, after any line of a
			// benchmark's own as its args evaluate.
			same_release(release)?;
			Ok(Some((Harness::Swole, harness)))
		}
		(false, true) => Ok(Some((Harness::CodSpeed, codspeed))),
		(true, true) => Err("it ran benchmarks through both swole and CodSpeed's crates".to_owned()),
	}
}

/// Fails unless `harness`, the version a harness target's listing printed, is this runner's own:
/// the protocol between them is private, and changes in any release.
fn same_release(harness: Option<&str>) -> Result<(), String> {
	let runner = env!("CARGO_PKG_VERSION");
	let (harness, install) = match harness {
		Some(harness) if harness == runner => return Ok(()),
		Some(harness) => (format!("swole's harness {harness}"), harness),
		None => (
			"a swole harness that predates the check, which prints no version,".to_owned(),
			"<the swole version Cargo.lock holds>",
		),
	};
	Err(format!(
		"it was built with {harness} but swole {runner} runs it, and the two must come from the same release. \
		 For Git builds, use the same revision for both. For registry builds, change the workspace's `swole` \
		 requirement to \"={runner}\" (`cargo update -p swole` cannot move an exact pin) or install the matching \
		 runner with `cargo install cargo-swole --version {install}`"
	))
}

/// Writes to `dir` a workspace of members `a`, `h`, `m`, and `o`, beside a package `ext` outside
/// it: `a` has benchmarks, features, and renamed, `dep:`-suppressed, and outside dependencies,
/// and `o`'s benchmark `w` requires its feature `f`, which only the proc macro `m`'s build script
/// turns on, in `o`'s host build.
#[cfg(test)]
pub(crate) fn fixture(dir: &Path) {
	let _ = std::fs::remove_dir_all(dir);
	let write = |path: &str, contents: &str| {
		let path = dir.join(path);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(path, contents).unwrap();
	};
	write(
		"Cargo.toml",
		"[workspace]\nmembers = [\"a\", \"h\", \"m\", \"o\"]\nexclude = [\"ext\"]\nresolver = \"3\"\n",
	);
	write(
		"a/Cargo.toml",
		"[package]\nname = \"a\"\nedition = \"2024\"\n\n\
		 [dependencies]\no = { path = \"../o\", optional = true }\n\
		 hidden = { path = \"../h\", package = \"h\", optional = true }\n\
		 renamed = { path = \"../ext\", package = \"ext\" }\n\n\
		 [features]\ndefault = [\"bench\"]\nbench = []\nquiet = [\"dep:hidden\"]\n\n\
		 [[bench]]\nname = \"x\"\nharness = false\nrequired-features = [\"bench\"]\n\n\
		 [[bench]]\nname = \"y\"\nharness = false\n",
	);
	write("a/src/lib.rs", "");
	write("a/benches/x.rs", "fn main() {}\n");
	write("a/benches/y.rs", "fn main() {}\n");
	write(
		"o/Cargo.toml",
		"[package]\nname = \"o\"\nedition = \"2024\"\n\n[features]\nf = []\n\n\
		 [[bench]]\nname = \"w\"\nharness = false\nrequired-features = [\"f\"]\n",
	);
	write("o/src/lib.rs", "");
	write("o/benches/w.rs", "fn main() {}\n");
	// A proc macro whose build script alone turns on `o`'s feature `f`, in `o`'s host build.
	write(
		"m/Cargo.toml",
		"[package]\nname = \"m\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n\n\
		 [dependencies]\no = { path = \"../o\" }\n\n\
		 [build-dependencies]\no = { path = \"../o\", features = [\"f\"] }\n",
	);
	write("m/src/lib.rs", "");
	write("m/build.rs", "fn main() {}\n");
	write("h/Cargo.toml", "[package]\nname = \"h\"\nedition = \"2024\"\n");
	write("h/src/lib.rs", "");
	write(
		"ext/Cargo.toml",
		"[package]\nname = \"ext\"\nedition = \"2024\"\n\n[features]\ne = []\n",
	);
	write("ext/src/lib.rs", "");
}

#[cfg(test)]
mod tests {
	#[cfg(windows)]
	#[test]
	fn finds_a_variable_by_any_case_on_windows() {
		let env = variables(
			[("cargo_home", "home"), ("Path", "bin")]
				.into_iter()
				.map(|(key, value)| (key.into(), value.into())),
		);
		assert_eq!(env.get("CARGO_HOME").map(String::as_str), Some("home"));
		assert_eq!(env.get("PATH").map(String::as_str), Some("bin"));
	}

	use super::*;

	#[cfg(unix)]
	#[test]
	fn workspace_layout_keeps_the_spelling_of_an_explicit_target_directory() {
		let fixture = Fixture::new(&[]);
		let dir = fixture.dir();
		let args = ["--target-dir".to_owned(), "./custom".to_owned()];
		let (_, target) = workspace_layout(&dir, &args).unwrap();
		assert_eq!(target.as_os_str(), dir.join("./custom").as_os_str());
	}

	#[test]
	fn pairs_a_benchmark_named_with_backslashes() {
		assert_eq!(portable(r"benches\a.rs::m::f[x\y]"), r"benches/a.rs::m::f[x\y]");
		assert_eq!(portable("benches/a.rs::f"), "benches/a.rs::f");
		assert_eq!(key(r"benches\a.rs::f") == "benches/a.rs::f", cfg!(windows));
	}

	#[test]
	fn refuses_two_benchmarks_named_alike_whichever_separates_their_file() {
		let mut seen = BTreeMap::new();
		claim(&mut seen, "benches/a.rs::f", portable).unwrap();
		claim(&mut seen, "benches/b.rs::f", portable).unwrap();
		let err = claim(&mut seen, r"benches\a.rs::f", portable).unwrap_err();
		assert!(err.contains(r"benches/a.rs::f and benches\a.rs::f"), "{err}");
		assert_eq!(
			claim(&mut seen, "benches/b.rs::f", portable),
			Err("two benchmarks are named benches/b.rs::f".to_owned())
		);
	}

	#[test]
	#[cfg(unix)]
	fn remaps_the_workspace_by_each_path_it_goes_by() {
		let dir = std::env::temp_dir().join(format!("swole-remap-{}", std::process::id()));
		let real = dir.join("a real dir");
		std::fs::create_dir_all(&real).unwrap();
		let link = dir.join("link");
		std::os::unix::fs::symlink(&real, &link).unwrap();
		let canonical = real.canonicalize().unwrap();
		let flag = |path: &Path| format!("--remap-path-prefix={}={WORKSPACE}", path.display());
		assert_eq!(remap(&link).unwrap(), [flag(&link), flag(&canonical)]);
		assert_eq!(remap(&canonical).unwrap(), [flag(&canonical)]);
		assert!(remap(&dir.join("gone")).is_err());
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn orders_flags_so_the_callers_remaps_win_and_swoles_codegen_does() {
		let strings = |flags: &[&str]| flags.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>();
		let flags = Flags {
			fallback: strings(&["--remap-path-prefix=/w/p=/workspace"]),
			last: strings(&["-Cdebuginfo=limited"]),
		};
		assert_eq!(
			flags.around(strings(&["--remap-path-prefix=/w=/src", "-Cdebuginfo=2"])),
			strings(&[
				"--remap-path-prefix=/w/p=/workspace",
				"--remap-path-prefix=/w=/src",
				"-Cdebuginfo=2",
				"-Cdebuginfo=limited"
			])
		);
	}

	#[test]
	fn lists_each_benchmark_a_target_ran() {
		let out = "Harness: codspeed-criterion-compat v6.0.0\nChecked: benches/a.rs::g::f[1]\nSkipping: benches/a.rs::c (CodSpeed doesn't support custom iterations)\nChecked: benches/a.rs::g::h\n";
		let (harness, names) = ran(out).unwrap().unwrap();
		assert_eq!(harness, Harness::CodSpeed);
		assert_eq!(names, ["benches/a.rs::g::f[1]", "benches/a.rs::g::h"]);
		let version = format!("\nswole version {}\n", env!("CARGO_PKG_VERSION"));
		assert_eq!(ran(&version).unwrap(), Some((Harness::Swole, Vec::new())));
		let out = format!(
			"a benchmark's own line{version}swole ran benches/a.rs::f[1]\nswole ran benches/a.rs::m::g\nlast time swole ran this benchmark\n"
		);
		let (harness, names) = ran(&out).unwrap().unwrap();
		assert_eq!(harness, Harness::Swole);
		assert_eq!(names, ["benches/a.rs::f[1]", "benches/a.rs::m::g"]);
		assert_eq!(ran("Harness: codspeed-criterion-compat v6.0.0\n").unwrap(), None);
		let skipped = "Harness: codspeed-criterion-compat v6.0.0\nSkipping: benches/a.rs::c (CodSpeed doesn't support custom iterations)\n";
		assert_eq!(ran(skipped).unwrap(), Some((Harness::CodSpeed, Vec::new())));
		let own = format!("Skipping: a warm-up{version}swole ran benches/a.rs::f\n");
		assert_eq!(
			ran(&own).unwrap(),
			Some((Harness::Swole, vec!["benches/a.rs::f".to_owned()]))
		);
		let both = "swole ran benches/a.rs::f\nChecked: benches/a.rs::g\n";
		assert!(ran(both).unwrap_err().contains("both"));
		let old = ran("swole ran benches/a.rs::f\n").unwrap_err();
		assert!(old.contains("predates"), "{old}");
		let other = ran("swole version 0.0.1\nswole ran benches/a.rs::f\n").unwrap_err();
		// A benchmark's own line that looks like the record comes before the harness's.
		let own = format!("swole version 0.0.1{version}swole ran benches/a.rs::f\n");
		assert!(ran(&own).is_ok());
		assert!(other.contains("--version 0.0.1"), "{other}");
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
	#[cfg(unix)]
	fn drops_only_rpaths_that_name_nothing_in_the_workspace() {
		let scratch = Scratch::create().unwrap();
		let root = &scratch.0;
		std::fs::create_dir_all(root.join("lib")).unwrap();
		// A path through a link, as a checkout's target directory can be, still names the workspace.
		let outside = Scratch::create().unwrap();
		let link = outside.0.join("link");
		std::os::unix::fs::symlink(root, &link).unwrap();
		let (r, kept) = (root.display(), "-rpath /nix/store/x-glibc/lib -L/nix/store/x/lib");
		let env: BTreeMap<String, String> = [
			("NIX_LDFLAGS", format!("-rpath {r}/outputs/out/lib  {kept}")),
			(
				"NIX_LDFLAGS_FOR_BUILD",
				format!("-rpath {}/outputs/out/lib {kept}", link.display()),
			),
			(
				"NIX_LDFLAGS_FOR_TARGET",
				format!("-rpath={r}/outputs/out/lib -rpath {r}/lib"),
			),
			("NIX_LDFLAGS_x86_64_unknown_linux_gnu", kept.to_owned()),
			("RUSTFLAGS", format!("-rpath {r}/outputs/out/lib")),
		]
		.into_iter()
		.map(|(name, value)| (name.to_owned(), value))
		.collect();
		let changed = unused_rpaths(&env, root).unwrap();
		let expected: BTreeMap<String, String> = [
			("NIX_LDFLAGS", kept.to_owned()),
			("NIX_LDFLAGS_FOR_BUILD", kept.to_owned()),
			("NIX_LDFLAGS_FOR_TARGET", format!("-rpath {r}/lib")),
		]
		.into_iter()
		.map(|(name, value)| (name.to_owned(), value))
		.collect();
		assert_eq!(changed, expected);
	}

	#[test]
	#[cfg(unix)]
	fn gives_a_launch_back_only_the_linker_flags_swole_changed() {
		let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
			pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
		};
		let caller = map(&[("NIX_LDFLAGS", "-rpath /w/outputs/out/lib -L/x"), ("OTHER", "1")]);
		let set = map(&[("NIX_LDFLAGS", "-L/x"), ("NIX_LDFLAGS_FOR_BUILD", "-L/y")]);
		// The build's values reached the launch: it gets the caller's back, or none it had none of.
		let mut launch = map(&[
			("NIX_LDFLAGS", "-L/x"),
			("NIX_LDFLAGS_FOR_BUILD", "-L/y"),
			("OTHER", "1"),
		]);
		unlink(&mut launch, &caller, &set);
		assert_eq!(launch, caller);
		// A launch whose value is no longer the build's, as one a Cargo `[env]` set, keeps it.
		let mut launch = map(&[("NIX_LDFLAGS", "-L/configured"), ("OTHER", "1")]);
		unlink(&mut launch, &caller, &set);
		assert_eq!(launch, map(&[("NIX_LDFLAGS", "-L/configured"), ("OTHER", "1")]));
	}

	#[test]
	#[cfg(unix)]
	fn adds_rustflags_to_the_source_cargo_reads() {
		let scratch = Scratch::create().unwrap();
		let root = &scratch.0;
		std::fs::create_dir_all(root.join(".cargo")).unwrap();
		let home = root.join("home");
		std::fs::create_dir_all(&home).unwrap();
		let config = root.join(".cargo/config.toml");
		let flags = ["--remap-path-prefix=/w=${workspace}".to_owned()];
		let added = |env: &[(&str, &str)]| {
			let mut env: BTreeMap<String, String> =
				env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
			env.insert("CARGO_HOME".to_owned(), home.to_str().unwrap().to_owned());
			let mut cargo = Command::new("cargo");
			let restore = add_rustflags(&mut cargo, root, &[], &env, &flags)?;
			let args: Vec<String> = cargo.get_args().map(|arg| arg.to_str().unwrap().to_owned()).collect();
			let encoded = cargo
				.get_envs()
				.find(|(name, _)| *name == "CARGO_ENCODED_RUSTFLAGS")
				.and_then(|(_, value)| value.map(|value| value.to_str().unwrap().to_owned()));
			assert_eq!(restore, encoded);
			Ok::<_, String>((args, encoded))
		};
		let remap = r#"["--remap-path-prefix=/w=${workspace}"]"#;
		// The environment's rustflags win, and keep their own.
		let (args, encoded) = added(&[("RUSTFLAGS", "-Copt-level=1  -Cdebuginfo=0")]).unwrap();
		assert!(args.is_empty());
		assert_eq!(
			encoded.unwrap(),
			"-Copt-level=1\x1f-Cdebuginfo=0\x1f--remap-path-prefix=/w=${workspace}"
		);
		let (_, encoded) = added(&[("CARGO_ENCODED_RUSTFLAGS", "@args\x1f-a b"), ("RUSTFLAGS", "-x")]).unwrap();
		assert_eq!(encoded.unwrap(), "@args\x1f-a b\x1f--remap-path-prefix=/w=${workspace}");
		// Nothing configured, or `build.rustflags` as a list: Cargo merges the `--config`'s list.
		assert_eq!(
			added(&[]).unwrap(),
			(vec!["--config".to_owned(), format!("build.rustflags={remap}")], None)
		);
		std::fs::write(&config, "[build]\nrustflags = [\"-a\"]\n").unwrap();
		assert_eq!(added(&[]).unwrap().0[1], format!("build.rustflags={remap}"));
		// A target's own key would shadow `build.rustflags`; a `cfg` key that every target matches
		// joins whichever target keys do.
		std::fs::write(&config, "[target.'cfg(unix)']\nrustflags = [\"-a\"]\n").unwrap();
		assert_eq!(
			added(&[]).unwrap().0[1],
			format!("target.'cfg(all())'.rustflags={remap}")
		);
		assert!(
			added(&[("CARGO_BUILD_RUSTFLAGS", "-b")])
				.unwrap_err()
				.contains("--no-cache")
		);
		// Which one a target reads, a string list, and both at once are refused.
		for text in [
			"[build]\nrustflags = \"-a\"\n",
			"[build]\nrustflags = [\"-a\"]\n[target.x86_64-unknown-linux-gnu]\nrustflags = [\"-b\"]\n",
		] {
			std::fs::write(&config, text).unwrap();
			assert!(added(&[]).unwrap_err().contains("--no-cache"), "{text}");
		}
		std::fs::remove_file(&config).unwrap();
		assert_eq!(
			added(&[("CARGO_BUILD_RUSTFLAGS", "-b")]).unwrap().1.unwrap(),
			"-b\x1f--remap-path-prefix=/w=${workspace}"
		);
	}

	#[test]
	fn finds_where_a_config_sets_a_runner() {
		let scratch = Scratch::create().unwrap();
		let root = &scratch.0;
		let inner = root.join("ws/crate");
		std::fs::create_dir_all(&inner).unwrap();
		std::fs::create_dir_all(root.join(".cargo")).unwrap();
		let config = root.join(".cargo/config.toml");
		// A Cargo home of its own, so this host's configuration never reaches the lookup.
		let home = root.join("home");
		std::fs::create_dir_all(&home).unwrap();
		let env = BTreeMap::from([("CARGO_HOME".to_owned(), home.to_str().unwrap().to_owned())]);
		for (text, sets) in [
			("[target.x86_64-unknown-linux-gnu]\nrunner = \"wrap\"\n", true),
			("[target.'cfg(unix)']\nrunner = [\"w\"]\n", true),
			("[target.x86_64-unknown-linux-gnu]\nlinker = \"l\"\n", false),
			("[build]\njobs = 4\n", false),
		] {
			std::fs::write(&config, text).unwrap();
			// Found through the canonical path, as target/ may be a link.
			let config = config.canonicalize().unwrap();
			let found = configured_runner(&inner, &[], &env).unwrap();
			assert_eq!(found.as_deref(), sets.then_some(config.to_str().unwrap()), "{text}");
		}
		let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		std::fs::remove_file(&config).unwrap();
		let found = configured_runner(&inner, &args(&["--config", "target.x.runner='w'"]), &env).unwrap();
		assert_eq!(found.as_deref(), Some("--config target.x.runner='w'"));

		// An include, in each of its forms, read relative to the including file.
		let flags = root.join(".cargo/flags.toml");
		std::fs::write(&flags, "[target.x]\nrunner = \"w\"\n").unwrap();
		let flags = flags.canonicalize().unwrap();
		for text in [
			"include = \"flags.toml\"\n",
			"include = [\"absent.toml\", \"flags.toml\"]\n",
			"include = [{ path = \"flags.toml\", optional = true }]\n",
		] {
			std::fs::write(&config, text).unwrap();
			let found = configured_runner(&inner, &[], &env).unwrap();
			assert_eq!(found.as_deref(), Some(flags.to_str().unwrap()), "{text}");
		}
		std::fs::remove_file(&config).unwrap();

		// A relative --config file is the build directory's, not the runner's.
		std::fs::write(inner.join("extra.toml"), "include = \"../../.cargo/flags.toml\"\n").unwrap();
		let found = configured_runner(&inner, &args(&["--config", "extra.toml"]), &env).unwrap();
		let found = Path::new(&found.unwrap()).canonicalize().unwrap();
		assert_eq!(found, flags);
		std::fs::remove_file(inner.join("extra.toml")).unwrap();
		std::fs::remove_file(&flags).unwrap();

		// Where both files are, Cargo reads `config` alone.
		let legacy = root.join(".cargo/config");
		std::fs::write(&legacy, "[build]\njobs = 4\n").unwrap();
		std::fs::write(&config, "[target.x]\nrunner = \"w\"\n").unwrap();
		assert_eq!(configured_runner(&inner, &[], &env).unwrap(), None);
		std::fs::write(&legacy, "[target.x]\nrunner = \"w\"\n").unwrap();
		let legacy = legacy.canonicalize().unwrap();
		let found = configured_runner(&inner, &[], &env).unwrap();
		assert_eq!(found.as_deref(), Some(legacy.to_str().unwrap()));
		std::fs::remove_file(&legacy).unwrap();
		std::fs::remove_file(&config).unwrap();

		// Cargo's home is read last.
		std::fs::write(home.join("config.toml"), "[target.x]\nrunner = \"w\"\n").unwrap();
		let found = configured_runner(&inner, &[], &env).unwrap();
		assert!(Path::new(&found.unwrap()).ends_with("home/config.toml"));
		// An empty CARGO_HOME is unset, so the home is HOME's `.cargo`.
		let empty = BTreeMap::from([
			("CARGO_HOME".to_owned(), String::new()),
			(
				if cfg!(windows) { "USERPROFILE" } else { "HOME" }.to_owned(),
				home.to_str().unwrap().to_owned(),
			),
		]);
		assert_eq!(configured_runner(&inner, &[], &empty).unwrap(), None);
		std::fs::create_dir_all(home.join(".cargo")).unwrap();
		std::fs::rename(home.join("config.toml"), home.join(".cargo/config.toml")).unwrap();
		let found = configured_runner(&inner, &[], &empty).unwrap();
		assert!(Path::new(&found.unwrap()).ends_with("home/.cargo/config.toml"));
		std::fs::remove_dir_all(home.join(".cargo")).unwrap();

		// A string runner for one triple, whose type a `--config` override must match, as the
		// nearest file that sets it gives it.
		std::fs::write(&config, "[target.x86_64-unknown-linux-gnu]\nrunner = \"wrap\"\n").unwrap();
		assert!(string_runner(&inner, &env, "x86_64-unknown-linux-gnu").unwrap());
		assert!(!string_runner(&inner, &env, "aarch64-unknown-linux-gnu").unwrap());
		std::fs::write(&config, "[target.x86_64-unknown-linux-gnu]\nrunner = [\"wrap\"]\n").unwrap();
		assert!(!string_runner(&inner, &env, "x86_64-unknown-linux-gnu").unwrap());
		std::fs::remove_file(&config).unwrap();

		// Only a `--config` is what cargo-config2 cannot see.
		std::fs::write(&config, "[build]\ntarget = \"x\"\n").unwrap();
		assert_eq!(configured_cli(&inner, &[], Setting::Target).unwrap(), None);
		let found = configured_cli(&inner, &args(&["--config", "build.target='x'"]), Setting::Target).unwrap();
		assert_eq!(found.as_deref(), Some("--config build.target='x'"));
		let found = configured_cli(&inner, &args(&["--config", "target.x.runner='w'"]), Setting::Runner).unwrap();
		assert_eq!(found.as_deref(), Some("--config target.x.runner='w'"));
		std::fs::remove_file(&config).unwrap();

		// A runner from the environment, for any target.
		let runner = |env: &BTreeMap<String, String>| configured_runner(&inner, &[], env).unwrap();
		std::fs::write(&config, "[target.wasm32-unknown-unknown]\nlinker = \"l\"\n").unwrap();
		assert_eq!(runner(&env), None);
		let key = "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER";
		let found = runner(&BTreeMap::from([(key.to_owned(), "w".to_owned())]));
		assert_eq!(found, Some(format!("the environment's {key}")));
		std::fs::remove_file(&config).unwrap();

		// An `[env]` entry for a variable a build script reruns on, and only such a one.
		let reruns = BTreeSet::from(["AWS_LC_SYS_NO_JITTER_ENTROPY".to_owned()]);
		let env_set = |text: &str| {
			std::fs::write(&config, text).unwrap();
			configured_env(&inner, &[], &env, &reruns).unwrap()
		};
		let found = env_set("[env]\nAWS_LC_SYS_NO_JITTER_ENTROPY = { value = \"1\", force = true }\n").unwrap();
		assert!(found.ends_with("'s [env] AWS_LC_SYS_NO_JITTER_ENTROPY"), "{found}");
		assert_eq!(env_set("[env]\nUNREAD = \"1\"\n"), None);
		std::fs::remove_file(&config).unwrap();

		// An include cycle is refused rather than followed forever.
		std::fs::write(&config, "include = \"config.toml\"\n").unwrap();
		let err = configured_runner(&inner, &[], &env).unwrap_err();
		assert!(err.ends_with("includes itself"), "{err}");
		std::fs::remove_file(&config).unwrap();
	}

	/// No flags of swole's own around the host's.
	fn no_flags() -> Flags {
		Flags {
			fallback: Vec::new(),
			last: Vec::new(),
		}
	}

	/// What a build for `target` gets, as Cargo's probe reports it.
	fn probed(target: &str, flags: &[&str], features: &[&str], rustc: &str) -> Probed {
		let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect();
		Probed {
			target: target.to_owned(),
			flags: owned(flags),
			features: owned(features),
			rustc: PathBuf::from(rustc),
			launch: BTreeMap::new(),
		}
	}

	/// The host triple of the compiler on the `PATH`, which is installed.
	fn host() -> String {
		let version = Command::new("rustc").arg("-vV").output().unwrap().stdout;
		String::from_utf8(version)
			.unwrap()
			.lines()
			.find_map(|line| line.strip_prefix("host: "))
			.unwrap()
			.to_owned()
	}

	/// A crate to build, under a root with a Cargo home of its own, so this host's configuration
	/// never reaches the build.
	struct Fixture {
		root: PathBuf,
	}

	impl Drop for Fixture {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.root);
		}
	}

	impl Fixture {
		/// Writes `files`, paths under the root, among them `home/config.toml` and `ws/crate/`'s
		/// and its parents' `.cargo/config.toml`.
		fn new(files: &[(&str, &str)]) -> Self {
			static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
			let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
			let root = std::env::temp_dir().join(format!("swole-fixture-{}-{n}", std::process::id()));
			let manifest = "[package]\nname = \"fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\nresolver = \"2\"\n";
			for (path, text) in [("ws/crate/Cargo.toml", manifest), ("ws/crate/src/lib.rs", "")]
				.into_iter()
				.chain(files.iter().copied())
			{
				let path = root.join(path);
				std::fs::create_dir_all(path.parent().unwrap()).unwrap();
				std::fs::write(path, text).unwrap();
			}
			Self { root }
		}

		fn dir(&self) -> PathBuf {
			self.root.join("ws/crate")
		}

		/// The environment a build runs in: its Cargo home, the `PATH` to find Cargo on, and `extra`.
		fn env(&self, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
			let home = self.root.join("home");
			let mut env = BTreeMap::from([
				("CARGO_HOME".to_owned(), home.to_str().unwrap().to_owned()),
				("PATH".to_owned(), std::env::var("PATH").unwrap()),
			]);
			// Keep the toolchain's environment, including MSVC discovery and Rustup's selected
			// toolchain. The fixture supplies its own Cargo configuration and rustflags.
			#[cfg(windows)]
			env.extend(std::env::vars().filter(|(key, _)| {
				!key.to_ascii_uppercase().starts_with("CARGO")
					&& !matches!(
						key.as_str(),
						"RUSTFLAGS" | "RUSTC" | "RUSTC_WRAPPER" | "RUSTC_WORKSPACE_WRAPPER"
					)
			}));
			env.extend(
				extra
					.iter()
					.map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
			);
			env
		}

		/// The `--cfg` flags Cargo builds the crate with, in order: the oracle for what swole
		/// merges, since Cargo is what decides which flags a build gets.
		fn cargo_cfgs(&self, env: &BTreeMap<String, String>, args: &[&str]) -> Vec<String> {
			let output = Command::new("cargo")
				.args(["build", "-v", "--offline"])
				.args(args)
				.current_dir(self.dir())
				.env_clear()
				.env("PATH", std::env::var_os("PATH").unwrap())
				.env("CARGO_TARGET_DIR", self.root.join("target"))
				.envs(env)
				.output()
				.unwrap();
			let stderr = String::from_utf8_lossy(&output.stderr);
			assert!(output.status.success(), "{stderr}");
			// Cargo may launch rustc through the shared compiler cache.
			let running = stderr
				.lines()
				.find(|line| line.trim_start().starts_with("Running `") && line.contains(" --crate-name fixture "))
				.unwrap_or_else(|| panic!("Cargo reported no compiler invocation for fixture: {stderr}"));
			running
				.split(' ')
				.filter(|flag| flag.starts_with("--cfg=m"))
				.map(|flag| flag.trim_end_matches('`').to_owned())
				.collect()
		}

		/// The rustflags the host gives the build, as swole reads them.
		fn swole_flags(&self, env: &BTreeMap<String, String>, args: &[&str]) -> HostFlags {
			let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
			rustflags(&mut Command::new("cargo"), &self.dir(), &args, env, &no_flags()).unwrap()
		}

		/// The `--cfg` flags swole reads for the same build.
		fn swole_cfgs(&self, env: &BTreeMap<String, String>, args: &[&str]) -> Vec<String> {
			let given = self.swole_flags(env, args);
			given
				.flags
				.into_iter()
				.filter(|flag| flag.starts_with("--cfg=m"))
				.collect()
		}
	}

	/// Asserts that Cargo builds the fixture with `expected` among its flags, and swole merges the same.
	fn agrees_with_cargo(files: &[(&str, &str)], env: &[(&str, &str)], args: &[&str], expected: &[&str]) {
		let fixture = Fixture::new(files);
		let env = fixture.env(env);
		let cargo = fixture.cargo_cfgs(&env, args);
		assert_eq!(cargo, expected, "Cargo's own");
		assert_eq!(fixture.swole_cfgs(&env, args), expected, "swole's");
	}

	#[test]
	fn merges_the_target_flags_of_every_source_as_cargo_does() {
		let host = host();
		let triple_key = format!("CARGO_TARGET_{}_RUSTFLAGS", host.to_uppercase().replace('-', "_"));
		let at = |table: &str, flags: &str| format!("[{table}]\nrustflags = {flags}\n");
		let files = [
			(
				"home/config.toml",
				at("target.'cfg(target_pointer_width = \"64\")'", "[\"--cfg=m_home_unix\"]"),
			),
			(
				"ws/.cargo/config.toml",
				at(&format!("target.{host}"), "[\"--cfg=m_ws_triple\"]")
					+ &at("target.'cfg(target_pointer_width = \"64\")'", "[\"--cfg=m_ws_unix\"]")
					+ &at("target.'cfg(all())'", "[\"--cfg=m_ws_all\"]")
					+ &at("target.'cfg(any())'", "[\"--cfg=m_ws_windows\"]")
					+ &at("build", "[\"--cfg=m_ws_build\"]"),
			),
			(
				"ws/crate/.cargo/config.toml",
				// The string form of a list is no mix with the lists the files above hold.
				at(&format!("target.{host}"), "[\"--cfg=m_crate_triple\"]")
					+ &at(
						"target.'cfg(not(any()))'",
						"\"--cfg=m_crate_not_windows --cfg=m_crate_not_windows2\"",
					),
			),
		];
		let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
		// Every matching entry, the triple's first, then the cfgs' in the order of their keys, each
		// joined from the lowest source up: and `build.rustflags` is no part of it.
		let joined = [
			"--cfg=m_ws_triple",
			"--cfg=m_crate_triple",
			"--cfg=m_ws_all",
			"--cfg=m_crate_not_windows",
			"--cfg=m_crate_not_windows2",
			"--cfg=m_home_unix",
			"--cfg=m_ws_unix",
		];
		agrees_with_cargo(&files, &[], &[], &joined);
		// A `--config` is the highest source, and the environment's flags sit between it and the files.
		let cli = format!("target.{host}.rustflags=['--cfg=m_cli_triple']");
		let unix = "target.'cfg(target_pointer_width = \"64\")'.rustflags=['--cfg=m_cli_unix']";
		let env = [(triple_key.as_str(), "--cfg=m_env_triple")];
		agrees_with_cargo(
			&files,
			&env,
			&["--config", &cli, "--config", unix],
			&[
				"--cfg=m_ws_triple",
				"--cfg=m_crate_triple",
				"--cfg=m_env_triple",
				"--cfg=m_cli_triple",
				"--cfg=m_ws_all",
				"--cfg=m_crate_not_windows",
				"--cfg=m_crate_not_windows2",
				"--cfg=m_home_unix",
				"--cfg=m_ws_unix",
				"--cfg=m_cli_unix",
			],
		);
		// An explicit target is the one whose entries apply.
		agrees_with_cargo(&files, &[], &["--target", &host], &joined);
		agrees_with_cargo(&files, &[("CARGO_BUILD_TARGET", &host)], &[], &joined);
	}

	#[test]
	fn merges_build_flags_and_includes_as_cargo_does() {
		let files = [
			("home/config.toml", "[build]\nrustflags = [\"--cfg=m_home\"]\n"),
			(
				"ws/.cargo/config.toml",
				"include = [\"flags.toml\"]\n[build]\nrustflags = [\"--cfg=m_ws\"]\n",
			),
			("ws/.cargo/flags.toml", "[build]\nrustflags = [\"--cfg=m_include\"]\n"),
			(
				"ws/crate/.cargo/config.toml",
				"[build]\nrustflags = [\"-C\", \"opt-level=1\", \"--cfg=m_crate\"]\n",
			),
			("ws/crate/extra.toml", "[build]\nrustflags = [\"--cfg=m_extra\"]\n"),
		];
		// Where no target sets any, `build.rustflags` of every source, the includes below the file
		// including them, and the environment's after the files'.
		let cli = "build.rustflags=['--cfg=m_cli']";
		let expected = [
			"--cfg=m_home",
			"--cfg=m_include",
			"--cfg=m_ws",
			"--cfg=m_crate",
			"--cfg=m_env",
			"--cfg=m_extra",
			"--cfg=m_cli",
		];
		let env = [("CARGO_BUILD_RUSTFLAGS", "--cfg=m_env")];
		agrees_with_cargo(&files, &env, &["--config", "extra.toml", "--config", cli], &expected);

		// The two-token form of a flag comes through whole, in order.
		let fixture = Fixture::new(&files);
		let flags = fixture.swole_flags(&fixture.env(&[]), &[]).flags;
		let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
		assert_eq!(
			flags,
			[
				"--cfg=m_home",
				"--cfg=m_include",
				"--cfg=m_ws",
				"-C",
				"opt-level=1",
				"--cfg=m_crate"
			]
		);
	}

	#[test]
	fn reads_cargos_home_once_where_it_is_a_parent_of_the_build() {
		// `~/.cargo` for a workspace under `~`: the home is also an ancestor's `.cargo`.
		let files = [("ws/.cargo/config.toml", "[build]\nrustflags = [\"--cfg=m_home\"]\n")];
		let fixture = Fixture::new(&files);
		let home = fixture.root.join("ws/.cargo");
		let env = fixture.env(&[("CARGO_HOME", home.to_str().unwrap())]);
		assert_eq!(fixture.cargo_cfgs(&env, &[]), ["--cfg=m_home"]);
		assert_eq!(fixture.swole_cfgs(&env, &[]), ["--cfg=m_home"]);
	}

	#[test]
	fn a_string_of_flags_replaces_a_lower_sources_where_a_list_joins() {
		let files = [
			(
				"home/config.toml",
				"[build]\nrustflags = \"--cfg=m_home --cfg=m_home2\"\n",
			),
			(
				"ws/crate/.cargo/config.toml",
				"[build]\nrustflags = \"--cfg=m_crate\"\n",
			),
		];
		agrees_with_cargo(&files, &[], &[], &["--cfg=m_crate"]);
	}

	#[test]
	fn a_config_string_replaces_the_files_flags_and_not_the_environments() {
		let files = [("ws/crate/.cargo/config.toml", "[build]\nrustflags = \"--cfg=m_file\"\n")];
		let env = [("CARGO_BUILD_RUSTFLAGS", "--cfg=m_env")];
		let cli = ["--config", "build.rustflags='--cfg=m_cli'"];
		agrees_with_cargo(&files, &env, &[], &["--cfg=m_file", "--cfg=m_env"]);
		agrees_with_cargo(&files, &env, &cli, &["--cfg=m_env", "--cfg=m_cli"]);
		agrees_with_cargo(&[], &env, &cli, &["--cfg=m_env", "--cfg=m_cli"]);
		agrees_with_cargo(&files, &[], &cli, &["--cfg=m_cli"]);
	}

	#[test]
	fn an_empty_target_entry_leaves_the_build_flags() {
		let host = host();
		let config = format!("[build]\nrustflags = [\"--cfg=m_build\"]\n[target.{host}]\nrustflags = []\n");
		agrees_with_cargo(
			&[("ws/crate/.cargo/config.toml", &config)],
			&[],
			&[],
			&["--cfg=m_build"],
		);
	}

	// `+avx2` is x86's: another architecture's rustc would ignore it, and select no cfg.
	#[cfg(target_arch = "x86_64")]
	#[test]
	fn evaluates_a_cfg_key_against_the_cfgs_the_flags_without_one_change() {
		let host = host();
		// The triple's `-Ctarget-feature` selects the first cfg key, but what that one adds is
		// not seen by the second: Cargo probes the cfgs once.
		let config = format!(
			"[target.{host}]\nrustflags = [\"-Ctarget-feature=+avx2\"]\n\
			 [target.'cfg(target_feature=\"avx2\")']\nrustflags = [\"-Ctarget-feature=+bmi2\", \"--cfg=m_avx2\"]\n\
			 [target.'cfg(target_feature=\"bmi2\")']\nrustflags = [\"--cfg=m_bmi2\"]\n"
		);
		agrees_with_cargo(&[("ws/crate/.cargo/config.toml", &config)], &[], &[], &["--cfg=m_avx2"]);
	}

	#[test]
	fn refuses_flags_it_would_not_give_every_target() {
		let fixture = Fixture::new(&[("ws/.cargo/config.toml", "[host]\nrustflags = []\n")]);
		let err = sets_rustflags(&fixture.dir(), &[], &fixture.env(&[])).unwrap_err();
		assert!(
			err.ends_with("sets host rustflags, which swole does not merge"),
			"{err}"
		);
		let fixture = Fixture::new(&[]);
		let err = sets_rustflags(&fixture.dir(), &[], &fixture.env(&[("CARGO_HOST_RUSTFLAGS", "")])).unwrap_err();
		assert!(err.contains("CARGO_HOST_RUSTFLAGS"), "{err}");
		// Nothing sets rustflags, so nothing is asked of Cargo.
		assert!(!sets_rustflags(&fixture.dir(), &[], &fixture.env(&[])).unwrap());
		// Targets that get one set share it; targets that get two are refused.
		let same = [
			probed("a-b-c", &["--cfg=x"], &[], "rustc"),
			probed("d-e-f", &["--cfg=x"], &[], "rustc"),
		];
		assert_eq!(one_set(&same).unwrap(), ["--cfg=x"]);
		let other = [
			probed("a-b-c", &["--cfg=x"], &[], "rustc"),
			probed("d-e-f", &[], &[], "rustc"),
		];
		let err = one_set(&other).unwrap_err();
		assert!(err.contains("a-b-c and d-e-f"), "{err}");
	}

	#[test]
	fn puts_the_configured_flags_between_swoles_own() {
		let fixture = Fixture::new(&[(
			"ws/.cargo/config.toml",
			"[build]\nrustflags = [\"-Ctarget-cpu=native\", \"--remap-path-prefix=/w=/src\"]\n",
		)]);
		let flags = Flags {
			fallback: vec!["--remap-path-prefix=/w/p=/workspace".to_owned()],
			last: vec!["-Cdebuginfo=limited".to_owned()],
		};
		let set = |env: &[(&str, &str)]| {
			let mut cargo = Command::new("cargo");
			let given = rustflags(&mut cargo, &fixture.dir(), &[], &fixture.env(env), &flags).unwrap();
			let (_, value) = cargo
				.get_envs()
				.find(|(key, _)| *key == "CARGO_ENCODED_RUSTFLAGS")
				.unwrap();
			(value.unwrap().to_str().unwrap().to_owned(), given)
		};
		let (set_flags, given) = set(&[]);
		assert_eq!(
			set_flags,
			"--remap-path-prefix=/w/p=/workspace\x1f-Ctarget-cpu=native\x1f--remap-path-prefix=/w=/src\x1f-Cdebuginfo=limited"
		);
		// What the host gave, which the fingerprint holds, is none of swole's own.
		assert_eq!(given.flags, ["-Ctarget-cpu=native", "--remap-path-prefix=/w=/src"]);
		// Cargo ignores its configuration where the environment sets rustflags, so swole does too.
		let (set_flags, given) = set(&[("RUSTFLAGS", "--cfg=env")]);
		assert_eq!(
			set_flags,
			"--remap-path-prefix=/w/p=/workspace\x1f--cfg=env\x1f-Cdebuginfo=limited"
		);
		assert_eq!(given.flags, ["--cfg=env"]);
		assert!(given.resolved.is_empty());
	}

	/// A `rustc` that names `cpu` as the host's, as a host whose real CPU is one would.
	#[cfg(unix)]
	fn fake_rustc(fixture: &Fixture, cpu: &str) -> PathBuf {
		let script = fixture.root.join("rustc");
		let text = format!(
			"#!/bin/sh\ncase \"$*\" in\n*target-cpus*) echo '    native - Select the CPU of the current host (currently {cpu}).';;\nesac\n"
		);
		crate::script(&script, &text);
		script
	}

	#[cfg(unix)]
	#[test]
	fn resolves_each_target_of_a_multi_target_build_and_reads_codegen() {
		let fixture = Fixture::new(&[]);
		let rustc = fake_rustc(&fixture, "skylake");
		let rustc = rustc.to_str().unwrap();
		let found = [
			probed("a-b-c", &["--codegen=target-cpu=native"], &["avx2"], rustc),
			probed("d-e-f", &["--codegen=target-cpu=native"], &["avx2"], rustc),
		];
		let flags = ["--codegen=target-cpu=native".to_owned()];
		let resolved = resolved(&found, &flags, &fixture.dir(), &fixture.env(&[])).unwrap();
		assert_eq!(
			resolved,
			[
				"a-b-c:target-cpu=skylake",
				"a-b-c:target_feature=\"avx2\"",
				"d-e-f:target-cpu=skylake",
				"d-e-f:target_feature=\"avx2\""
			]
		);
	}

	#[test]
	fn refuses_a_response_file_and_reads_a_relative_home_from_the_build_directory() {
		let fixture = Fixture::new(&[("ws/crate/h/config.toml", "[build]\nrustflags = [\"--cfg=m_home\"]\n")]);
		let given = |extra: &[(&str, &str)]| {
			let mut env = fixture.env(extra);
			env.insert("CARGO_HOME".to_owned(), "h".to_owned());
			rustflags(&mut Command::new("cargo"), &fixture.dir(), &[], &env, &no_flags())
		};
		// Cargo itself reads the relative home from the build directory.
		assert_eq!(given(&[]).unwrap().flags, ["--cfg=m_home"]);
		let error = given(&[("RUSTFLAGS", "@/tmp/bench.rsp")]).err().unwrap();
		assert!(error.contains("response file"), "{error}");
	}

	#[test]
	fn asks_cargo_which_targets_a_build_is_for() {
		let host = host();
		let fixture = Fixture::new(&[(
			"ws/crate/.cargo/config.toml",
			// A target rustc has no specification for, which nothing builds once another overrides it.
			"[build]\ntarget = \"swole-no-such-target\"\nrustflags = [\"--cfg=m_build\"]\n",
		)]);
		let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
		let targets = |env: &[(&str, &str)], list: &[&str]| -> Vec<String> {
			let found = probe(&fixture.dir(), &args(list), &fixture.env(env)).unwrap();
			found.into_iter().map(|one| one.target).collect()
		};
		// The environment's scalar replaces the file's, which Cargo would otherwise build.
		assert_eq!(
			targets(&[("CARGO_BUILD_TARGET", &host)], &[]),
			std::slice::from_ref(&host)
		);
		assert_eq!(targets(&[], &["--target", &host]), std::slice::from_ref(&host));
		// One target spelled two ways is one: Cargo builds it once.
		let config = format!("build.target='{host}'");
		assert_eq!(
			targets(&[], &["--config", &config, &format!("--target={host}")]),
			std::slice::from_ref(&host)
		);
		// Where Cargo cannot build for a target, the probe fails as the build would.
		let err = probe(&fixture.dir(), &[], &fixture.env(&[])).unwrap_err();
		assert!(err.contains("which the build would fail on too"), "{err}");
		// And a target's rustflags are those Cargo gives it.
		let found = probe(&fixture.dir(), &args(&["--target", &host]), &fixture.env(&[])).unwrap();
		assert_eq!(found[0].flags, ["--cfg=m_build"]);
	}

	#[cfg(unix)]
	#[test]
	fn resolves_the_features_a_flag_selects_against_the_real_cpu() {
		let fixture = Fixture::new(&[]);
		let native = ["-Ctarget-cpu=native".to_owned()];
		// One flag, two hosts: the same text resolves to what each one's CPU has.
		let resolve = |cpu: &str, features: &[&str]| {
			let rustc = fake_rustc(&fixture, cpu);
			let found = [probed(
				"x-y-z",
				&["-Ctarget-cpu=native"],
				features,
				rustc.to_str().unwrap(),
			)];
			resolved(&found, &native, &fixture.dir(), &fixture.env(&[])).unwrap()
		};
		let avx512 = resolve("icelake-server", &["avx2", "avx512f"]);
		let avx2 = resolve("skylake", &["avx2"]);
		assert_eq!(
			avx512,
			[
				"target-cpu=icelake-server",
				"target_feature=\"avx2\"",
				"target_feature=\"avx512f\""
			]
		);
		assert_eq!(avx2, ["target-cpu=skylake", "target_feature=\"avx2\""]);
		let label = |resolved: Vec<String>| {
			let flags = HostFlags {
				flags: native.to_vec(),
				resolved,
			};
			crate::fingerprint::Fingerprint::fixture()
				.with_rustflags(&flags)
				.label()
		};
		assert_ne!(label(avx512), label(avx2));
		// An explicit CPU resolves its features but not the host's CPU, which it does not use.
		let found = [probed("x-y-z", &[], &["avx2"], "/nonexistent/rustc")];
		let explicit = ["-Ctarget-feature=+avx2".to_owned()];
		let resolved = resolved(&found, &explicit, &fixture.dir(), &fixture.env(&[])).unwrap();
		assert_eq!(resolved, ["target_feature=\"avx2\""]);
		// `-C target_cpu` is `-C target-cpu`, but only an option's name is read: a path that
		// spells one is no option.
		let names =
			|flags: &[&str]| names_cpu_or_features(&flags.iter().map(|flag| (*flag).to_owned()).collect::<Vec<_>>());
		assert!(names(&["-C", "target_cpu=native"]));
		assert!(names(&["--codegen=target-feature=+avx2"]));
		assert!(!names(&["--remap-path-prefix=/work/target_cpu=native", "--cfg=a"]));
	}

	// `+avx2` is x86's: another architecture's rustc would ignore it, and enable no feature.
	#[cfg(target_arch = "x86_64")]
	#[test]
	fn reads_the_features_cargo_enables_for_the_hosts_flags() {
		let files = [(
			"ws/crate/.cargo/config.toml",
			"[build]\nrustflags = [\"-Ctarget-feature=+avx2\"]\n",
		)];
		let fixture = Fixture::new(&files);
		let given = fixture.swole_flags(&fixture.env(&[]), &[]);
		assert_eq!(given.flags, ["-Ctarget-feature=+avx2"]);
		assert!(
			given.resolved.contains(&"target_feature=\"avx2\"".to_owned()),
			"{:?}",
			given.resolved
		);
		// What the environment says is read the same way, and a flag that names no CPU or feature
		// runs nothing: this build has no Cargo to ask.
		let env = fixture.env(&[("RUSTFLAGS", "-Ctarget-feature=+bmi2")]);
		let given = fixture.swole_flags(&env, &[]);
		assert!(
			given.resolved.contains(&"target_feature=\"bmi2\"".to_owned()),
			"{:?}",
			given.resolved
		);
		let mut env = fixture.env(&[("RUSTFLAGS", "--cfg=a")]);
		env.insert("PATH".to_owned(), "/nonexistent".to_owned());
		let given = rustflags(&mut Command::new("cargo"), &fixture.dir(), &[], &env, &no_flags()).unwrap();
		assert!(given.resolved.is_empty());
	}

	#[test]
	fn leaves_the_remaps_of_the_workspace_root_out_of_the_hosts_flags() {
		let flags = |flags: &[&str]| flags.iter().map(|flag| (*flag).to_owned()).collect::<Vec<_>>();
		let own = flags(&["--remap-path-prefix=/home/a/moq=${workspace}"]);
		let without = |given: &[&str]| without_workspace_remaps(&flags(given), &own);
		// The root's own remap, in either form, is swole's repeated.
		assert_eq!(
			without(&[
				"--remap-path-prefix=/home/a/moq=${workspace}",
				"-Ctarget-cpu=native",
				"--remap-path-prefix",
				"/home/a/moq=${workspace}",
			]),
			flags(&["-Ctarget-cpu=native"])
		);
		// A relative source can change what `file!()` records, and another checkout's path is no
		// repeat of this one's.
		let kept = [
			"--remap-path-prefix=benches=${workspace}",
			"--remap-path-prefix",
			"/home/b/moq=${workspace}",
			"--remap-path-prefix=/home/a/moq=/src",
		];
		assert_eq!(without(&kept), flags(&kept));
		// Once another remap precedes it, a repeat would override that one, so it stays.
		let after = [
			"--remap-path-prefix=/home/a/moq/sub=/x",
			"--remap-path-prefix=/home/a/moq=${workspace}",
		];
		assert_eq!(without(&after), flags(&after));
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
			"target": {"name": "varint", "kind": ["bench"]},
			"executable": "/w/target/release/deps/varint-0123",
		});
		let target = bench(&message).unwrap().unwrap();
		assert_eq!(target.name, "varint");
		assert_eq!(target.executable, Path::new("/w/target/release/deps/varint-0123"));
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

	#[test]
	fn reads_each_roots_features() {
		// `l` is rooted twice, beside a build script that uses it; a registry package is no member.
		let out = "l v0.1.0 (/w/l)|a\n\n\
			l v0.1.0 (/w/l)|a,serde\n\n\
			p v0.1.0 (proc-macro) (/w/p)|\n\n\
			r v0.1.0 (/w/r)|x\n\n\
			s v1.0.0 (registry+https://github.com/rust-lang/crates.io-index)|std\n";
		let set = |list: &[&str]| list.iter().map(|f| (*f).to_owned()).collect::<BTreeSet<_>>();
		assert_eq!(
			roots(out),
			BTreeMap::from([
				("l".to_owned(), BTreeSet::from([set(&["a"]), set(&["a", "serde"])])),
				("p".to_owned(), BTreeSet::from([set(&[])])),
				("r".to_owned(), BTreeSet::from([set(&["x"])])),
			])
		);
	}

	#[test]
	fn reads_each_members_features_and_required_features() {
		let dir = std::env::temp_dir().join(format!("swole-features-{}", std::process::id()));
		super::fixture(&dir);

		let members = members(&dir, &[]).unwrap();
		let a = &members.packages["a"];
		assert_eq!(
			a.benches,
			BTreeMap::from([("x".to_owned(), vec!["bench".to_owned()]), ("y".to_owned(), Vec::new())])
		);
		// Cargo lists the implicit feature of `o`, and none of `hidden`, which `dep:` suppresses.
		assert_eq!(
			a.features.keys().map(String::as_str).collect::<Vec<_>>(),
			["bench", "default", "o", "quiet"]
		);
		assert_eq!(a.features["default"], ["bench"]);
		assert_eq!(a.features["o"], ["dep:o"]);
		assert_eq!(a.dependencies["hidden"].package, "h");
		assert!(a.dependencies["hidden"].path);
		assert_eq!(a.dependencies["renamed"].package, "ext");
		assert!(!members.packages.contains_key("ext"));
		// A dependency outside the workspace resolves only from the whole metadata, by the name
		// the member's code calls it.
		let edges = dependencies(&dir, &[]).unwrap();
		let ext = edges["a"].iter().find(|edge| edge.package == "ext").unwrap();
		assert_eq!(ext.called, "renamed");
		assert_eq!(ext.features, BTreeSet::from(["e".to_owned()]));
		// Cargo turns on `a`'s defaults, and `o`'s feature `f` only once a feature asks for it.
		let set = |list: &[&str]| list.iter().map(|f| (*f).to_owned()).collect::<BTreeSet<_>>();
		let on = enabled(&dir, &[], &["-p".to_owned(), "a".to_owned()]).unwrap();
		assert_eq!(on["a"], BTreeSet::from([set(&["bench", "default"])]));
		let on = enabled(
			&dir,
			&[],
			&["-p", "a", "-p", "o", "--features", "o/f"].map(str::to_owned),
		)
		.unwrap();
		assert!(on["a"].iter().all(|row| row.contains("o")), "{on:?}");
		assert_eq!(on["o"], BTreeSet::from([set(&["f"])]));
		// Only the packages selected are roots, as each that owns a benchmark is.
		let on = enabled(&dir, &[], &["-p", "a"].map(str::to_owned)).unwrap();
		assert!(!on.contains_key("o"), "{on:?}");
		// `cargo tree` roots `o` twice beside `m`, its target build without `f` and its host build
		// with it, and names neither row's kind.
		let on = enabled(&dir, &[], &["-p", "o", "-p", "m"].map(str::to_owned)).unwrap();
		assert_eq!(on["o"], BTreeSet::from([set(&[]), set(&["f"])]), "{on:?}");
		let on = enabled(
			&dir,
			&[],
			&["-p", "o", "-p", "m", "--features", "o/f"].map(str::to_owned),
		)
		.unwrap();
		assert_eq!(on["o"], BTreeSet::from([set(&["f"])]), "{on:?}");
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
