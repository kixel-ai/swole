//! What a counted benchmark read of its host: the environment variables its process looked up
//! and the paths it read, as SwoleSim traced them, and the variables its build
//! read, as Cargo reported the units it compiled. The variables, and each path the host owns, as
//! its call, errno, link target, and any regular setup file's digest, enter the benchmark's environment
//! hash, which its series carry beside the host's fingerprint, so a benchmark that reads another
//! value, or finds a path where another host has none, counts in a series of its own while every
//! other keeps its own. SwoleSim rejects host reads inside a measured call, even in a sampled job.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fingerprint::Fnv;

/// What one image read, merged across a benchmark's processes and repeats by the runner.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trace {
	/// Every value hash observed for each variable, or `None` when unset.
	pub env: BTreeMap<String, BTreeSet<Option<String>>>,
	/// The first value each measuring image saw, before merging its reads with helpers'.
	pub first: BTreeMap<String, BTreeSet<Option<String>>>,
	files: BTreeSet<Entry>,
	/// Loaded object bytes, including the ELF interpreter, outside the benchmark itself.
	pub(crate) libraries: BTreeMap<PathBuf, String>,
	/// Digests of the setup file metadata SwoleSim returned to benchmark code, each by its path.
	pub(crate) metadata: BTreeSet<(OsString, String)>,
	/// The runner computes these from the original launch, before temporary path aliases.
	#[serde(skip)]
	pub(crate) environment_arrays: BTreeSet<String>,
	/// The digest of the variable names a SwoleSim launch passed, which lay out its stack.
	#[serde(skip)]
	pub(crate) layout: BTreeSet<String>,
}

/// A syscall observation. OsString preserves raw filename bytes across the JSON report.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Entry {
	pub call: String,
	pub errno: i32,
	pub path: OsString,
	pub flags: i32,
	pub detail: Detail,
	/// The loader's search belongs in the series but stays out of the program's file list.
	pub loader: bool,
}

/// The result or argument specific to a file operation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Detail {
	None,
	Target(String),
	Mode(u64),
	Mask(i32),
	Open { resolved: OsString, stamp: Stamp },
}

/// What setup's open found through its descriptor.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Stamp {
	Regular(String),
	Path,
	Unlinked,
	Unknown,
}

struct Opened<'a> {
	requested: &'a Path,
	resolved: &'a Path,
	stamp: &'a Stamp,
}

/// Each external file's digest a run has verified, by resolved path and open-time identity.
pub type Digests = BTreeMap<(PathBuf, String), String>;

/// A file's open-time identity, as SwoleSim writes it; only Linux produces these.
#[cfg(unix)]
pub(crate) fn stamp(meta: &std::fs::Metadata) -> String {
	use std::os::unix::fs::MetadataExt;
	format!(
		"{:016x}{:016x}{:016x}{:016x}{:016x}{:016x}{:016x}",
		meta.dev(),
		meta.ino(),
		meta.size(),
		meta.mtime(),
		meta.mtime_nsec(),
		meta.ctime(),
		meta.ctime_nsec()
	)
}

impl Opened<'_> {
	fn hashes(&self, roots: &Roots) -> bool {
		*self.stamp != Stamp::Path && !self.reopened_unnamed() && !self.pseudo() && !roots.owns(self.resolved)
	}

	/// Whether setup reopened, through a descriptor link, a file with no name left, such as an
	/// `O_TMPFILE` it made, which no other run could read. An unnamed file opened by its old name
	/// was a fixture unlinked after the open found it, whose contents cannot be checked.
	fn reopened_unnamed(&self) -> bool {
		*self.stamp == Stamp::Unlinked && self.descriptor()
	}

	/// Whether setup opened a descriptor link, which names another file in swole's process.
	fn descriptor(&self) -> bool {
		["/dev/fd", "/dev/stdin", "/dev/stdout", "/dev/stderr"]
			.iter()
			.any(|link| self.requested.starts_with(link))
			|| self
				.requested
				.strip_prefix("/proc")
				.is_ok_and(|rest| rest.components().nth(1).is_some_and(|part| part.as_os_str() == "fd"))
	}

	/// Whether reading the contents would observe a kernel pseudo-file.
	fn pseudo(&self) -> bool {
		["/dev", "/sys", "/proc"]
			.iter()
			.any(|root| self.resolved.starts_with(root))
	}

	/// Whether the original pathname still reaches the recorded file.
	#[cfg(unix)]
	fn current(&self, expected: &str) -> bool {
		// A descriptor link, or one into the process's own `/proc` entry, resolves elsewhere in
		// swole's process, so only the file it reached can be checked.
		let path = if self.descriptor() || process_entry(self.resolved) {
			self.resolved
		} else if self.requested.canonicalize().ok().as_deref() != Some(self.resolved) {
			return false;
		} else {
			self.requested
		};
		path.metadata().is_ok_and(|meta| stamp(&meta) == expected)
	}

	/// Only `sim` records opens, which needs Linux.
	#[cfg(not(unix))]
	fn digest(&self, _: &mut Digests) -> Result<String, String> {
		Err(crate::SIM_HOST.to_owned())
	}

	/// The file's digest, streamed once a run for each identity, checked against the open each time.
	#[cfg(unix)]
	fn digest(&self, digests: &mut Digests) -> Result<String, String> {
		use std::os::unix::fs::OpenOptionsExt;
		let mut read = || -> std::io::Result<String> {
			let expected = match self.stamp {
				Stamp::Regular(expected) => expected,
				Stamp::Unlinked => {
					return Err(std::io::Error::other(
						"it was unlinked before setup's open could identify it",
					));
				}
				Stamp::Unknown => {
					return Err(std::io::Error::other(
						"SwoleSim could not identify the file setup opened",
					));
				}
				Stamp::Path => unreachable!("path-only opens have no digest"),
			};
			let key = (self.resolved.to_owned(), expected.clone());
			// A replacement FIFO must never block verification. These flags are Linux's,
			// the only host that produces open-time observations.
			let mut file = std::fs::OpenOptions::new()
				.read(true)
				.custom_flags(0o4000 | 0o400) // O_NONBLOCK | O_NOCTTY
				.open(self.resolved)?;
			let verify = |file: &std::fs::File| -> std::io::Result<()> {
				let meta = file.metadata()?;
				if !meta.is_file() || stamp(&meta) != *expected {
					return Err(std::io::Error::other("file identity changed since setup opened it"));
				}
				Ok(())
			};
			verify(&file)?;
			let digest = match digests.get(&key) {
				Some(digest) => digest.clone(),
				None => {
					let digest = hash_contents(&mut file)?;
					verify(&file)?;
					digest
				}
			};
			if self.requested != self.resolved && !self.current(expected) {
				return Err(std::io::Error::other(
					"the path no longer resolves to the file setup opened",
				));
			}
			digests.insert(key, digest.clone());
			Ok(digest)
		};
		read().map_err(|err| {
			format!(
				"cannot verify external setup file {} (opened as {}): {err}",
				self.resolved.display(),
				self.requested.display()
			)
		})
	}
}

/// Streams a file's BLAKE3 digest, as a host line names it, from a descriptor whose identity the
/// caller verified: a specified hash, so no `rustc` release moves a series.
#[cfg(unix)]
pub(crate) fn hash_contents(file: &mut std::fs::File) -> std::io::Result<String> {
	Ok(blake3::Hasher::new()
		.update_reader(file)?
		.finalize()
		.to_hex()
		.to_string())
}

/// How SwoleSim hashes a variable's value in a trace: 64-bit FNV-1a, as 16 hex digits.
pub(crate) fn traced_hash(value: &[u8]) -> String {
	let hash = value.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
		(hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
	});
	format!("{hash:016x}")
}

/// A read of the loader's search path a `sim` launch set: its hash as traced, and as a series
/// holds it, with the launch's own directory left out.
#[derive(Clone, Debug)]
pub(crate) struct LibraryPathRead {
	pub traced: String,
	pub series: String,
}

/// Whether a variable is one swole's harness, its launch, or Cargo's sets for the process or its
/// build, describing the run or the checkout rather than the host: `CARGO_MANIFEST_DIR` and
/// `OUT_DIR` name where the checkout is, which no series may, and `LD_PRELOAD` names libraries
/// whose digests the series already holds as code a process maps.
pub(crate) fn launched(name: &str) -> bool {
	["SWOLE_", "CARGO_"].iter().any(|prefix| name.starts_with(prefix)) || name == "OUT_DIR" || name == "LD_PRELOAD"
}

/// Whether Cargo gives each build script a variable, at a value of its own rather than the
/// caller's, as cc's `provided_by_cargo` lists them, but `RUSTC_LINKER`, which a script
/// inherits from the caller when no linker is configured. A wrapper builds what rustc would.
fn scripted(name: &str) -> bool {
	launched(name)
		|| [
			"DEBUG",
			"HOST",
			"NUM_JOBS",
			"OPT_LEVEL",
			"PROFILE",
			"RUSTC",
			"RUSTC_WORKSPACE_WRAPPER",
			"RUSTC_WRAPPER",
			"RUSTDOC",
			"TARGET",
		]
		.contains(&name)
}

impl Entry {
	/// The report prints flags and modes, while the series follows only the result.
	fn label(&self, root: Option<&Path>) -> String {
		let relative = |path: &Path| match root.and_then(|root| path.strip_prefix(root).ok()) {
			Some(rest) if rest.as_os_str().is_empty() => ".".to_owned(),
			Some(rest) => rest.display().to_string(),
			None => path.display().to_string(),
		};
		let mut label = format!("{} {} {}", self.call, self.errno, relative(Path::new(&self.path)));
		match &self.detail {
			Detail::Target(target) => label += &format!(" -> {}", relative(Path::new(target))),
			Detail::Mode(mode) => label += &format!(" mode={mode}"),
			Detail::Mask(mask) => label += &format!(" mask={mask}"),
			Detail::None | Detail::Open { .. } => {}
		}
		if self.flags != 0 || matches!(self.detail, Detail::Mode(_) | Detail::Mask(_)) {
			label += &format!(" flags={:#x}", self.flags);
		}
		label
	}
}

/// Where `path` lands, with each `..` taken from the directory the path reached so far, as the
/// host resolves it through any link, so a path is judged and named where it lands. A directory
/// that is gone is taken as spelled.
fn landing(path: &Path) -> PathBuf {
	// Keep the observed spelling, including separators, unless a parent needs resolving.
	if !path.components().any(|part| part == Component::ParentDir) {
		return path.to_owned();
	}
	let mut clean = PathBuf::new();
	for part in path.components() {
		if part == Component::ParentDir {
			if let Ok(real) = clean.canonicalize() {
				clean = real;
			}
			clean.pop();
		} else {
			clean.push(part);
		}
	}
	clean
}

/// Locations owned by a particular benchmark launch and its build. Build roots carry
/// location-independent names so two checkout or build aliases cannot trade fixture digests.
pub(crate) struct Roots<'a> {
	owned: &'a BTreeMap<PathBuf, String>,
	invocation: &'a Path,
	temps: BTreeSet<PathBuf>,
}

impl<'a> Roots<'a> {
	/// `scratch` names where setup's temporary files go besides the host's own temporary
	/// directories: the launch's `TMPDIR` and [`Units::scratch`].
	pub(crate) fn new(
		owned: &'a BTreeMap<PathBuf, String>,
		invocation: &'a Path,
		scratch: impl IntoIterator<Item = PathBuf>,
	) -> Self {
		let mut temps = BTreeSet::from([
			PathBuf::from("/tmp"),
			PathBuf::from("/var/tmp"),
			PathBuf::from("/dev/shm"),
		]);
		temps.extend(scratch);
		// Each on its own, so a symlink names no scratch beside its target.
		temps.extend(
			temps
				.iter()
				.filter_map(|root| root.canonicalize().ok())
				.collect::<Vec<_>>(),
		);
		Self {
			owned,
			invocation,
			temps,
		}
	}

	fn launch(&self, path: &Path) -> bool {
		path.starts_with("/nix/store")
			|| path.starts_with("/sys/fs/cgroup")
			|| self.temps.iter().any(|root| path.starts_with(root))
			|| process_entry(path)
	}

	fn owns(&self, path: &Path) -> bool {
		path.starts_with(self.invocation) || self.launch(path) || self.owned.keys().any(|root| path.starts_with(root))
	}

	/// The stable name and root of a checkout, build, or invocation alias.
	fn alias_root(&self, path: &Path) -> Option<(&Path, &str)> {
		let matching = || self.owned.iter().rev().filter(|(root, _)| path.starts_with(root));
		let most_specific = matching().next();
		// A member's version is part of its Cargo package ID. Within the repository,
		// its relative path identifies it across package releases and checkout locations.
		let found = match most_specific {
			Some((_, label)) if label.starts_with("package/") || label == "workspace" => matching()
				.find(|(_, label)| *label == "checkout")
				.or_else(|| matching().find(|(_, label)| *label == "workspace"))
				.or(most_specific),
			_ => most_specific,
		};
		found.map(|(root, label)| (root.as_path(), label.as_str())).or_else(|| {
			path.starts_with(self.invocation)
				.then_some((self.invocation, "invocation"))
		})
	}

	fn scratch(&self, path: &Path) -> bool {
		let owned = self.alias_root(path);
		self.temps
			.iter()
			.any(|temp| path.starts_with(temp) && owned.is_none_or(|(root, _)| temp.starts_with(root)))
	}

	fn scratch_alias(&self, path: &Path) -> bool {
		// Resolve only the parent for scratch ownership. The requested leaf identifies
		// which fixture link was opened, even if two links exchange targets.
		self.scratch(path)
			|| path
				.parent()
				.and_then(|p| p.canonicalize().ok())
				.is_some_and(|p| self.scratch(&p))
	}

	fn alias(&self, path: &Path) -> Option<String> {
		if self.scratch_alias(path) {
			return None;
		}
		if let Some((root, label)) = self.alias_root(path) {
			return Some(format!("{label}/{}", path_text(path.strip_prefix(root).ok()?)));
		}
		(!self.launch(path)).then(|| path_text(path))
	}
}

/// Whether `path` is under one process's `/proc/<pid>`.
fn process_entry(path: &Path) -> bool {
	path.strip_prefix("/proc")
		.ok()
		.and_then(|rest| rest.components().next())
		.is_some_and(|pid| pid.as_os_str().as_encoded_bytes().iter().all(u8::is_ascii_digit))
}

/// A hashed file's path as text that keeps each distinct name distinct, unlike the lossy `files`:
/// UTF-8 as itself, and each other byte, and `\`, as `\xNN`.
fn path_text(path: &Path) -> String {
	let mut out = String::new();
	for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
		out += &chunk.valid().replace('\\', "\\x5c");
		for byte in chunk.invalid() {
			out += &format!("\\x{byte:02x}");
		}
	}
	out
}

impl Trace {
	/// Records each variable's first read before deduplicating subsequent lookups.
	pub(crate) fn variable(&mut self, name: &str, value: Option<String>) {
		if !launched(name) {
			self.first
				.entry(name.to_owned())
				.or_insert_with(|| BTreeSet::from([value.clone()]));
			self.env.entry(name.to_owned()).or_default().insert(value);
		}
	}

	/// Reads of the process itself, such as the harness counting threads, are not host inputs.
	pub(crate) fn file(&mut self, entry: Entry) {
		let path = entry.path.to_string_lossy();
		if !path.starts_with("/proc/self/") && !path.starts_with("/proc/thread-self/") {
			self.files.insert(entry);
		}
	}

	/// Labels a read of the loader's search path a `sim` launch set, which names links in a
	/// directory of the launch's own, by `read`'s series hash, so each run's directory never
	/// splits a series while the entries the caller gave still do. A read of any other value
	/// stays as it was.
	pub(crate) fn linked_library_path(&mut self, read: Option<&LibraryPathRead>) {
		let Some(read) = read else { return };
		for values in [&mut self.env, &mut self.first]
			.into_iter()
			.filter_map(|map| map.get_mut(crate::LIBRARY_PATH))
		{
			if values.remove(&Some(read.traced.clone())) {
				values.insert(Some(read.series.clone()));
			}
		}
	}

	/// Adds what `other`, another count of the same benchmark, read.
	pub fn extend(&mut self, other: &Trace) {
		for (name, values) in &other.env {
			self.env.entry(name.clone()).or_default().extend(values.iter().cloned());
		}
		for (name, values) in &other.first {
			self.first
				.entry(name.clone())
				.or_default()
				.extend(values.iter().cloned());
		}
		self.files.extend(other.files.iter().cloned());
		self.libraries
			.extend(other.libraries.iter().map(|(path, hash)| (path.clone(), hash.clone())));
		self.environment_arrays.extend(other.environment_arrays.iter().cloned());
		self.metadata.extend(other.metadata.iter().cloned());
		self.layout.extend(other.layout.iter().cloned());
	}

	/// Each host path read and the verified contents of regular files opened for reading.
	pub fn host(&self, roots: &Roots, exact: bool, digests: &mut Digests) -> Result<BTreeSet<String>, String> {
		let mut host = BTreeSet::new();
		for entry in &self.files {
			let requested = Path::new(&entry.path);
			let opened = if let Detail::Open { resolved, stamp } = &entry.detail {
				Some(Opened {
					requested,
					resolved: Path::new(resolved),
					stamp,
				})
			} else {
				None
			};
			// Verify the resolved file even when setup reached it through a checkout alias.
			if let Some(open) = opened.as_ref().filter(|open| open.hashes(roots)) {
				let mut line = format!("{} 0 {}", entry.call, path_text(open.resolved));
				if requested != open.resolved
					&& !open.descriptor()
					&& let Some(alias) = roots.alias(requested)
				{
					line += &format!(" opened-as={alias}");
				}
				match open.digest(digests) {
					Ok(hash) => line += &format!(" digest={hash}"),
					Err(error) if exact => return Err(error),
					Err(_) => line.push_str(" unverified"),
				}
				host.insert(line);
				// The digest stands for the open, independent of the descriptor number.
				if open.descriptor() {
					continue;
				}
			}
			// Sibling checkouts reading ../x read the same path, named where it lands.
			let path = landing(requested);
			if roots.owns(&path)
				|| (opened.is_some() && roots.scratch_alias(&path))
				|| path == Path::new("/proc/self")
				|| path == Path::new("/proc/thread-self")
				|| matches!(entry.call.as_str(), "fork" | "socket")
			{
				continue;
			}
			let mut line = format!("{} {} {}", entry.call, entry.errno, path.display());
			if let Detail::Target(target) = &entry.detail {
				// A relative target is relative to its link's directory. Targets under the build
				// or the Nix store move with the checkout or each system generation.
				let linked = requested.parent().unwrap_or(Path::new("/")).join(target);
				if !roots.owns(&landing(&linked)) {
					line += &format!(" -> {target}");
				}
			}
			host.insert(line);
		}
		// An object the checkout or its build holds, such as a `--program`'s own executable or a
		// workspace `cdylib`, is code the count already follows, so a rebuild keeps its series.
		for (path, hash) in self
			.libraries
			.iter()
			.filter(|(path, _)| roots.alias_root(path).is_none())
		{
			let name = path.file_name().unwrap_or(path.as_os_str());
			host.insert(format!("library {} digest={hash}", name.to_string_lossy()));
		}
		for hash in &self.environment_arrays {
			host.insert(format!("environment array digest={hash}"));
		}
		for hash in &self.layout {
			host.insert(format!("layout digest={hash}"));
		}
		// What setup saw of a path the run or its checkout owns moves with them: its permissions
		// follow each host's umask, and its entries each checkout's files.
		for (path, hash) in &self.metadata {
			let path = landing(Path::new(path));
			if !roots.owns(&path) && !roots.scratch_alias(&path) {
				host.insert(format!("metadata {} digest={hash}", path_text(&path)));
			}
		}
		Ok(host)
	}

	/// Each path read, and a link's target, relative to `root` when it or under it.
	pub fn files(&self, root: &Path) -> Vec<String> {
		// Preserve report order and deduplication by absolute label, even for repeated opens
		// that resolved to different files.
		self.files
			.iter()
			.filter(|entry| !entry.loader)
			.map(|entry| (entry.label(None), entry.label(Some(root))))
			.collect::<BTreeMap<_, _>>()
			.into_values()
			.collect()
	}
}

/// The variables a benchmark's count depends on, beside the host's fingerprint.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Env {
	/// Each variable its process looked up, with each value's hash it had, or `None` when unset.
	pub run: BTreeMap<String, BTreeSet<Option<String>>>,
	/// The value each process that measured first read each variable with, of those in `run`.
	pub first: BTreeMap<String, BTreeSet<Option<String>>>,
	/// Each variable its build read, as `NAME=value`, or `NAME` when unset.
	pub build: BTreeSet<String>,
	/// Each path the host owns that its process read, as `Trace::host` names it.
	pub host: BTreeSet<String>,
}

impl Env {
	/// The variables' and host paths' hash, eight hex digits, or `None` when the benchmark read
	/// none, whose series then carry the host's fingerprint alone.
	pub fn hash(&self) -> Option<String> {
		if self.run.is_empty() && self.build.is_empty() && self.host.is_empty() {
			return None;
		}
		let mut hash = Fnv::default();
		for (name, values) in &self.run {
			hash.write("run");
			hash.write(name);
			for value in values {
				hash.write(value.as_deref().unwrap_or("unset"));
			}
		}
		for (name, values) in &self.first {
			hash.write("first");
			hash.write(name);
			for value in values {
				hash.write(value.as_deref().unwrap_or("unset"));
			}
		}
		for line in &self.build {
			hash.write("build");
			hash.write(line);
		}
		for line in &self.host {
			hash.write("host");
			hash.write(line);
		}
		Some(format!("{:08x}", hash.0 >> 32))
	}

	/// `fingerprint`, with the hash when the benchmark read any variable: the label its series
	/// carry.
	pub fn label(&self, fingerprint: &str) -> String {
		match self.hash() {
			Some(hash) => format!("{fingerprint} env {hash}"),
			None => fingerprint.to_owned(),
		}
	}
}

/// The compilation units a Cargo build reported, whose dep-info and build scripts' output name
/// the variables the build read.
#[derive(Default)]
pub struct Units {
	/// Each unit's dep-info, rustc's `.d` beside its first output, with its package.
	deps: BTreeSet<(String, PathBuf)>,
	/// Each build script's `OUT_DIR`, beside its stdout log.
	scripts: BTreeSet<PathBuf>,
	/// The variables each package's build script set for its units (`cargo::rustc-env`), which
	/// are the build's own, such as a path under its `OUT_DIR`.
	set: BTreeMap<String, BTreeSet<String>>,
	/// Each output Cargo copied up out of rustc's directory, with its package, as it reports a
	/// binary or a dynamic library, found among `dirs` once the build is done.
	copied: BTreeSet<(String, PathBuf)>,
	artifacts: ArtifactDirs,
	/// Each package's directory, where `CARGO_MANIFEST_DIR` points a benchmark at its fixtures:
	/// a path dependency beside the workspace, or a registry or git source under Cargo's home.
	packages: BTreeMap<PathBuf, String>,
}

impl Units {
	/// Notes the unit a message of `cargo --message-format=json` reports, if any.
	pub fn note(&mut self, message: &Value) -> Result<(), String> {
		let package = message["package_id"].as_str().unwrap_or_default().to_owned();
		match message["reason"].as_str() {
			Some("compiler-artifact") => {
				let artifact = self.artifacts.note(message)?;
				if let Some(dir) = message["manifest_path"]
					.as_str()
					.and_then(|path| Path::new(path).parent())
				{
					// Cargo's path package ID includes the checkout location before the fragment, or
					// before 1.77, in parentheses after the name and version.
					let label = if let Some((name, version)) = package
						.strip_suffix(')')
						.and_then(|id| id.split_once(" (path+"))
						.and_then(|(id, _)| id.split_once(' '))
					{
						format!("{name}@{version}")
					} else if let Some(id) = package.strip_prefix("path+") {
						let (source, version) = id.rsplit_once('#').unwrap_or((id, ""));
						let name = source.rsplit('/').next().unwrap_or(source);
						if version.contains('@') {
							version.to_owned()
						} else {
							format!("{name}@{version}")
						}
					} else {
						package.clone()
					};
					self.packages.insert(dir.to_owned(), format!("package/{label}"));
				}
				match artifact {
					Artifact::DepInfo(path) => self.deps.insert((package, path)),
					Artifact::Copied(path) => self.copied.insert((package, path)),
				};
			}
			Some("build-script-executed") => {
				let out = message["out_dir"]
					.as_str()
					.ok_or("cargo reported a build script run without its OUT_DIR")?;
				self.scripts.insert(PathBuf::from(out));
				let set = message["env"]
					.as_array()
					.ok_or("cargo reported a build script run without the variables it set")?;
				let names = set.iter().filter_map(|pair| pair.get(0)?.as_str().map(str::to_owned));
				self.set.entry(package).or_default().extend(names);
			}
			_ => {}
		}
		Ok(())
	}

	/// The build's profiles and package directories, including their symlink targets.
	pub fn outputs(&self) -> BTreeMap<PathBuf, String> {
		let profiles = &self.artifacts.profiles;
		// Native and cross profiles share Cargo's output tree. Strip the shared host prefix
		// while retaining, for example, release and aarch64-unknown-linux-gnu/release.
		let parent = profiles.keys().next().and_then(|p| p.parent()).and_then(|p| {
			p.ancestors()
				.find(|root| profiles.keys().all(|profile| profile.starts_with(root)))
		});
		let mut roots = self.packages.clone();
		for profile in profiles.keys() {
			let name = profile.file_name().map(Path::new).unwrap_or(profile.as_path());
			let relative = if profiles
				.keys()
				.any(|other| other != profile && other.file_name() == profile.file_name())
			{
				parent.and_then(|root| profile.strip_prefix(root).ok()).unwrap_or(name)
			} else {
				name
			};
			roots.insert(profile.to_owned(), format!("profile/{}", relative.display()));
		}
		for (root, label) in roots.clone() {
			if let Ok(real) = root.canonicalize() {
				roots.insert(real, label);
			}
		}
		roots
	}

	/// Cargo's `CARGO_TARGET_TMPDIR`, `tmp` beside each profile's directory, wherever the build
	/// is. It comes from the profile's path as Cargo reports it, before any symlink resolves,
	/// since a symlinked profile's `tmp` is beside the link, not beside its target.
	pub fn scratch(&self) -> BTreeSet<PathBuf> {
		self.artifacts
			.profiles
			.keys()
			.filter_map(|profile| Some(profile.parent()?.join("tmp")))
			.collect()
	}

	/// Each variable a build script told Cargo it reruns on, but those Cargo gives every script
	/// itself, such as `CARGO_CFG_*`, `OUT_DIR`, and `TARGET`.
	pub fn reruns(&self) -> Result<BTreeSet<String>, String> {
		let mut names = BTreeSet::new();
		for out in &self.scripts {
			let (_, text) = build_script_output(out)?;
			for line in text.lines() {
				// Cargo trims each line, so a name with spaces after it is the same name.
				let line = line.trim();
				let Some(name) = line
					.strip_prefix("cargo::rerun-if-env-changed=")
					.or_else(|| line.strip_prefix("cargo:rerun-if-env-changed="))
				else {
					continue;
				};
				if !scripted(name) {
					names.insert(name.to_owned());
				}
			}
		}
		Ok(names)
	}

	/// Each variable the units read, as `NAME=value` or `NAME` when unset: those rustc recorded
	/// `env!` and `option_env!` reading, and `reruns`, those the build scripts rerun on, at their
	/// values in `env`, the environment Cargo built in. Those Cargo sets for each unit, and those a
	/// build script sets for its own package's, which name where the checkout is or what the build
	/// made, are left out.
	pub fn env(&self, env: &BTreeMap<String, String>, reruns: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
		let mut read = BTreeSet::new();
		let mut deps = self.deps.clone();
		for (package, output) in &self.copied {
			deps.insert((package.clone(), self.artifacts.copied_dep_info(package, output)?));
		}
		for (package, path) in &deps {
			let set = self.set.get(package);
			let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
			for line in text.lines() {
				let Some(dep) = line.strip_prefix("# env-dep:") else {
					continue;
				};
				let name = dep.split_once('=').map_or(dep, |(name, _)| name);
				if !launched(name) && !set.is_some_and(|set| set.contains(name)) {
					read.insert(dep.to_owned());
				}
			}
		}
		for name in reruns {
			read.insert(match env.get(name) {
				Some(value) => format!("{name}={value}"),
				None => name.clone(),
			});
		}
		Ok(read)
	}
}

/// Reads a build script's stdout, preferring Cargo's v2 log over a possibly stale legacy log.
pub(crate) fn build_script_output(out: &Path) -> Result<(PathBuf, String), String> {
	let parent = out.parent().unwrap_or(out);
	let mut path = parent.join("run/stdout");
	let text = std::fs::read_to_string(&path).or_else(|err| {
		if err.kind() != std::io::ErrorKind::NotFound {
			return Err(err);
		}
		path = parent.join("output");
		std::fs::read_to_string(&path)
	});
	let text = text.map_err(|err| format!("cannot read {}: {err}", path.display()))?;
	Ok((path, text))
}

/// Cargo's build profiles, as reported by the artifacts written under them.
#[derive(Default)]
pub(crate) struct ArtifactDirs {
	profiles: BTreeMap<PathBuf, BuildLayout>,
}

enum BuildLayout {
	Legacy,
	V2,
}

/// An artifact either names its own dep-info or needs to be followed back to rustc's output.
pub(crate) enum Artifact {
	DepInfo(PathBuf),
	Copied(PathBuf),
}

impl ArtifactDirs {
	/// Records the profiles in a `compiler-artifact` message and resolves what it names first.
	pub(crate) fn note(&mut self, message: &Value) -> Result<Artifact, String> {
		let filenames = message["filenames"]
			.as_array()
			.ok_or("cargo reported an artifact without filenames")?;
		let first = filenames
			.first()
			.and_then(Value::as_str)
			.map(Path::new)
			.ok_or("cargo reported an artifact without filenames")?;
		for path in filenames.iter().filter_map(Value::as_str).map(Path::new) {
			if let Some((profile, layout)) = build_profile(path) {
				self.profiles.insert(profile.to_owned(), layout);
			}
		}
		let legacy_script = first
			.file_name()
			.and_then(|name| name.to_str())
			.is_some_and(|name| name.starts_with("build-script-"));
		let dep = dep_info(first);
		// In the legacy layout, Cargo leaves a test example's original rustc output
		// and dep-info together. A normal example's top-level output is a copy.
		let legacy_test_example = message["target"]["kind"][0] == "example"
			&& message["profile"]["test"] == true
			&& first
				.parent()
				.and_then(Path::file_name)
				.is_some_and(|dir| dir == "examples")
			&& dep.is_file();
		if build_profile(first).is_some() || legacy_script || legacy_test_example {
			Ok(Artifact::DepInfo(dep))
		} else {
			Ok(Artifact::Copied(first.to_owned()))
		}
	}

	/// Finds dep-info for an artifact Cargo copied out of its build directory.
	pub(crate) fn copied_dep_info(&self, package_id: &str, output: &Path) -> Result<PathBuf, String> {
		let mut dirs = BTreeSet::new();
		for (profile, layout) in &self.profiles {
			match layout {
				BuildLayout::Legacy => {
					dirs.insert(profile.join("deps"));
					dirs.insert(profile.join("examples"));
				}
				BuildLayout::V2 => {
					let package = cargo_package_name(package_id)
						.ok_or_else(|| format!("cannot find the package name in Cargo's id {package_id:?}"))?;
					let dir = profile.join("build").join(package);
					let units = match std::fs::read_dir(&dir) {
						Ok(units) => units,
						Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
						Err(err) => return Err(format!("cannot read {}: {err}", dir.display())),
					};
					for unit in units {
						let unit = unit.map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
						dirs.insert(unit.path().join("out"));
					}
				}
			}
		}
		Ok(dep_info(&copied_from(output, &dirs)?))
	}
}

/// A rustc output in `<profile>/deps` or `<profile>/build/<package>/<hash>/out`.
fn build_profile(path: &Path) -> Option<(&Path, BuildLayout)> {
	let dir = path.parent()?;
	match dir.file_name()?.to_str()? {
		"deps" => Some((dir.parent()?, BuildLayout::Legacy)),
		"out" => {
			let build = dir.ancestors().nth(3)?;
			if build.file_name()? == "build" {
				return Some((build.parent()?, BuildLayout::V2));
			}
			None
		}
		_ => None,
	}
}

/// The name in a Cargo package spec, which uses the last URL segment when the fragment omits it.
fn cargo_package_name(id: &str) -> Option<&str> {
	let (url, fragment) = id.rsplit_once('#')?;
	let name = match fragment.split_once('@') {
		Some((name, _)) => name,
		None => url.split('?').next()?.rsplit('/').next()?,
	};
	(Path::new(name).file_name()?.to_str()? == name).then_some(name)
}

/// Where rustc wrote the dep-info of the unit whose output, in its own directory, is `output`:
/// beside it, named as it is less a library's `lib` and the extension.
fn dep_info(output: &Path) -> PathBuf {
	let name = output
		.file_name()
		.map(|name| name.to_string_lossy())
		.unwrap_or_default();
	// Cargo reports a build script by the name it links it to, `build-script-<stem>` for its
	// source's stem, such as `build`, beside rustc's own output, named by the hash its directory
	// ends in.
	if let Some(stem) = name.strip_prefix("build-script-")
		&& let Some((_, hash)) = output
			.parent()
			.and_then(Path::file_name)
			.and_then(|dir| dir.to_str())
			.and_then(|dir| dir.rsplit_once('-'))
	{
		return output.with_file_name(format!(
			"build_script_{}-{hash}.d",
			stem.strip_suffix(".exe").unwrap_or(stem).replace('-', "_")
		));
	}
	let stem = match name.rsplit_once('.') {
		Some((stem, "rlib" | "rmeta" | "so" | "a" | "dylib")) => stem.strip_prefix("lib").unwrap_or(stem),
		Some((stem, "exe" | "dll" | "wasm")) => stem,
		_ => &name,
	};
	output.with_file_name(format!("{stem}.d"))
}

/// rustc's output that Cargo copied up to `output`, from one of `dirs`:
/// the file it hard-links, or, where Cargo copied it across filesystems, the one file of the
/// same bytes. rustc names it by the crate, with `_` for `-`, and a library's may carry no hash,
/// so no name is assumed.
fn copied_from(output: &Path, dirs: &BTreeSet<PathBuf>) -> Result<PathBuf, String> {
	#[cfg(unix)]
	use std::os::unix::fs::MetadataExt;
	let meta = std::fs::metadata(output).map_err(|e| format!("cannot read {}: {e}", output.display()))?;
	let mut sized = Vec::new();
	for dir in dirs {
		let Ok(entries) = std::fs::read_dir(dir) else {
			continue;
		};
		for entry in entries {
			let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
			let path = entry.path();
			let found = entry
				.metadata()
				.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
			if !found.is_file() || path == output {
				continue;
			}
			#[cfg(unix)]
			if (found.dev(), found.ino()) == (meta.dev(), meta.ino()) {
				return Ok(path);
			}
			if found.len() == meta.len() {
				sized.push(path);
			}
		}
	}
	// Cargo copied it rather than linking it: compared only once no file is the same one.
	let mut same = Vec::new();
	for path in sized {
		if same_bytes(output, &path)? {
			same.push(path);
		}
	}
	match <[PathBuf; 1]>::try_from(same) {
		Ok([path]) => Ok(path),
		Err(same) => Err(format!(
			"cargo reported {}, which {} of rustc's outputs in {} hold, so swole cannot read the variables its \
			 build read",
			output.display(),
			if same.is_empty() { "none" } else { "several" },
			dirs.iter()
				.map(|dir| dir.display().to_string())
				.collect::<Vec<_>>()
				.join(", ")
		)),
	}
}

/// Whether the files at `a` and `b` hold the same bytes, read a block at a time, so a large
/// binary is never held whole.
fn same_bytes(a: &Path, b: &Path) -> Result<bool, String> {
	use std::io::Read;
	let open = |path: &Path| std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()));
	// Fills `buf` from `file` as far as it goes, returning how much it filled.
	let fill = |file: &mut std::fs::File, buf: &mut [u8], path: &Path| -> Result<usize, String> {
		let mut filled = 0;
		while filled < buf.len() {
			match file.read(&mut buf[filled..]) {
				Ok(0) => break,
				Ok(n) => filled += n,
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
				Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
			}
		}
		Ok(filled)
	};
	let (mut x, mut y) = (open(a)?, open(b)?);
	let (mut xs, mut ys) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
	loop {
		let (n, m) = (fill(&mut x, &mut xs, a)?, fill(&mut y, &mut ys, b)?);
		if xs[..n] != ys[..m] {
			return Ok(false);
		}
		if n == 0 {
			return Ok(true);
		}
	}
}

#[cfg(test)]
mod test;
