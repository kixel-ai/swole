//! Reuse of a benchmark's earlier count, for `quick` and `sim`, when nothing it depended on moved.
//!
//! One record per benchmark, and per side of a compare, under swole's cache, holds its measured
//! result with everything the result depended on: the runner, the mode's fingerprint, the
//! executable and the libraries it loads, its launch (arguments, working directory, the variables
//! swole's harness, Cargo and CodSpeed set), and each input its processes traced (inputs.rs) as it
//! was observed: every variable's value, every file's contents, listing, or metadata, every path's
//! absence. A lookup recomputes all of it, and any difference, or any input it cannot observe,
//! measures the benchmark fresh and says why. A `sim` compare's side that misses checks the other
//! side's record the same way, since an exact count holds on either side when all of it does.
//!
//! The loader's symbol tables can also reveal direct access to `environ`. Those binaries run
//! fresh, since a preload cannot tell what they read through that pointer. A library a program
//! `dlopen`s is outside the launch-time library list.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hasher};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
#[cfg(unix)]
use std::time::Duration;
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use crate::{Counter, Found, Job, Measure, callgrind, heap, inputs, metrics, sites};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../stat.rs"]
pub(crate) mod stat;

/// A 128-bit hash with no dependency, stable for one build of the runner, whose own hash heads
/// every record, so another build never reads this one's.
struct Digest(DefaultHasher, DefaultHasher);

impl Digest {
	fn new() -> Self {
		let mut second = DefaultHasher::new();
		second.write(b"swole");
		Self(DefaultHasher::new(), second)
	}

	fn write(&mut self, bytes: &[u8]) {
		self.0.write(bytes);
		self.1.write(bytes);
	}

	/// `field`, then its length, so no two lists of fields collide by where one ends.
	fn field(&mut self, field: &[u8]) {
		self.write(field);
		self.write(&(field.len() as u64).to_le_bytes());
	}

	fn finish(self) -> String {
		format!("{:016x}{:016x}", self.0.finish(), self.1.finish())
	}
}

fn digest(bytes: &[u8]) -> String {
	let mut hash = Digest::new();
	hash.field(bytes);
	hash.finish()
}

/// The hash of the file at `path`'s contents, read a block at a time.
pub(crate) fn hash_file(path: &Path) -> std::io::Result<String> {
	hash_contents(&mut std::fs::File::open(path)?)
}

/// Streams a digest from the descriptor whose identity the caller verified.
pub(crate) fn hash_contents(file: &mut std::fs::File) -> std::io::Result<String> {
	use std::io::Read;
	let mut hash = Digest::new();
	let mut block = vec![0u8; 1 << 16];
	loop {
		match file.read(&mut block) {
			Ok(0) => return Ok(hash.finish()),
			Ok(n) => hash.write(&block[..n]),
			Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
			Err(e) => return Err(e),
		}
	}
}

/// The variable whose value `env` holds as a hash, or `unset`.
fn value(env: &BTreeMap<OsString, OsString>, name: &str) -> String {
	env.get(OsStr::new(name))
		.map_or_else(|| "unset".to_owned(), |value| digest(value.as_encoded_bytes()))
}

/// How a lookup ended, when it did not reuse a result.
pub(crate) enum Lookup {
	/// The job is not one a result is kept for: a program, or CodSpeed's.
	Skip,
	/// A result, as its job would measure it.
	Hit(Box<Found>),
	/// Measure it, and keep the result under the plan, when there is one: why it missed, which is
	/// the first input that differs or that no observation can check.
	Fresh(String, Option<Plan>),
}

/// What a job's result is kept under, and what it depended on, as the lookup found them.
pub(crate) struct Plan {
	file: PathBuf,
	/// The directory the benchmark runs in, which its records are kept for.
	cwd: PathBuf,
	parts: BTreeMap<String, String>,
	/// The job's environment, less its padding, whose variables a trace names.
	env: BTreeMap<OsString, OsString>,
}

/// Why a lookup with no record measures fresh.
const MISSING: &str = "no kept result";

/// The file in each directory of records that names the working directory they are for.
const WHERE: &str = "where";

const CGROUP: &str = "/sys/fs/cgroup";

/// The benchmark inherits this process's scope when launched.
fn cgroup(groups: &str) -> Option<PathBuf> {
	let path = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
	let path = Path::new(path);
	if path
		.components()
		.all(|part| matches!(part, std::path::Component::Normal(_)))
	{
		Some(Path::new(CGROUP).join(path))
	} else {
		None
	}
}

fn cgroup_quota(scope: &Path) -> Option<String> {
	let path = scope.join("cpu.max");
	let meta = path.metadata().ok()?;
	if !meta.is_file() {
		return None;
	}
	hash_file(&path).ok().map(|hash| format!("file {hash} {}", meta.len()))
}

/// Where a known std implementation is linked into this executable.
pub(crate) struct RustProbe {
	entry: u64,
	range: std::ops::Range<u64>,
}

/// A reference to glibc's environment array can bypass every lookup the preload records.
pub(crate) fn imports_environ(path: &Path) -> Result<bool, String> {
	use object::{Object as _, ObjectSymbol as _};
	let read = || {
		let file = object::read::ReadCache::new(std::fs::File::open(path).ok()?);
		let elf = object::File::parse(&file).ok()?;
		if elf.format() != object::BinaryFormat::Elf || elf.dynamic_symbol_table().is_none() {
			return None;
		}
		Some(
			elf.dynamic_symbols()
				.any(|symbol| matches!(symbol.name_bytes(), Ok(b"environ" | b"__environ" | b"_environ"))),
		)
	};
	read().ok_or_else(|| format!("cannot check {} for direct environment access", path.display()))
}

impl RustProbe {
	pub(crate) fn load(exe: &Path, matches: impl Fn(&str) -> bool) -> Option<Self> {
		use object::{Object as _, ObjectSymbol as _};
		let cache = object::read::ReadCache::new(std::fs::File::open(exe).ok()?);
		let elf = object::File::parse(&cache).ok()?;
		let probe = elf.symbols().find(|symbol| {
			symbol.kind() == object::SymbolKind::Text
				&& symbol.size() != 0
				&& symbol
					.name()
					.ok()
					.is_some_and(|name| matches(&crate::sampling::demangle(name)))
		})?;
		Some(Self {
			entry: elf.entry(),
			range: probe.address()..probe.address().checked_add(probe.size())?,
		})
	}

	pub(crate) fn contains(&self, stack: &str) -> bool {
		let (frames, remainder) = stack.as_bytes().as_chunks::<16>();
		remainder.is_empty()
			&& frames.iter().any(|offset| {
				std::str::from_utf8(offset)
					.ok()
					.and_then(|offset| u64::from_str_radix(offset, 16).ok())
					.is_some_and(|offset| self.range.contains(&self.entry.wrapping_add(offset)))
			})
	}
}

/// Removes each directory of records whose working directory is gone, as a deleted checkout's.
#[cfg(unix)]
fn prune(dir: &Path) -> Result<(), String> {
	let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
	for entry in entries {
		let place = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?.path();
		// A directory with no such file is one a run beside this is still writing.
		use std::os::unix::ffi::OsStrExt;
		let gone = std::fs::read(place.join(WHERE)).is_ok_and(|cwd| !Path::new(OsStr::from_bytes(&cwd)).exists());
		if gone
			&& let Err(e) = std::fs::remove_dir_all(&place)
			&& e.kind() != std::io::ErrorKind::NotFound
		{
			return Err(format!("cannot remove {}: {e}", place.display()));
		}
	}
	Ok(())
}

/// The directory a job's Valgrind loads its tool and preloads from: its `VALGRIND_LIB`, or where
/// the launcher was built to look.
pub(crate) fn tool_dir(launcher: &Path, cwd: &Path, env: &BTreeMap<OsString, OsString>) -> Result<PathBuf, String> {
	Ok(match env.get(OsStr::new("VALGRIND_LIB")) {
		Some(lib) => cwd.join(lib),
		None => {
			let prefix = launcher.parent().and_then(Path::parent);
			["libexec/valgrind", "lib/valgrind"]
				.iter()
				.filter_map(|dir| prefix.map(|prefix| prefix.join(dir)))
				.find(|dir| dir.join("callgrind-amd64-linux").is_file())
				.ok_or("cannot find valgrind's tool directory")?
		}
	})
}

/// The hash of Valgrind's measuring tools and their shared preload, which a rebuild in place
/// changes without changing the launcher, its version, or any path.
pub(crate) fn tools(lib: &Path) -> Result<String, String> {
	let mut hashes = Digest::new();
	for name in [
		"callgrind-amd64-linux",
		"none-amd64-linux",
		"vgpreload_core-amd64-linux.so",
	] {
		let file = lib.join(name);
		hashes.field(file.as_os_str().as_encoded_bytes());
		hashes.field(
			hash_file(&file)
				.map_err(|e| format!("cannot read {}: {e}", file.display()))?
				.as_bytes(),
		);
	}
	Ok(hashes.finish())
}

/// What the runner reuses results with: where records are kept, and what is common to every job.
pub(crate) struct Reuse {
	dir: PathBuf,
	/// The mode the records are of.
	mode: &'static str,
	/// The side of a compare they are of, which shares its path with the other's.
	slot: &'static str,
	/// The other side, whose record a miss checks too: an exact `sim` count is the same on either
	/// side when everything it depended on is, while `quick`'s native count would show no change.
	peer: Option<&'static str>,
	/// What every job's result depends on, whatever the job: the runner, the mode's fingerprint,
	/// the allocation pass's library, and the CPUs it may use.
	common: BTreeMap<String, String>,
	/// Valgrind's launcher, whose tool directory each job's `VALGRIND_LIB` may name instead, and
	/// the hash of each directory's tool and preload, by path.
	launcher: Option<PathBuf>,
	tools: Mutex<BTreeMap<PathBuf, Result<String, String>>>,
	/// Each executable's hash, and each library list's, by path, so a build's many benchmarks
	/// read each once.
	binaries: Mutex<BTreeMap<PathBuf, Result<String, String>>>,
	libraries: Mutex<BTreeMap<(PathBuf, PathBuf), Result<Libraries, String>>>,
	cgroup: Option<PathBuf>,
	cgroup_membership: Option<String>,
	/// A new scope's quota file can be as young as the run, so compare its bytes across the run.
	cgroup_quota: Option<String>,
	quota_probes: Mutex<BTreeMap<PathBuf, Option<RustProbe>>>,
	/// When the run began, before which every input a result is kept for must have been written.
	started: SystemTime,
}

/// The variables a launch sets that describe the run, not the host: those swole's harness,
/// Cargo, and CodSpeed set, which no trace names, so a result is keyed on them instead. What
/// differs per run, a trace's directory and the launch's padding, and what the fingerprint holds,
/// the preload, is left out.
fn launched(name: &str) -> bool {
	// Valgrind's own tool directory, which the stack's layout depends on, and the loader's search
	// path as Cargo set it, which a `dlopen` searches without any read a trace records.
	name == "VALGRIND_LIB"
		|| name == crate::LIBRARY_PATH
		|| inputs::launched(name)
			&& name != inputs::DIR
			&& name != "LD_PRELOAD"
			&& !name.starts_with(crate::PAD)
			&& name != crate::perf::COUNTERS
			&& name != crate::perf::INHERIT
			&& name != crate::perf::ITERATIONS
}

impl Reuse {
	/// The reuse for a run counting with `counter`, or none when `--no-cache` says so or the host
	/// cannot observe what a result depends on.
	pub(crate) fn new(counter: &Counter, options: &crate::Options) -> Result<Option<Self>, String> {
		if options.no_cache || !cfg!(target_os = "linux") {
			return Ok(None);
		}
		let exe = std::env::current_exe().map_err(|e| format!("cannot find swole's own executable: {e}"))?;
		let mut common = BTreeMap::new();
		let mut launcher = None;
		common.insert(
			"runner".to_owned(),
			hash_file(&exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?,
		);
		common.insert(
			"fingerprint".to_owned(),
			format!("{} {}", counter.mode().name(), counter.fingerprint),
		);
		// STATX_MNT_ID_UNIQUE is unique only until the host reboots.
		let boot = match std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
			Ok(boot) => boot,
			Err(e) => {
				eprintln!("swole: results are not reused: cannot read the Linux boot ID: {e}");
				return Ok(None);
			}
		};
		common.insert("Linux boot ID".to_owned(), boot.trim_end().to_owned());
		common.insert("allocation library".to_owned(), crate::preload::heap_hash(true));
		if matches!(&counter.kind, crate::CounterKind::Sim(probe) if probe.valgrind_dir().is_some()) {
			// The fingerprint holds Valgrind's version; another install of it may load other tools and
			// preloads, which sit beside the launcher.
			let valgrind = crate::valgrind_path()?
				.canonicalize()
				.map_err(|e| format!("cannot resolve valgrind: {e}"))?;
			common.insert(
				"valgrind".to_owned(),
				format!(
					"{} {}",
					valgrind.display(),
					hash_file(&valgrind).map_err(|e| format!("cannot read {}: {e}", valgrind.display()))?
				),
			);
			launcher = Some(valgrind);
		}
		// sched_getaffinity is no read the trace sees. sim pins each count to one CPU, which its
		// preload checks, so a host of any count shares its results.
		let cpus = match counter.mode() {
			crate::Mode::Sim => 1,
			_ => std::thread::available_parallelism().map_or(0, usize::from),
		};
		common.insert("CPUs".to_owned(), cpus.to_string());
		// Reuse is an optimization: a directory it cannot keep records in is a run that measures.
		let dir = crate::cache()?.join("results");
		if let Err(e) = std::fs::create_dir_all(&dir) {
			eprintln!("swole: results are not reused: cannot create {}: {e}", dir.display());
			return Ok(None);
		}
		#[cfg(unix)]
		if let Err(e) = prune(&dir) {
			eprintln!("swole: results are not pruned: {e}");
		}
		let cgroup_membership = std::fs::read_to_string("/proc/self/cgroup").ok();
		let cgroup = cgroup_membership.as_deref().and_then(cgroup);
		Ok(Some(Self {
			dir,
			mode: counter.mode().name(),
			slot: options.slot,
			peer: match (counter.mode(), options.slot) {
				(crate::Mode::Sim, "base") => Some("head"),
				(crate::Mode::Sim, "head") => Some("base"),
				_ => None,
			},
			common,
			launcher,
			tools: Mutex::default(),
			binaries: Mutex::default(),
			libraries: Mutex::default(),
			cgroup_quota: cgroup.as_deref().and_then(cgroup_quota),
			cgroup,
			cgroup_membership,
			quota_probes: Mutex::default(),
			started: SystemTime::now(),
		}))
	}

	/// The hash of the executable at `path`, and of the libraries it loads.
	fn code(
		&self,
		path: &Path,
		cwd: &Path,
		env: &BTreeMap<OsString, OsString>,
	) -> (Result<String, String>, Result<Libraries, String>) {
		let binary = self
			.binaries
			.lock()
			.expect("the memo's lock is never poisoned")
			.entry(path.to_owned())
			.or_insert_with(|| hash_file(path).map_err(|e| format!("cannot read {}: {e}", path.display())))
			.clone();
		let libraries = self
			.libraries
			.lock()
			.expect("the memo's lock is never poisoned")
			.entry((path.to_owned(), cwd.to_owned()))
			.or_insert_with(|| libraries(path, cwd, env))
			.clone();
		(binary, libraries)
	}

	/// The record of `job`'s benchmark if it holds, or the plan for a fresh measure.
	pub(crate) fn lookup(&self, job: &Job, preload: Option<&Path>, dir: &Path) -> Result<Lookup, String> {
		let Some(name) = job.expect.as_ref().filter(|_| !job.codspeed) else {
			return Ok(Lookup::Skip);
		};
		let mut command = job.command();
		// Whatever the run would refuse, a reused result is refused too.
		if self.launcher.is_some() {
			crate::mask_rdrand(&mut command, &job.label)?;
		}
		let mut env = match preload {
			Some(preload) => crate::environment(&command, preload, &job.label, true)?,
			None => crate::launched(&command),
		};
		env.retain(|key, _| !key.as_encoded_bytes().starts_with(crate::PAD.as_bytes()));
		let program = Path::new(command.get_program());
		let args: Vec<&OsStr> = command.get_args().collect();
		let cwd = command.get_current_dir().map(Path::to_owned).unwrap_or_default();
		let (binary, libraries) = self.code(program, &cwd, &env);
		let mut parts = self.common.clone();
		if let Some(launcher) = &self.launcher {
			let lib = match tool_dir(launcher, &cwd, &env) {
				Ok(lib) => lib,
				Err(why) => return Ok(Lookup::Fresh(why, None)),
			};
			let hash = self
				.tools
				.lock()
				.expect("the memo's lock is never poisoned")
				.entry(lib.clone())
				.or_insert_with(|| tools(&lib))
				.clone();
			match hash {
				Ok(hash) => parts.insert("valgrind tools".to_owned(), hash),
				Err(why) => return Ok(Lookup::Fresh(why, None)),
			};
		}
		parts.insert("executable".to_owned(), binary?);
		let mut launch = Digest::new();
		launch.field(program.as_os_str().as_encoded_bytes());
		for arg in &args {
			launch.field(arg.as_encoded_bytes());
		}
		parts.insert("launch".to_owned(), launch.finish());
		let mut set = Digest::new();
		for (key, value) in &env {
			let relevant = launched(&key.to_string_lossy());
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			let relevant = relevant
				|| (self.mode == "sim"
					&& self.launcher.is_none()
					&& crate::swolesim::loader_variable(key.as_encoded_bytes()));
			if !relevant {
				continue;
			}
			set.field(key.as_encoded_bytes());
			set.field(value.as_encoded_bytes());
		}
		parts.insert("harness, Cargo, and CodSpeed variables".to_owned(), set.finish());
		let translated = self.mode == "sim" && self.launcher.is_none();
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		if translated {
			parts.insert(
				"environment layout".to_owned(),
				crate::swolesim::launch_layout(env.keys().map(OsString::as_os_str)),
			);
		}
		// A directory for each working directory, so a record of a checkout that is gone goes with it.
		let place = self.dir.join(digest(cwd.as_os_str().as_encoded_bytes()));
		let record = |slot: &str| {
			let mut which = Digest::new();
			which.field(self.mode.as_bytes());
			if translated {
				which.field(b"swolesim");
			}
			which.field(slot.as_bytes());
			which.field(program.as_os_str().as_encoded_bytes());
			which.field(cwd.as_os_str().as_encoded_bytes());
			which.field(name.as_bytes());
			place.join(format!("{}.json", which.finish()))
		};
		let file = record(self.slot);
		let libraries = match libraries {
			Ok(libraries) => libraries,
			// An executable whose libraries cannot be listed has no code identity to check.
			Err(why) => {
				return Ok(Lookup::Fresh(why, None));
			}
		};
		if let Some(path) = libraries.opaque_environment.filter(|_| preload.is_some()) {
			return Ok(Lookup::Fresh(
				format!("{} can read environ directly", path.display()),
				None,
			));
		}
		parts.insert("loaded libraries".to_owned(), libraries.digest);
		let plan = Plan {
			file,
			cwd: cwd.clone(),
			parts,
			env,
		};
		let outside = job.input_roots(dir);
		let why = match self.check(&plan.file, &plan, &outside)? {
			Ok(found) => return Ok(Lookup::Hit(Box::new(found))),
			Err(why) => why,
		};
		// The other side's record, left as it is, so alternating between revisions keeps both warm.
		let Some(peer) = self.peer else {
			return Ok(Lookup::Fresh(why, Some(plan)));
		};
		match self.check(&record(peer), &plan, &outside)? {
			Ok(found) => Ok(Lookup::Hit(Box::new(found))),
			// What moved since the other side counted says more than that this side never did.
			Err(peer) if why == MISSING && peer != MISSING => Ok(Lookup::Fresh(
				format!("{peer} since the other side counted"),
				Some(plan),
			)),
			Err(_) => Ok(Lookup::Fresh(why, Some(plan))),
		}
	}

	/// The result the record at `file` holds if everything it depended on still matches `plan`, or
	/// why not.
	fn check(&self, file: &Path, plan: &Plan, outside: &inputs::Roots<'_>) -> Result<Result<Found, String>, String> {
		let text = match std::fs::read_to_string(file) {
			Ok(text) => text,
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
				return Ok(Err(MISSING.to_owned()));
			}
			Err(e) => {
				return Ok(Err(format!("cannot read {}: {e}", file.display())));
			}
		};
		let record: Value = serde_json::from_str(&text)
			.map_err(|e| format!("{} is not a record swole wrote: {e}; delete it", file.display()))?;
		let malformed = |what: &str| format!("{} holds a malformed {what}; delete it", file.display());
		// A record of another runner is not read further.
		if record["runner"].as_str() != Some(&self.common["runner"]) {
			return Ok(Err("swole itself changed".to_owned()));
		}
		let kept = record["parts"].as_object().ok_or_else(|| malformed("record"))?;
		for (part, now) in &plan.parts {
			if kept.get(part).and_then(Value::as_str) != Some(now) {
				return Ok(Err(format!("{part} changed")));
			}
		}
		for (name, was) in record["env"].as_object().ok_or_else(|| malformed("record"))? {
			if was.as_str() != Some(&value(&plan.env, name)) {
				return Ok(Err(format!("the variable {name} changed")));
			}
		}
		if let Some(pinned) = record["cgroup"].as_str()
			&& self.cgroup_membership.as_deref() != Some(pinned)
		{
			return Ok(Err("the benchmark's cgroup changed".to_owned()));
		}
		for pair in record["files"].as_array().ok_or_else(|| malformed("record"))? {
			let (Some(entry), Some(was), Some(scoped)) = (pair[0].as_str(), pair[1].as_str(), pair[2].as_bool()) else {
				return Err(malformed("record"));
			};
			let entry = Entry::parse(entry).ok_or_else(|| malformed("record"))?;
			let now = if scoped {
				entry.observe_scoped(self.cgroup.as_deref(), None)
			} else {
				entry.observe(None)
			};
			match now {
				Ok(now) if now == was => {}
				Ok(_) => {
					let input = if scoped {
						if entry.controllers() {
							"cgroup controller availability"
						} else {
							"the benchmark's cgroup CPU quota"
						}
					} else {
						&entry.path
					};
					return Ok(Err(format!("{input} changed")));
				}
				Err(why) => return Ok(Err(why)),
			}
		}
		let found = decode(&record["found"]).map_err(|why| format!("{}: {why}; delete it", file.display()))?;
		for (path, was) in &found.inputs.libraries {
			if hash_file(path).ok().as_ref() != Some(was) {
				return Ok(Err(format!("a loaded library changed: {}", path.display())));
			}
		}

		// An open's file is checked against the open that recorded it, whichever side's record it is.
		if let Some(opened) = found
			.inputs
			.opened
			.values()
			.flatten()
			.find(|open| !open.current(open.hashes(outside)))
		{
			return Ok(Err(format!("a setup open changed: {}", opened.line)));
		}
		Ok(Ok(found))
	}

	/// Whether the path, or the link's own target or itself, was written or changed since the run
	/// began, or cannot be told. A link switched to another file is the link's own change.
	#[cfg(not(unix))]
	fn recent(&self, _: &Path) -> bool {
		true
	}

	#[cfg(unix)]
	fn recent(&self, path: &Path) -> bool {
		let since = |meta: std::io::Result<std::fs::Metadata>| {
			let Ok(meta) = meta else { return false };
			let changed =
				|secs: i64, nanos: i64| SystemTime::UNIX_EPOCH + Duration::new(secs.max(0) as u64, nanos as u32);
			let last = changed(meta.mtime(), meta.mtime_nsec()).max(changed(meta.ctime(), meta.ctime_nsec()));
			// The filesystem stamps a write with a clock that lags a few milliseconds.
			last + Duration::from_millis(50) >= self.started
		};
		since(std::fs::symlink_metadata(path)) || since(std::fs::metadata(path))
	}

	/// What to keep of `found`, measured fresh under `plan`, or why it cannot be kept: it
	/// could move, or an input it read cannot be observed again.
	pub(crate) fn prepare(&self, plan: &Plan, job: &Job, found: &Found) -> Result<Prepared, String> {
		if found.threaded || !job.watched() || found.allocs.as_ref().is_some_and(heap::Allocs::sampled) {
			return Err("other threads may have run beside it".to_owned());
		}
		let trace = &found.inputs;
		if !trace.environment_arrays.is_empty() {
			return Err("it read the environment array directly".to_owned());
		}
		if !trace.window || !trace.measured.is_empty() {
			return Err("it read the host in a measured call".to_owned());
		}
		// A child's executable and libraries are in no key, and what it prints is no input a trace holds.
		if trace.processes != 1 {
			return Err(format!(
				"{} processes ran, and only the benchmark's own are checked",
				trace.processes
			));
		}
		if trace.cache_partial {
			return Err("its cache input trace is incomplete".to_owned());
		}
		let mut env = Map::new();
		for name in trace.env.keys() {
			env.insert(name.clone(), value(&plan.env, name).into());
		}
		let rust_quota = |callers: &BTreeSet<Option<String>>| {
			let program = Path::new(job.command.get_program());
			let mut probes = self.quota_probes.lock().expect("the memo's lock is never poisoned");
			let probe = probes.entry(program.to_owned()).or_insert_with(|| {
				RustProbe::load(program, |name| {
					matches!(
						name,
						"std::thread::functions::available_parallelism" | "std::thread::available_parallelism"
					)
				})
			});
			probe.as_ref().is_some_and(|probe| {
				callers
					.iter()
					.all(|stack| stack.as_deref().is_some_and(|stack| probe.contains(stack)))
			})
		};
		// Rust's fd stat only sizes the read buffer, and procfs reports zero for this file.
		if !trace.cgroup_stat_callers.is_empty() && !rust_quota(&trace.cgroup_stat_callers) {
			return Err(
				"it read metadata from its cgroup membership descriptor that swole cannot observe again".to_owned(),
			);
		}
		let mut pinned_cgroup = !trace.cgroup_callers.is_empty() && !rust_quota(&trace.cgroup_callers);
		let mut files = Vec::new();
		for line in &trace.files {
			if trace
				.opened
				.get(line)
				.is_some_and(|opens| opens.iter().any(|open| open.skip_reuse()))
			{
				return Err(format!("{line} reads a pseudo-filesystem"));
			}
			let entry = Entry::parse(line).ok_or(format!("it read a path swole cannot parse: {line}"))?;
			let evidence = trace
				.evidence
				.get(line)
				.filter(|seen| seen.len() == 1)
				.and_then(BTreeSet::first);
			let descriptor = if entry.errno == 0 && Entry::uses_descriptor(&entry.call, entry.flags) {
				match evidence {
					Some(inputs::Evidence::Descriptor(target)) => Some(target),
					_ => return Err(format!("swole cannot verify the descriptor for {}", entry.path)),
				}
			} else {
				None
			};
			let snapshot = if entry.errno == 0 && Entry::pathname_stat(&entry.call, entry.flags) {
				match evidence {
					Some(inputs::Evidence::Stat(snapshot)) => Some(snapshot),
					_ => return Err(format!("swole cannot verify the metadata returned for {}", entry.path)),
				}
			} else {
				None
			};
			let path = Path::new(&entry.path);
			let mut scoped = false;
			if let Some(scope) = self.cgroup.as_deref().filter(|scope| path.starts_with(scope)) {
				scoped = path.parent() == Some(scope) && trace.quota_callers.get(line).is_some_and(rust_quota);
				// Ordinary reads can observe the original scope's absolute path or metadata.
				pinned_cgroup |= !scoped;
			}
			let seen = if scoped && snapshot.is_none() {
				entry.observe_scoped(self.cgroup.as_deref(), descriptor)?
			} else {
				let seen = entry.observe(descriptor)?;
				if snapshot.is_some_and(|snapshot| seen != stat_value(snapshot)) {
					return Err(format!("{} changed after setup read its metadata", entry.path));
				}
				if scoped {
					entry.observe_scoped(self.cgroup.as_deref(), descriptor)?
				} else {
					seen
				}
			};
			// What the process found must still hold, or the file moved while it ran.
			let found = if entry.errno == 0 {
				!seen.starts_with("error ")
			} else {
				seen == format!("error {}", entry.errno)
			};
			if !found {
				return Err(format!("{} changed while it ran", entry.path));
			}
			// Compare a new scope's quota to the snapshot from before measurement. Ordinary files
			// observed only now cannot have been written since the run began.
			if entry.errno == 0 {
				if scoped && !entry.controllers() && self.cgroup_quota.as_ref() != Some(&seen) {
					return Err("the benchmark's cgroup CPU quota changed while it ran".to_owned());
				}
				if !scoped && self.recent(path) {
					return Err(format!("{} was written as the run began", entry.path));
				}
			}
			files.push(json!([line, seen, scoped]));
		}
		let cgroup = if pinned_cgroup {
			Some(
				self.cgroup_membership
					.as_deref()
					.ok_or("cannot read the benchmark's cgroup membership")?,
			)
		} else {
			None
		};
		let record = json!({
			"runner": self.common["runner"],
			"parts": plan.parts,
			"env": env,
			"files": files,
			"cgroup": cgroup,
			"found": encode(found)?,
		});
		Ok(Prepared {
			file: plan.file.clone(),
			cwd: plan.cwd.clone(),
			text: record.to_string(),
		})
	}

	/// Keeps `prepared`, replacing the benchmark's earlier record.
	pub(crate) fn keep(&self, prepared: &Prepared) -> Result<(), String> {
		let place = prepared.file.parent().expect("a record is in a directory");
		std::fs::create_dir_all(place).map_err(|e| format!("cannot create {}: {e}", place.display()))?;
		let whose = place.join(WHERE);
		if !whose.exists() {
			// Renamed into place, so a prune beside this never reads half a path.
			let partial = place.join(format!("where.{}", std::process::id()));
			std::fs::write(&partial, prepared.cwd.as_os_str().as_encoded_bytes())
				.map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
			std::fs::rename(&partial, &whose).map_err(|e| format!("cannot write {}: {e}", whose.display()))?;
		}
		// Written aside, then renamed, so a run beside this one never reads a partial record.
		let partial = prepared.file.with_extension(format!("json.{}", std::process::id()));
		std::fs::write(&partial, &prepared.text).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
		std::fs::rename(&partial, &prepared.file).map_err(|e| format!("cannot write {}: {e}", prepared.file.display()))
	}
}

/// A result ready to keep.
pub(crate) struct Prepared {
	file: PathBuf,
	cwd: PathBuf,
	text: String,
}

/// The hash of every library `program` loads, each by path and contents, as the dynamic loader
/// lists them for `env`, which a load the trace cannot see (ld.so's own) would otherwise escape.
fn libraries(program: &Path, cwd: &Path, env: &BTreeMap<OsString, OsString>) -> Result<Libraries, String> {
	let Some(loader) = glibc_loader(program)? else {
		return Ok(Libraries {
			digest: digest(b"static"),
			opaque_environment: None,
		});
	};
	let mut opaque_environment = imports_environ(program)?.then(|| program.to_path_buf());
	let mut command = library_command(program, cwd, env);
	command.env_remove("LD_PRELOAD").env("LD_TRACE_LOADED_OBJECTS", "1");
	let mut hash = Digest::new();
	for path in library_paths(&mut command, cwd)?.into_iter().collect::<BTreeSet<_>>() {
		let file_path = Path::new(&path);
		// Glibc and its loader own environ. Their public getenv entry points are interposed.
		let system_environment =
			file_path == Path::new(&loader) || file_path.file_name().is_some_and(|name| name == "libc.so.6");
		if opaque_environment.is_none() && !system_environment && imports_environ(file_path)? {
			opaque_environment = Some(file_path.to_owned());
		}
		hash.field(path.as_bytes());
		let file = hash_file(file_path).map_err(|e| format!("cannot read {path}: {e}"))?;
		hash.field(file.as_bytes());
	}
	Ok(Libraries {
		digest: hash.finish(),
		opaque_environment,
	})
}

#[derive(Clone)]
struct Libraries {
	digest: String,
	opaque_environment: Option<PathBuf>,
}

/// The glibc loader named by this executable, if dynamic.
pub(crate) fn glibc_loader(program: &Path) -> Result<Option<String>, String> {
	// Only a glibc loader lists instead of running: any other, or none, would run the benchmark.
	match interpreter(program)? {
		None => Ok(None),
		Some(loader)
			if Path::new(&loader)
				.file_name()
				.is_some_and(|name| name.as_encoded_bytes().starts_with(b"ld-linux")) =>
		{
			Ok(Some(loader))
		}
		Some(loader) => Err(format!(
			"{} runs under {loader}, whose libraries swole cannot list",
			program.display()
		)),
	}
}

/// Runs the loader in the directory and environment of the executable it lists.
pub(crate) fn library_command(program: &Path, cwd: &Path, env: &BTreeMap<OsString, OsString>) -> Command {
	// Where the benchmark runs, which a relative library path of the environment or the executable
	// resolves against.
	let mut command = Command::new(program);
	command
		.current_dir(cwd)
		.env_clear()
		.envs(env)
		.env_remove("LD_TRACE_LOADED_OBJECTS")
		.stdin(std::process::Stdio::null());
	command
}

/// The paths glibc's loader lists without running the executable.
pub(crate) fn library_paths(command: &mut Command, cwd: &Path) -> Result<Vec<String>, String> {
	let program = PathBuf::from(command.get_program());
	let out = command
		.output()
		.map_err(|e| format!("cannot list the libraries of {}: {e}", program.display()))?;
	if !out.status.success() {
		return Err(format!(
			"the loader could not list the libraries of {} ({})",
			program.display(),
			out.status
		));
	}
	let mut paths = Vec::new();
	for line in String::from_utf8_lossy(&out.stdout).lines() {
		// `name => /path (0x..)`, `/path (0x..)` for the loader, and `name (0x..)` for the vdso,
		// which the kernel maps.
		let target = line.split_once(" => ").map_or(line, |(_, target)| target).trim();
		if target.starts_with("not found") {
			return Err(format!(
				"{} loads {}, which the loader cannot find",
				program.display(),
				line.trim()
			));
		}
		// A relative one, from a relative `RUNPATH` or `LD_LIBRARY_PATH`, is where the benchmark runs;
		// the vdso's name has no directory.
		if let Some(path) = target.split(" (0x").next().filter(|path| path.contains('/')) {
			paths.push(cwd.join(path).display().to_string());
		}
	}
	Ok(paths)
}

/// The dynamic loader an ELF64 executable names, or none when it is static.
#[cfg(not(unix))]
fn interpreter(_: &Path) -> Result<Option<String>, String> {
	Err("result reuse needs ELF on Linux".to_owned())
}

#[cfg(unix)]
fn interpreter(path: &Path) -> Result<Option<String>, String> {
	use std::os::unix::fs::FileExt;
	let bad = || format!("{} is not an x86-64 ELF executable", path.display());
	let read = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
	let file = std::fs::File::open(path).map_err(read)?;
	let mut header = [0u8; 64];
	file.read_exact_at(&mut header, 0).map_err(|_| bad())?;
	// ELF, 64-bit, little-endian,
	// and x86-64 (EM_X86_64), whose open flags the observations below name.
	if header[..4] != *b"\x7fELF" || header[4] != 2 || header[5] != 1 || header[18..20] != [62, 0] {
		return Err(bad());
	}
	let le = |at: usize, len: usize| {
		header[at..at + len]
			.iter()
			.rev()
			.fold(0u64, |n, &b| n << 8 | u64::from(b))
	};
	let (offset, size, count) = (le(32, 8), le(54, 2), le(56, 2));
	for i in 0..count {
		let mut entry = [0u8; 56];
		if size < 56 {
			return Err(bad());
		}
		file.read_exact_at(&mut entry, offset + i * size).map_err(|_| bad())?;
		let field = |at: usize, len: usize| {
			entry[at..at + len]
				.iter()
				.rev()
				.fold(0u64, |n, &b| n << 8 | u64::from(b))
		};
		// PT_INTERP
		if field(0, 4) == 3 {
			let mut name = vec![0u8; field(32, 8).min(4096) as usize];
			file.read_exact_at(&mut name, field(8, 8)).map_err(|_| bad())?;
			name.retain(|&b| b != 0);
			return Ok(Some(String::from_utf8_lossy(&name).into_owned()));
		}
	}
	Ok(None)
}

const O_CREAT: i32 = 0o100;
const O_NOFOLLOW: i32 = 0o400_000;
const O_TRUNC: i32 = 0o1000;
const O_PATH: i32 = 0o10_000_000;
const AT_SYMLINK_NOFOLLOW: i32 = 0x100;
const AT_EMPTY_PATH: i32 = 0x1000;

/// One path a trace names (inputs.rs), as it recorded it.
pub(crate) struct Entry {
	pub call: String,
	pub errno: i32,
	pub path: String,
	/// A link's target, when `readlink` found one.
	pub target: Option<String>,
	mode: Option<String>,
	mask: Option<u32>,
	flags: i32,
}

/// What an entry's call asks of the path.
enum Look {
	/// Its contents.
	Contents,
	/// The bytes of Rust's quota input, which can live in a different scope on reuse.
	Quota,
	/// The metadata returned by a stat or a descriptor opened with O_PATH.
	Metadata { follow: bool },
	/// Metadata returned directly by a legacy pathname stat.
	PathStat { flags: i32 },
	/// The extended metadata returned for a particular statx request.
	Statx { mask: u32 },
	/// The kernel's permission decision, with faccessat's flags when given.
	Access { mode: i32, flags: Option<i32> },
	/// Its members.
	Members,
	/// A link's target.
	Link,
	/// Where it resolves.
	Resolved,
}

/// The information about a file a portable observation actually exposes.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum PortableFile {
	Missing,
	Size,
	Contents,
	LoaderStat,
}

impl Entry {
	/// Whether the call requests metadata from an existing descriptor.
	pub(crate) fn descriptor_stat(call: &str, flags: i32) -> bool {
		matches!(call, "fstat" | "fstatat" | "statx") && flags & AT_EMPTY_PATH != 0
	}

	/// Whether the call returned metadata directly from a pathname lookup.
	pub(crate) fn pathname_stat(call: &str, flags: i32) -> bool {
		matches!(call, "stat" | "lstat" | "fstatat" | "statx") && !Self::descriptor_stat(call, flags)
	}

	/// Whether replay needs to check the descriptor this call opened or inspected.
	pub(crate) fn uses_descriptor(call: &str, flags: i32) -> bool {
		matches!(call, "open" | "openat" | "fopen" | "opendir" | "fdopendir") || Self::descriptor_stat(call, flags)
	}

	/// The entry `<call> <errno> <path>` with any trailing target, mode, mask, and flags.
	pub(crate) fn parse(line: &str) -> Option<Self> {
		let mut fields = line.splitn(3, ' ');
		let (call, errno, rest) = (fields.next()?, fields.next()?, fields.next()?);
		let (rest, flags) = match rest.rsplit_once(" flags=0x") {
			Some((rest, hex)) => (rest, u32::from_str_radix(hex, 16).ok()? as i32),
			None => (rest, 0),
		};
		let (rest, mask) = if matches!(call, "statx" | "statx_cwd") {
			match rest.rsplit_once(" mask=") {
				Some((path, mask)) => (path, Some(mask.parse::<i32>().ok()? as u32)),
				None => (rest, None),
			}
		} else {
			(rest, None)
		};
		let (path, target, mode) = if call.starts_with("readlink") {
			// A failed call found no target.
			match rest.split_once(" -> ") {
				Some((path, target)) => (path, Some(target.to_owned()), None),
				None => (rest, None, None),
			}
		} else if call == "fopen" {
			let (path, mode) = rest.rsplit_once(" mode=")?;
			(path, None, Some(mode.to_owned()))
		} else if matches!(call, "access" | "faccessat" | "faccessat_fd") {
			match rest.rsplit_once(" mode=") {
				Some((path, mode)) => (path, None, Some(mode.to_owned())),
				None => (rest, None, None),
			}
		} else {
			(rest, None, None)
		};
		Some(Self {
			call: call.to_owned(),
			errno: errno.parse().ok()?,
			path: path.to_owned(),
			target,
			mode,
			mask,
			flags,
		})
	}

	/// What the call looks at, or why no observation can stand for it.
	fn look(&self) -> Result<Look, String> {
		let at = &self.path;
		Ok(match self.call.as_str() {
			"open" | "openat" if self.flags & O_PATH != 0 => Look::Metadata {
				follow: self.flags & O_NOFOLLOW == 0,
			},
			"open" | "openat" if self.flags & (0o3 | O_CREAT | O_TRUNC) == 0 => Look::Contents,
			"fopen" if self.mode.as_deref().is_some_and(|mode| !mode.contains(['w', 'a', '+'])) => Look::Contents,
			"open" | "openat" | "fopen" => return Err(format!("{at} was opened for writing")),
			"opendir" | "fdopendir" | "readdir" | "getdents64" => Look::Members,
			"lstat" => Look::PathStat {
				flags: AT_SYMLINK_NOFOLLOW,
			},
			"stat" => Look::PathStat { flags: 0 },
			"fstat" => Look::Metadata { follow: false },
			"fstatat" if Self::descriptor_stat(&self.call, self.flags) => Look::Metadata { follow: false },
			"fstatat" => Look::PathStat { flags: self.flags },
			"statx" => Look::Statx {
				mask: self
					.mask
					.ok_or_else(|| format!("the statx mask for {at} was not recorded"))?,
			},
			"fstatat_cwd" | "statx_cwd" => {
				return Err(format!(
					"swole cannot replay a stat on the process's working directory {at}"
				));
			}
			"faccessat_fd" => {
				return Err(format!(
					"swole cannot replay a permission check on the descriptor for {at}"
				));
			}
			"access" | "faccessat" => Look::Access {
				mode: self
					.mode
					.as_deref()
					.and_then(|mode| mode.parse().ok())
					.ok_or_else(|| format!("the {} mode for {at} was not recorded", self.call))?,
				flags: (self.call == "faccessat").then_some(self.flags),
			},
			"readlink" | "readlinkat" => Look::Link,
			"realpath" => Look::Resolved,
			"fork" | "posix_spawn" | "system" | "popen" | "socket" => {
				return Err(format!(
					"it called {}, whose output swole cannot observe again",
					self.call
				));
			}
			call => return Err(format!("{at} was read by {call}, which swole cannot observe again")),
		})
	}

	fn controllers(&self) -> bool {
		matches!(self.call.as_str(), "stat" | "statx") && self.path.ends_with("/cgroup.controllers")
	}

	/// Classifies only observations whose ABI cannot expose host-specific metadata.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn portable(&self, buffer_sizing: bool) -> Option<PortableFile> {
		match self.errno {
			libc::ENOENT | libc::ENOTDIR => Some(PortableFile::Missing),
			0 if Self::descriptor_stat(&self.call, self.flags) && buffer_sizing => Some(PortableFile::Size),
			0 if matches!(self.call.as_str(), "open" | "openat")
				&& self.flags & O_NOFOLLOW == 0
				&& matches!(self.look().ok()?, Look::Contents) =>
			{
				Some(PortableFile::Contents)
			}
			_ => None,
		}
	}

	/// Whether the loader stat follows the path to a file or a directory.
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	pub(crate) fn loader_stat(&self) -> bool {
		self.errno == 0
			&& matches!(self.call.as_str(), "stat" | "fstat" | "fstatat")
			&& matches!(self.flags, 0 | AT_EMPTY_PATH)
	}

	/// Replay the leaf of Rust's cgroup v2 quota walk in the current scope. The other files
	/// the walk read are still checked at their original paths.
	fn observe_scoped(&self, scope: Option<&Path>, descriptor: Option<&inputs::Descriptor>) -> Result<String, String> {
		let path = Path::new(&self.path);
		let scope = scope
			.filter(|scope| scope.parent() == path.parent().and_then(Path::parent))
			.ok_or("the benchmark's cgroup hierarchy changed")?;
		let name = path.file_name().ok_or("the cgroup input has no file name")?;
		let current = scope.join(name);
		let seen = if self.controllers() {
			// Rust uses this stat only to check for cgroup v2.
			match std::fs::metadata(&current) {
				Ok(_) => "present".to_owned(),
				Err(e) => format!("error {}", e.raw_os_error().unwrap_or(-1)),
			}
		} else {
			if !Self::descriptor_stat(&self.call, self.flags) && !matches!(self.look()?, Look::Contents) {
				return Err(format!("{} could not be replayed as a quota read", self.path));
			}
			self.observe_path(&current, Look::Quota)?
		};
		if descriptor.is_some() && !seen.starts_with("error ") {
			self.check_descriptor(&current, descriptor)?;
		}
		Ok(seen)
	}

	/// What the path holds now, as one line: `error <errno>` when the call would fail, or what it
	/// would read. Fails when that is nothing swole can check, such as a device's output.
	pub(crate) fn observe(&self, descriptor: Option<&inputs::Descriptor>) -> Result<String, String> {
		if !cfg!(unix) {
			return Err("observing file identity needs Unix".to_owned());
		}
		let path = Path::new(&self.path);
		if !path.is_absolute() || self.path.contains('\u{fffd}') {
			return Err(format!("{} is a path swole could not resolve", self.path));
		}
		if Self::descriptor_stat(&self.call, self.flags) && self.path.ends_with(" (deleted)") {
			return Err(format!("{} could not be replayed through a path", self.path));
		}
		let mut seen = match self.look()? {
			Look::Access { mode, flags } => replay_access(path, mode, flags),
			Look::Statx { mask } => replay_statx(path, self.flags, mask),
			Look::PathStat { flags } => replay_path_stat(path, flags),
			look => self.observe_path(path, look),
		}?;
		if self.errno == 0 && Self::uses_descriptor(&self.call, self.flags) && !seen.starts_with("error ") {
			let now = self.check_descriptor(path, descriptor)?;
			seen += &format!(
				" {} {} {} {}",
				digest(now.path.as_os_str().as_encoded_bytes()),
				now.inode,
				now.device,
				now.mount
			);
		}
		Ok(seen)
	}

	fn check_descriptor(
		&self,
		path: &Path,
		descriptor: Option<&inputs::Descriptor>,
	) -> Result<inputs::Descriptor, String> {
		let fd_stat = Self::descriptor_stat(&self.call, self.flags);
		let follow = !fd_stat && self.flags & O_NOFOLLOW == 0;
		let now =
			open_target(path, follow).map_err(|e| format!("cannot verify the descriptor for {}: {e}", self.path))?;
		if descriptor.is_some_and(|was| *was != now) {
			return Err(format!("{} no longer names the descriptor it used", self.path));
		}
		Ok(now)
	}

	/// What filesystem state a lookup would read, before checking its descriptor provenance.
	fn observe_path(&self, path: &Path, look: Look) -> Result<String, String> {
		let read = |e: std::io::Error| format!("cannot read {}: {e}", self.path);
		let failed = |e: &std::io::Error| format!("error {}", e.raw_os_error().unwrap_or(-1));
		let nofollow = matches!(look, Look::Contents | Look::Quota) && self.flags & O_NOFOLLOW != 0;
		let meta = match look {
			Look::Metadata { follow: false } | Look::Link => std::fs::symlink_metadata(path),
			_ if nofollow => std::fs::symlink_metadata(path),
			_ => std::fs::metadata(path),
		};
		let meta = match meta {
			Ok(meta) => meta,
			Err(e) => return Ok(failed(&e)),
		};
		// ELOOP, as an open that refuses to follow a link fails.
		if nofollow && meta.file_type().is_symlink() {
			return Ok("error 40".to_owned());
		}
		match look {
			Look::Contents | Look::Quota if meta.is_file() => match hash_file(path) {
				Ok(hash) if matches!(look, Look::Quota) => Ok(format!("file {hash} {}", meta.len())),
				#[cfg(unix)]
				Ok(hash) => Ok(format!("file {} {} {hash}", meta.dev(), meta.ino())),
				#[cfg(not(unix))]
				Ok(_) => Err("observing file identity needs Unix".to_owned()),
				Err(e) if e.raw_os_error().is_some() => Ok(failed(&e)),
				Err(e) => Err(read(e)),
			},
			Look::Quota => Err(format!("{} is not a regular file", self.path)),
			Look::Contents if !meta.is_dir() => Err(format!("{} is not a regular file", self.path)),
			#[cfg(unix)]
			Look::Contents | Look::Members => match std::fs::read_dir(path) {
				Ok(dir) => {
					// In the order the directory yields them, which a setup that takes the first may depend on.
					let mut members = Vec::new();
					for member in dir {
						let member = member.map_err(read)?;
						let kind = member.file_type().map_err(read)?;
						members.push((member.file_name(), format!("{kind:?}")));
					}
					let mut hash = Digest::new();
					for (name, kind) in members {
						hash.field(name.as_encoded_bytes());
						hash.field(kind.as_bytes());
					}
					Ok(format!("members {} {} {}", meta.dev(), meta.ino(), hash.finish()))
				}
				Err(e) => Ok(failed(&e)),
			},
			#[cfg(not(unix))]
			Look::Contents | Look::Members | Look::Metadata { .. } => Err("observing file identity needs Unix".to_owned()),
			#[cfg(unix)]
			Look::Metadata { .. } => {
				let kind = meta.file_type();
				let mut seen = format!(
					"{kind:?} {:o} {} {} {} {}",
					meta.mode(),
					meta.uid(),
					meta.gid(),
					meta.dev(),
					meta.ino()
				);
				if kind.is_char_device() || kind.is_block_device() {
					seen += &format!(" {}", meta.rdev());
				} else if !kind.is_dir() {
					seen += &format!(
						" {} {} {} {} {} {} {} {} {}",
						meta.nlink(),
						meta.len(),
						meta.mtime(),
						meta.mtime_nsec(),
						meta.ctime(),
						meta.ctime_nsec(),
						meta.blocks(),
						meta.blksize(),
						meta.rdev()
					);
				}
				Ok(seen)
			}
			Look::Link => match std::fs::read_link(path) {
				Ok(target) => Ok(format!("link {}", digest(target.as_os_str().as_encoded_bytes()))),
				Err(e) => Ok(failed(&e)),
			},
			Look::Resolved => match std::fs::canonicalize(path) {
				Ok(real) => Ok(format!("real {}", digest(real.as_os_str().as_encoded_bytes()))),
				Err(e) => Ok(failed(&e)),
			},
			Look::Access { .. } | Look::PathStat { .. } | Look::Statx { .. } => unreachable!("already replayed"),
		}
	}
}

/// The name and identity of the replay's descriptor, from the same kernel object.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn open_target(path: &Path, follow: bool) -> std::io::Result<inputs::Descriptor> {
	use std::os::fd::AsRawFd;
	use std::os::unix::fs::OpenOptionsExt;

	let flags = if follow { O_PATH } else { O_PATH | O_NOFOLLOW };
	let fd = std::fs::OpenOptions::new().read(true).custom_flags(flags).open(path)?;
	let fd = fd.as_raw_fd();
	let name = std::fs::read_link(format!("/proc/self/fd/{fd}"))?;
	if !name.is_absolute() || name.as_os_str().as_encoded_bytes().ends_with(b" (deleted)") {
		return Err(std::io::Error::other("the open has no replayable path"));
	}
	let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
	let mask = libc::STATX_INO | libc::STATX_MNT_ID_UNIQUE;
	// SAFETY: fd is live, c"" is NUL-terminated, and stat is a writable Linux statx buffer.
	let result = unsafe {
		libc::syscall(
			libc::SYS_statx,
			fd,
			c"".as_ptr(),
			libc::AT_EMPTY_PATH,
			mask,
			stat.as_mut_ptr(),
		)
	};
	if result != 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: stat was zeroed and the statx call succeeded.
	let stat = unsafe { stat.assume_init() };
	if stat.stx_mask & mask != mask {
		return Err(std::io::Error::other(
			"the kernel did not return an inode and unique mount ID",
		));
	}
	Ok(inputs::Descriptor {
		path: name,
		inode: stat.stx_ino,
		device: u64::from(stat.stx_dev_major) | (u64::from(stat.stx_dev_minor) << 32),
		mount: stat.stx_mnt_id,
	})
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn open_target(_path: &Path, _follow: bool) -> std::io::Result<inputs::Descriptor> {
	Err(std::io::Error::other("unique mount IDs require Linux"))
}

#[cfg(target_os = "linux")]
fn replay_access(path: &Path, mode: i32, flags: Option<i32>) -> Result<String, String> {
	let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
		.map_err(|e| format!("cannot replay access to {}: {e}", path.display()))?;
	// SAFETY: name is an absolute, NUL-terminated path, so faccessat ignores the directory fd.
	let result = unsafe {
		match flags {
			Some(flags) => libc::faccessat(libc::AT_FDCWD, name.as_ptr(), mode, flags),
			None => libc::access(name.as_ptr(), mode),
		}
	};
	if result == 0 {
		Ok("access".to_owned())
	} else {
		Ok(format!(
			"error {}",
			std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
		))
	}
}

#[cfg(not(target_os = "linux"))]
fn replay_access(path: &Path, _mode: i32, _flags: Option<i32>) -> Result<String, String> {
	Err(format!("cannot replay access to {}", path.display()))
}

fn stat_value(snapshot: &[u8]) -> String {
	format!("stat {}", digest(snapshot))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn replay_path_stat(path: &Path, flags: i32) -> Result<String, String> {
	let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
		.map_err(|e| format!("cannot replay stat on {}: {e}", path.display()))?;
	let mut meta = std::mem::MaybeUninit::<libc::stat>::uninit();
	// SAFETY: the path is absolute and NUL-terminated, and meta is writable.
	if unsafe { libc::fstatat(libc::AT_FDCWD, name.as_ptr(), meta.as_mut_ptr(), flags) } != 0 {
		return Ok(format!(
			"error {}",
			std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
		));
	}
	// SAFETY: fstatat initialized the defined fields of the output buffer.
	Ok(stat_value(&unsafe { stat::legacy(meta.as_ptr().cast()) }))
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
fn replay_path_stat(path: &Path, _flags: i32) -> Result<String, String> {
	Err(format!("cannot replay stat on {}", path.display()))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn replay_statx(path: &Path, flags: i32, mask: u32) -> Result<String, String> {
	let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
		.map_err(|e| format!("cannot replay statx on {}: {e}", path.display()))?;
	let mut meta = std::mem::MaybeUninit::<libc::statx>::uninit();
	// SAFETY: the path is absolute and NUL-terminated, and meta is writable.
	if unsafe { libc::statx(libc::AT_FDCWD, name.as_ptr(), flags, mask, meta.as_mut_ptr()) } != 0 {
		return Ok(format!(
			"error {}",
			std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)
		));
	}
	// SAFETY: statx initialized the defined fields of the output buffer.
	unsafe { stat::extended(meta.as_ptr().cast(), mask) }
		.map(|snapshot| stat_value(&snapshot))
		.ok_or_else(|| {
			format!(
				"statx returned or requested fields swole cannot check for {}",
				path.display()
			)
		})
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
fn replay_statx(path: &Path, _flags: i32, _mask: u32) -> Result<String, String> {
	Err(format!("cannot replay statx on {}", path.display()))
}

/// The unit a record names, as the one `'static` string every measure holds. The few a run makes
/// are kept for good.
fn unit(name: &str) -> &'static str {
	static UNITS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
	let mut units = UNITS.lock().expect("the units' lock is never poisoned");
	match units.get(name) {
		Some(unit) => unit,
		None => {
			let unit: &'static str = Box::leak(name.to_owned().into_boxed_str());
			units.insert(unit);
			unit
		}
	}
}

fn measures(measures: &[Measure]) -> Result<Value, String> {
	measures
		.iter()
		.map(|measure| {
			let finite = |value: f64| value.is_finite().then_some(value);
			Ok(json!({
				"name": measure.name,
				"value": finite(measure.value).ok_or(format!("{} is not finite", measure.name))?,
				"unit": measure.unit,
				"spread": match measure.spread {
					Some((least, most)) => json!([
						finite(least).ok_or(format!("{} is not finite", measure.name))?,
						finite(most).ok_or(format!("{} is not finite", measure.name))?
					]),
					None => Value::Null,
				},
			}))
		})
		.collect::<Result<Vec<_>, String>>()
		.map(Value::Array)
}

fn unmeasures(value: &Value) -> Result<Vec<Measure>, String> {
	let bad = || "a measure is malformed".to_owned();
	value
		.as_array()
		.ok_or_else(bad)?
		.iter()
		.map(|measure| {
			let spread = match &measure["spread"] {
				Value::Null => None,
				pair => Some((pair[0].as_f64().ok_or_else(bad)?, pair[1].as_f64().ok_or_else(bad)?)),
			};
			Ok(Measure {
				name: measure["name"].as_str().ok_or_else(bad)?.to_owned(),
				value: measure["value"].as_f64().ok_or_else(bad)?,
				unit: unit(measure["unit"].as_str().ok_or_else(bad)?),
				spread,
			})
		})
		.collect()
}

pub(crate) fn encode(found: &Found) -> Result<Value, String> {
	let functions: Vec<Value> = found
		.functions
		.iter()
		.map(|(function, costs)| json!([function.name, function.object, costs.0]))
		.collect();
	let callers: Vec<Value> = found
		.callers
		.iter()
		.flat_map(|(callee, callers)| {
			callers.iter().map(move |(caller, call)| {
				json!([
					callee.name,
					callee.object,
					caller.name,
					caller.object,
					call.count,
					call.costs.0
				])
			})
		})
		.collect();
	let stacks: Vec<Value> = found
		.stacks
		.iter()
		.map(|(stack, count)| {
			let frames: Vec<Value> = stack.iter().map(|frame| json!([frame.name, frame.system])).collect();
			json!([frames, count])
		})
		.collect();
	let allocs = match &found.allocs {
		None => Value::Null,
		Some(heap::Allocs::Counted {
			measures: counted,
			profile,
		}) => {
			json!({ "counted": measures(counted)?, "profile": profile })
		}
		Some(heap::Allocs::Bypassed) => json!("bypassed"),
	};
	let trace = &found.inputs;
	let values = |map: &BTreeMap<String, BTreeSet<Option<String>>>| -> Value {
		map.iter()
			.map(|(name, values)| (name.clone(), json!(values)))
			.collect::<Map<_, _>>()
			.into()
	};
	Ok(json!({
		"name": found.name,
		"count": found.count,
		"libc": found.libc,
		"details": measures(&found.details)?,
		"throughput": match found.throughput {
			None => Value::Null,
			Some(metrics::Throughput::Bytes(n)) => json!(["bytes", n]),
			Some(metrics::Throughput::Items(n)) => json!(["items", n]),
		},
		"allocs": allocs,
		"functions": functions,
		"callers": callers,
		"stacks": stacks,
		"env": values(&trace.env),
		"first": values(&trace.first),
		"files": trace.files,
		"libraries": trace.libraries,
		"metadata": trace.metadata,
		"opens": trace.opened.values().flatten().map(|opened| &opened.line).collect::<Vec<_>>(),
	}))
}

pub(crate) fn decode(value: &Value) -> Result<Found, String> {
	let bad = |what: &str| format!("a malformed {what}");
	let values = |value: &Value| -> Result<BTreeMap<String, BTreeSet<Option<String>>>, String> {
		value
			.as_object()
			.ok_or_else(|| bad("variable list"))?
			.iter()
			.map(|(name, values)| {
				let values = serde_json::from_value(values.clone()).map_err(|_| bad("variable value"))?;
				Ok((name.clone(), values))
			})
			.collect()
	};
	let mut functions = callgrind::Functions::new();
	for function in value["functions"].as_array().ok_or_else(|| bad("function list"))? {
		let costs: Vec<u64> = serde_json::from_value(function[2].clone()).map_err(|_| bad("function cost"))?;
		functions.insert(
			callgrind::Function {
				name: function[0].as_str().ok_or_else(|| bad("function"))?.to_owned(),
				object: function[1].as_str().ok_or_else(|| bad("function"))?.to_owned(),
			},
			callgrind::Costs(costs.try_into().map_err(|_| bad("function cost"))?),
		);
	}
	let mut callers = callgrind::Callers::new();
	for edge in value["callers"].as_array().ok_or_else(|| bad("caller list"))? {
		let function = |at: usize| -> Result<callgrind::Function, String> {
			Ok(callgrind::Function {
				name: edge[at].as_str().ok_or_else(|| bad("caller"))?.to_owned(),
				object: edge[at + 1].as_str().ok_or_else(|| bad("caller"))?.to_owned(),
			})
		};
		let costs: Vec<u64> = serde_json::from_value(edge[5].clone()).map_err(|_| bad("call cost"))?;
		let call = callgrind::Call {
			count: edge[4].as_u64().ok_or_else(|| bad("call count"))?,
			costs: callgrind::Costs(costs.try_into().map_err(|_| bad("call cost"))?),
		};
		callers.entry(function(0)?).or_default().insert(function(2)?, call);
	}
	let mut stacks = sites::Stacks::new();
	for stack in value["stacks"].as_array().ok_or_else(|| bad("stack list"))? {
		let frames = stack[0]
			.as_array()
			.ok_or_else(|| bad("stack"))?
			.iter()
			.map(|frame| {
				Ok(sites::Frame {
					name: frame[0].as_str().ok_or_else(|| bad("stack frame"))?.to_owned(),
					system: frame[1].as_bool().ok_or_else(|| bad("stack frame"))?,
				})
			})
			.collect::<Result<Vec<_>, String>>()?;
		stacks.insert(frames, stack[1].as_u64().ok_or_else(|| bad("stack count"))?);
	}
	let allocs = match &value["allocs"] {
		Value::Null => None,
		Value::String(kind) if kind == "bypassed" => Some(heap::Allocs::Bypassed),
		counted => Some(heap::Allocs::Counted {
			measures: unmeasures(&counted["counted"])?,
			profile: serde_json::from_value(counted["profile"].clone()).map_err(|_| bad("heap profile"))?,
		}),
	};
	let throughput = match &value["throughput"] {
		Value::Null => None,
		pair => match (pair[0].as_str(), pair[1].as_u64()) {
			(Some("bytes"), Some(n)) => Some(metrics::Throughput::Bytes(n)),
			(Some("items"), Some(n)) => Some(metrics::Throughput::Items(n)),
			_ => return Err(bad("throughput")),
		},
	};
	let libraries = if value["libraries"].is_null() {
		BTreeMap::new()
	} else {
		serde_json::from_value(value["libraries"].clone()).map_err(|_| bad("loaded libraries"))?
	};
	let metadata = if value["metadata"].is_null() {
		BTreeSet::new()
	} else {
		serde_json::from_value(value["metadata"].clone()).map_err(|_| bad("metadata digests"))?
	};

	let files: BTreeSet<String> = serde_json::from_value(value["files"].clone()).map_err(|_| bad("file list"))?;
	let lines: Vec<String> = serde_json::from_value(value["opens"].clone()).map_err(|_| bad("open list"))?;
	let mut trace = inputs::Trace::default();
	trace.parse(
		&lines
			.into_iter()
			.chain(["end".to_owned()])
			.collect::<Vec<_>>()
			.join("\n"),
		None,
	)?;
	Ok(Found {
		name: value["name"].as_str().ok_or_else(|| bad("name"))?.to_owned(),
		count: value["count"].as_u64().ok_or_else(|| bad("count"))?,
		threaded: false,
		libc: value["libc"].as_str().map(str::to_owned),
		details: unmeasures(&value["details"])?,
		throughput,
		allocs,
		heap_input_error: None,
		functions,
		callers,
		stacks,
		inputs: inputs::Trace {
			env: values(&value["env"])?,
			first: values(&value["first"])?,
			files,
			libraries,
			metadata,
			opened: trace.opened,
			window: true,
			processes: 1,
			..Default::default()
		},
	})
}

#[cfg(all(test, unix))]
mod tests {
	use super::*;

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn recognizes_stds_buffer_sizing_but_not_user_metadata() {
		const CHILD: &str = "SWOLE_TEST_STAT_PROBE_CHILD";
		const FILE: &str = "/proc/self/cgroup";
		let test = "reuse::tests::recognizes_stds_buffer_sizing_but_not_user_metadata";
		if let Ok(mode) = std::env::var(CHILD) {
			match mode.as_str() {
				"read" => {
					std::hint::black_box(std::fs::read(FILE).unwrap());
				}
				"metadata" => {
					std::hint::black_box(std::fs::File::open(FILE).unwrap().metadata().unwrap());
				}
				_ => panic!("unknown stat canary mode {mode:?}"),
			}
			return;
		}
		let exe = std::env::current_exe().unwrap();
		let sizing = RustProbe::load(&exe, |name| name == "std::fs::read::inner")
			.expect("std renamed or inlined its read buffer-sizing implementation");
		let preload = crate::preload::sim().unwrap();
		for (mode, expect_sizing) in [("read", true), ("metadata", false)] {
			let dir = crate::cargo::Scratch::create().unwrap();
			let out = crate::valgrind(crate::Dump::Function)
				.unwrap()
				.arg("--callgrind-out-file=/dev/null")
				.arg(&exe)
				// libtest checks the cgroup quota to choose its default thread count.
				.args(["--exact", test, "--test-threads=1"])
				.env(CHILD, mode)
				.env(crate::inputs::DIR, &dir.0)
				.env_remove("SWOLE_ONE_CPU")
				.env("LD_PRELOAD", &preload)
				.output()
				.unwrap();
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			let trace = std::fs::read_dir(&dir.0)
				.unwrap()
				.map(|entry| entry.unwrap().path())
				.find(|path| path.file_name().unwrap().as_encoded_bytes().starts_with(b"inputs."))
				.expect("the Valgrind guest wrote an input trace");
			// The existing quota trace records descriptor-stat stacks for this procfs path.
			let mut read = inputs::Trace::default();
			read.parse(&std::fs::read_to_string(trace).unwrap(), None).unwrap();
			assert!(!read.cgroup_stat_callers.is_empty(), "no descriptor stat for {mode}");
			for stack in read.cgroup_stat_callers {
				let stack = stack.expect("the descriptor stat recorded no caller stack");
				assert_eq!(sizing.contains(&stack), expect_sizing, "wrong caller for {mode}");
			}
		}
	}

	fn entry(line: &str) -> Entry {
		Entry::parse(line).unwrap()
	}

	fn temp(name: &str) -> PathBuf {
		let exe = std::env::current_exe().unwrap();
		let dir = exe.with_file_name(format!("swole-reuse-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn parses_each_suffix_a_trace_adds() {
		let link = entry("readlink 0 /a b -> c/d -> e");
		assert_eq!((link.call.as_str(), link.path.as_str()), ("readlink", "/a b"));
		let open = entry("open 2 /a flags=0x80000");
		assert_eq!((open.errno, open.flags, open.path.as_str()), (2, 0x80000, "/a"));
		let fopen = entry("fopen 0 /a mode=rb");
		assert_eq!((fopen.path.as_str(), fopen.mode.as_deref()), ("/a", Some("rb")));
		let access = entry("faccessat 13 /a flags=0x1 mode=4 flags=0x100");
		assert_eq!(
			(access.path.as_str(), access.mode.as_deref(), access.flags),
			("/a flags=0x1", Some("4"), 0x100)
		);
		let statx = entry("statx 0 /a mask=2047 flags=0x100");
		assert_eq!(
			(statx.path.as_str(), statx.mask, statx.flags),
			("/a", Some(2047), 0x100)
		);
		assert!(Entry::parse("open").is_none());
		assert!(Entry::parse("open x /a").is_none());
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	#[test]
	fn statx_replay_observes_requested_directory_and_device_fields() {
		for kind in [libc::S_IFDIR, libc::S_IFCHR, libc::S_IFBLK] {
			// SAFETY: zero is valid for every statx field. The fixture sets the returned fields below.
			let mut meta: libc::statx = unsafe { std::mem::zeroed() };
			meta.stx_mode = (kind | 0o700) as u16;
			meta.stx_mask = libc::STATX_BASIC_STATS | libc::STATX_MNT_ID;
			meta.stx_nlink = 2;
			meta.stx_mnt_id = 21;
			let snapshot = |meta: &libc::statx, mask| {
				// SAFETY: meta is initialized and has the Linux statx layout.
				unsafe { stat::extended(std::ptr::from_ref(meta).cast(), mask) }
			};
			let requested = libc::STATX_NLINK | libc::STATX_MNT_ID;
			let before = snapshot(&meta, requested).unwrap();
			let mode_only = snapshot(&meta, libc::STATX_MODE).unwrap();
			meta.stx_atime.tv_sec = 100;
			assert_eq!(snapshot(&meta, requested | libc::STATX_ATIME).unwrap(), before);
			meta.stx_nlink += 1;
			assert_ne!(snapshot(&meta, requested).unwrap(), before);
			meta.stx_nlink -= 1;
			meta.stx_mnt_id += 1;
			assert_ne!(snapshot(&meta, requested).unwrap(), before);
			meta.stx_mnt_id -= 1;
			meta.stx_mask ^= libc::STATX_MNT_ID;
			assert_ne!(snapshot(&meta, requested).unwrap(), before);
			assert_eq!(snapshot(&meta, libc::STATX_MODE).unwrap(), mode_only);
			assert!(snapshot(&meta, 0x4000_0000).is_none());
		}
	}

	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	#[test]
	fn observes_what_a_read_depends_on_and_notices_each_change() {
		let dir = temp("observe");
		let file = dir.join("fixture");
		let at = |line: String| entry(&line).observe(None);
		let open = format!("open 0 {} flags=0x80000", file.display());
		let missing = format!("stat 2 {}", file.display());
		let stat = format!("stat 0 {}", file.display());
		let list = format!("opendir 0 {}", dir.display());
		// A path that is missing stays missing until it exists.
		assert_eq!(at(missing.clone()).unwrap(), "error 2");
		assert_eq!(at(open.clone()).unwrap(), "error 2");
		let empty = at(list.clone()).unwrap();
		std::fs::write(&file, "one").unwrap();
		assert_ne!(at(missing).unwrap(), "error 2");
		let mut descriptor = open_target(&file, true).unwrap();
		assert!(entry(&open).observe(Some(&descriptor)).is_ok());
		descriptor.mount ^= 1;
		assert!(entry(&open).observe(Some(&descriptor)).is_err());
		let one = (at(open.clone()).unwrap(), at(stat.clone()).unwrap());
		assert_ne!(at(list.clone()).unwrap(), empty);
		// Contents, and metadata with them, follow the file.
		std::fs::write(&file, "two").unwrap();
		assert_ne!(at(open.clone()).unwrap(), one.0);
		std::fs::write(&file, "one").unwrap();
		assert_eq!(at(open.clone()).unwrap(), one.0);
		// A hard link changes what stat returns while leaving both the size and mtime alone.
		let before = at(stat.clone()).unwrap();
		let alias = dir.join("alias");
		std::fs::hard_link(&file, &alias).unwrap();
		assert_ne!(at(stat).unwrap(), before);
		// The path chosen by an open matters even when both names lead to the same inode.
		let redirect = dir.join("redirect");
		std::os::unix::fs::symlink(&file, &redirect).unwrap();
		let open_redirect = format!("open 0 {} flags=0x80000", redirect.display());
		let before = at(open_redirect.clone()).unwrap();
		std::fs::remove_file(&redirect).unwrap();
		std::os::unix::fs::symlink(&alias, &redirect).unwrap();
		assert_ne!(at(open_redirect).unwrap(), before);
		std::fs::remove_file(redirect).unwrap();
		std::fs::remove_file(alias).unwrap();
		// A listing follows names, not contents.
		let listed = at(list.clone()).unwrap();
		std::fs::write(&file, "three").unwrap();
		assert_eq!(at(list).unwrap(), listed);
		// A link's target.
		let link = dir.join("link");
		std::os::unix::fs::symlink("a", &link).unwrap();
		let target = at(format!("readlink 0 {} -> a", link.display())).unwrap();
		std::fs::remove_file(&link).unwrap();
		std::os::unix::fs::symlink("b", &link).unwrap();
		assert_ne!(at(format!("readlink 0 {} -> a", link.display())).unwrap(), target);
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn replays_only_the_quota_walks_leaf_in_a_new_scope() {
		let dir = temp("scopes");
		let old = dir.join("old.scope");
		let new = dir.join("new.scope");
		let controllers = |scope: &Path| scope.join("cgroup.controllers");
		let quota = |scope: &Path| scope.join("cpu.max");
		for scope in [&old, &new] {
			std::fs::create_dir(scope).unwrap();
			std::fs::write(controllers(scope), "cpu memory").unwrap();
			std::fs::write(quota(scope), "200000 100000").unwrap();
		}
		let stat = entry(&format!("stat 0 {}", controllers(&old).display()));
		let open = entry(&format!("open 0 {} flags=0x80000", quota(&old).display()));
		let fd_stat = entry(&format!("fstat 0 {} flags=0x1100", quota(&old).display()));
		let kept = cgroup_quota(&old).unwrap();
		assert_eq!(open.observe_scoped(Some(&old), None).unwrap(), kept);
		#[cfg(all(target_os = "linux", target_env = "gnu"))]
		{
			let descriptor = open_target(&quota(&old), true).unwrap();
			assert_eq!(open.observe_scoped(Some(&old), Some(&descriptor)).unwrap(), kept);
			assert!(open.observe_scoped(Some(&new), Some(&descriptor)).is_err());
			assert_ne!(open.observe(Some(&descriptor)).unwrap(), kept);
		}
		std::fs::remove_dir_all(&old).unwrap();
		#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
		assert_eq!(stat.observe(None).unwrap(), "error 2");
		assert_eq!(stat.observe_scoped(Some(&new), None).unwrap(), "present");
		assert_eq!(open.observe_scoped(Some(&new), None).unwrap(), kept);
		assert_eq!(fd_stat.observe_scoped(Some(&new), None).unwrap(), kept);
		std::fs::write(quota(&new), "100000 100000").unwrap();
		assert_ne!(open.observe_scoped(Some(&new), None).unwrap(), kept);
		std::fs::remove_file(controllers(&new)).unwrap();
		assert_eq!(stat.observe_scoped(Some(&new), None).unwrap(), "error 2");
		assert!(open.observe_scoped(Some(&dir.join("moved/other.scope")), None).is_err());
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn refuses_what_it_cannot_observe_again() {
		for line in [
			"open 0 /tmp/x flags=0x41",
			"fopen 0 /tmp/x mode=w",
			"fopen 0 /tmp/x mode=r+",
			"open 0 /dev/null",
			"open 0 relative/path",
			"open 0 ?",
			"access 0 /tmp/x",
			"faccessat 0  mode=4 flags=0x1000",
			"statx 0 /tmp/x",
			"recvfrom 0 /tmp/x",
		] {
			assert!(entry(line).observe(None).is_err(), "{line}");
		}
		assert!(entry("open 0 /dev/null flags=0x80000").observe(None).is_err());
	}

	#[test]
	fn a_record_round_trips_exactly() {
		let found = Found {
			name: "a::b[1 2]".to_owned(),
			count: 1234,
			threaded: false,
			libc: Some("static".to_owned()),
			details: vec![
				Measure::new("instructions", 1234.0, "instructions"),
				Measure {
					spread: Some((0.1, 0.3)),
					..Measure::new("x", 0.2, "%")
				},
			],
			throughput: Some(metrics::Throughput::Items(7)),
			allocs: Some(heap::Allocs::Counted {
				measures: vec![Measure::new("alloc_count", 3.0, "allocations")],
				profile: None,
			}),
			heap_input_error: None,
			functions: callgrind::Functions::from([(
				callgrind::Function {
					name: "f".to_owned(),
					object: "o".to_owned(),
				},
				callgrind::Costs([1; callgrind::EVENTS.len()]),
			)]),
			callers: callgrind::Callers::from([(
				callgrind::Function {
					name: "f".to_owned(),
					object: "o".to_owned(),
				},
				BTreeMap::from([(
					callgrind::Function {
						name: "g".to_owned(),
						object: "bench".to_owned(),
					},
					callgrind::Call {
						count: 3,
						costs: callgrind::Costs([2; callgrind::EVENTS.len()]),
					},
				)]),
			)]),
			stacks: sites::Stacks::from([(
				vec![
					sites::Frame {
						name: "alloc".to_owned(),
						system: true,
					},
					sites::Frame {
						name: "caller".to_owned(),
						system: false,
					},
				],
				4,
			)]),
			inputs: inputs::Trace {
				env: BTreeMap::from([("A".to_owned(), BTreeSet::from([None, Some("x".to_owned())]))]),
				first: BTreeMap::from([("A".to_owned(), BTreeSet::from([None]))]),
				files: BTreeSet::from(["stat 0 /etc".to_owned()]),
				window: true,
				processes: 1,
				..Default::default()
			},
		};
		let back = decode(&encode(&found).unwrap()).unwrap();
		assert_eq!(encode(&back).unwrap(), encode(&found).unwrap());
		assert_eq!((back.count, back.details.len(), back.functions.len()), (1234, 2, 1));
		assert_eq!(back.stacks, found.stacks);
		assert_eq!(back.callers, found.callers);
		assert_eq!(back.details[1].spread, Some((0.1, 0.3)));
		assert_eq!(back.allocs, found.allocs);
		assert_eq!(back.throughput, found.throughput);
		let mut nan = found;
		nan.details[0].value = f64::NAN;
		assert!(encode(&nan).is_err());
	}

	#[test]
	fn a_variable_is_its_value_or_unset() {
		let env = BTreeMap::from([(OsString::from("A"), OsString::from("1"))]);
		assert_eq!(value(&env, "B"), "unset");
		assert_ne!(
			value(&env, "A"),
			value(&BTreeMap::from([("A".into(), "2".into())]), "A")
		);
		assert_ne!(value(&env, "A"), "unset");
	}

	#[test]
	fn prunes_the_records_of_a_checkout_that_is_gone() {
		let dir = temp("prune");
		let alive = temp("prune-alive");
		for (name, whose) in [
			("gone", Some(dir.join("deleted"))),
			("alive", Some(alive.clone())),
			("writing", None),
		] {
			std::fs::create_dir_all(dir.join(name)).unwrap();
			std::fs::write(dir.join(name).join("a.json"), "{}").unwrap();
			if let Some(whose) = whose {
				std::fs::write(dir.join(name).join(WHERE), whose.as_os_str().as_encoded_bytes()).unwrap();
			}
		}
		prune(&dir).unwrap();
		assert!(!dir.join("gone").exists());
		assert!(dir.join("alive/a.json").exists() && dir.join("writing/a.json").exists());
		std::fs::remove_dir_all(&dir).unwrap();
		std::fs::remove_dir_all(&alive).unwrap();
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn lists_the_libraries_a_program_loads() {
		let exe = std::env::current_exe().unwrap();
		let env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
		// The test binary is dynamically linked, with libc at least; a program that is no ELF has none.
		assert!(libraries(&exe, Path::new("/"), &env).is_ok());
		assert!(libraries(Path::new("/nonexistent/program"), Path::new("/"), &env).is_err());
		// A loader is named, and a file that is no executable names none.
		assert!(
			interpreter(&exe)
				.unwrap()
				.is_some_and(|loader| loader.contains("ld-linux"))
		);
		assert!(interpreter(Path::new("/etc/hostname")).is_err());
	}
}
