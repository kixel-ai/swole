//! What a counted benchmark read of its host: the environment variables its process looked up
//! and the paths it read, as swole's preload traced them (trace.rs), and the variables its build
//! read, as Cargo reported the units it compiled. The variables, and each path the host owns, as
//! its call, errno, link target, and any regular setup file's digest, enter the benchmark's environment
//! hash, which its series carry beside the host's fingerprint, so a benchmark that reads another
//! value, or finds a path where another host has none, counts in a series of its own while every
//! other keeps its own. A read a measured call made fails an exact count, whose cost then moves
//! with the host.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::fingerprint::Fnv;
use crate::reuse::Entry;

/// The variable naming the directory the preload writes each process's trace to.
pub const DIR: &str = "SWOLE_INPUTS";

/// An opened object as the kernel named it, used only to validate local reuse.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Descriptor {
	pub path: PathBuf,
	pub inode: u64,
	/// The major and minor numbers from statx, low word first.
	pub device: u64,
	pub mount: u64,
}

/// What the benchmark's call actually opened or read, for local reuse only.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Evidence {
	Descriptor(Descriptor),
	Stat(Vec<u8>),
	Unverified,
}

/// What one benchmark's processes read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
	/// Each variable looked up, by name, with each value's hash it had, or `None` when unset: those
	/// the harness or its launch sets left out.
	pub env: BTreeMap<String, BTreeSet<Option<String>>>,
	/// Each path read, by call, with what it found: `<call> <errno> <path>`, then a link's target
	/// (`-> <target>`), an open or access mode (`mode=<mode>`), a statx mask (`mask=<mask>`),
	/// and the call's flags (`flags=<hex>`). A process's look under `/proc/self/` at itself is left out.
	pub files: BTreeSet<String>,
	/// Loaded object bytes, including the ELF interpreter, outside the benchmark itself.
	pub(crate) libraries: BTreeMap<PathBuf, String>,
	/// The launch's full environment identity when setup read its pointer array directly.
	pub(crate) environment_arrays: BTreeSet<String>,
	/// Digests of the setup file metadata SwoleSim returned to benchmark code.
	pub(crate) metadata: BTreeSet<String>,
	/// Open-time observations indexed by the entry kept in the human-readable file list.
	pub(crate) opened: BTreeMap<String, BTreeSet<Opened>>,
	/// Cache evidence from successful calls, by file record.
	pub(crate) evidence: BTreeMap<String, BTreeSet<Evidence>>,
	/// Whether any pass left an incomplete cache-only trace.
	pub(crate) cache_partial: bool,
	/// Each stack seen at a possible cgroup quota probe, encoded as executable-relative addresses.
	pub quota_callers: BTreeMap<String, BTreeSet<Option<String>>>,
	/// Callers that read the process's cgroup membership, kept out of the reported file inputs.
	pub cgroup_callers: BTreeSet<Option<String>>,
	/// Callers that stat the process's cgroup membership descriptor.
	pub cgroup_stat_callers: BTreeSet<Option<String>>,
	/// Immediate callers of successful setup descriptor stats, by file record.
	pub(crate) stat_callers: BTreeMap<String, BTreeSet<Option<String>>>,
	/// Launch variables read through the hooks, which the metrics omit.
	pub(crate) launched_env: BTreeSet<String>,
	/// Whether an input excluded from metrics could expose host state to setup.
	pub(crate) opaque_input: bool,
	/// Setup directory reads of the process's own thread list.
	pub(crate) task_callers: BTreeSet<Option<String>>,
	/// Each read a measured call made, as a run that fails names it.
	pub measured: BTreeSet<String>,
	/// The value each process that measured first read each variable with, which the merged
	/// `env` cannot tell apart when helpers read other values: those the harness or its launch
	/// sets left out.
	pub first: BTreeMap<String, BTreeSet<Option<String>>>,
	/// Whether every process that measured said when it measured a call, which CodSpeed's crates
	/// never do.
	pub window: bool,
	/// How many processes left a trace, the most any one count of the benchmark had.
	pub processes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Opened {
	pub(crate) line: String,
	call: String,
	requested: PathBuf,
	resolved: PathBuf,
	stamp: String,
	/// Allocation passes have their own sampling decision, independent of instructions.
	allocation_exact: Option<bool>,
}

/// Each external file's digest a run has verified, by resolved path and open-time identity.
pub type Digests = BTreeMap<(PathBuf, String), String>;

/// A file's open-time identity, as swole's preload writes it; only Linux produces these.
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

impl Opened {
	/// The file setup opened, when the named regular file still has its open-time identity.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn portable(&self) -> Option<&Path> {
		(!self.pseudo() && !self.descriptor() && self.current(true)).then_some(self.resolved.as_path())
	}

	/// The local identity for a verified portable open used in metrics and reports.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn replay(line: &str, call: &str, requested: PathBuf, resolved: PathBuf) -> Option<Self> {
		let meta = resolved.metadata().ok()?;
		meta.is_file().then(|| Self {
			line: line.to_owned(),
			call: call.to_owned(),
			requested,
			resolved,
			stamp: stamp(&meta),
			allocation_exact: None,
		})
	}

	pub(crate) fn hashes(&self, roots: &Roots) -> bool {
		self.stamp != "path" && !self.reopened_unnamed() && !self.pseudo() && !roots.owns(&self.resolved)
	}

	/// Whether setup reopened, through a descriptor link, a file with no name left, such as an
	/// `O_TMPFILE` it made, which no other run could read. An unnamed file opened by its old name
	/// was a fixture unlinked after the open found it, whose contents cannot be checked.
	fn reopened_unnamed(&self) -> bool {
		self.stamp == "unlinked" && self.descriptor()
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

	/// Some virtual devices can block and CPU speeds change between reads.
	pub(crate) fn skip_reuse(&self) -> bool {
		(self.resolved.starts_with("/dev") && !self.resolved.starts_with("/dev/shm"))
			|| self.resolved == Path::new("/proc/cpuinfo")
	}

	/// Whether reading the contents would observe a kernel pseudo-file.
	pub(crate) fn pseudo(&self) -> bool {
		self.stamp == "pseudo"
			|| ["/dev", "/sys", "/proc"]
				.iter()
				.any(|root| self.resolved.starts_with(root))
	}

	/// No open-time identity can be checked here, so no recorded open counts as unchanged.
	#[cfg(not(unix))]
	pub(crate) fn current(&self, _: bool) -> bool {
		false
	}

	/// Whether the original pathname still reaches the recorded file.
	#[cfg(unix)]
	pub(crate) fn current(&self, verify_stamp: bool) -> bool {
		// A descriptor link, or one into the process's own `/proc` entry, resolves elsewhere in
		// swole's process, so only the file it reached can be checked.
		let path = if self.descriptor() || process_entry(&self.resolved) {
			&self.resolved
		} else if self.requested.canonicalize().ok().as_ref() != Some(&self.resolved) {
			return false;
		} else {
			&self.requested
		};
		!verify_stamp || path.metadata().is_ok_and(|meta| stamp(&meta) == self.stamp)
	}

	/// Only `sim` records opens, which needs Linux.
	#[cfg(not(unix))]
	fn digest(&self, _: &mut Digests) -> Result<String, String> {
		Err("swole sim needs Linux with Valgrind Callgrind".to_owned())
	}

	/// The file's digest, streamed once a run for each identity, checked against the open each time.
	#[cfg(unix)]
	fn digest(&self, digests: &mut Digests) -> Result<String, String> {
		use std::os::unix::fs::OpenOptionsExt;
		let key = (self.resolved.clone(), self.stamp.clone());
		let read = || -> std::io::Result<String> {
			match self.stamp.as_str() {
				"unlinked" => {
					return Err(std::io::Error::other(
						"it was unlinked before setup's open could identify it",
					));
				}
				"unknown" => {
					return Err(std::io::Error::other(
						"swole's preload could not identify the file setup opened",
					));
				}
				_ => {}
			}
			// A replacement FIFO must never block verification. These flags are Linux's,
			// the only host that produces open-time observations.
			let mut file = std::fs::OpenOptions::new()
				.read(true)
				.custom_flags(0o4000 | 0o400) // O_NONBLOCK | O_NOCTTY
				.open(&self.resolved)?;
			let verify = |file: &std::fs::File| -> std::io::Result<()> {
				let meta = file.metadata()?;
				if !meta.is_file() || stamp(&meta) != self.stamp {
					return Err(std::io::Error::other("file identity changed since setup opened it"));
				}
				Ok(())
			};
			verify(&file)?;
			let digest = match digests.get(&key) {
				Some(digest) => digest.clone(),
				None => {
					let digest = crate::reuse::hash_contents(&mut file)?;
					verify(&file)?;
					digest
				}
			};
			if self.requested != self.resolved && !self.current(true) {
				return Err(std::io::Error::other(
					"the path no longer resolves to the file setup opened",
				));
			}
			Ok(digest)
		};
		let digest = read().map_err(|err| {
			format!(
				"cannot verify external setup file {} (opened as {}): {err}",
				self.resolved.display(),
				self.requested.display()
			)
		})?;
		digests.insert(key, digest.clone());
		Ok(digest)
	}
}

/// How the preload hashes a variable's value in a trace: 64-bit FNV-1a, as 16 hex digits.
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
/// `OUT_DIR` name where the checkout is, which no series may, and `LD_PRELOAD` names swole's own
/// library, whose hash the fingerprint already holds.
pub(crate) fn launched(name: &str) -> bool {
	["SWOLE_", "CODSPEED_", "CARGO_"]
		.iter()
		.any(|prefix| name.starts_with(prefix))
		|| name == "OUT_DIR"
		|| name == "LD_PRELOAD"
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

/// Whether `path` is under the process's look at itself, as the harness's thread count is, not a
/// read of the host.
fn own(path: &str) -> bool {
	path.starts_with("/proc/self/") || path.starts_with("/proc/thread-self/")
}

/// Where `path` lands, with each `..` taken from the directory the path reached so far, as the
/// host resolves it through any link, so a path is judged and named where it lands. A directory
/// that is gone is taken as spelled.
pub(crate) fn landing(path: &Path) -> PathBuf {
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

/// A field as the preload escapes it, every byte but printable ASCII as `\xNN`.
/// A hashed file's path as text that keeps each distinct name distinct: UTF-8 as itself, and
/// each other byte, and `\`, as `\xNN`. Reuse never looks these up, unlike the lossy `files`.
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

/// A path the preload wrote as raw bytes.
#[cfg(unix)]
fn os_path(bytes: Vec<u8>) -> Result<PathBuf, String> {
	use std::os::unix::ffi::OsStringExt;
	Ok(std::ffi::OsString::from_vec(bytes).into())
}

/// Only `sim` traces opens, which needs Linux.
#[cfg(not(unix))]
fn os_path(_: Vec<u8>) -> Result<PathBuf, String> {
	Err("swole sim needs Linux with Valgrind Callgrind".to_owned())
}

fn unescape(field: &str) -> Result<Vec<u8>, String> {
	let mut out = Vec::with_capacity(field.len());
	let mut bytes = field.bytes();
	while let Some(byte) = bytes.next() {
		if byte != b'\\' {
			out.push(byte);
			continue;
		}
		let digits: Vec<u8> = bytes.by_ref().skip(1).take(2).collect();
		let digits = std::str::from_utf8(&digits).ok();
		out.push(
			digits
				.and_then(|digits| u8::from_str_radix(digits, 16).ok())
				.ok_or(format!("{field} escapes a byte wrongly"))?,
		);
	}
	Ok(out)
}

/// Reads the cache-only sidecar. A partial or malformed sidecar cannot validate reuse.
fn evidence(text: &str) -> Option<BTreeMap<&str, BTreeSet<Evidence>>> {
	let mut out = BTreeMap::<_, BTreeSet<_>>::new();
	for line in text.strip_suffix("end\n")?.lines() {
		let (record, value) = line.split_once('\t')?;
		let evidence = if matches!(value, "d" | "s ") {
			Evidence::Unverified
		} else if let Some(stat) = value.strip_prefix("s ") {
			Evidence::Stat(unescape(stat).ok()?)
		} else {
			let mut fields = value.strip_prefix("d ")?.splitn(4, ' ');
			let inode = u64::from_str_radix(fields.next()?, 16).ok()?;
			let device = u64::from_str_radix(fields.next()?, 16).ok()?;
			let mount = u64::from_str_radix(fields.next()?, 16).ok()?;
			let name = unescape(fields.next()?).ok()?;
			#[cfg(unix)]
			let path = {
				use std::os::unix::ffi::OsStringExt;
				PathBuf::from(std::ffi::OsString::from_vec(name))
			};
			#[cfg(not(unix))]
			let path = PathBuf::from(String::from_utf8(name).ok()?);
			Evidence::Descriptor(Descriptor {
				path,
				inode,
				device,
				mount,
			})
		};
		out.entry(record).or_default().insert(evidence);
	}
	Some(out)
}

impl Trace {
	/// Adds what one process's trace, `text`, recorded.
	pub(crate) fn parse(&mut self, text: &str, cache: Option<&str>) -> Result<(), String> {
		let evidence = cache.and_then(evidence);
		self.cache_partial |= cache.is_some() && evidence.is_none();
		let evidence = evidence.unwrap_or_default();
		let mut ended = false;
		for line in text.lines() {
			match line {
				"window" if !ended => {
					self.window = true;
					continue;
				}
				"end" => {
					ended = true;
					continue;
				}
				"full" => {
					return Err(
						"it read more distinct variables and paths than swole's preload records, so its trace is partial"
							.to_owned(),
					);
				}
				_ if ended => return Err(format!("its trace goes on after its end: {line}")),
				_ => {}
			}
			let mut fields = line.split(' ');
			let (Some(phase), Some(call), Some(result), Some(flags), Some(subject)) = (
				fields.next(),
				fields.next(),
				fields.next(),
				fields.next(),
				fields.next(),
			) else {
				return Err(format!("its trace holds a line swole cannot read: {line}"));
			};
			let mut detail = fields
				.next()
				.map(unescape)
				.transpose()?
				.map(|value| String::from_utf8_lossy(&value).into_owned());
			let raw_subject = subject;
			// Opens append file identity. Stats may append a caller after the optional mask.
			let observed = if matches!(call, "open" | "openat" | "fopen") {
				(fields.next(), fields.next(), fields.next())
			} else {
				(None, None, None)
			};
			let observation = match observed {
				(Some(resolved), Some(stamp), None) => {
					let path = |s| unescape(s).and_then(os_path);
					Some(Opened {
						line: line.to_owned(),
						call: call.to_owned(),
						requested: path(raw_subject)?,
						resolved: path(resolved)?,
						stamp: stamp.to_owned(),
						allocation_exact: None,
					})
				}
				(None, None, None) => None,
				_ => return Err(format!("its trace holds a line swole cannot read: {line}")),
			};
			let subject = unescape(subject)?;
			let subject = String::from_utf8_lossy(&subject).into_owned();
			let flags: i32 = flags
				.parse()
				.map_err(|_| format!("its trace holds a line swole cannot read: {line}"))?;
			let fd_stat = Entry::descriptor_stat(call, flags);
			let measured = match phase {
				"setup" => false,
				"measured" => true,
				_ => return Err(format!("its trace holds a line swole cannot read: {line}")),
			};
			let env = call == "getenv" || call == "secure_getenv";
			// A read in a measured call fails an exact count, but a sampled one keeps it, as a read
			// its count depends on like any other.
			if measured {
				self.measured.insert(if env {
					format!("read the environment variable {subject}")
				} else {
					format!("called {call} on {subject}")
				});
			}
			if env {
				if !launched(&subject) {
					let value = (result == "1").then(|| detail.unwrap_or_default());
					// A process's trace lists its reads in the order it first made them.
					self.first
						.entry(subject.clone())
						.or_insert_with(|| BTreeSet::from([value.clone()]));
					self.env.entry(subject).or_default().insert(value);
				} else {
					self.launched_env.insert(subject);
				}
			} else if Path::new(&subject) == Path::new("/proc/self/cgroup")
				|| Path::new(&subject) == Path::new("/proc/thread-self/cgroup")
			{
				if fd_stat {
					let callers = if call == "statx" {
						fields.next().map(str::to_owned)
					} else {
						detail
					};
					self.cgroup_stat_callers.insert(callers.filter(|_| result == "0"));
				} else {
					let quota = subject == "/proc/self/cgroup" && matches!(call, "open" | "openat");
					self.cgroup_callers.insert(detail.filter(|_| quota));
				}
			} else if !own(&subject) {
				let mut entry = format!("{call} {result} {subject}");
				let statx = matches!(call, "statx" | "statx_cwd");
				let quota = subject.starts_with("/sys/fs/cgroup/")
					&& ((matches!(call, "open" | "openat") || fd_stat) && subject.ends_with("/cpu.max")
						|| matches!(call, "stat" | "statx") && subject.ends_with("/cgroup.controllers"));
				let callers = if (quota || fd_stat) && !statx {
					detail.take()
				} else if quota || fd_stat {
					fields.next().map(str::to_owned)
				} else {
					None
				};
				let replay = detail.is_some() && (statx || matches!(call, "access" | "faccessat" | "faccessat_fd"));
				match detail {
					Some(target) if call.starts_with("readlink") => entry += &format!(" -> {target}"),
					Some(mask) if statx => entry += &format!(" mask={mask}"),
					Some(mode) if !mode.is_empty() => entry += &format!(" mode={mode}"),
					Some(_) => {}
					None => {}
				}
				if flags != 0 || replay {
					entry += &format!(" flags={flags:#x}");
				}
				// A quota probe's file names the launch's scope; reuse verifies it per scope instead.
				if let Some(opened) = observation.filter(|_| !quota) {
					self.opened.entry(entry.clone()).or_default().insert(opened);
				}
				if result == "0" && (Entry::uses_descriptor(call, flags) || Entry::pathname_stat(call, flags)) {
					let observed = self.evidence.entry(entry.clone()).or_default();
					match evidence.get(line) {
						Some(values) => observed.extend(values.iter().cloned()),
						None => {
							observed.insert(Evidence::Unverified);
						}
					}
				}
				if quota {
					self.quota_callers.entry(entry.clone()).or_default().insert(callers);
				} else if !measured && fd_stat && result == "0" {
					self.stat_callers.entry(entry.clone()).or_default().insert(callers);
				}
				self.files.insert(entry);
			} else if subject == "/proc/self/task" && matches!(call, "opendir" | "readdir") {
				self.task_callers.insert(detail);
			} else {
				self.opaque_input = true;
			}
		}
		if !ended {
			return Err("its trace ends early: the process exited without running its library destructors".to_owned());
		}
		Ok(())
	}

	/// What the processes of a job whose output is in `dir` read, each process's trace an
	/// `inputs.<pid>` file, requiring one from each process of `pids`, which measured.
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

	pub fn read(dir: &Path, pids: &[&str], label: &str) -> Result<Self, String> {
		let mut trace = Self::default();
		let mut found = BTreeSet::new();
		let mut windowed = BTreeSet::new();
		let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
		for entry in entries {
			let path = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?.path();
			let Some(pid) = path
				.file_name()
				.and_then(|name| name.to_str())
				.and_then(|name| name.strip_prefix("inputs."))
			else {
				continue;
			};
			let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
			let mut one = Self::default();
			let cache = match std::fs::read_to_string(dir.join(format!("cache.{pid}"))) {
				Ok(text) => Some(text),
				Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
				Err(_) => Some(String::new()),
			};
			one.parse(&text, cache.as_deref())
				.map_err(|err| format!("{label}: process {pid}: {err}; its output is in {}", dir.display()))?;
			if one.window {
				windowed.insert(pid.to_owned());
			}
			// Only a process that measured supplies the values its count started from.
			let first = std::mem::take(&mut one.first);
			if pids.contains(&pid) {
				for (name, values) in first {
					trace.first.entry(name).or_default().extend(values);
				}
			}
			trace.extend(&one);
			found.insert(pid.to_owned());
		}
		// Only the processes that measured say so, not another the job ran beside them.
		trace.window = !pids.is_empty() && pids.iter().all(|pid| windowed.contains(*pid));
		trace.processes = found.len();
		if let Some(pid) = pids.iter().find(|pid| !found.contains(**pid)) {
			return Err(format!(
				"{label} measured a benchmark in process {pid}, which left no trace of what it read: it exited \
				 without running its library destructors, as `_exit` or a crash does; its output is in {}",
				dir.display()
			));
		}
		Ok(trace)
	}

	/// Adds what `other`, another count of the same benchmark, read.
	pub fn extend(&mut self, other: &Trace) {
		self.extend_observations(other, None);
		self.measured.extend(other.measured.iter().cloned());
		self.window &= other.window;
	}

	/// Adds inputs from another pass, whose measurement window is checked separately.
	pub fn extend_observations(&mut self, other: &Trace, allocation_exact: Option<bool>) {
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
		for (entry, opens) in &other.opened {
			self.opened
				.entry(entry.clone())
				.or_default()
				.extend(opens.iter().cloned().map(|mut open| {
					open.allocation_exact = allocation_exact.or(open.allocation_exact);
					open
				}));
		}
		self.cache_partial |= other.cache_partial;
		self.launched_env.extend(other.launched_env.iter().cloned());
		self.opaque_input |= other.opaque_input;
		self.task_callers.extend(other.task_callers.iter().cloned());
		for (entry, targets) in &other.evidence {
			self.evidence
				.entry(entry.clone())
				.or_default()
				.extend(targets.iter().cloned());
		}
		for (entry, callers) in &other.quota_callers {
			self.quota_callers
				.entry(entry.clone())
				.or_default()
				.extend(callers.iter().cloned());
		}
		self.cgroup_callers.extend(other.cgroup_callers.iter().cloned());
		self.cgroup_stat_callers
			.extend(other.cgroup_stat_callers.iter().cloned());
		for (entry, callers) in &other.stat_callers {
			self.stat_callers
				.entry(entry.clone())
				.or_default()
				.extend(callers.iter().cloned());
		}
		self.processes = self.processes.max(other.processes);
	}

	/// Each host path read and the verified contents of regular files opened for reading.
	pub fn host(&self, roots: &Roots, exact: bool, digests: &mut Digests) -> Result<BTreeSet<String>, String> {
		let mut host: BTreeSet<_> = self
			.files
			.iter()
			.filter_map(|line| {
				// A line the preload wrote parses; one that does not is the host's.
				let Some(entry) = Entry::parse(line) else {
					return Some(line.clone());
				};
				// A call that stands for a process or a socket, not a path, which only reuse refuses.
				// A path reaching its directory by `..` is judged and named where it lands, not where it
				// starts, so sibling checkouts reading `../x` read the same path.
				let path = if entry.path.split('/').any(|part| part == "..") {
					landing(Path::new(&entry.path))
				} else {
					PathBuf::from(&entry.path)
				};
				// Nor is the process's own `/proc/self` link, whose target is its pid. Reuse still
				// sees it in `files`.
				// A descriptor's number is no input once its file's digest stands for the open.
				let opens = self.opened.get(line);
				if roots.owns(&path)
					|| (opens.is_some() && roots.scratch_alias(&path))
					|| opens.is_some_and(|opens| opens.iter().all(|open| open.descriptor() && open.hashes(roots)))
					|| path == Path::new("/proc/self")
					|| path == Path::new("/proc/thread-self")
					|| ["fork", "posix_spawn", "posix_spawnp", "system", "popen", "socket"]
						.contains(&entry.call.as_str())
				{
					return None;
				}
				let mut host = format!("{} {} {}", entry.call, entry.errno, path.display());
				// A target the shell or the build owns moves with them, as `/etc`'s links into the Nix
				// store do with each generation.
				if let Some(target) = entry.target.filter(|target| {
					// A relative target is relative to its link's directory.
					let linked = Path::new(&entry.path).parent().unwrap_or(Path::new("/")).join(target);
					!roots.owns(&landing(&linked))
				}) {
					host += &format!(" -> {target}");
				}
				Some(host)
			})
			.collect();
		for (path, hash) in &self.libraries {
			let name = path.file_name().unwrap_or(path.as_os_str());
			host.insert(format!("library {} digest={hash}", name.to_string_lossy()));
		}
		for hash in &self.environment_arrays {
			host.insert(format!("environment array digest={hash}"));
		}
		for hash in &self.metadata {
			host.insert(format!("metadata digest={hash}"));
		}
		// Other opens stay path-only in `files`: a descriptor's target, such as stdin's terminal or
		// pipe, can differ between runs.
		for opened in self.opened.values().flatten().filter(|opened| opened.hashes(roots)) {
			let path = &opened.resolved;
			let mut entry = format!("{} 0 {}", opened.call, path_text(path));
			if opened.requested != *path
				&& !opened.descriptor()
				&& let Some(alias) = roots.alias(&opened.requested)
			{
				entry += &format!(" opened-as={alias}");
			}
			match opened.digest(digests) {
				Ok(hash) => entry += &format!(" digest={hash}"),
				Err(error) if opened.allocation_exact.unwrap_or(exact) => return Err(error),
				Err(_) => entry.push_str(" unverified"),
			}
			host.insert(entry);
		}
		Ok(host)
	}

	/// Each path read, and a link's target, relative to `root` when it or under it.
	pub fn files(&self, root: &Path) -> Vec<String> {
		let root = root.display().to_string();
		// `text` with `root` at its start made relative, where it ends a path there: a path
		// holds spaces, so it may end at one, at a `/`, or at the end.
		let relative = |text: &str| -> String {
			match text.strip_prefix(&root) {
				Some(rest) if rest.is_empty() || rest.starts_with(' ') => format!(".{rest}"),
				Some(rest) if rest.starts_with('/') => rest[1..].to_owned(),
				_ => text.to_owned(),
			}
		};
		self.files
			.iter()
			.map(|entry| {
				// The call and its result hold no space; the path and what follows it may.
				let mut fields = entry.splitn(3, ' ');
				let (Some(call), Some(result), Some(rest)) = (fields.next(), fields.next(), fields.next()) else {
					return entry.clone();
				};
				let rest = relative(rest);
				let rest = match rest.split_once(" -> ") {
					Some((link, target)) => format!("{link} -> {}", relative(target)),
					None => rest,
				};
				format!("{call} {result} {rest}")
			})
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
mod tests {
	use super::*;

	#[test]
	fn reads_a_trace_leaving_out_the_harness_and_the_process_itself() {
		let mut trace = Trace::default();
		trace
			.parse(
				"setup getenv 1 0 SWOLE_BENCH 0000000000000001\n\
				 setup getenv 1 0 CARGO_MANIFEST_DIR 0000000000000002\n\
				 setup getenv 1 0 OPENSSL_ia32cap 00000000000000ff\n\
				 setup getenv 0 0 RUST_MIN_STACK\n\
				 setup opendir 0 0 /proc/self/task\n\
				 setup open 0 524288 /work/fixtures/a\\x20b.bin\n\
				 setup fopen 0 0 /work/conf r\n\
				 setup statx 2 0 /work/missing\n\
				 setup readlink 0 0 /work/link /work/target\n\
				 setup opendir 0 0 /work\n\
				 setup getenv 1 0 LD_PRELOAD 0000000000000003\n\
				 setup getenv 1 0 OUT_DIR 0000000000000004\n\
				 setup getenv 0 0 RUST_LOG\n\
				 setup getenv 1 0 RUST_LOG 0000000000000005\n\
				 measured getenv 0 0 HOME\n\
				 measured stat 0 0 /etc/hosts\n\
				 window\n\
				 end\n",
				Some(
					"setup open 0 524288 /work/fixtures/a\\x20b.bin\td 123 456 000000000000abcd /work/real\\x20file\n\
					 setup fopen 0 0 /work/conf r\td 234 567 000000000000cdef /work/real-conf\n\
					 setup fopen 0 0 /work/conf r\td\n\
					 end\n",
				),
			)
			.unwrap();
		assert_eq!(
			trace.env,
			BTreeMap::from([
				("HOME".to_owned(), BTreeSet::from([None])),
				(
					"OPENSSL_ia32cap".to_owned(),
					BTreeSet::from([Some("00000000000000ff".to_owned())])
				),
				(
					"RUST_LOG".to_owned(),
					BTreeSet::from([None, Some("0000000000000005".to_owned())])
				),
				("RUST_MIN_STACK".to_owned(), BTreeSet::from([None])),
			])
		);
		assert!(trace.window);
		// RUST_LOG was first read unset, then set.
		assert_eq!(trace.first["RUST_LOG"], BTreeSet::from([None]));
		assert!(!trace.first.contains_key("LD_PRELOAD"));
		assert_eq!(
			trace.evidence["open 0 /work/fixtures/a b.bin flags=0x80000"],
			BTreeSet::from([Evidence::Descriptor(Descriptor {
				path: PathBuf::from("/work/real file"),
				inode: 0x123,
				device: 0x456,
				mount: 0xabcd,
			})]),
		);
		assert_eq!(
			trace.evidence["fopen 0 /work/conf mode=r"],
			BTreeSet::from([
				Evidence::Unverified,
				Evidence::Descriptor(Descriptor {
					path: PathBuf::from("/work/real-conf"),
					inode: 0x234,
					device: 0x567,
					mount: 0xcdef,
				}),
			]),
		);
		assert_eq!(
			trace.files(Path::new("/work")),
			[
				"fopen 0 conf mode=r",
				"open 0 fixtures/a b.bin flags=0x80000",
				"opendir 0 .",
				"readlink 0 link -> target",
				"stat 0 /etc/hosts",
				"statx 2 missing"
			]
		);
		assert_eq!(
			trace.measured,
			BTreeSet::from([
				"called stat on /etc/hosts".to_owned(),
				"read the environment variable HOME".to_owned()
			])
		);
	}

	#[cfg(unix)]
	#[test]
	fn names_the_host_paths_by_call_errno_and_target_leaving_out_the_run_and_the_build() {
		let mut trace = Trace::default();
		trace
			.parse(
				"setup statx 2 0 /dev/sysgenid\n\
				 setup open 0 524288 /proc/cpuinfo\n\
				 setup open 0 0 /my\\x20work/a/fixture.bin\n\
				 setup open 0 0 /build/release/build/a-0f/out/gen\n\
				 setup open 0 0 /nix/store/abc-glibc/lib/ld.so\n\
				 setup open 0 0 /proc/4242/status\n\
				 setup open 0 0 /proc/1x/status\n\
				 setup open 0 0 /sys/fs/cgroup/user.slice/quest-gate-1.scope/cpu.max\n\
				 setup readlink 0 0 /etc/localtime /usr/share/zoneinfo/UTC\n\
				 setup readlink 0 0 /etc/static /nix/store/abc-etc/etc\n\
				 setup readlink 2 0 /etc/missing\n\
				 setup fopen 0 0 /etc/hostname r\n\
				 end\n",
				None,
			)
			.unwrap();
		let dirs = BTreeMap::from([(PathBuf::from("/build/release"), "profile/release".to_owned())]);
		let outside = Roots::new(&dirs, Path::new("/my work"), [std::env::temp_dir()]);
		// The call, errno, and a link's target a host owns; no mode, flags, or contents.
		assert_eq!(
			trace.host(&outside, true, &mut Digests::new()).unwrap(),
			BTreeSet::from([
				"fopen 0 /etc/hostname".to_owned(),
				"open 0 /proc/1x/status".to_owned(),
				"open 0 /proc/cpuinfo".to_owned(),
				"readlink 0 /etc/localtime -> /usr/share/zoneinfo/UTC".to_owned(),
				"readlink 0 /etc/static".to_owned(),
				"readlink 2 /etc/missing".to_owned(),
				"statx 2 /dev/sysgenid".to_owned(),
			])
		);
		// A path that exists where another host has none is another series, and the same reads
		// from another checkout are the same one.
		let host = |lines: &str| {
			let mut trace = Trace::default();
			trace.parse(&format!("{lines}end\n"), None).unwrap();
			Env {
				host: trace
					.host(
						&Roots::new(
							&BTreeMap::from([(PathBuf::from("/b"), "build".to_owned())]),
							Path::new("/a"),
							[std::env::temp_dir()],
						),
						true,
						&mut Digests::new(),
					)
					.unwrap(),
				..Env::default()
			}
		};
		let missing = host("setup statx 2 0 /dev/sysgenid\n");
		assert!(missing.hash().is_some());
		assert_ne!(missing.hash(), host("setup statx 0 0 /dev/sysgenid\n").hash());
		assert_eq!(
			missing.hash(),
			host("setup statx 2 0 /dev/sysgenid\nsetup open 0 0 /a/x\n").hash()
		);
		assert_eq!(host("setup open 0 0 /a/x\n").hash(), None);
		assert_eq!(host("setup open 0 0 /a/x\n"), host("setup open 0 0 /b/y\n"));
		// What a run names afresh, or reaches by `..` into the checkout, or only stands for a
		// process or a socket, is no host path.
		for line in [
			"setup open 0 0 /tmp/.tmpAbC123 r\n",
			"setup readlink 0 0 /proc/self 4242\n",
			"setup readlink 0 0 /proc/thread-self 4242/task/4243\n",
			"setup socket 0 0 /\n",
			"setup fork 0 0 /\n",
			"setup statx 2 0 /a/sub/../../a/x\n",
		] {
			assert_eq!(host(line).hash(), None, "{line}");
		}
		// Sibling checkouts reading `../x` read the same path, which is named where it lands.
		assert!(host("setup statx 2 0 /work/one/../bench.conf\n").hash().is_some());
		assert_eq!(
			host("setup statx 2 0 /work/one/../bench.conf\n"),
			host("setup statx 2 0 /work/two/../bench.conf\n")
		);
		// A `..` follows the directory a link reaches, as the host does.
		let scratch = std::env::temp_dir().join(format!("swole-landing-{}", std::process::id()));
		std::fs::create_dir_all(scratch.join("mnt/shared")).unwrap();
		std::os::unix::fs::symlink(scratch.join("mnt/shared"), scratch.join("shared")).unwrap();
		let landed = landing(&scratch.join("shared/../repo/x"));
		let real = scratch.canonicalize().unwrap();
		std::fs::remove_dir_all(&scratch).unwrap();
		assert_eq!(landed, real.join("mnt/repo/x"));
		// A look at `/proc/self` stays in the reads reuse watches, though no series names it.
		let mut trace = Trace::default();
		trace.parse("setup readlink 0 0 /proc/self 4242\nend\n", None).unwrap();
		assert!(trace.files.iter().any(|line| line.starts_with("readlink 0 /proc/self")));
		// A relative link target into the store is dropped as an absolute one is.
		assert_eq!(
			host("setup readlink 0 0 /cfg/static ../nix/store/abc-etc/etc\n"),
			host("setup readlink 0 0 /cfg/static /nix/store/abc-etc/etc\n")
		);
	}

	#[test]
	fn distinguishes_build_aliases_and_omits_launch_aliases() {
		let owned = BTreeMap::from([
			(PathBuf::from("/build/release"), "profile/release".to_owned()),
			(PathBuf::from("/tmp/checkout"), "checkout".to_owned()),
		]);
		let roots = Roots::new(
			&owned,
			Path::new("/tmp/checkout"),
			[PathBuf::from("/tmp/checkout/scratch")],
		);
		assert_eq!(
			roots.alias(Path::new("/build/release/input")).as_deref(),
			Some("profile/release/input")
		);
		assert_eq!(
			roots.alias(Path::new("/tmp/checkout/input")).as_deref(),
			Some("checkout/input")
		);
		assert_eq!(roots.alias(Path::new("/tmp/checkout/scratch/run-123/input")), None);
		assert_eq!(roots.alias(Path::new("/tmp/run-123/input")), None);
	}

	#[test]
	fn aliases_distinguish_invocation_and_checkout_and_ignore_member_versions() {
		// Forward-slash literals, since `join` would add a `\` on Windows.
		let owned = BTreeMap::from([
			(PathBuf::from("/src/project"), "checkout".to_owned()),
			(
				PathBuf::from("/src/project/crates/sweep"),
				"package/sweep@1.0.1".to_owned(),
			),
		]);
		let roots = Roots::new(&owned, Path::new("/work/driver"), [PathBuf::from("/scratch")]);
		let aliases = [
			"/work/driver/input.bin",
			"/src/project/input.bin",
			"/src/project/crates/sweep/input.bin",
		]
		.map(|p| roots.alias(Path::new(p)).unwrap());
		assert_eq!(
			aliases,
			[
				"invocation/input.bin",
				"checkout/input.bin",
				"checkout/crates/sweep/input.bin"
			]
		);
	}

	#[cfg(unix)]
	#[test]
	fn omits_scratch_aliases_reached_through_a_checkout_symlink() {
		let base = std::env::temp_dir()
			.canonicalize()
			.unwrap()
			.join(format!("swole-alias-{}", std::process::id()));
		let repo = base.join("repo");
		let scratch = base.join("scratch");
		std::fs::create_dir_all(&repo).unwrap();
		std::fs::create_dir_all(scratch.join("run-123")).unwrap();
		std::os::unix::fs::symlink(&scratch, repo.join("staging")).unwrap();
		let owned = BTreeMap::from([(repo.clone(), "checkout".to_owned())]);
		let roots = Roots::new(&owned, &repo, [scratch.clone()]);
		let alias = roots.alias(&repo.join("staging/run-123/fixture"));
		std::fs::remove_dir_all(base).unwrap();
		assert_eq!(alias, None);
	}

	#[cfg(unix)]
	#[test]
	fn leaves_only_the_reported_profiles_tmp_to_the_build() {
		// Cargo reports units through the symlinked profile; its `tmp` is beside the link.
		let base = std::env::temp_dir()
			.canonicalize()
			.unwrap()
			.join(format!("swole-profile-link-{}", std::process::id()));
		let real = base.join("artifacts/release");
		std::fs::create_dir_all(real.join("deps")).unwrap();
		std::fs::create_dir_all(base.join("target")).unwrap();
		std::os::unix::fs::symlink(&real, base.join("target/release")).unwrap();
		let mut units = Units::default();
		units
			.note(&serde_json::json!({
				"reason": "compiler-artifact",
				"package_id": "p",
				"filenames": [base.join("target/release/deps/b-0b")],
			}))
			.unwrap();
		let scratch = units.scratch();
		let owned = units.outputs();
		std::fs::remove_dir_all(&base).unwrap();
		assert_eq!(scratch, BTreeSet::from([base.join("target/tmp")]));
		assert!(owned.contains_key(&real), "{owned:?}");

		// Fixed paths outside every scratch root, so the trace check holds wherever the build is.
		let owned = BTreeMap::from([
			(
				PathBuf::from("/swole-build/target/release"),
				"profile/release".to_owned(),
			),
			(
				PathBuf::from("/swole-build/artifacts/release"),
				"profile/release".to_owned(),
			),
		]);
		let roots = Roots::new(
			&owned,
			Path::new("/checkout"),
			[PathBuf::from("/swole-build/target/tmp")],
		);
		let host = |path: &str| {
			let mut trace = Trace::default();
			trace
				.parse(
					&format!("setup open 0 0 {path}  {path} {}\nend\n", "0".repeat(112)),
					None,
				)
				.unwrap();
			trace.host(&roots, true, &mut Digests::new())
		};
		assert_eq!(host("/swole-build/target/tmp/fixture"), Ok(BTreeSet::new()));
		// The symlink's target directory's `tmp` is no profile's `CARGO_TARGET_TMPDIR`.
		let beside = host("/swole-build/artifacts/tmp/fixture");
		assert!(beside.is_err(), "{beside:?}");
	}

	#[cfg(unix)]
	#[test]
	fn verifies_allocation_opens_according_to_the_allocation_pass() {
		let mut allocations = Trace::default();
		allocations
			.parse("setup open 0 0 /gone  /gone unknown\nend\n", None)
			.unwrap();
		for exact in [false, true] {
			let mut counts = Trace::default();
			counts.extend_observations(&allocations, Some(exact));
			assert_eq!(
				counts
					.host(
						&Roots::new(&BTreeMap::new(), Path::new("/checkout"), [std::env::temp_dir()]),
						!exact,
						&mut Digests::new(),
					)
					.is_err(),
				exact
			);
		}
	}

	#[cfg(unix)]
	#[test]
	fn verifies_both_the_file_and_the_path_setup_used() {
		let dir = std::env::current_exe()
			.unwrap()
			.with_file_name(format!("swole-open-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let first = dir.join("first");
		let other = dir.join("other");
		let link = dir.join("link");
		std::fs::write(&first, "first").unwrap();
		std::fs::write(&other, "other").unwrap();
		std::os::unix::fs::symlink(&first, &link).unwrap();
		let opened = Opened {
			line: String::new(),
			call: "open".to_owned(),
			requested: link.clone(),
			resolved: first.canonicalize().unwrap(),
			stamp: stamp(&first.metadata().unwrap()),
			allocation_exact: None,
		};
		assert!(opened.digest(&mut Digests::new()).is_ok());
		std::fs::remove_file(&link).unwrap();
		std::os::unix::fs::symlink(&other, &link).unwrap();
		assert!(
			opened
				.digest(&mut Digests::new())
				.unwrap_err()
				.contains("no longer resolves")
		);
		// A descriptor link names swole's own descriptor here, so only the file it reached counts.
		let descriptor = Opened {
			requested: PathBuf::from("/dev/fd/9"),
			..opened.clone()
		};
		assert!(descriptor.digest(&mut Digests::new()).is_ok() && descriptor.current(true));
		// Its file's digest stands for the open, without the descriptor's number.
		let mut trace = Trace::default();
		trace.files.insert("open 0 /dev/fd/9".to_owned());
		trace
			.opened
			.insert("open 0 /dev/fd/9".to_owned(), BTreeSet::from([descriptor.clone()]));
		let owned = BTreeMap::new();
		let roots = Roots::new(&owned, Path::new("/checkout"), [PathBuf::from("/scratch")]);
		let mut digests = Digests::new();
		let host = trace.host(&roots, true, &mut digests).unwrap();
		let digest = format!("open 0 {} digest=", path_text(&descriptor.resolved));
		assert!(
			host.len() == 1 && host.first().unwrap().starts_with(&digest),
			"{host:?}"
		);
		// A run streams each file once, so a digest it already took stands without a reread.
		let key = (descriptor.resolved.clone(), descriptor.stamp.clone());
		digests.insert(key, "memo".to_owned());
		assert_eq!(descriptor.digest(&mut digests).unwrap(), "memo");
		// Yet each use still checks the file it stands for.
		std::fs::write(&first, "new contents").unwrap();
		assert!(
			descriptor
				.digest(&mut digests)
				.unwrap_err()
				.contains("identity changed")
		);
		assert!(
			opened
				.digest(&mut Digests::new())
				.unwrap_err()
				.contains("identity changed")
		);
		assert!(!descriptor.current(true));
		std::fs::remove_dir_all(dir).unwrap();
	}

	#[test]
	fn takes_the_window_only_from_the_processes_that_measured() {
		let exe = std::env::current_exe().unwrap();
		let dir = exe.with_file_name(format!("swole-window-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("inputs.1"), "window\nend\n").unwrap();
		std::fs::write(dir.join("inputs.2"), "end\n").unwrap();
		assert!(Trace::read(&dir, &["1"], "a").unwrap().window);
		assert!(!Trace::read(&dir, &["2"], "a").unwrap().window);
		assert!(!Trace::read(&dir, &["1", "2"], "a").unwrap().window);
		// The value a measuring process started from, not a helper's.
		std::fs::write(
			dir.join("inputs.1"),
			"setup getenv 1 0 L 0000000000000001\nsetup getenv 1 0 L 0000000000000002\nwindow\nend\n",
		)
		.unwrap();
		std::fs::write(dir.join("inputs.2"), "setup getenv 1 0 L 0000000000000002\nend\n").unwrap();
		let trace = Trace::read(&dir, &["1"], "a").unwrap();
		assert_eq!(trace.first["L"], BTreeSet::from([Some("0000000000000001".to_owned())]));
		assert_eq!(trace.env["L"].len(), 2);
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn makes_paths_relative_under_a_root_with_spaces() {
		let mut trace = Trace::default();
		trace
			.parse(
				"setup open 0 0 /my\\x20work/a\\x20b\nsetup readlink 0 0 /my\\x20work/l /my\\x20work\nend\n",
				None,
			)
			.unwrap();
		assert_eq!(trace.files(Path::new("/my work")), ["open 0 a b", "readlink 0 l -> ."]);
	}

	#[test]
	fn refuses_a_partial_trace() {
		// A read of the value the launch set labels its series by the value without the launch's
		// directory; a read of another value, a child's own, stays.
		let read = LibraryPathRead {
			traced: traced_hash(b"/tmp/swole-1/.lib/0:/opt/sdk/lib"),
			series: traced_hash(b"${swole-launch}/.lib/0:/opt/sdk/lib"),
		};
		let mut linked = Trace::default();
		linked
			.parse(
				&format!(
					"setup getenv 1 0 LD_LIBRARY_PATH {}\nsetup getenv 1 0 LD_LIBRARY_PATH 0000000000000001\nend\n",
					read.traced
				),
				None,
			)
			.unwrap();
		linked.linked_library_path(Some(&read));
		let values = BTreeSet::from([Some(read.series.clone()), Some("0000000000000001".to_owned())]);
		assert_eq!(linked.env["LD_LIBRARY_PATH"], values);
		assert_eq!(
			linked.first["LD_LIBRARY_PATH"],
			BTreeSet::from([Some(read.series.clone())])
		);
		assert!(linked.launched_env.is_empty());
		assert!(Trace::default().parse("setup getenv 0 0 A\n", None).is_err());
		assert!(Trace::default().parse("setup getenv 0 0 A\nfull\n", None).is_err());
		assert!(Trace::default().parse("setup getenv\nend\n", None).is_err());
	}

	#[test]
	fn keeps_allocation_pass_caller_evidence_of_a_possible_quota_probe() {
		let path = "/sys/fs/cgroup/bench.scope/cpu.max";
		let unwind = "0000000000000042";
		let mut trace = Trace::default();
		trace
			.parse(
				&format!(
					"setup open 0 0 /proc/self/cgroup {unwind}\n\
					 setup fstat 0 4352 /proc/self/cgroup {unwind}\n\
					 setup statx 0 4352 {path} 2047 {unwind}\nend\n"
				),
				None,
			)
			.unwrap();
		let mut direct = Trace::default();
		direct
			.parse(
				&format!(
					"setup open 0 0 /proc/self/cgroup\n\
					 setup fstat 0 4352 /proc/self/cgroup\n\
					 setup statx 0 4352 {path} 2047\nend\n"
				),
				None,
			)
			.unwrap();
		trace.extend_observations(&direct, None);
		let entry = format!("statx 0 {path} mask=2047 flags=0x1100");
		assert_eq!(trace.files, BTreeSet::from([entry.clone()]));
		assert_eq!(
			trace.quota_callers[&entry],
			BTreeSet::from([None, Some(unwind.to_owned())])
		);
		assert_eq!(trace.cgroup_callers, BTreeSet::from([None, Some(unwind.to_owned())]));
		assert_eq!(
			trace.cgroup_stat_callers,
			BTreeSet::from([None, Some(unwind.to_owned())])
		);
	}

	#[cfg(unix)]
	#[test]
	fn keeps_an_unhashed_open_to_its_requested_path() {
		// The descriptor's target differs with the terminal or pipe each run inherits.
		let mut trace = Trace::default();
		trace
			.parse(
				"setup open 0 0 /dev/stdin  /dev/pts/3 path\nsetup open 0 0 /dev/fd/0  pipe:[48213] path\nend\n",
				None,
			)
			.unwrap();
		let owned = BTreeMap::new();
		let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
		assert_eq!(
			trace.host(&roots, true, &mut Digests::new()).unwrap(),
			BTreeSet::from(["open 0 /dev/fd/0".to_owned(), "open 0 /dev/stdin".to_owned()])
		);
	}

	#[cfg(unix)]
	#[test]
	fn fails_an_exact_count_on_an_unresolved_open_even_under_the_checkout() {
		// The preload could not resolve the descriptor, as for a path of PATH_MAX or more, so a
		// checkout link may still have reached an outside file.
		let mut trace = Trace::default();
		trace
			.parse("setup open 0 0 /checkout/data.bin  ? unknown\nend\n", None)
			.unwrap();
		let owned = BTreeMap::new();
		let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
		let err = trace.host(&roots, true, &mut Digests::new()).unwrap_err();
		assert!(err.contains("could not identify"), "{err}");
	}

	#[cfg(unix)]
	#[test]
	fn fails_an_exact_count_on_a_fixture_unlinked_before_its_open_was_identified() {
		let mut trace = Trace::default();
		trace
			.parse(
				concat!(
					"setup open 0 0 /fixture/x  /fixture/x\\x20(deleted) unlinked\n",
					"setup open 0 0 /dev/fd/5  /fixture/#12\\x20(deleted) unlinked\n",
					"end\n",
				),
				None,
			)
			.unwrap();
		let owned = BTreeMap::new();
		let roots = Roots::new(&owned, Path::new("/checkout"), [std::env::temp_dir()]);
		let err = trace.host(&roots, true, &mut Digests::new()).unwrap_err();
		assert!(err.contains("unlinked before setup's open could identify it"), "{err}");
		// A sampled count keeps it marked, and a descriptor reopen of an unnamed file stays path-only.
		assert_eq!(
			trace.host(&roots, false, &mut Digests::new()).unwrap(),
			BTreeSet::from([
				"open 0 /fixture/x".to_owned(),
				"open 0 /fixture/x (deleted) opened-as=/fixture/x unverified".to_owned(),
				"open 0 /dev/fd/5".to_owned(),
			])
		);
	}

	#[cfg(unix)]
	#[test]
	fn keeps_hashed_paths_that_differ_only_in_non_utf8_bytes_apart() {
		use std::os::unix::ffi::OsStrExt;
		let names: BTreeSet<_> = [&b"/x/a\xfe"[..], b"/x/a\xff", b"/x/a\\xff"]
			.into_iter()
			.map(|name| path_text(Path::new(std::ffi::OsStr::from_bytes(name))))
			.collect();
		assert_eq!(names.len(), 3, "{names:?}");
	}

	#[test]
	fn leaves_a_quota_probes_open_to_its_scoped_check() {
		// The scope's path differs in each launch, so a pathname check would never reuse it.
		let path = "/sys/fs/cgroup/bench.scope/cpu.max";
		let mut trace = Trace::default();
		trace
			.parse(&format!("setup open 0 0 {path} 0000000000000042\nend\n"), None)
			.unwrap();
		assert!(trace.opened.is_empty());
		assert_eq!(
			trace.quota_callers[&format!("open 0 {path}")],
			BTreeSet::from([Some("0000000000000042".to_owned())])
		);
	}

	#[test]
	fn the_hash_follows_each_variable_and_value_and_is_none_without_any() {
		let none = Env::default();
		assert_eq!(none.hash(), None);
		assert_eq!(none.label("x86_64-0123456789ab"), "x86_64-0123456789ab");
		let set = |value: Option<&str>| Env {
			run: BTreeMap::from([("A".to_owned(), BTreeSet::from([value.map(str::to_owned)]))]),
			..Env::default()
		};
		let built = |line: &str| Env {
			build: BTreeSet::from([line.to_owned()]),
			..Env::default()
		};
		// The same values read, from another start.
		let both = BTreeSet::from([Some("1".to_owned()), Some("2".to_owned())]);
		let started = |value: &str| Env {
			run: BTreeMap::from([("A".to_owned(), both.clone())]),
			first: BTreeMap::from([("A".to_owned(), BTreeSet::from([Some(value.to_owned())]))]),
			..Env::default()
		};
		assert_ne!(started("1").hash(), started("2").hash());
		let hashes: BTreeSet<String> = [set(None), set(Some("1")), set(Some("2")), built("A"), built("A=1")]
			.iter()
			.map(|env| env.hash().unwrap())
			.collect();
		assert_eq!(hashes.len(), 5);
		assert!(
			set(None)
				.label("x86_64-0123456789ab")
				.starts_with("x86_64-0123456789ab env ")
		);
	}

	#[test]
	fn reads_build_script_stdout_from_either_layout() {
		let scratch = crate::cargo::Scratch::create().unwrap();
		let out = scratch.0.join("out");
		let legacy = scratch.0.join("output");
		let v2 = scratch.0.join("run/stdout");
		let mut units = Units::default();
		units
			.note(&serde_json::json!({
				"reason": "build-script-executed",
				"package_id": "dep",
				"out_dir": out,
				"env": [],
			}))
			.unwrap();
		assert!(units.reruns().unwrap_err().contains(&legacy.display().to_string()));
		std::fs::write(&legacy, "cargo:rerun-if-env-changed=LEGACY\n").unwrap();
		assert_eq!(units.reruns().unwrap(), BTreeSet::from(["LEGACY".to_owned()]));
		std::fs::create_dir(v2.parent().unwrap()).unwrap();
		std::fs::write(&v2, "cargo::rerun-if-env-changed=V2\n").unwrap();
		assert_eq!(units.reruns().unwrap(), BTreeSet::from(["V2".to_owned()]));
		std::fs::write(&v2, [0xff]).unwrap();
		assert!(units.reruns().unwrap_err().contains(&v2.display().to_string()));
	}

	#[test]
	fn names_the_profile_directories_the_build_wrote_under() {
		let mut units = Units::default();
		for file in [
			"/t/x/release/deps/liba-0a.rlib",
			"/t/x/release/deps/b-0b",
			"/ext/target/debug/build/c/0c/out/c-0c",
			"/ext/target/debug/build/d/0d/out/build_script_build",
		] {
			units
				.note(&serde_json::json!({ "reason": "compiler-artifact", "package_id": "p", "filenames": [file] }))
				.unwrap();
		}
		assert_eq!(
			units.outputs().into_keys().collect::<BTreeSet<_>>(),
			BTreeSet::from([PathBuf::from("/t/x/release"), PathBuf::from("/ext/target/debug")])
		);
		// A package's directory, wherever it is, is the build's too.
		units
			.note(&serde_json::json!({
				"reason": "compiler-artifact", "package_id": "p", "filenames": ["/t/x/release/deps/d-0d"],
				"manifest_path": "/home/u/foo/Cargo.toml",
			}))
			.unwrap();
		assert!(units.outputs().contains_key(Path::new("/home/u/foo")));
		// A path package's label leaves out its checkout, in either of Cargo's package ID formats.
		for (id, manifest) in [
			("path+file:///one/sweep#1.0.1", "/one/sweep/Cargo.toml"),
			("path+file:///two/crates/s#sweep@1.0.1", "/two/crates/s/Cargo.toml"),
			("sweep 1.0.1 (path+file:///three/sweep)", "/three/sweep/Cargo.toml"),
		] {
			let mut units = Units::default();
			units
				.note(&serde_json::json!({
					"reason": "compiler-artifact", "package_id": id, "filenames": ["/t/x/release/deps/d-0d"],
					"manifest_path": manifest,
				}))
				.unwrap();
			let dir = Path::new(manifest).parent().unwrap();
			assert_eq!(units.outputs()[dir], "package/sweep@1.0.1", "{id}");
		}
	}

	#[test]
	fn finds_each_units_dep_info() {
		for (output, dep) in [
			("/t/deps/libfoo-0a.rlib", "/t/deps/foo-0a.d"),
			("/t/deps/libfoo-0a.rmeta", "/t/deps/foo-0a.d"),
			("/t/deps/libmacro-0a.so", "/t/deps/macro-0a.d"),
			("/t/deps/fixture-0a", "/t/deps/fixture-0a.d"),
			(
				"/t/release/build/foo/0a/out/build_script_build.exe",
				"/t/release/build/foo/0a/out/build_script_build.d",
			),
			(
				"/t/build/foo-0a/build-script-build.exe",
				"/t/build/foo-0a/build_script_build-0a.d",
			),
			(
				"/t/build/foo-bar-0a/build-script-build",
				"/t/build/foo-bar-0a/build_script_build-0a.d",
			),
			(
				"/t/build/foo-0a/build-script-main",
				"/t/build/foo-0a/build_script_main-0a.d",
			),
		] {
			assert_eq!(dep_info(Path::new(output)), Path::new(dep), "{output}");
		}
	}

	#[test]
	fn follows_an_output_cargo_copied_up_to_the_one_rustc_wrote() {
		// Beside the test's own executable, in the build's target directory.
		let exe = std::env::current_exe().unwrap();
		let dir = exe.with_file_name(format!("swole-uplift-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		let deps = dir.join("build/deps");
		std::fs::create_dir_all(&deps).unwrap();
		std::fs::create_dir_all(dir.join("build/examples")).unwrap();
		let mut artifacts = ArtifactDirs::default();
		artifacts
			.note(&serde_json::json!({ "filenames": [deps.join("my_tool-0a")] }))
			.unwrap();
		let found = |output: &str| artifacts.copied_dep_info("path+file:///tool#0.1.0", &dir.join(output));
		// A hyphenated binary, which rustc names with `_`, beside an older build's.
		std::fs::write(deps.join("my_tool-0a"), "new").unwrap();
		std::fs::write(deps.join("my_tool-0b"), "old").unwrap();
		std::fs::hard_link(deps.join("my_tool-0a"), dir.join("my-tool")).unwrap();
		assert_eq!(found("my-tool").unwrap(), deps.join("my_tool-0a.d"));
		// A path dylib, which carries no hash, copied across filesystems rather than linked.
		std::fs::write(deps.join("libfoo.so"), "dylib").unwrap();
		std::fs::write(dir.join("libfoo.so"), "dylib").unwrap();
		assert_eq!(found("libfoo.so").unwrap(), deps.join("foo.d"));
		// An example, which rustc writes beside the deps directory.
		std::fs::write(dir.join("build/examples/demo-0a"), "example").unwrap();
		std::fs::hard_link(dir.join("build/examples/demo-0a"), dir.join("demo")).unwrap();
		assert_eq!(found("demo").unwrap(), dir.join("build/examples/demo-0a.d"));
		// Compared a block at a time: past the first block, equal, or not at the last byte.
		let mut big = vec![7u8; 200_000];
		std::fs::write(dir.join("big-a"), &big).unwrap();
		std::fs::write(dir.join("big-b"), &big).unwrap();
		assert!(same_bytes(&dir.join("big-a"), &dir.join("big-b")).unwrap());
		*big.last_mut().unwrap() = 8;
		std::fs::write(dir.join("big-b"), &big).unwrap();
		assert!(!same_bytes(&dir.join("big-a"), &dir.join("big-b")).unwrap());
		std::fs::write(dir.join("unlinked"), "nothing like it").unwrap();
		assert!(found("unlinked").is_err());

		// A v2 uplift never reports the unit directory that contains the original.
		let dep = dir.join("v2/build/tool/0a/out");
		std::fs::create_dir_all(&dep).unwrap();
		std::fs::write(dep.join("my_tool"), "v2").unwrap();
		std::fs::hard_link(dep.join("my_tool"), dir.join("v2/my-tool")).unwrap();
		let mut artifacts = ArtifactDirs::default();
		artifacts
			.note(&serde_json::json!({ "filenames": [dir.join("v2/build/other/0b/out/libother.rlib")] }))
			.unwrap();
		for id in ["path+file:///tool#0.1.0", "path+file:///custom-dir#tool@0.1.0"] {
			assert_eq!(
				artifacts.copied_dep_info(id, &dir.join("v2/my-tool")).unwrap(),
				dep.join("my_tool.d")
			);
		}
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
