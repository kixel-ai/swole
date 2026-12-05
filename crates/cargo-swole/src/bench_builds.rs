//! Export and validate pre-linked native benchmark targets. Measurements always run locally.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Job;
use crate::cargo::{self, ArtifactBuild, Build, Discovered, Launch, Listed, Scratch, Target};
use crate::compare::{Checkout, git};
use crate::fingerprint::Native;

const SCHEMA: u32 = 5;
const MANIFEST: &str = "manifest.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
	schema_version: u32,
	commit: String,
	harness: String,
	host: Host,
	benchmark_libc: Option<String>,
	build: BTreeMap<String, Value>,
	build_env: BTreeMap<String, String>,
	native_archives: BTreeMap<PathBuf, Directory>,
	apple_toolchain: Option<AppleToolchain>,
	pkg_config: Discovery,
	executables: Vec<Executable>,
}

type Directory = Option<BTreeMap<String, String>>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Discovery {
	Verified(Vec<PkgConfig>),
	Unverified(String),
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PkgConfig {
	package: PathBuf,
	variables: BTreeSet<String>,
	command: String,
	version: String,
	default_path: Vec<PathBuf>,
	additional: BTreeSet<PathBuf>,
	directories: BTreeMap<PathBuf, Option<PkgConfigDirectory>>,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PkgConfigDirectory {
	resolved: PathBuf,
	files: BTreeMap<String, String>,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
	os: String,
	arch: String,
	cpu: String,
	os_version: Option<String>,
	libc: Option<String>,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppleToolchain {
	sdk_path: String,
	sdk_build: String,
	compilers: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Executable {
	path: PathBuf,
	package: PathBuf,
	target: String,
	names: Vec<String>,
	digest: String,
	package_env: BTreeMap<String, String>,
}

/// A reusable build's jobs and the private copies they run.
pub(crate) struct Loaded {
	pub(crate) jobs: Vec<Job>,
	pub(crate) libc: Option<String>,
	_files: Scratch,
}

/// Builds the exact checkout and prepares the document for export after successful measurement.
pub(crate) struct Export {
	manifest: Manifest,
	sources: Vec<PathBuf>,
}

/// A directory reserved by this run for builds and any co-located measurement output.
pub(crate) struct Destination(PathBuf);

impl Destination {
	/// Reserves a new directory so writing a report inside it does not compete with export.
	pub(crate) fn reserve(path: &Path) -> Result<Self, String> {
		fs::create_dir(path).map_err(|e| format!("cannot create build artifact directory {}: {e}", path.display()))?;
		Ok(Self(path.to_owned()))
	}
}

impl Drop for Destination {
	fn drop(&mut self) {
		// Output writers may already have saved the measurements here.
		let _ = fs::remove_dir(&self.0);
	}
}

impl Export {
	/// Builds benchmark targets from the isolated checkout with its committed lockfile.
	pub(crate) fn build(head: &Checkout, args: &[String], host: &Native) -> Result<(Self, Vec<Job>), String> {
		let (build, inputs) = inputs(head, args)?;
		let mut locked = args.to_vec();
		if !args
			.iter()
			.take_while(|arg| *arg != "--")
			.any(|arg| matches!(arg.as_str(), "--locked" | "--frozen"))
		{
			locked.insert(0, "--locked".to_owned());
		}
		let found = cargo::discover(&head.dir, &Build { args: &locked }, Some(&head.root), |_| Ok(()))?;
		if found.rustflags != build.flags {
			return Err("rustflags changed while building the export".to_owned());
		}
		if found.listed.is_empty() || found.listed.iter().any(|target| !target.swole()) {
			return Err("--save-builds needs benchmark targets written with swole's harness".to_owned());
		}
		let mut build_env = BTreeMap::new();
		for variable in found.build_env() {
			let name = variable.split_once('=').map_or(variable.as_str(), |(name, _)| name);
			build_env.insert(name.to_owned(), env_digest(&head.dir, name)?);
		}
		let native_archives = found
			.native_paths()
			.iter()
			.map(|dir| Ok((dir.clone(), files_at(&head.dir, &build.workspace.join(dir), "a")?)))
			.collect::<Result<_, String>>()?;
		let (apple_toolchain, pkg_config) = match apple_toolchain(&head.dir, &build) {
			Ok(toolchain) => (
				toolchain,
				Discovery::record(&head.root, &build, found.pkg_config_scripts()),
			),
			Err(reason) => (None, Discovery::Unverified(reason)),
		};
		let mut export = Self {
			manifest: Manifest {
				schema_version: SCHEMA,
				commit: head.sha.clone(),
				harness: env!("CARGO_PKG_VERSION").to_owned(),
				host: compatibility(host)?,
				benchmark_libc: None,
				build: inputs,
				build_env,
				native_archives,
				apple_toolchain,
				pkg_config,
				executables: Vec::new(),
			},
			sources: Vec::new(),
		};
		export.add_targets(head, &build, &found)?;
		Ok((export, found.jobs()))
	}

	fn add_targets(&mut self, head: &Checkout, build: &ArtifactBuild, found: &Discovered) -> Result<(), String> {
		for (index, listed) in found.listed.iter().enumerate() {
			check_relocatable(&listed.target.executable, &head.root)?;
			let package = listed
				.launch
				.dir
				.strip_prefix(&head.root)
				.map_err(|_| format!("{} is outside the checkout", listed.launch.dir.display()))?;
			let package_env = listed
				.launch
				.env
				.iter()
				.filter(|(key, _)| package_var(key))
				.map(|(key, value)| (key.clone(), value.clone()))
				.collect();
			let executable = Executable {
				path: executable_path(index),
				package: package.to_owned(),
				target: listed.target.name.clone(),
				names: listed.names.clone(),
				digest: file_digest(&head.dir, &listed.target.executable)?,
				package_env,
			};
			// Cargo generates package metadata and reads [env] itself. Refuse launch variables
			// beyond the ones we can reconstruct on the importing machine.
			let expected = executable.launch(build, &head.root)?;
			for (key, value) in &listed.launch.env {
				// Shell wrappers around Cargo also set their own bookkeeping variables.
				if key == cargo::library_path()
					|| matches!(key.as_str(), "PWD" | "OLDPWD" | "SHLVL" | "_")
					|| key.starts_with("MBX_")
				{
					continue;
				}
				let expected = expected.env.get(key).cloned().or_else(|| std::env::var(key).ok());
				if expected.as_ref() != Some(value) {
					return Err(format!(
						"cannot export {} because Cargo sets an unsupported launch variable {key}",
						executable.target
					));
				}
			}
			self.manifest.executables.push(executable);
			self.sources.push(listed.target.executable.clone());
		}
		Ok(())
	}

	/// Writes binaries and publishes their manifest last in the reserved directory.
	pub(crate) fn write(mut self, destination: &Destination, host: &Native) -> Result<(), String> {
		self.manifest.benchmark_libc = host.libc.clone();
		let path = &destination.0;
		let mut created = Vec::new();
		let mut create = |path: &Path| {
			let file = fs::File::create_new(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
			created.push(path.to_owned());
			Ok::<_, String>(file)
		};
		let result = (|| {
			for (entry, source) in self.manifest.executables.iter().zip(&self.sources) {
				let dest = path.join(&entry.path);
				let mut input = fs::File::open(source).map_err(|e| format!("cannot open {}: {e}", source.display()))?;
				let mut file = create(&dest)?;
				std::io::copy(&mut input, &mut file).map_err(|e| format!("cannot write {}: {e}", dest.display()))?;
				let permissions = input.metadata().map_err(|e| e.to_string())?.permissions();
				file.set_permissions(permissions)
					.map_err(|e| format!("cannot set permissions on {}: {e}", dest.display()))?;
				if file_digest(Path::new("."), &absolute(&dest)?)? != entry.digest {
					return Err(format!("{} changed after building", source.display()));
				}
			}
			let manifest = serde_json::to_vec_pretty(&self.manifest).map_err(|e| e.to_string())?;
			let dest = path.join(MANIFEST);
			// A report may already own this name. A reader rejects the JSON until the last byte lands.
			create(&dest)?
				.write_all(&manifest)
				.map_err(|e| format!("cannot write {}: {e}", dest.display()))
		})();
		if result.is_err() {
			for file in created.iter().rev() {
				if let Err(e) = fs::remove_file(file) {
					eprintln!("swole: cannot remove {}: {e}", file.display());
				}
			}
		}
		result.map_err(|e| format!("cannot save builds to {}: {e}", path.display()))?;
		eprintln!("swole: saved linked benchmarks to {}", path.display());
		if let Discovery::Unverified(reason) = &self.manifest.pkg_config {
			eprintln!("swole: these saved builds cannot be reused: {reason}");
		}
		Ok(())
	}
}

/// Validates the complete manifest and all executable bytes before running any saved program.
pub(crate) fn load(path: &Path, base: &Checkout, args: &[String], host: &Native) -> Result<Loaded, String> {
	let path = absolute(path)?;
	if !path.is_dir() {
		return Err(format!("{} is not a build artifact directory", path.display()));
	}
	let manifest = path.join(MANIFEST);
	let file = fs::File::open(&manifest).map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
	let saved: Manifest = serde_json::from_reader(std::io::BufReader::new(file))
		.map_err(|e| format!("cannot parse {}: {e}", manifest.display()))?;
	if saved.schema_version != SCHEMA {
		return Err("manifest schema version differs".to_owned());
	}
	if saved.commit != base.sha {
		return Err(format!("manifest commit {} differs from {}", saved.commit, base.sha));
	}
	if saved.harness != env!("CARGO_PKG_VERSION") {
		return Err("harness version differs".to_owned());
	}
	let pkg_config = match saved.pkg_config {
		Discovery::Verified(records) => records,
		Discovery::Unverified(reason) => return Err(reason),
	};
	if saved.host != compatibility(host)? {
		return Err("host OS, CPU or mapped libc differs".to_owned());
	}
	if cfg!(target_os = "linux") {
		crate::fingerprint::validate_libc_record(
			saved.benchmark_libc.as_deref().ok_or("manifest omits benchmark libc")?,
		)?;
	}
	let (build, current) = inputs(base, args)?;
	for (key, value) in &current {
		if saved.build.get(key) != Some(value) {
			return Err(format!("build {key} differs"));
		}
	}
	if saved.build.len() != current.len() {
		return Err("manifest has unknown build inputs".to_owned());
	}
	if saved.apple_toolchain != apple_toolchain(&base.dir, &build)? {
		return Err("native compiler or macOS SDK differs".to_owned());
	}
	for (name, digest) in &saved.build_env {
		if env_digest(&base.dir, name)? != *digest {
			return Err(format!("build environment variable {name} differs"));
		}
	}
	for (dir, expected) in &saved.native_archives {
		if files_at(&base.dir, &build.workspace.join(dir), "a")? != *expected {
			return Err(format!("native archives in {} differ", dir.display()));
		}
	}
	for expected in pkg_config {
		let current = PkgConfig::read(
			&base.root,
			&build,
			&expected.package,
			&expected.variables,
			Search::Saved(&expected.additional),
		)?;
		if current != expected {
			return Err("pkg-config's library metadata or search directories differ".to_owned());
		}
	}
	if saved.executables.is_empty() {
		return Err("manifest lists no benchmark executables".to_owned());
	}
	let files = Scratch::create()?;
	let root = cargo::codspeed_root(&build.workspace)?;
	let mut names = BTreeSet::new();
	let mut validated = Vec::new();
	for (index, entry) in saved.executables.iter().enumerate() {
		if entry.path != executable_path(index) {
			return Err(format!("unexpected executable path {}", entry.path.display()));
		}
		if entry.names.iter().any(|name| !names.insert(name)) {
			return Err("manifest has duplicate benchmark names".to_owned());
		}
		let source = path.join(&entry.path);
		if !fs::symlink_metadata(&source)
			.map_err(|e| format!("cannot read {}: {e}", source.display()))?
			.is_file()
		{
			return Err(format!("{} is not a regular executable file", source.display()));
		}
		let dest = files.0.join(&entry.path);
		fs::copy(&source, &dest).map_err(|e| format!("cannot copy {}: {e}", source.display()))?;
		if file_digest(&base.dir, &dest)? != entry.digest {
			return Err(format!("executable digest differs for {}", source.display()));
		}
		// GitHub Actions artifacts are unpacked with mode 0644.
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			fs::set_permissions(&dest, fs::Permissions::from_mode(0o700))
				.map_err(|e| format!("cannot make {} executable: {e}", dest.display()))?;
		}
		let launch = entry.launch(&build, &base.root)?;
		validated.push((
			entry,
			Target {
				name: entry.target.clone(),
				executable: dest,
			},
			launch,
		));
	}
	let mut jobs = Vec::new();
	for (entry, target, launch) in validated {
		jobs.extend(Listed::saved(target, launch, &root, &entry.names)?.saved_jobs(&root, &build.flags));
	}
	Ok(Loaded {
		jobs,
		libc: saved.benchmark_libc,
		_files: files,
	})
}

fn executable_path(index: usize) -> PathBuf {
	PathBuf::from(format!("bench-{index}{}", std::env::consts::EXE_SUFFIX))
}

fn package_var(name: &str) -> bool {
	matches!(
		name.strip_prefix("CARGO_PKG_"),
		Some(
			"AUTHORS"
				| "DESCRIPTION"
				| "HOMEPAGE" | "LICENSE"
				| "LICENSE_FILE"
				| "NAME" | "README"
				| "REPOSITORY"
				| "RUST_VERSION"
				| "VERSION" | "VERSION_MAJOR"
				| "VERSION_MINOR"
				| "VERSION_PATCH"
				| "VERSION_PRE"
		)
	)
}

impl Executable {
	fn launch(&self, build: &ArtifactBuild, repo: &Path) -> Result<Launch, String> {
		if !build
			.packages
			.get(&self.package)
			.is_some_and(|targets| targets.contains(&self.target))
		{
			return Err(format!(
				"{} has no benchmark target {} in the checkout",
				self.package.display(),
				self.target
			));
		}
		let dir = absolute(&repo.join(&self.package))?;
		if !dir.starts_with(repo) || !dir.join("Cargo.toml").is_file() {
			return Err(format!("{} is not a package in the checkout", dir.display()));
		}
		let mut env = build.launch.clone();
		let tunables = std::env::var("GLIBC_TUNABLES").ok();
		cargo::check_tunables(
			env.get("GLIBC_TUNABLES").map(String::as_str).or(tunables.as_deref()),
			tunables.as_deref(),
		)?;
		for (key, value) in &self.package_env {
			if !package_var(key) {
				return Err(format!("unexpected package variable {key:?}"));
			}
			env.insert(key.clone(), value.clone());
		}
		for (key, path) in [
			("CARGO_MANIFEST_DIR", dir.clone()),
			("CARGO_MANIFEST_PATH", dir.join("Cargo.toml")),
		] {
			env.insert(
				key.to_owned(),
				path.to_str().ok_or("package path is not UTF-8")?.to_owned(),
			);
		}
		let loader = cargo::library_path();
		let inherited = std::env::var_os(loader).unwrap_or_default();
		let mut paths = vec![build.sysroot.join("lib")];
		for target in build.compilers.keys() {
			paths.push(build.sysroot.join("lib/rustlib").join(target).join("lib"));
		}
		if !inherited.is_empty() {
			paths.extend(std::env::split_paths(&inherited));
		}
		let paths = std::env::join_paths(paths)
			.map_err(|e| format!("invalid library search paths: {e}"))?
			.into_string()
			.map_err(|_| "library search path is not UTF-8")?;
		env.insert(loader.to_owned(), paths);
		Ok(Launch {
			args: Vec::new(),
			dir,
			env,
			#[cfg(unix)]
			target: None,
		})
	}
}

fn check_relocatable(executable: &Path, checkout: &Path) -> Result<(), String> {
	use object::{Object as _, ObjectSection as _, SectionKind};
	let map_error = |err: &dyn std::fmt::Display| format!("cannot inspect {}: {err}", executable.display());
	let file = fs::File::open(executable).map_err(|e| map_error(&e))?;
	let cache = object::read::ReadCache::new(file);
	let image = object::File::parse(&cache).map_err(|e| map_error(&e))?;
	let embeds_rpath = match &image {
		object::File::MachO32(image) => macho_rpath(image, checkout),
		object::File::MachO64(image) => macho_rpath(image, checkout),
		_ => Ok(false),
	}
	.map_err(|e| map_error(&e))?;
	if embeds_rpath {
		return Err(format!(
			"{} embeds the temporary checkout path in an LC_RPATH load command",
			executable.display()
		));
	}
	let root = checkout.as_os_str().as_encoded_bytes();
	// Debug information can mention the checkout without using it to find files at runtime.
	for section in image.sections().filter(|section| {
		matches!(
			section.kind(),
			SectionKind::Data | SectionKind::ReadOnlyData | SectionKind::ReadOnlyString
		) || section.name() == Ok(".dynstr")
	}) {
		let data = section.data().map_err(|e| map_error(&e))?;
		if data.windows(root.len()).any(|window| window == root) {
			return Err(format!(
				"{} embeds the temporary checkout path in its data: locate fixtures relative to the package directory or read CARGO_MANIFEST_DIR at runtime",
				executable.display()
			));
		}
	}
	Ok(())
}

fn macho_rpath<'data, Mach: object::read::macho::MachHeader>(
	image: &object::read::macho::MachOFile<'data, Mach, impl object::ReadRef<'data>>,
	checkout: &Path,
) -> object::read::Result<bool> {
	let root = checkout.as_os_str().as_encoded_bytes();
	let mut commands = image.macho_load_commands()?;
	while let Some(command) = commands.next()? {
		if command.cmd() != object::macho::LC_RPATH {
			continue;
		}
		let rpath: &object::macho::RpathCommand<_> = command.data()?;
		let path = command.string(image.endian(), rpath.path)?;
		if path
			.strip_prefix(root)
			.is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
			|| std::str::from_utf8(path)
				.ok()
				.map(Path::new)
				.filter(|path| path.is_absolute())
				.and_then(|path| path.canonicalize().ok())
				.is_some_and(|path| path.starts_with(checkout))
		{
			return Ok(true);
		}
	}
	Ok(false)
}

fn files_at(cwd: &Path, dir: &Path, extension: &str) -> Result<Directory, String> {
	let read = match fs::read_dir(dir) {
		Ok(read) => read,
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(err) => return Err(format!("cannot read native library directory {}: {err}", dir.display())),
	};
	let mut files = BTreeMap::new();
	for entry in read {
		let entry = entry.map_err(|e| format!("cannot read a file in {}: {e}", dir.display()))?;
		let path = entry.path();
		if path.extension().is_some_and(|ext| ext == extension) && path.is_file() {
			let name = entry
				.file_name()
				.into_string()
				.map_err(|_| "native library file name is not UTF-8")?;
			files.insert(name, file_digest(cwd, &path)?);
		}
	}
	Ok(Some(files))
}

impl Discovery {
	fn record(root: &Path, build: &ArtifactBuild, scripts: &[cargo::PkgConfigScript]) -> Self {
		let record = |script: &cargo::PkgConfigScript| {
			let package = script
				.package
				.strip_prefix(root)
				.map_err(|_| "the build script's package is outside the checkout".to_owned())?;
			PkgConfig::read(
				root,
				build,
				package,
				&script.variables,
				Search::Declared(&script.watched),
			)
		};
		let mut records = Vec::new();
		for script in scripts {
			match record(script) {
				Ok(record) => records.push(record),
				Err(reason) => {
					let package = script.package.strip_prefix(root).unwrap_or(&script.package);
					return Self::Unverified(format!(
						"cannot verify pkg-config library discovery for {}: {reason}",
						package.display()
					));
				}
			}
		}
		Self::Verified(records)
	}
}

enum Search<'a> {
	Declared(&'a BTreeSet<PathBuf>),
	Saved(&'a BTreeSet<PathBuf>),
}

impl PkgConfig {
	/// Reads a package's declared search directories, resolving relative paths from the package.
	fn read(
		root: &Path,
		build: &ArtifactBuild,
		package: &Path,
		variables: &BTreeSet<String>,
		search: Search<'_>,
	) -> Result<Self, String> {
		let cwd = absolute(&root.join(package))?;
		if !cwd.starts_with(root) || !cwd.join("Cargo.toml").is_file() {
			return Err(format!("{} is not a package in the checkout", cwd.display()));
		}
		if matches!(search, Search::Declared(paths) if paths.is_empty()) {
			return Err("build script did not declare any library search directories".to_owned());
		}
		let configured: BTreeSet<_> = targeted("PKG_CONFIG", build)
			.into_iter()
			.filter(|name| name == "PKG_CONFIG" || variables.contains(name))
			.filter_map(std::env::var_os)
			.collect();
		if configured.len() > 1 {
			return Err("saved builds cannot verify multiple pkg-config commands".to_owned());
		}
		let path = std::env::var_os("PATH").unwrap_or_default();
		let candidates = configured
			.into_iter()
			.next()
			.map_or_else(|| vec!["pkg-config".into(), "pkgconf".into()], |program| vec![program]);
		let Some(program) = candidates.iter().find_map(|name| {
			let name = Path::new(name);
			if name.components().count() == 1 {
				std::env::split_paths(&path)
					.map(|dir| cwd.join(dir).join(name))
					.find(|path| path.is_file())
			} else {
				let path = cwd.join(name);
				path.is_file().then_some(path)
			}
		}) else {
			return Err("could not find the pkg-config command".to_owned());
		};
		let query = |args: &[&str]| -> Result<String, String> {
			let out = Command::new(&program)
				.args(args)
				.current_dir(&cwd)
				.output()
				.map_err(|e| format!("cannot run {}: {e}", program.display()))?;
			if !out.status.success() {
				return Err(format!(
					"cannot verify library discovery with {} ({})",
					program.display(),
					out.status
				));
			}
			let stdout = String::from_utf8(out.stdout).map_err(|_| "pkg-config output is not UTF-8")?;
			Ok(stdout.trim_end().to_owned())
		};
		let version = query(&["--version"])?;
		let search_path = |path: PathBuf| {
			let joined = cwd.join(&path);
			if path.is_relative() && !search_identity(&joined).starts_with(root) {
				return Err(format!(
					"relative pkg-config path {} leaves the checkout",
					path.display()
				));
			}
			match joined.strip_prefix(root) {
				Ok(relative) => Ok(relative.to_owned()),
				Err(_) if path.is_absolute() => Ok(joined),
				Err(_) => Err(format!(
					"relative pkg-config path {} leaves the checkout",
					path.display()
				)),
			}
		};
		let default_path = std::env::split_paths(&query(&["--variable=pc_path", "pkg-config"])?)
			.filter(|dir| !dir.as_os_str().is_empty())
			.map(search_path)
			.collect::<Result<Vec<_>, String>>()?;
		let explicit = ["PKG_CONFIG_PATH", "PKG_CONFIG_LIBDIR"]
			.into_iter()
			.flat_map(|name| targeted(name, build))
			.filter(|name| matches!(name.as_str(), "PKG_CONFIG_PATH" | "PKG_CONFIG_LIBDIR") || variables.contains(name))
			.filter_map(std::env::var_os)
			.flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
			.filter(|dir| !dir.as_os_str().is_empty())
			.map(search_path)
			.collect::<Result<BTreeSet<_>, String>>()?;
		let dirs: BTreeSet<_> = default_path.iter().cloned().chain(explicit).collect();
		let additional = match search {
			Search::Declared(watched) => {
				// The inherited environment cannot reveal directories a build script adds itself.
				let declared = watched
					.iter()
					.filter_map(|path| {
						if path.extension().is_some_and(|extension| extension == "pc") {
							path.parent()
						} else {
							(!path.is_file()).then_some(path.as_path())
						}
					})
					.map(|path| search_path(path.to_owned()))
					.collect::<Result<BTreeSet<_>, String>>()?;
				let declared_identities: BTreeSet<_> =
					declared.iter().map(|dir| search_identity(&root.join(dir))).collect();
				if let Some(missing) = dirs
					.iter()
					.find(|dir| !declared_identities.contains(&search_identity(&root.join(dir))))
				{
					return Err(format!(
						"build script did not declare pkg-config search directory {}",
						missing.display()
					));
				}
				declared.difference(&dirs).cloned().collect()
			}
			Search::Saved(additional) => additional.clone(),
		};
		if dirs.is_empty() && additional.is_empty() {
			return Err("pkg-config reported no verifiable search directories".to_owned());
		}
		let directories = dirs
			.into_iter()
			.chain(additional.iter().cloned())
			.map(|dir| {
				let path = root.join(&dir);
				let resolved = match path.canonicalize() {
					Ok(resolved) => resolved,
					Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((dir, None)),
					Err(e) => return Err(format!("cannot resolve pkg-config directory {}: {e}", path.display())),
				};
				let files = files_at(&cwd, &resolved, "pc")?
					.ok_or_else(|| format!("pkg-config directory {} disappeared", resolved.display()))?;
				let resolved = resolved.strip_prefix(root).unwrap_or(&resolved).to_owned();
				Ok((dir, Some(PkgConfigDirectory { resolved, files })))
			})
			.collect::<Result<_, String>>()?;
		Ok(Self {
			package: package.to_owned(),
			variables: variables.clone(),
			command: file_digest(&cwd, &program)?,
			version,
			default_path,
			additional,
			directories,
		})
	}
}

fn search_identity(path: &Path) -> PathBuf {
	path.canonicalize().unwrap_or_else(|_| crate::inputs::landing(path))
}

fn targeted(name: &str, build: &ArtifactBuild) -> Vec<String> {
	let mut names = vec![name.to_owned(), format!("HOST_{name}"), format!("TARGET_{name}")];
	for target in build.compilers.keys() {
		names.extend([
			format!("{name}_{target}"),
			format!("{name}_{}", target.replace('-', "_")),
		]);
	}
	names
}

fn inputs(checkout: &Checkout, args: &[String]) -> Result<(ArtifactBuild, BTreeMap<String, Value>), String> {
	let build = cargo::artifact_build(&checkout.dir, args, &checkout.root, &checkout.source)?;
	let root = checkout.root.to_str().ok_or("checkout path is not UTF-8")?;
	let portable = |value: &str| value.replace(root, "${checkout}");
	let mut selection = Vec::new();
	let mut profile = "bench";
	let args = crate::compare::normalize_selectors(args)?;
	let mut rest = args.iter();
	while let Some(arg) = rest.next() {
		if arg.starts_with("--target-dir=") || matches!(arg.as_str(), "--locked" | "--frozen") {
			continue;
		}
		if arg == "--profile" {
			profile = rest.next().ok_or("--profile needs a name")?;
			continue;
		}
		if let Some(name) = arg.strip_prefix("--profile=") {
			profile = name;
			continue;
		}
		if arg == "--config" {
			rest.next();
			continue;
		}
		if !arg.starts_with("--config=") {
			selection.push(portable(arg));
		}
	}
	let config: Vec<_> = build
		.config
		.iter()
		.map(|(path, table)| (portable(path), portable(table)))
		.collect();
	let env: BTreeMap<_, _> = std::env::vars_os()
		.filter_map(|(key, value)| {
			let key = key.to_str()?;
			build_var(key).then(|| (key.to_owned(), portable(&value.to_string_lossy())))
		})
		.collect();
	let lock = build.workspace.join("Cargo.lock");
	let mut fields = BTreeMap::new();
	for (key, value) in [
		("Cargo selectors", json!(selection)),
		(
			"invocation directory",
			json!(checkout.dir.strip_prefix(&checkout.root).map_err(|e| e.to_string())?),
		),
		("profile", json!(profile)),
		(
			"target/toolchain",
			json!({"cargo": build.cargo, "rustc": build.compilers}),
		),
		("rustflags", json!(build.flags.flags)),
		(
			"resolved target CPU/features",
			json!({"host_flags": build.flags.resolved, "target_features": build.features}),
		),
		("Cargo.lock", json!(file_digest(&checkout.dir, &lock)?)),
		(
			"Cargo configuration",
			json!(digest(
				&checkout.dir,
				&serde_json::to_vec(&config).expect("config encodes")
			)?),
		),
		(
			"environment",
			json!(digest(
				&checkout.dir,
				&serde_json::to_vec(&env).expect("environment encodes")
			)?),
		),
	] {
		fields.insert(key.to_owned(), value);
	}
	Ok((build, fields))
}

fn build_var(name: &str) -> bool {
	matches!(
		name,
		"PATH"
			| "RUSTC" | "RUSTC_WRAPPER"
			| "RUSTC_WORKSPACE_WRAPPER"
			| "RUSTUP_TOOLCHAIN"
			| "CC" | "CXX"
			| "AR" | "RANLIB"
			| "CFLAGS"
			| "CXXFLAGS"
			| "LDFLAGS"
			| "SDKROOT"
			| "DEVELOPER_DIR"
			| "MACOSX_DEPLOYMENT_TARGET"
			| "SOURCE_DATE_EPOCH"
			| "LIBRARY_PATH"
			| "ImageOS"
			| "ImageVersion"
	) || cargo::pkg_config_var(name)
		|| [
			"CARGO_BUILD_",
			"CARGO_PROFILE_",
			"CARGO_TARGET_",
			"RUSTC_",
			"RUSTUP_",
			"CC_",
			"CXX_",
			"AR_",
			"CFLAGS_",
			"CXXFLAGS_",
			"NIX_",
		]
		.iter()
		.any(|prefix| name.starts_with(prefix))
			&& name != "CARGO_TARGET_DIR"
			&& name != "CARGO_BUILD_TARGET_DIR"
			&& name != "NIX_BUILD_TOP"
}

fn apple_toolchain(dir: &Path, build: &ArtifactBuild) -> Result<Option<AppleToolchain>, String> {
	if !cfg!(target_os = "macos") {
		return Ok(None);
	}
	let query = |program: &std::ffi::OsStr, args: &[&str]| -> Result<String, String> {
		let out = Command::new(program)
			.args(args)
			.envs(&build.launch)
			.current_dir(dir)
			.output()
			.map_err(|err| format!("cannot verify the macOS native toolchain with {program:?}: {err}"))?;
		if !out.status.success() {
			return Err(format!(
				"cannot verify the macOS native toolchain with {program:?} ({})",
				out.status
			));
		}
		String::from_utf8(out.stdout)
			.map(|text| text.trim_end().to_owned())
			.map_err(|_| "macOS toolchain output is not UTF-8".to_owned())
	};
	let xcrun = std::ffi::OsStr::new("xcrun");
	let sdk_path = query(xcrun, &["--show-sdk-path"])?;
	let sdk_build = query(xcrun, &["--show-sdk-build-version"])?;
	let clang = query(xcrun, &["--find", "clang"])?;
	let mut tools = BTreeSet::from(["cc".into(), "c++".into(), clang.into()]);
	for key in ["CC", "CXX"].into_iter().flat_map(|name| targeted(name, build)) {
		tools.extend(build.launch.get(&key).map(Into::into).or_else(|| std::env::var_os(key)));
	}
	let mut compilers = BTreeMap::new();
	for tool in tools {
		if Path::new(&tool).is_relative() && Path::new(&tool).components().count() != 1 {
			return Err(format!("cannot verify the package-relative macOS compiler {tool:?}"));
		}
		let version = query(&tool, &["--version"])?;
		if version.is_empty() {
			return Err(format!("the macOS compiler {tool:?} did not report a version"));
		}
		let tool = tool.into_string().map_err(|_| "macOS compiler path is not UTF-8")?;
		compilers.insert(tool, version);
	}
	Ok(Some(AppleToolchain {
		sdk_path,
		sdk_build,
		compilers,
	}))
}

fn compatibility(host: &Native) -> Result<Host, String> {
	let os_version = if cfg!(target_os = "macos") {
		let out = Command::new("sw_vers")
			.arg("-productVersion")
			.output()
			.map_err(|e| format!("cannot run sw_vers: {e}"))?;
		if !out.status.success() {
			return Err("sw_vers could not read the macOS version".to_owned());
		}
		Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
	} else {
		None
	};
	Ok(Host {
		os: std::env::consts::OS.to_owned(),
		arch: host.arch.to_owned(),
		cpu: host.model.clone(),
		os_version,
		libc: host.libc.clone(),
	})
}

fn env_digest(dir: &Path, name: &str) -> Result<String, String> {
	if name.is_empty() || name.contains(['=', '\0']) {
		return Err(format!("invalid build environment variable {name:?}"));
	}
	let value = std::env::var_os(name);
	let mut bytes = vec![u8::from(value.is_some())];
	if let Some(value) = value {
		bytes.extend_from_slice(value.as_encoded_bytes());
	}
	digest(dir, &bytes)
}

fn file_digest(dir: &Path, path: &Path) -> Result<String, String> {
	let path = path.to_str().ok_or("build artifact path is not UTF-8")?;
	git(dir, &["hash-object", "--no-filters", "--", path])
}

fn digest(dir: &Path, bytes: &[u8]) -> Result<String, String> {
	let mut child = Command::new("git")
		.args(["hash-object", "--stdin", "--no-filters"])
		.current_dir(dir)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.spawn()
		.map_err(|e| format!("cannot run git hash-object: {e}"))?;
	let wrote = child.stdin.take().expect("stdin is piped").write_all(bytes);
	let output = child
		.wait_with_output()
		.map_err(|e| format!("cannot wait for git hash-object: {e}"))?;
	if !output.status.success() {
		return Err(format!("git hash-object failed ({})", output.status));
	}
	wrote.map_err(|e| format!("cannot write to git hash-object: {e}"))?;
	Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn absolute(path: &Path) -> Result<PathBuf, String> {
	path.canonicalize()
		.map_err(|e| format!("cannot resolve {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rejects_a_checkout_path_embedded_in_executable_data() {
		let path = std::hint::black_box(env!("CARGO_MANIFEST_DIR"));
		let executable = std::env::current_exe().unwrap();
		let error = check_relocatable(&executable, Path::new(path)).unwrap_err();
		assert!(error.contains("embeds the temporary checkout path"), "{error}");
	}

	#[cfg(any(target_os = "linux", target_os = "macos"))]
	#[test]
	fn rejects_a_checkout_path_in_the_loaders_search_path() {
		let scratch = Scratch::create().unwrap();
		let source = scratch.0.join("main.c");
		fs::write(&source, "int main(void) { return 0; }\n").unwrap();
		let executable = scratch.0.join("bench");
		let out = Command::new("cc")
			.arg(format!("-Wl,-rpath,{}", scratch.0.display()))
			.arg(&source)
			.arg("-o")
			.arg(&executable)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let error = check_relocatable(&executable, &scratch.0).unwrap_err();
		assert!(error.contains("temporary checkout path"), "{error}");
		#[cfg(target_os = "macos")]
		assert!(error.contains("LC_RPATH"), "{error}");
	}
}
