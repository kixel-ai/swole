//! Pre-build package manifests: what a cached build of the workspace's tests made, found before
//! Cargo runs, so a rerun with nothing changed, or another checkout of the same commit, replays its
//! passing batches without building.
//!
//! A run's request (Cargo's arguments, the lints, the toolchain, Cargo's and rustup's configuration
//! files, and the variables Cargo, rustc and the linkers it runs read) keys two kinds of task in
//! the test cache, each found as a batch is. The workspace's task observes what decides which
//! packages and targets the build has (manifests, the lockfile and Cargo's target discovery
//! directories). Those observations key the packages together under the same plan. Each local
//! package's task observes its source closure: every file rustc read compiling
//! its units, and what its build script reruns on (its whole directory when it names nothing),
//! with every variable rustc or the script read; and names the test binaries it built, by the
//! digest their batches are keyed by, with each binary's tests. A dependency from a registry or
//! git is the lockfile's to pin, and the toolchain's own files the toolchain's.
//!
//! Only a request every one of whose packages still holds skips Cargo, so no run ever builds part
//! of a workspace, whose features Cargo unifies across the whole. A lint policy or feature set
//! is part of the request, so neither `--no-clippy --allow-warnings` nor another selection of
//! features satisfies a plain run. How tests then run (their timeout, the preload, the host's
//! io_uring) keys only their batches, so `swole check` finds a build any `swole test` of the same
//! request recorded; `--ignored`, whose binaries list other tests, records none.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::cache::{Input, Key};
use super::cache::{Roots, Store, observe, source, tree, unsettled, variable};
use crate::inputs::{Artifact, ArtifactDirs, build_script_output};

/// Names the scheme the keys and results below follow; a change to any of them changes it.
pub(super) const SCHEMA: &str = "swole-test-pkg-v7";

/// What the workspace's task is named, among packages' manifest paths.
const WORKSPACE: &str = "workspace";

/// What a run asks Cargo to build, keyed before it builds.
pub(crate) struct Request {
	/// The workspace's root, as Cargo finds it from where the run starts.
	pub(crate) root: PathBuf,
	vars: serde_json::Map<String, Value>,
	env: BTreeMap<String, Value>,
	/// The caller's `RUST_LOG`, which its tests inherit; `None` when Cargo's `[env]` sets it,
	/// which `env` then keys.
	log: Option<Option<String>>,
}

/// A test binary a recorded build made, with its tests, as a batch's key names it.
pub(crate) struct Binary {
	pub(super) label: String,
	pub(super) libtest: bool,
	pub(super) triple: String,
	pub(super) digest: String,
	/// Its launch directory, with the checkout's paths as their placeholders.
	pub(super) dir: String,
	/// Its launch environment, as `Cache::environment` gives it.
	pub(super) env: BTreeMap<String, String>,
	pub(super) tests: Vec<String>,
	/// The checkout whose path the binary holds, which alone may replay its passes.
	pub(super) checkout: Option<PathBuf>,
	/// The manifest of the package that built it.
	pub(crate) manifest: PathBuf,
}

/// Whether Cargo, rustc, or the compilers and linkers they run read `name`, which moves what a
/// build makes without any file of the workspace moving. A variable a build script reads is
/// keyed by package, when it says it reruns on it.
fn builds(name: &str) -> bool {
	const NAMES: &[&str] = &[
		"PATH",
		"HOME",
		"LD_LIBRARY_PATH",
		"LD_FOR_BUILD",
		"LD_FOR_HOST",
		"LD_FOR_TARGET",
		"LIBRARY_PATH",
		"SOURCE_DATE_EPOCH",
		"MACOSX_DEPLOYMENT_TARGET",
		"SDKROOT",
	];
	const PREFIXES: &[&str] = &[
		"CARGO",
		"RUST",
		"NIX_BINTOOLS",
		"NIX_CC",
		"NIX_CFLAGS",
		"NIX_LD",
		"NIX_HARDENING",
		"NIX_ENFORCE",
		"NIX_DONT",
		"NIX_NO_",
		"NIX_IGNORE",
	];
	// Secrets never move a build, and are never keyed, even as a digest. Only a test reads the
	// diagnostics variables, unless a build script says it reruns on them, which keys them.
	if matches!(name, "RUST_BACKTRACE" | "RUST_LOG")
		|| name.ends_with("_TOKEN")
		|| name.ends_with("_SECRET")
		|| name.contains("PASSWORD")
	{
		return false;
	}
	NAMES.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn secret(name: &str) -> bool {
	name.ends_with("_TOKEN") || name.ends_with("_SECRET") || name.contains("PASSWORD")
}

/// The toolchain files rustup reads from `dir` up that exist.
fn toolchain_files(dir: &Path) -> Vec<PathBuf> {
	dir.ancestors()
		.flat_map(|ancestor| ["rust-toolchain.toml", "rust-toolchain"].map(|name| ancestor.join(name)))
		.filter(|path| path.is_file())
		.collect()
}

/// What names the toolchain a build runs: the rustc it finds, by its path, size and time, and,
/// where that is rustup's proxy, the settings rustup picks a toolchain by and each toolchain's
/// rustc. A Nix store path names its contents.
fn toolchain(roots: &Roots) -> Result<String, String> {
	let mut parts = Vec::new();
	for program in ["rustc", "cargo"] {
		let variable = program.to_uppercase();
		// As Cargo runs it: a bare name is found on PATH, and a path from where Cargo runs.
		let path = match std::env::var_os(&variable).map(PathBuf::from) {
			Some(path) if path.components().count() > 1 => path,
			Some(name) => crate::which(&name.to_string_lossy())
				.ok_or(format!("{variable} names {}, which is not on PATH", name.display()))?,
			None => crate::which(program).ok_or(format!("swole test needs {program} on PATH"))?,
		};
		let resolved = path
			.canonicalize()
			.map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
		parts.push(stat(&resolved));
		if resolved.file_name().is_some_and(|name| name == "rustup") {
			let home = std::env::var_os("RUSTUP_HOME")
				.map(PathBuf::from)
				.or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".rustup")))
				.ok_or("rustup's home is unknown: set RUSTUP_HOME")?;
			parts.push(observe(&home.join("settings.toml"), false));
			let toolchains = home.join("toolchains");
			let mut each: Vec<PathBuf> = std::fs::read_dir(&toolchains)
				.map_err(|e| format!("cannot read {}: {e}", toolchains.display()))?
				.filter_map(|entry| Some(entry.ok()?.path().join("bin/rustc")))
				.collect();
			each.sort();
			parts.extend(each.iter().map(|rustc| stat(rustc)));
		}
	}
	Ok(roots.portable(&parts.join(" ")))
}

/// A file's path, size and modification time, which a toolchain's update moves.
fn stat(path: &Path) -> String {
	use std::os::unix::fs::MetadataExt;
	match std::fs::metadata(path) {
		Ok(meta) => format!(
			"{}:{}:{}.{}",
			path.display(),
			meta.len(),
			meta.mtime(),
			meta.mtime_nsec()
		),
		Err(_) => format!("{}:missing", path.display()),
	}
}

/// The workspace Cargo finds from `start`: the nearest directory up whose manifest has a
/// `[workspace]`, or else the nearest manifest's, which `record` checks against Cargo's own.
fn root(start: &Path) -> Option<PathBuf> {
	let mut nearest = None;
	for dir in start.ancestors() {
		let manifest = dir.join("Cargo.toml");
		let Ok(text) = std::fs::read_to_string(&manifest) else {
			continue;
		};
		nearest.get_or_insert_with(|| dir.to_owned());
		let Ok(table) = text.parse::<toml::Table>() else {
			return None;
		};
		if table.contains_key("workspace") {
			return Some(dir.to_owned());
		}
	}
	nearest
}

impl Request {
	/// The request of a run in the current directory with Cargo's `args`, linted by clippy when
	/// `clippy` and with warnings denied unless `warnings`, or `None` where no manifest is found.
	pub(crate) fn new(args: &[String], clippy: bool, warnings: bool) -> Result<Option<Self>, String> {
		let cwd = std::env::current_dir().map_err(|e| format!("cannot read the current directory: {e}"))?;
		let start = match crate::cargo::manifest_path(args)? {
			Some(path) => cwd
				.join(path)
				.parent()
				.map(Path::to_owned)
				.unwrap_or_else(|| cwd.clone()),
			None => cwd.clone(),
		};
		let Some(root) = root(&start) else {
			return Ok(None);
		};
		let roots = Roots::new(&root, None)?;
		let caller: BTreeMap<String, String> = std::env::vars_os()
			.filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
			.collect();
		// Cargo's own reading of its configuration, `--config` files and includes among them.
		let (mut files, configured) = crate::cargo::config_files(&cwd, args, &caller)?;
		files.extend(toolchain_files(&cwd));
		let configs: Vec<Value> = files
			.iter()
			.map(|path| -> Result<Value, String> {
				let seen = match std::fs::read_to_string(path) {
					Ok(text) => format!("file:{}", blake3::hash(roots.portable(&text).as_bytes()).to_hex()),
					Err(_) => observe(path, false),
				};
				let path = path
					.to_str()
					.ok_or_else(|| format!("configuration path {} is not UTF-8", path.display()))?;
				Ok(json!([roots.portable(path), seen]))
			})
			.collect::<Result<_, _>>()?;
		let args: Vec<String> = args.iter().map(|arg| roots.portable(arg)).collect();
		// mbx-cache takes a task's variables as strings.
		let Value::Object(vars) = json!({
			// A digest, since an argument can carry a credential, as `--config env.X=…` does.
			"args": blake3::hash(Value::from(args).to_string().as_bytes()).to_hex().to_string(),
			"clippy": clippy.to_string(),
			"configs": Value::from(configs).to_string(),
			"cwd": roots.portable(cwd.to_str().ok_or("current directory is not UTF-8")?),
			"toolchain": toolchain(&roots)?,
			"warnings": warnings.to_string(),
		}) else {
			unreachable!()
		};
		// A variable Cargo's `[env]` sets takes the caller's value instead, unless forced, which the
		// tests then read however their build went.
		let env = caller
			.iter()
			.filter(|(name, _)| builds(name))
			.map(|(name, value)| (name.clone(), Some(value.as_str())))
			.chain(
				configured
					.iter()
					.map(|name| (name.clone(), caller.get(name).map(String::as_str))),
			)
			.map(|(name, value)| (name, Value::from(variable(&roots, value))))
			.collect();
		let log = (!configured.contains("RUST_LOG")).then(|| caller.get("RUST_LOG").cloned());
		Ok(Some(Self { root, vars, env, log }))
	}

	/// The caller's `RUST_LOG` each test inherits, set or not, unless Cargo's `[env]` sets it.
	pub(crate) fn log(&self) -> Option<Option<&str>> {
		self.log.as_ref().map(Option::as_deref)
	}

	fn key(&self, store: &Store, package: &str, plan: Option<&str>) -> Key {
		let mut vars = self.vars.clone();
		if let Some(plan) = plan {
			vars.insert("plan".to_owned(), plan.into());
		}
		store.package_key(package, vars, self.env.clone())
	}
}

/// The binaries the build `request` names made, with their tests, when every package it holds
/// still holds what it did, which then names the target directory in `store`.
pub(crate) fn lookup(store: &mut Store, request: &Request) -> Result<Option<Vec<Binary>>, String> {
	let found = store.find(&request.key(store, WORKSPACE, None), |lines| {
		let [target, plan, packages @ ..] = lines else {
			return None;
		};
		Some((
			target.strip_prefix("target ")?.to_owned(),
			plan.strip_prefix("plan ")?.to_owned(),
			packages.to_vec(),
		))
	})?;
	let Some((target, plan, packages)) = found else {
		return Ok(None);
	};
	let Some(target) = store.roots().absolute(&target) else {
		return Ok(None);
	};
	store.roots_mut().set_target(&target);
	let mut binaries = Vec::new();
	for package in packages {
		let found = store.find(&request.key(store, &package, Some(&plan)), |lines| {
			lines
				.iter()
				.map(|line| parse(line, store.roots()))
				.collect::<Option<Vec<_>>>()
		})?;
		let Some(found) = found else {
			return Ok(None);
		};
		let checkout = store.roots().checkout();
		if found
			.iter()
			.any(|binary| binary.checkout.as_ref().is_some_and(|path| !checkout.contains(path)))
		{
			return Ok(None);
		}
		binaries.extend(found);
	}
	Ok(Some(binaries))
}

fn parse(line: &str, roots: &Roots) -> Option<Binary> {
	let value: Value = serde_json::from_str(line).ok()?;
	let text = |key: &str| value[key].as_str().map(str::to_owned);
	Some(Binary {
		label: text("label")?,
		libtest: value["libtest"].as_bool()?,
		triple: text("triple")?,
		digest: text("digest")?,
		dir: text("dir")?,
		env: serde_json::from_value(value["env"].clone()).ok()?,
		tests: serde_json::from_value(value["tests"].clone()).ok()?,
		checkout: match &value["checkout"] {
			Value::Null => None,
			checkout => Some(PathBuf::from(checkout.as_str()?)),
		},
		manifest: roots.absolute(&text("manifest")?)?,
	})
}

/// What a build of the workspace reported, from Cargo's messages.
#[derive(Default)]
pub(crate) struct Built {
	/// Each unit's dep-info, rustc's beside its output, with its package's manifest.
	deps: Vec<(PathBuf, PathBuf)>,
	/// Each local output Cargo copied out of rustc's directory, with its package id.
	copied: Vec<(String, PathBuf)>,
	artifacts: ArtifactDirs,
	/// Each local package's manifest, by Cargo's package id.
	local: BTreeMap<String, PathBuf>,
	/// The target plan of a cached test build.
	planned: Option<Plan>,
	/// Each package's build-script executions, keyed by `OUT_DIR`, with the variables each sets.
	scripts: BTreeMap<String, BTreeMap<PathBuf, BTreeSet<String>>>,
}

struct Plan {
	/// Manifests whose targets affected selection, even if Cargo built no unit of them.
	manifests: BTreeSet<PathBuf>,
	/// The target filters swole added to the request.
	targets: Vec<String>,
}

impl Built {
	pub(super) fn note_planned(&mut self, metadata: &Value, targets: &[String]) -> Result<(), String> {
		let manifests = metadata["packages"]
			.as_array()
			.ok_or("cargo metadata listed no packages")?
			.iter()
			.map(|package| {
				package["manifest_path"]
					.as_str()
					.map(PathBuf::from)
					.ok_or("cargo metadata listed no manifest")
			})
			.collect::<Result<_, _>>()?;
		self.planned = Some(Plan {
			manifests,
			targets: targets.to_vec(),
		});
		Ok(())
	}

	/// Notes the unit a message of `cargo --message-format=json` reports, if any.
	pub(crate) fn note(&mut self, message: &Value) -> Result<(), String> {
		let Some(id) = message["package_id"].as_str() else {
			return Ok(());
		};
		match message["reason"].as_str() {
			Some("compiler-artifact") => {
				let manifest = PathBuf::from(
					message["manifest_path"]
						.as_str()
						.ok_or("cargo reported an artifact without its manifest")?,
				);
				let artifact = self.artifacts.note(message)?;
				if id.starts_with("path+") {
					self.local.insert(id.to_owned(), manifest.clone());
					match artifact {
						Artifact::DepInfo(path) => self.deps.push((manifest, path)),
						Artifact::Copied(path) => self.copied.push((id.to_owned(), path)),
					}
				}
			}
			Some("build-script-executed") => {
				let out = message["out_dir"]
					.as_str()
					.ok_or("cargo reported a build script run without its OUT_DIR")?;
				let set = message["env"]
					.as_array()
					.ok_or("cargo reported a build script run without the variables it set")?
					.iter()
					.filter_map(|pair| pair.get(0)?.as_str().map(str::to_owned))
					.collect();
				self.scripts
					.entry(id.to_owned())
					.or_default()
					.insert(PathBuf::from(out), set);
			}
			_ => {}
		}
		Ok(())
	}
}

impl Built {
	/// Each build script's `OUT_DIR`, as Cargo reports it and as it resolves: a script can write
	/// either spelling into a generated source, such as one that canonicalizes its `OUT_DIR`.
	fn out_dirs(&self) -> Vec<PathBuf> {
		let mut dirs: Vec<PathBuf> = self.scripts.values().flat_map(BTreeMap::keys).cloned().collect();
		let resolved: Vec<PathBuf> = dirs.iter().map(|out| crate::cargo::resolve(out)).collect();
		dirs.extend(resolved);
		dirs.sort();
		dirs.dedup();
		dirs
	}
}

/// The prerequisites a dep-info line names, with `\ ` for a space. Its targets are outputs Cargo
/// wrote, in the target directory or beside it, and an empty rule repeats a prerequisite listed
/// by the rule that names them.
fn depinfo_paths(line: &str) -> Vec<String> {
	let mut paths = Vec::new();
	let mut current = String::new();
	let mut chars = line.chars().peekable();
	while let Some(c) = chars.next() {
		match c {
			'\\' if chars.peek() == Some(&' ') => current.push(chars.next().expect("peeked")),
			' ' | '\t' => paths.extend((!current.is_empty()).then(|| std::mem::take(&mut current))),
			c => current.push(c),
		}
	}
	paths.extend((!current.is_empty()).then_some(current));
	// The last target ends in the colon that splits the targets from their prerequisites.
	match paths.iter().position(|path| path.ends_with(':')) {
		Some(colon) => paths.split_off(colon + 1),
		None => Vec::new(),
	}
}

/// Why a build's manifests are not recorded: something Cargo reruns on that they cannot key.
#[derive(Debug)]
struct Unkeyed(String);

/// Records the build `request` named, started at `since`, which `built` reports, in `store`,
/// whose roots name the workspace and target directory Cargo did, with the test binaries it made:
/// unless the workspace Cargo found is not the one `request` guessed, the build reran on
/// something no input keys, or an input changed while it ran, which leaves it to build again.
pub(super) fn record(
	store: &Store,
	request: &Request,
	built: &Built,
	binaries: &[Binary],
	since: SystemTime,
	elapsed: Duration,
) -> Result<(), String> {
	let roots = store.roots();
	if !roots.checkout().contains(&request.root) {
		return Ok(());
	}
	let inputs = match inputs(roots, request, built, source, |var| Ok(env(roots, var))) {
		Ok(inputs) => inputs,
		Err(Unkeyed(why)) => {
			eprintln!(
				"swole: the next run builds before replaying any pass, since the build's inputs cannot be keyed: {why}"
			);
			return Ok(());
		}
	};
	// Cargo writes the lockfile itself as it resolves, which then holds what it built with.
	let lockfile = Some(required_name(roots, &request.root.join("Cargo.lock")).map_err(|Unkeyed(why)| why)?);
	let workspace: Vec<Input> = inputs
		.workspace
		.iter()
		.filter(|input| Some(&input.path) != lockfile.as_ref())
		.cloned()
		.collect();
	if let Some(input) = inputs
		.packages
		.values()
		.chain([&workspace])
		.find_map(|inputs| unsettled(roots, inputs, since, false))
	{
		eprintln!(
			"swole: the next run builds before replaying any pass, since {} changed while this one built",
			input.path
		);
		return Ok(());
	}
	let manifests = inputs.packages.keys();
	let Some(target_path) = roots.target().first() else {
		return Ok(());
	};
	let target = roots
		.in_workspace(target_path)
		.or_else(|| target_path.to_str().map(str::to_owned))
		.ok_or_else(|| format!("cannot name target path {}", target_path.display()))?;
	let mut names = Vec::new();
	for manifest in manifests.clone() {
		names.push(required_name(roots, manifest).map_err(|Unkeyed(why)| why)?);
	}
	let plan = built.planned.as_ref().ok_or("missing cached test target plan")?;
	let observations: Vec<_> = inputs
		.workspace
		.iter()
		.map(|input| (&input.path, &input.seen))
		.collect();
	let plan = blake3::hash(&serde_json::to_vec(&(&plan.targets, &observations)).expect("plan strings serialize"))
		.to_hex()
		.to_string();
	for (manifest, name) in manifests.zip(&names) {
		let lines: Vec<String> = binaries
			.iter()
			.filter(|binary| binary.manifest == *manifest)
			.map(|binary| {
				json!({
					"label": binary.label,
					"libtest": binary.libtest,
					"triple": binary.triple,
					"digest": binary.digest,
					"dir": binary.dir,
					"env": binary.env,
					"tests": binary.tests,
					"checkout": binary.checkout,
					"manifest": name,
				})
				.to_string()
			})
			.collect();
		let package = &inputs.packages[manifest];
		store.store(&request.key(store, name, Some(&plan)), package, &lines, elapsed)?;
	}
	// The workspace's last, as it names the packages a lookup then needs.
	let mut lines = vec![format!("target {target}"), format!("plan {plan}")];
	lines.extend(names);
	store.store(&request.key(store, WORKSPACE, None), &inputs.workspace, &lines, elapsed)
}

/// What the workspace's task and each package's observed.
struct Inputs {
	workspace: Vec<Input>,
	packages: BTreeMap<PathBuf, Vec<Input>>,
}

/// The inputs of the build `built` reports, each pure Cargo or rustc one as `observe` says: what
/// a build script reruns on is always [`tree`]'s, which keeps every permission bit.
fn inputs(
	roots: &Roots,
	request: &Request,
	built: &Built,
	observe: fn(&Path, bool) -> String,
	key_environment: impl Fn(&str) -> Result<Input, Unkeyed>,
) -> Result<Inputs, Unkeyed> {
	let environment = |name: &str| {
		if secret(name) {
			Err(Unkeyed(format!("build input names secret environment variable {name}")))
		} else {
			key_environment(name)
		}
	};
	let file = |path: &Path| -> Result<Input, Unkeyed> {
		Ok(Input {
			path: required_name(roots, path)?,
			seen: observe(path, false),
		})
	};
	let root = &request.root;
	let mut workspace: Vec<Input> = [root.join("Cargo.toml"), root.join("Cargo.lock")]
		.iter()
		.map(|path| file(path))
		.collect::<Result<_, _>>()?;
	for dir in members(root)? {
		workspace.push(Input {
			path: required_name(roots, &dir)?,
			seen: observe(&dir, true),
		});
		if let Ok(entries) = std::fs::read_dir(&dir) {
			for entry in entries {
				let entry = entry.map_err(|e| Unkeyed(format!("cannot read {}: {e}", dir.display())))?;
				// Cargo's default target directory may itself match a root-level member glob. It is
				// generated state, never a package, and must not be named as `${target}` before the
				// target root has been learned.
				if dir == *root
					&& (entry.file_name() == "target" || roots.target().iter().any(|target| entry.path() == *target))
				{
					continue;
				}
				let kind = entry
					.file_type()
					.map_err(|e| Unkeyed(format!("cannot inspect {}: {e}", entry.path().display())))?;
				if kind.is_dir()
					|| (kind.is_symlink() && std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir()))
				{
					let manifest = entry.path().join("Cargo.toml");
					workspace.push(Input {
						path: roots
							.in_workspace(&manifest)
							.or_else(|| roots.relative(&manifest))
							.ok_or_else(|| Unkeyed(format!("cannot name input path {}", manifest.display())))?,
						seen: source(&manifest, false),
					});
				}
			}
		}
	}
	// A Nix shell links each binary with the checkout's `$out/lib`, which swole's build drops
	// while it names nothing, so whether it does is the workspace's to key.
	for (_, value) in std::env::vars().filter(|(name, _)| name.starts_with("NIX_LDFLAGS")) {
		let mut words = value.split_whitespace();
		while let Some(word) = words.next() {
			let dir = match word.strip_prefix("-rpath") {
				Some("") => words.next(),
				Some(rest) => rest.strip_prefix('='),
				None => None,
			};
			if let Some(dir) = dir.map(Path::new)
				&& roots.relative(dir).is_some()
			{
				workspace.push(file(dir)?);
			}
		}
	}
	// A registry's or git's sources are the lockfile's to pin, and the toolchain's its own.
	let home = std::env::current_dir()
		.ok()
		.and_then(|dir| crate::cargo::cargo_home(&dir));
	let pinned = |path: &Path| {
		path.starts_with("/nix/store")
			|| path.components().any(|part| part.as_os_str() == "rustlib")
			|| home
				.as_ref()
				.is_some_and(|home| path.starts_with(home.join("registry")) || path.starts_with(home.join("git")))
	};
	let mut packages: BTreeMap<PathBuf, BTreeSet<Input>> = BTreeMap::new();
	let manifests = built.planned.iter().flat_map(|plan| &plan.manifests);
	for manifest in built.local.values().chain(manifests).collect::<BTreeSet<_>>() {
		let inputs = packages.entry(manifest.clone()).or_default();
		// The workspace validates the entire target plan before looking up a package.
		// It has yet to learn the target directory, so name paths without that placeholder.
		let mut selection = vec![(manifest.clone(), false)];
		// Cargo finds targets it is not told of by what these directories, and each directory in
		// those holding targets, list: a new test file is a new test binary.
		let dir = manifest.parent().unwrap_or(manifest);
		for listed in ["src", "src/bin", "tests", "benches", "examples"] {
			let listed = dir.join(listed);
			let below = match listed.ends_with("src") {
				true => Vec::new(),
				false => std::fs::read_dir(&listed)
					.map(|entries| {
						entries
							.map(|entry| entry.map_err(|e| Unkeyed(format!("cannot read {}: {e}", listed.display()))))
							.filter_map(|entry| match entry {
								Ok(entry)
									if std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir()) =>
								{
									Some(Ok(entry.path()))
								}
								Ok(_) => None,
								Err(error) => Some(Err(error)),
							})
							.collect::<Result<Vec<_>, _>>()
					})
					.unwrap_or_else(|error| {
						if error.kind() == std::io::ErrorKind::NotFound {
							Ok(Vec::new())
						} else {
							Err(Unkeyed(format!("cannot read {}: {error}", listed.display())))
						}
					})?,
			};
			selection.extend(std::iter::once(listed).chain(below).map(|path| (path, true)));
		}
		if built.planned.is_none() {
			inputs.extend(
				selection
					.into_iter()
					.map(|(path, listing)| {
						Ok(Input {
							path: required_name(roots, &path)?,
							seen: observe(&path, listing),
						})
					})
					.collect::<Result<Vec<_>, Unkeyed>>()?,
			);
		} else {
			for (path, listing) in selection {
				let named = roots
					.in_workspace(&path)
					.or_else(|| roots.relative(&path))
					.ok_or_else(|| Unkeyed(format!("cannot name input path {}", path.display())))?;
				workspace.push(Input {
					path: named,
					seen: observe(&path, listing),
				});
			}
		}
	}
	let mut deps = built.deps.clone();
	for (id, output) in &built.copied {
		let dep = built.artifacts.copied_dep_info(id, output).map_err(Unkeyed)?;
		deps.push((built.local[id].clone(), dep));
	}
	let outputs = built.out_dirs();
	for (manifest, path) in &deps {
		let Some(inputs) = packages.get_mut(manifest) else {
			continue;
		};
		let scripts = built
			.local
			.iter()
			.find(|(_, local)| *local == manifest)
			.and_then(|(id, _)| built.scripts.get(id));
		let text =
			std::fs::read_to_string(path).map_err(|e| Unkeyed(format!("cannot read {}: {e}", path.display())))?;
		for line in text.lines() {
			if let Some(dep) = line.strip_prefix("# env-dep:") {
				let var = dep.split_once('=').map_or(dep, |(name, _)| name);
				if secret(var) {
					return Err(Unkeyed(format!("dep-info names secret environment variable {var}")));
				}
				// Cargo sets `CARGO_*` and `OUT_DIR` for each unit, from what the request keys.
				let cargo = var.starts_with("CARGO") || var == "OUT_DIR";
				if !cargo && !scripts.is_some_and(|runs| runs.values().all(|set| set.contains(var))) {
					inputs.insert(environment(var)?);
				}
				continue;
			}
			if line.starts_with('#') {
				continue;
			}
			for source in depinfo_paths(line) {
				// rustc names a workspace's sources relative to its root, where Cargo runs it.
				let source = root.join(source);
				// The target directory can also hold sources. Only Cargo's reported OUT_DIRs
				// hold generated files whose inputs the build scripts key instead.
				if outputs.iter().any(|out| source.starts_with(out)) || pinned(&source) {
					continue;
				}
				inputs.insert(file(&source)?);
			}
		}
	}
	// What a dependency's script reruns on under the target directory, which each package's task
	// keys, since the workspace's is found before the target directory is known.
	let mut built_reruns = Vec::new();
	for (id, out) in built
		.scripts
		.iter()
		.flat_map(|(id, runs)| runs.keys().map(move |out| (id, out)))
	{
		let (_, text) = build_script_output(out).map_err(Unkeyed)?;
		let Some(manifest) = built.local.get(id) else {
			// A dependency's script reruns on what it says, as a local one does, beside the sources
			// its lockfile pins; whichever package it builds for, the workspace keys it.
			for directive in text.lines().filter_map(directive) {
				if let Some(var) = directive.strip_prefix("rerun-if-env-changed=") {
					workspace.push(environment(var)?);
				} else if let Some(path) = directive.strip_prefix("rerun-if-changed=")
					&& Path::new(path).is_absolute()
					&& !pinned(Path::new(path))
				{
					let path = Path::new(path);
					if !path.exists() {
						return Err(Unkeyed(format!("{id} reruns on {}, which is missing", path.display())));
					}
					let under = match roots.target().iter().any(|target| path.starts_with(target)) {
						true => &mut built_reruns,
						false => &mut workspace,
					};
					under.push(Input {
						path: required_name(roots, path)?,
						seen: tree(path, false, roots),
					});
				}
			}
			continue;
		};
		let dir = manifest.parent().unwrap_or(manifest);
		let inputs = packages.entry(manifest.clone()).or_default();
		let mut reruns = false;
		for directive in text.lines().filter_map(directive) {
			if let Some(path) = directive.strip_prefix("rerun-if-changed=") {
				reruns = true;
				let path = dir.join(path);
				if !path.exists() {
					// Cargo reruns a script on a path that is missing every build.
					return Err(Unkeyed(format!(
						"{} reruns on {}, which is missing",
						id,
						path.display()
					)));
				}
				let named = required_name(roots, &path)?;
				inputs.insert(Input {
					path: named,
					seen: tree(&path, false, roots),
				});
			} else if let Some(var) = directive.strip_prefix("rerun-if-env-changed=") {
				inputs.insert(environment(var)?);
			}
		}
		if !reruns {
			let named = required_name(roots, dir)?;
			inputs.insert(Input {
				path: named,
				seen: tree(dir, true, roots),
			});
		}
	}
	for inputs in packages.values_mut() {
		inputs.extend(built_reruns.iter().cloned());
	}
	workspace.sort();
	workspace.dedup();
	Ok(Inputs {
		workspace,
		packages: packages
			.into_iter()
			.map(|(manifest, inputs)| (manifest, inputs.into_iter().collect()))
			.collect(),
	})
}

/// What a build script's output line says to Cargo, if it is a directive.
fn directive(line: &str) -> Option<&str> {
	let line = line.trim();
	line.strip_prefix("cargo::").or_else(|| line.strip_prefix("cargo:"))
}

/// The input a variable `name` is, at its value now.
fn env(roots: &Roots, name: &str) -> Input {
	Input {
		path: format!("env:{name}"),
		seen: variable(roots, std::env::var(name).ok().as_deref()),
	}
}

/// `path` as an input names it: under a root's placeholder, or absolute outside every root.
fn name(roots: &Roots, path: &Path) -> Option<String> {
	roots.relative(path).or_else(|| path.to_str().map(str::to_owned))
}

fn required_name(roots: &Roots, path: &Path) -> Result<String, Unkeyed> {
	name(roots, path).ok_or_else(|| Unkeyed(format!("cannot name input path {}", path.display())))
}

/// The directories whose entries decide which packages the root manifest's member globs match:
/// each glob's parent, when the glob is in its last component, which a new member then lists.
fn members(root: &Path) -> Result<Vec<PathBuf>, Unkeyed> {
	let path = root.join("Cargo.toml");
	let text = std::fs::read_to_string(&path).map_err(|e| Unkeyed(format!("cannot read {}: {e}", path.display())))?;
	let table: toml::Table = text
		.parse()
		.map_err(|e| Unkeyed(format!("cannot parse {}: {e}", path.display())))?;
	let mut dirs = Vec::new();
	let patterns = table
		.get("workspace")
		.and_then(|workspace| workspace.get("members"))
		.and_then(toml::Value::as_array)
		.into_iter()
		.flatten()
		.filter_map(toml::Value::as_str);
	for pattern in patterns {
		let parts: Vec<&str> = pattern.split('/').collect();
		let Some(first) = parts.iter().position(|part| part.contains(['*', '?', '['])) else {
			continue;
		};
		if first + 1 != parts.len() {
			return Err(Unkeyed(format!(
				"the member glob {pattern} matches below its last component"
			)));
		}
		dirs.push(root.join(parts[..first].join("/")));
	}
	Ok(dirs)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cargo::Scratch;
	use crate::test::cache::{current, source};

	#[test]
	fn reads_every_prerequisite_a_dep_info_line_names() {
		assert_eq!(
			depinfo_paths("/t/deps/a-1.d /t/deps/liba-1.rlib: src/lib.rs src/a\\ b.rs /abs/c.rs"),
			["src/lib.rs", "src/a b.rs", "/abs/c.rs"]
		);
		assert!(depinfo_paths("src/lib.rs:").is_empty());
		assert!(depinfo_paths("").is_empty());
	}

	#[test]
	fn names_an_out_dir_as_reported_and_as_resolved() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.canonicalize().unwrap();
		std::fs::create_dir_all(root.join("real/out")).unwrap();
		std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
		let mut built = Built::default();
		built
			.scripts
			.insert("dep".into(), BTreeMap::from([(root.join("link/out"), BTreeSet::new())]));
		let dirs = built.out_dirs();
		assert_eq!(dirs, [root.join("link/out"), root.join("real/out")]);
	}

	#[test]
	fn keys_only_what_moves_a_build() {
		for name in [
			"PATH",
			"RUSTFLAGS",
			"CARGO_TARGET_DIR",
			"NIX_LDFLAGS",
			"NIX_CFLAGS_COMPILE",
			"HOME",
		] {
			assert!(builds(name), "{name}");
		}
		for name in [
			"PWD",
			"SHLVL",
			"NIX_BUILD_TOP",
			"CARGO_REGISTRY_TOKEN",
			"TERM",
			"MBX_REMOTE_URL",
			"RUST_BACKTRACE",
			"RUST_LOG",
		] {
			assert!(!builds(name), "{name}");
		}
	}

	#[test]
	fn lists_the_directories_member_globs_match_in() {
		let scratch = Scratch::create().unwrap();
		let root = &scratch.0;
		let manifest = |members: &str| {
			std::fs::write(root.join("Cargo.toml"), format!("[workspace]\nmembers = {members}\n")).unwrap();
			members_of(root)
		};
		assert_eq!(
			manifest(r#"["a", "crates/*", "x/y?"]"#).unwrap(),
			[root.join("crates"), root.join("x")]
		);
		assert!(manifest(r#"["crates/*/b"]"#).is_err());
	}

	#[test]
	fn member_globs_key_missing_manifests_and_follow_symlinked_target_directories() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		std::fs::create_dir_all(root.join("crates/wip")).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*\"]\n").unwrap();
		let roots = Roots::new(&root, None).unwrap();
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),
			log: Some(None),
		};
		let built = Built::default();
		let before = inputs(&roots, &request, &built, source, |var| Ok(env(&roots, var)))
			.expect("member glob inputs are keyable");
		let manifest = roots.relative(&root.join("crates/wip/Cargo.toml")).unwrap();
		let absent = before.workspace.iter().find(|input| input.path == manifest).unwrap();
		assert_eq!(absent.seen, "missing");
		std::fs::write(root.join("crates/wip/Cargo.toml"), "").unwrap();
		assert_ne!(current(&roots, absent).as_deref(), Some(absent.seen.as_str()));

		let package = root.join("app");
		std::fs::create_dir_all(package.join("tests/real")).unwrap();
		std::fs::write(package.join("Cargo.toml"), "").unwrap();
		std::os::unix::fs::symlink("real", package.join("tests/link")).unwrap();
		let mut built = Built::default();
		built
			.local
			.insert("path+file:///ws/app#0.1.0".into(), package.join("Cargo.toml"));
		let inputs = inputs(&roots, &request, &built, source, |var| Ok(env(&roots, var)))
			.expect("symlinked target inputs are keyable");
		assert!(
			inputs.packages[&package.join("Cargo.toml")]
				.iter()
				.any(|input| input.path.ends_with("app/tests/link")),
			"{:?}",
			inputs.packages[&package.join("Cargo.toml")]
		);
	}

	#[test]
	fn root_member_globs_do_not_key_the_target_and_keep_workspace_names() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		let target = root.join("target");
		let app = root.join("app");
		std::fs::create_dir_all(target.join("debug")).unwrap();
		std::fs::create_dir_all(&app).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"*\"]\n").unwrap();
		std::fs::write(app.join("Cargo.toml"), "").unwrap();
		let roots = Roots::new(&root, None).unwrap();
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),
			log: Some(None),
		};
		let found = inputs(&roots, &request, &Built::default(), source, |var| Ok(env(&roots, var))).unwrap();
		assert!(
			found
				.workspace
				.iter()
				.all(|input| !input.path.contains("target/Cargo.toml"))
		);
		assert!(
			found
				.workspace
				.iter()
				.any(|input| input.path == "${workspace}/app/Cargo.toml")
		);
	}

	#[cfg(unix)]
	#[test]
	fn refuses_non_utf8_input_paths_instead_of_dropping_them() {
		use std::os::unix::ffi::OsStringExt;
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		std::fs::create_dir_all(&root).unwrap();
		let path = root.join(std::ffi::OsString::from_vec(b"bad-\xff.rs".to_vec()));
		assert!(required_name(&Roots::new(&root, None).unwrap(), &path).is_err());
	}

	#[test]
	fn refuses_secret_dep_info_environment_inputs() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		let package = root.join("app");
		let target = root.join("target");
		std::fs::create_dir_all(package.join("src")).unwrap();
		std::fs::create_dir_all(target.join("debug")).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
		std::fs::write(package.join("Cargo.toml"), "").unwrap();
		let dep = target.join("debug/app.d");
		let roots = Roots::new(&root, Some(&target)).unwrap();
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),
			log: Some(None),
		};
		for name in ["CARGO_REGISTRY_TOKEN", "THIRD_PARTY_SECRET", "DB_PASSWORD"] {
			std::fs::write(&dep, format!("# env-dep:{name}=value\n")).unwrap();
			let mut built = Built::default();
			built
				.local
				.insert("path+file:///ws/app#0.1.0".into(), package.join("Cargo.toml"));
			built.deps.push((package.join("Cargo.toml"), dep.clone()));
			assert!(
				inputs(&roots, &request, &built, source, |var| Ok(env(&roots, var))).is_err(),
				"{name}"
			);
		}
	}

	#[test]
	fn keys_a_dependency_scripts_reruns_under_the_target_with_each_package() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		let target = root.join("target");
		let header = target.join("gen/h.h");
		let unit = target.join("debug/build/dep/1");
		let output = unit.join("run/stdout");
		std::fs::create_dir_all(header.parent().unwrap()).unwrap();
		std::fs::create_dir_all(output.parent().unwrap()).unwrap();
		std::fs::create_dir_all(root.join("app/src")).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
		std::fs::write(root.join("app/Cargo.toml"), "").unwrap();
		std::fs::write(&header, "header").unwrap();
		std::fs::write(&output, format!("cargo:rerun-if-changed={}\n", header.display())).unwrap();
		let roots = Roots::new(&root, Some(&target)).unwrap();
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),

			log: Some(None),
		};
		let manifest = root.join("app/Cargo.toml");
		let mut built = Built::default();
		built.local.insert("path+file:///ws/app#0.1.0".into(), manifest.clone());
		built
			.note(&json!({
				"reason": "build-script-executed",
				"package_id": "registry+https://github.com/rust-lang/crates.io-index#dep@1.0.0",
				"out_dir": unit.join("out"),
				"env": [],
			}))
			.unwrap();
		let Ok(inputs) = inputs(&roots, &request, &built, observe, |var| Ok(env(&roots, var))) else {
			panic!("the build is keyed");
		};
		// The workspace's task is found before the target directory is known, and a package's after.
		let named = roots.relative(&header).unwrap();
		assert!(!inputs.workspace.iter().any(|input| input.path == named));
		assert!(inputs.packages[&manifest].iter().any(|input| input.path == named));
	}

	#[test]
	fn record_keys_pure_sources_with_umask_invariant_modes() {
		use std::os::unix::fs::PermissionsExt;
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		let target = root.join("target");
		let unit = target.join("debug/build/app/1");
		let output = unit.join("run/stdout");
		std::fs::create_dir_all(output.parent().unwrap()).unwrap();
		std::fs::create_dir_all(root.join("app/src")).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
		let manifest = root.join("app/Cargo.toml");
		let fixture = root.join("app/fixture");
		std::fs::write(&manifest, "").unwrap();
		std::fs::write(&fixture, "fixture").unwrap();
		std::fs::write(&output, "cargo:rerun-if-changed=fixture\n").unwrap();
		let roots = Roots::new(&root, Some(&target)).unwrap();
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),
			log: Some(None),
		};
		let id = "path+file:///ws/app#0.1.0";
		let mut built = Built::default();
		built.local.insert(id.into(), manifest.clone());
		built
			.note(&json!({
				"reason": "build-script-executed",
				"package_id": id,
				"out_dir": unit.join("out"),
				"env": [],
			}))
			.unwrap();
		let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
		mode(&manifest, 0o644);
		mode(&fixture, 0o644);
		let Ok(inputs) = inputs(&roots, &request, &built, source, |var| Ok(env(&roots, var))) else {
			panic!("the build is keyed");
		};
		let package = &inputs.packages[&manifest];
		let input = |path: &Path| {
			let named = roots.relative(path).unwrap();
			package.iter().find(|input| input.path == named).unwrap()
		};
		let (manifest_input, fixture_input) = (input(&manifest), input(&fixture));
		// `record` calls this same `inputs(..., source, ...)` path for pure Cargo/rustc inputs.
		assert!(manifest_input.seen.starts_with("source:"), "{}", manifest_input.seen);
		assert!(fixture_input.seen.starts_with("file:"), "{}", fixture_input.seen);
		// A umask's group-write bit misses only where the script, which can embed it, watches.
		mode(&manifest, 0o664);
		mode(&fixture, 0o664);
		assert_eq!(current(&roots, manifest_input).as_ref(), Some(&manifest_input.seen));
		assert_ne!(current(&roots, fixture_input).as_ref(), Some(&fixture_input.seen));
	}

	#[test]
	fn record_replays_pure_sources_after_umask_mode_changes() {
		use std::os::unix::fs::PermissionsExt;
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		let target = root.join("target");
		let package = root.join("app");
		let manifest = package.join("Cargo.toml");
		let fixture = package.join("fixture");
		let dep = target.join("debug/app.d");
		std::fs::create_dir_all(package.join("src")).unwrap();
		std::fs::create_dir_all(dep.parent().unwrap()).unwrap();
		std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
		std::fs::write(root.join("Cargo.lock"), "version = 3\n").unwrap();
		std::fs::write(&manifest, "[package]\nname = \"app\"\nversion = \"0.1.0\"\n").unwrap();
		std::fs::write(package.join("src/lib.rs"), "pub fn app() {}\n").unwrap();
		std::fs::write(&fixture, "fixture\n").unwrap();
		std::fs::write(&dep, "target/debug/app: app/fixture\n").unwrap();
		let roots = Roots::new(&root, Some(&target)).unwrap();
		let mut store = Store::with(&scratch.0.join("store"), None, roots);
		let request = Request {
			root: root.clone(),
			vars: Default::default(),
			env: Default::default(),
			log: Some(None),
		};
		let id = "path+file:///ws/app#0.1.0";
		let mut built = Built::default();
		built.local.insert(id.into(), manifest.clone());
		built.deps.push((manifest.clone(), dep));
		built.planned = Some(Plan {
			manifests: [manifest.clone()].into_iter().collect(),
			targets: Vec::new(),
		});
		std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(0o644)).unwrap();
		std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o644)).unwrap();
		record(
			&store,
			&request,
			&built,
			&[],
			SystemTime::now() + Duration::from_secs(60),
			Duration::ZERO,
		)
		.unwrap();
		assert!(lookup(&mut store, &request).unwrap().is_some());
		std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(0o664)).unwrap();
		std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o664)).unwrap();
		assert!(lookup(&mut store, &request).unwrap().is_some());
	}

	fn members_of(root: &Path) -> Result<Vec<PathBuf>, String> {
		members(root).map_err(|Unkeyed(why)| why)
	}

	#[test]
	fn a_packages_files_leave_out_hidden_entries_nested_packages_and_the_target() {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		for dir in ["src", "target/debug", "nested/src", ".hidden"] {
			std::fs::create_dir_all(root.join(dir)).unwrap();
		}
		std::fs::write(root.join("nested/Cargo.toml"), "").unwrap();
		std::fs::write(root.join("src/lib.rs"), "").unwrap();
		let roots = Roots::new(&root, Some(&root.join("target"))).unwrap();
		let package = tree(&root, true, &roots);
		let all = tree(&root, false, &roots);
		assert!(package.starts_with("package:") && all.starts_with("tree:"));
		for ignored in ["target/debug/x", "nested/src/lib.rs", ".hidden/x", ".swp"] {
			std::fs::write(root.join(ignored), "").unwrap();
			assert_eq!(tree(&root, true, &roots), package, "{ignored}");
		}
		assert_ne!(tree(&root, false, &roots), all);
		std::fs::write(root.join("src/lib.rs"), "edited").unwrap();
		assert_ne!(tree(&root, true, &roots), package);
		assert_eq!(
			tree(&root.join("src/lib.rs"), true, &roots),
			observe(&root.join("src/lib.rs"), false)
		);
	}
}
