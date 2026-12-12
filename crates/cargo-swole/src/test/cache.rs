//! The test cache: a batch whose every test passed in the hermetic sandbox, under the preload's
//! clock and randomness, is recorded with the files its processes observed, here and in mbx's
//! remote cache, and a later run that would launch the same batch of the same binary, whose
//! observed files still hold what they held, replays the pass instead.
//!
//! A batch is found in two steps, as mbx finds a build: its task identity (the binary's loaded
//! ELF image, the batch, and how it runs) selects a manifest of the input sets earlier passes
//! observed, and the first set the workspace still matches names the action whose result is the
//! pass. Inputs are named relative to the workspace and the target directory, so another checkout
//! of the same commit, at another path, finds the same passes.
//!
//! What the cache cannot key fails the batch rather than being cached unseen: a read outside the
//! workspace, its temporary directory and the host's immutable system paths, a raw directory
//! enumeration, and a program the preload cannot follow. A file the test reached by a path the
//! preload does not see, such as through glibc's internal opens or io_uring, is outside what any
//! preload can observe. Two host probes are exempt: `/dev/sysgenid`, which a pass keys on the
//! existence of, and a missing `lib.rs` or `main.rs` directly in a workspace ancestor.
//!
//! The same two steps find a build's package manifests (packages.rs), whose inputs are the files
//! and variables a build read, and whose results name the test binaries it made.

use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::libtest::Status;
use crate::cargo::resolve;
#[cfg(test)]
use crate::mbx::Remote;
use crate::task_cache::{Input, Key, TaskCache};

/// Names the scheme every key and blob below follows; a change to any of them changes it.
const SCHEMA: &str = "swole-test-v2";

/// Logical observation path for a batch that opened its own test executable for content (including
/// via `/proc/self/exe` or `/proc/thread-self/exe`), validated against the selected binary's full
/// file digest.
const SELF_EXE: &str = "self:exe";

/// The adapter that owns a prediction's payload.
const ADAPTER: &str = "swole-test";

/// What a workspace path is written as in a key.
const WORKSPACE: &str = "${workspace}";

/// What a target-directory path is written as in a key.
const TARGET: &str = "${target}";

/// Paths outside the workspace a test may read without moving its result: immutable system and
/// toolchain files, and the parts of the host's own files `std` and `tokio` read about the
/// process itself. Each holds its whole subtree.
const SYSTEM: &[&str] = &[
	"/nix/store",
	"/usr",
	"/lib",
	"/lib32",
	"/lib64",
	"/bin",
	"/sbin",
	"/etc/ld.so.cache",
	"/etc/ld.so.preload",
	"/etc/ld.so.conf",
	"/etc/ld.so.conf.d",
	"/etc/localtime",
	"/etc/hosts",
	"/etc/host.conf",
	"/etc/nsswitch.conf",
	"/etc/resolv.conf",
	"/etc/gai.conf",
	"/etc/services",
	"/etc/protocols",
	"/etc/ssl",
	"/etc/pki",
];

/// Pseudo-filesystem paths a test may read, by the name it used, since the runner resolving
/// `/proc/self` would find its own process.
const PSEUDO: &[&str] = &[
	"/proc/self",
	"/proc/thread-self",
	"/sys/fs/cgroup",
	"/sys/devices/system/cpu",
	"/dev/null",
	"/dev/zero",
	"/dev/full",
];

/// The device `aws-lc` probes for virtual-machine snapshots. The sandbox lets a test stat it but
/// not open it, so a test cannot read it, yet whether it exists changes the errno of that open, so
/// a pass keys on whether it does here.
const SYSGENID: &str = "/dev/sysgenid";

/// Source files `proptest` looks for in every ancestor of the workspace, which a test cannot
/// depend on missing.
const ANCESTOR_SOURCES: &[&str] = &["lib.rs", "main.rs"];

/// The roots a key names paths under, each as Cargo spells it and as it resolves.
pub(crate) struct Roots {
	/// The target directory's spellings, before the workspace's, which it may lie within; none
	/// until it is known.
	target: Vec<PathBuf>,
	workspace: Vec<PathBuf>,
}

impl Roots {
	pub(crate) fn new(workspace: &Path, target: Option<&Path>) -> Result<Self, String> {
		let canonical = workspace
			.canonicalize()
			.map_err(|e| format!("cannot resolve {}: {e}", workspace.display()))?;
		let mut roots = Self {
			target: Vec::new(),
			workspace: spellings(clean(workspace), canonical),
		};
		if let Some(target) = target {
			roots.set_target(target);
		}
		Ok(roots)
	}

	/// Names `target` the target directory, which a fresh checkout has yet to create.
	pub(super) fn set_target(&mut self, target: &Path) {
		self.target = spellings(clean(target), resolve(target));
	}

	/// The checkout's path, in each spelling.
	pub(crate) fn checkout(&self) -> &[PathBuf] {
		&self.workspace
	}

	/// The target directory's path, in each spelling.
	pub(crate) fn target(&self) -> &[PathBuf] {
		&self.target
	}

	fn named(&self) -> impl Iterator<Item = (&Path, &'static str)> {
		let target = self.target.iter().map(|path| (path.as_path(), TARGET));
		target.chain(self.workspace.iter().map(|path| (path.as_path(), WORKSPACE)))
	}

	/// `path` under its root's placeholder, when it is under one.
	pub(crate) fn relative(&self, path: &Path) -> Option<String> {
		self.named().find_map(|(root, name)| {
			let rest = path.strip_prefix(root).ok()?;
			let rest = rest.to_str()?;
			Some(match rest.is_empty() {
				true => name.to_owned(),
				false => format!("{name}/{rest}"),
			})
		})
	}

	/// `path` under the workspace's placeholder, when it is under the workspace, as the target
	/// directory is named before it is known.
	pub(super) fn in_workspace(&self, path: &Path) -> Option<String> {
		let rest = self.workspace.iter().find_map(|root| path.strip_prefix(root).ok())?;
		Some(format!("{WORKSPACE}/{}", rest.to_str()?))
	}

	/// The path a placeholder `named` stands for here, or `named` itself when it is absolute.
	pub(crate) fn absolute(&self, named: &str) -> Option<PathBuf> {
		if named.starts_with('/') {
			return Some(PathBuf::from(named));
		}
		let (root, rest) = match named.split_once('/') {
			Some((root, rest)) => (root, rest),
			None => (named, ""),
		};
		let base = match root {
			WORKSPACE => self.workspace.first()?,
			TARGET => self.target.first()?,
			_ => return None,
		};
		Some(if rest.is_empty() { base.clone() } else { base.join(rest) })
	}

	/// `text` with every root's path in it replaced by its placeholder, so a value that names the
	/// checkout, such as `CARGO_MANIFEST_DIR`, keys the same from every checkout.
	pub(crate) fn portable(&self, text: &str) -> String {
		let mut text = text.to_owned();
		for (root, name) in self.named() {
			if let Some(root) = root.to_str() {
				text = text.replace(root, name);
			}
		}
		text
	}
}

/// The batch's selected test executable, in each spelling it can be opened under.
struct Executable {
	paths: Vec<PathBuf>,
	relative: Option<String>,
}

impl Executable {
	fn new(roots: &Roots, path: &Path) -> Self {
		let cleaned = clean(path);
		let resolved = resolve(&cleaned);
		let relative = roots.relative(&cleaned).or_else(|| roots.relative(&resolved));
		Self {
			paths: spellings(cleaned, resolved),
			relative,
		}
	}

	fn matches(&self, roots: &Roots, path: &Path) -> bool {
		self.paths.iter().any(|candidate| candidate == path)
			|| self
				.relative
				.as_ref()
				.is_some_and(|relative| roots.relative(path).as_deref() == Some(relative.as_str()))
	}
}

/// A path as it is spelled and as it resolves, once each.
fn spellings(spelled: PathBuf, resolved: PathBuf) -> Vec<PathBuf> {
	let mut all = vec![spelled, resolved];
	all.dedup();
	all
}

/// `path` without `.` components, repeated separators or a trailing one, which name the same file
/// whatever the filesystem holds; `..` stays, since only the filesystem can say what it names.
fn clean(path: &Path) -> PathBuf {
	path.components().filter(|part| *part != Component::CurDir).collect()
}

/// The CPU's instruction-set features, as Linux reports them, sorted: a test can check one and
/// pass vacuously where it is missing, so a pass counts only on a CPU with the same.
pub(super) fn cpu() -> Result<String, String> {
	let info = std::fs::read_to_string("/proc/cpuinfo").map_err(|e| format!("cannot read /proc/cpuinfo: {e}"))?;
	let flags = info
		.lines()
		.find_map(|line| {
			let (name, value) = line.split_once(':')?;
			matches!(name.trim(), "flags" | "Features").then_some(value)
		})
		.ok_or("/proc/cpuinfo lists no CPU features, which the test cache keys passes by: pass --no-cache")?;
	let mut flags: Vec<&str> = flags.split_whitespace().collect();
	flags.sort_unstable();
	flags.dedup();
	Ok(flags.join(" "))
}

/// Whether a test in the sandbox can set up an io_uring, which a test can probe and pass
/// vacuously without, as it can a CPU feature. The probe runs in a user namespace of its own, as
/// the sandbox runs a test: under `kernel.io_uring_disabled` 1 that loses a privileged runner's
/// `CAP_SYS_ADMIN` and keeps a member of `kernel.io_uring_group` its group, as the test does.
/// A host that cannot create one cannot sandbox a test either.
pub(crate) fn io_uring() -> Result<bool, String> {
	#[cfg(target_os = "linux")]
	{
		// SAFETY: the child makes only raw system calls before it exits, as a fork of a process
		// that may have other threads must.
		let pid = unsafe { libc::fork() };
		if pid == 0 {
			// SAFETY: unshare, io_uring_setup (writing at most the io_uring_params `params`
			// holds), and _exit, each async-signal-safe.
			unsafe {
				if libc::unshare(libc::CLONE_NEWUSER) == -1 {
					libc::_exit(2);
				}
				let mut params = [0u8; 120];
				let fd = libc::syscall(libc::SYS_io_uring_setup, 1u32, params.as_mut_ptr());
				libc::_exit(i32::from(fd < 0));
			}
		}
		if pid == -1 {
			return Err(format!("cannot probe io_uring: {}", std::io::Error::last_os_error()));
		}
		let mut status = 0;
		// SAFETY: the child just forked, which only this waits for.
		while unsafe { libc::waitpid(pid, &mut status, 0) } == -1 {
			let err = std::io::Error::last_os_error();
			if err.kind() != std::io::ErrorKind::Interrupted {
				return Err(format!("cannot probe io_uring: {err}"));
			}
		}
		match libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)) {
			Some(0) => Ok(true),
			Some(1) => Ok(false),
			_ => Err(
				"cannot probe io_uring in a user namespace, as the sandbox runs tests: allow unprivileged user \
				 namespaces for swole or pass --no-sandbox"
					.to_owned(),
			),
		}
	}
	#[cfg(not(target_os = "linux"))]
	Ok(false)
}

/// The test cache's store, with the roots its keys name paths by: all a build's package manifests
/// need, which no test-execution setting keys.
pub(crate) struct Store {
	tasks: TaskCache,
	roots: Roots,
}

impl Store {
	/// The test cache's store on this host, naming paths by `roots`.
	pub(crate) fn open(roots: Roots) -> Result<Self, String> {
		Ok(Self {
			tasks: TaskCache::new(crate::cache()?.join("test"), ADAPTER)?,
			roots,
		})
	}

	pub(crate) fn roots(&self) -> &Roots {
		&self.roots
	}

	pub(super) fn roots_mut(&mut self) -> &mut Roots {
		&mut self.roots
	}

	/// The key of a build's manifest of `package`, built as `vars` and `env` say.
	pub(super) fn package_key(
		&self,
		package: &str,
		mut vars: serde_json::Map<String, Value>,
		env: BTreeMap<String, Value>,
	) -> Key {
		vars.insert("schema".to_owned(), super::packages::SCHEMA.into());
		Key::new("swole test build", &[package.to_owned()], vars, env)
	}

	/// What `accept` makes of the output an earlier run of `key`'s task recorded, from the first
	/// of its input sets that still holds, here or else on the remote.
	pub(super) fn find<T>(&self, key: &Key, accept: impl Fn(&[String]) -> Option<T>) -> Result<Option<T>, String> {
		self.find_with(key, None, accept)
	}

	fn find_with<T>(
		&self,
		key: &Key,
		executable: Option<&Path>,
		accept: impl Fn(&[String]) -> Option<T>,
	) -> Result<Option<T>, String> {
		self.tasks
			.find(key, |input| self.current(input, executable), |_, lines| accept(lines))
	}

	/// What `input` holds now, observed as it was when recorded.
	fn current(&self, input: &Input, executable: Option<&Path>) -> Option<String> {
		if input.path == SELF_EXE {
			return executable.map(|exe| observe(exe, false));
		}
		current(&self.roots, input)
	}

	/// Records that `key`'s task printed `output` in `elapsed`, having observed `inputs`: here, and
	/// on the remote where this host publishes.
	pub(super) fn store(
		&self,
		key: &Key,
		inputs: &[Input],
		output: &[String],
		elapsed: Duration,
	) -> Result<(), String> {
		self.tasks.store(key, inputs, output, elapsed)
	}
}

/// What every batch key of a run shares, beside the store.
pub(crate) struct Cache {
	store: Store,
	cpu: String,
	io_uring: bool,
	preload: String,
	timeout: Duration,
	ignored: bool,
	/// How many batches replayed a pass.
	pub(super) hits: AtomicUsize,
}

/// How an input's path is observed, which what it held says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
	/// A file's contents, or what else the path is.
	Plain,
	/// A directory's entries.
	Listing,
	/// Everything under a directory, as Cargo checks a build script's `rerun-if-changed` one.
	Tree,
	/// A package's files, as Cargo checks them for a build script that names none it reruns on.
	Package,
	/// A pure Cargo or rustc input's contents, as [`source`] observes it.
	Source,
	/// A pure Cargo or rustc input directory's entries, as [`source`] observes it.
	SourceListing,
}

impl Mode {
	fn of(seen: &str) -> Self {
		match seen.split_once(':').map(|(kind, _)| kind) {
			Some("list") => Self::Listing,
			Some("tree") => Self::Tree,
			Some("package") => Self::Package,
			Some("source") => Self::Source,
			Some("srclist") => Self::SourceListing,
			_ => Self::Plain,
		}
	}
}

/// What a batch's processes observed, from the preload's trace.
pub(super) struct Trace {
	pub(super) records: Vec<u8>,
	/// The batch's own temporary directory, which nothing outside it sees.
	pub(super) tmp: PathBuf,
}

/// What a passing batch observed and produced, ready to record.
pub(super) struct Pass<'a> {
	pub(super) executable: &'a Path,
	pub(super) traces: &'a [Trace],
	pub(super) host: &'a [PathBuf],
	pub(super) statuses: &'a [(String, Status)],
	pub(super) since: SystemTime,
	pub(super) elapsed: Duration,
}

/// What a test binary's launch adds to a key.
pub(super) struct Launch<'a> {
	pub(super) hash: &'a str,
	pub(super) triple: &'a str,
	pub(super) dir: &'a str,
	/// Its environment, as [`Cache::environment`] gives it.
	pub(super) env: &'a BTreeMap<String, String>,
}

impl Cache {
	/// The cache of a run with `options`, keying the preload at `preload` and whether tests can set
	/// up an io_uring, as [`io_uring`] says.
	pub(super) fn new(roots: Roots, preload: &Path, io_uring: bool, options: &super::Options) -> Result<Self, String> {
		let preload = std::fs::read(preload).map_err(|e| format!("cannot read {}: {e}", preload.display()))?;
		Ok(Self {
			store: Store::open(roots)?,
			cpu: cpu()?,
			io_uring,
			preload: blake3::hash(&preload).to_hex().to_string(),
			timeout: options.timeout,
			ignored: options.ignored,
			hits: AtomicUsize::new(0),
		})
	}

	#[cfg(test)]
	pub(super) fn with(store: &Path, remote: Option<Remote>, roots: Roots) -> Self {
		Self {
			store: Store {
				tasks: TaskCache::with(store.to_owned(), ADAPTER, remote).unwrap(),
				roots,
			},
			cpu: "avx2 sse2".to_owned(),
			io_uring: true,
			preload: "preload".to_owned(),
			timeout: Duration::from_secs(60),
			ignored: false,
			hits: AtomicUsize::new(0),
		}
	}

	pub(crate) fn roots(&self) -> &Roots {
		&self.store.roots
	}

	/// The store, which a build's package manifests are found and recorded in.
	pub(super) fn store(&self) -> &Store {
		&self.store
	}

	pub(super) fn store_mut(&mut self) -> &mut Store {
		&mut self.store
	}

	/// A launch's environment `env` as a key holds it: each value a digest, as [`variable`] takes
	/// it, so no value, a credential's included, is ever stored or published.
	pub(super) fn environment(&self, env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
		env.iter()
			.map(|(name, value)| (name.clone(), variable(&self.store.roots, Some(value))))
			.collect()
	}

	/// The key of running `tests` of the binary `launch` describes.
	pub(super) fn key(&self, launch: &Launch, tests: &[String]) -> Key {
		// A backtrace prints only when a test panics, and a batch whose test panicked is never
		// recorded, so the caller's `RUST_BACKTRACE` neither splits nor misses the cache.
		let env: BTreeMap<String, Value> = launch
			.env
			.iter()
			.filter(|(name, _)| name.as_str() != "RUST_BACKTRACE")
			.map(|(name, value)| (name.clone(), Value::from(value.as_str())))
			.collect();
		// The host's CPU, the preload, and how tests run, beside the batch's own launch.
		let Value::Object(vars) = json!({
			"binary": launch.hash,
			"cpu": self.cpu,
			"dir": self.store.roots.portable(launch.dir),
			"ignored": self.ignored.to_string(),
			"io_uring": self.io_uring.to_string(),
			"preload": self.preload,
			"schema": SCHEMA,
			"target": launch.triple,
			"timeout_ns": self.timeout.as_nanos().to_string(),
		}) else {
			unreachable!()
		};
		Key::new("swole test", tests, vars, env)
	}

	/// Each test of `key`'s batch with the status an earlier pass gave it, when one still holds:
	/// its inputs hold what they held. `executable` is the selected test binary on disk, or `None`
	/// during pre-build replay (which treats any `self:exe` observation as a miss).
	pub(super) fn lookup(&self, key: &Key, executable: Option<&Path>) -> Result<Option<Vec<(String, Status)>>, String> {
		let found = self.store.find_with(key, executable, |lines| {
			let replayed = statuses(lines)?;
			// A result for any other set of tests is not this batch's.
			let names: Vec<&String> = replayed.iter().map(|(name, _)| name).collect();
			(names == key.run.iter().collect::<Vec<_>>()).then_some(replayed)
		})?;
		if found.is_some() {
			self.hits.fetch_add(1, Ordering::Relaxed);
		}
		Ok(found)
	}

	/// Records that `key`'s batch passed as `pass` describes, in which paths under `pass.host`,
	/// the launch's library and program paths, key nothing: here, and on the remote where this host
	/// publishes. Errs, naming what it observed, when the cache cannot key what it observed, which
	/// fails the batch.
	pub(super) fn record(&self, key: &Key, pass: Pass<'_>) -> Result<(), String> {
		let inputs = self.inputs(pass.traces, pass.host, pass.executable)?;
		if let Some(input) = self.unsettled(&inputs, pass.since) {
			eprintln!(
				"swole: {} changed while a batch that read it ran, so its pass is not cached",
				input.path
			);
			return Ok(());
		}
		let output: Vec<String> = pass
			.statuses
			.iter()
			.map(|(name, status)| {
				let status = match status {
					Status::Ok => "ok",
					Status::Ignored => "ignored",
					Status::Failed => unreachable!("only a passing batch is recorded"),
				};
				format!("test {name} ... {status}")
			})
			.collect();
		self.store.store(key, &inputs, &output, pass.elapsed)
	}

	/// Records that `key`'s task printed `output` in `elapsed`, having observed `inputs`: here, and
	/// on the remote where this host publishes.
	/// The first of `inputs` in the workspace that changed after `since`, whose contents now a task
	/// that started then may not have read. The target directory's are Cargo's, which the build
	/// that wrote them finished before. Linux stamps a change by a clock up to a tick behind, so one
	/// in the first tick after `since`, before the task could start reading, may pass.
	pub(super) fn unsettled<'a>(&self, inputs: &'a [Input], since: SystemTime) -> Option<&'a Input> {
		unsettled(&self.store.roots, inputs, since, true)
	}

	/// What the batch observed, as inputs, or why the cache cannot key it.
	fn inputs(&self, traces: &[Trace], host: &[PathBuf], executable: &Path) -> Result<Vec<Input>, String> {
		let exe = Executable::new(&self.store.roots, executable);
		let mut paths: BTreeMap<String, bool> = BTreeMap::new();
		let mut refused = Vec::new();
		for trace in traces {
			for record in trace
				.records
				.split(|byte| *byte == 0)
				.filter(|record| !record.is_empty())
			{
				let (&tag, raw) = record.split_first().expect("the record is not empty");
				let raw = Path::new(std::ffi::OsStr::from_bytes(raw));
				match self.classify(tag, raw, &trace.tmp, host, &exe) {
					Ok(Some((path, listing))) => *paths.entry(path).or_default() |= listing,
					Ok(None) => {}
					Err(why) => refused.push(why),
				}
			}
		}
		if !refused.is_empty() {
			refused.sort();
			refused.dedup();
			let shown = refused.len().min(10);
			let more = match refused.len() - shown {
				0 => String::new(),
				n => format!("\n  and {n} more"),
			};
			return Err(format!(
				"the test cache cannot key what it did, so its pass cannot be cached: fix it, or pass --no-cache:\n  {}{more}",
				refused[..shown].join("\n  ")
			));
		}
		let mut inputs: Vec<Input> = paths
			.into_iter()
			.map(|(path, listing)| {
				let seen = if path == SELF_EXE {
					observe(executable, false)
				} else {
					let absolute = self.store.roots.absolute(&path).expect("an input is under a root");
					observe(&absolute, listing)
				};
				Input { seen, path }
			})
			.collect();
		inputs.sort();
		Ok(inputs)
	}

	/// What a trace record says to key: a path and whether its listing was read, nothing for a
	/// path that cannot move the result, or why the cache cannot key it.
	fn classify(
		&self,
		tag: u8,
		raw: &Path,
		tmp: &Path,
		host: &[PathBuf],
		exe: &Executable,
	) -> Result<Option<(String, bool)>, String> {
		let shown = raw.display();
		if !raw.is_absolute() {
			return Err(format!("the preload traced a relative path, {shown}"));
		}
		let path = clean(raw);
		if tag == b'X' {
			return Err(format!(
				"ran {shown} without the test preload: a static, setuid or file-capability program, or one given an \
				 environment without the preload's variables"
			));
		}
		if path == Path::new(SYSGENID) && matches!(tag, b'F' | b'M' | b'O') {
			return Ok(Some((SYSGENID.to_owned(), false)));
		}
		if path.starts_with("/proc") || path.starts_with("/sys") || path.starts_with("/dev") {
			if PSEUDO.iter().any(|allowed| path.starts_with(allowed)) {
				return Ok(None);
			}
			if path == Path::new("/dev/urandom") || path == Path::new("/dev/random") {
				return Err(format!(
					"read {shown}, which bypasses the preload's deterministic randomness: draw from getrandom, as std and rand do"
				));
			}
			return Err(format!("read {shown}, a host file outside the workspace"));
		}
		// A shell or `git` looking for the directory it runs in stats each of the checkout's ancestors,
		// which no two checkouts share and whose existence a test cannot depend on.
		if self
			.store
			.roots
			.workspace
			.iter()
			.any(|root| root.starts_with(&path) && *root != path)
		{
			return Ok(None);
		}
		// `proptest` probes each ancestor for the source file of the crate it finds a failure in.
		if tag == b'M'
			&& path
				.file_name()
				.is_some_and(|name| ANCESTOR_SOURCES.iter().any(|source| name == *source))
			&& path.parent().is_some_and(|parent| {
				self.store
					.roots
					.workspace
					.iter()
					.any(|root| root.starts_with(parent) && root != parent)
			}) {
			return Ok(None);
		}
		if path.starts_with(tmp) {
			return Ok(None);
		}
		let resolved = resolve(&path);
		if tag == b'O' && (exe.matches(&self.store.roots, &path) || exe.matches(&self.store.roots, &resolved)) {
			return Ok(Some((SELF_EXE.to_owned(), false)));
		}
		let allowed = |path: &Path| {
			path.starts_with(tmp)
				|| SYSTEM.iter().any(|allowed| path.starts_with(allowed))
				|| host.iter().any(|dir| path.starts_with(dir))
		};
		let named = self
			.store
			.roots
			.relative(&path)
			.or_else(|| self.store.roots.relative(&resolved));
		let Some(named) = named else {
			return match allowed(&path) || allowed(&resolved) {
				true => Ok(None),
				false => Err(format!("read {shown}, a host file outside the workspace")),
			};
		};
		if self.store.roots.relative(&resolved).is_none() && !allowed(&resolved) {
			return Err(format!(
				"read {shown}, which leads outside the workspace, to {}",
				resolved.display()
			));
		}
		match tag {
			b'G' => Err(format!(
				"listed {named} with a raw getdents64, whose order and entries the preload cannot track: use readdir, as std::fs::read_dir does"
			)),
			b'F' | b'M' | b'O' => Ok(Some((named, false))),
			b'D' => Ok(Some((named, true))),
			tag => Err(format!("the preload traced {shown} with an unknown tag {tag}")),
		}
	}
}

pub(crate) fn current(roots: &Roots, input: &Input) -> Option<String> {
	if let Some(name) = input.path.strip_prefix("env:") {
		return Some(variable(roots, std::env::var(name).ok().as_deref()));
	}
	let path = roots.absolute(&input.path)?;
	Some(match Mode::of(&input.seen) {
		Mode::Plain => observe(&path, false),
		Mode::Listing => observe(&path, true),
		Mode::Tree => tree(&path, false, roots),
		Mode::Package => tree(&path, true, roots),
		Mode::Source => source(&path, false),
		Mode::SourceListing => source(&path, true),
	})
}

/// The first observation whose file or selected descendants changed after the build started.
pub(crate) fn unsettled<'a>(
	roots: &Roots,
	inputs: &'a [Input],
	since: SystemTime,
	workspace_only: bool,
) -> Option<&'a Input> {
	// A change's time, which no one can set back as they can a modification's.
	let changed = |metadata: &std::fs::Metadata| {
		std::time::UNIX_EPOCH
			+ Duration::new(
				u64::try_from(metadata.ctime()).unwrap_or(0),
				u32::try_from(metadata.ctime_nsec()).unwrap_or(0),
			) > since
	};
	let after = |path: &Path| touched(path, &changed);
	inputs.iter().find(|input| {
		if workspace_only && !input.path.starts_with(WORKSPACE) {
			return false;
		}
		let Some(path) = roots.absolute(&input.path) else {
			return false;
		};
		match Mode::of(&input.seen) {
			Mode::Plain | Mode::Listing | Mode::Source | Mode::SourceListing => after(&path),
			Mode::Tree | Mode::Package => {
				after(&path)
					|| walk(&path, Mode::of(&input.seen) == Mode::Package, roots, |_, full, _| {
						!after(full)
					})
					.is_err()
			}
		}
	})
}

/// Whether `path` changed, as `changed` says of its metadata: what it leads to, each link the
/// filesystem follows on the way there, in any component, or where a component is missing, the
/// directory that lacks it, which removing it changes, and where one is neither a directory nor a
/// link, that one, past which the lookup fails. The directories it only passes through are
/// not checked, since adding a file beside a fixture changes those.
fn touched(path: &Path, changed: &dyn Fn(&std::fs::Metadata) -> bool) -> bool {
	use std::path::Component;
	// The components left to resolve, the next one last.
	let mut rest: Vec<std::ffi::OsString> = Vec::new();
	let push = |rest: &mut Vec<std::ffi::OsString>, path: &Path| {
		rest.extend(path.components().rev().map(|part| part.as_os_str().to_owned()));
	};
	push(&mut rest, path);
	let mut resolved = PathBuf::from(".");
	let mut links = 0;
	while let Some(part) = rest.pop() {
		match Path::new(&part).components().next() {
			Some(Component::RootDir | Component::Prefix(_)) => resolved = PathBuf::from(&part),
			Some(Component::ParentDir) => {
				resolved.pop();
			}
			Some(Component::Normal(name)) => {
				let next = resolved.join(name);
				let Ok(metadata) = std::fs::symlink_metadata(&next) else {
					return std::fs::metadata(&resolved).map_or(true, |metadata| changed(&metadata));
				};
				if metadata.is_dir() {
					resolved = next;
					continue;
				}
				// Where this is the path's end, or the kernel fails any component after it, `..`
				// included, with ENOTDIR.
				if !metadata.file_type().is_symlink() {
					return changed(&metadata);
				}
				// As many links as Linux follows before it gives up with ELOOP.
				links += 1;
				if changed(&metadata) || links > 40 {
					return true;
				}
				let Ok(target) = std::fs::read_link(&next) else {
					return true;
				};
				push(&mut rest, &target);
			}
			Some(Component::CurDir) | None => {}
		}
	}
	std::fs::metadata(&resolved).map_or(true, |metadata| changed(&metadata))
}

/// What `path` holds now, as an input records it: what [`held`] says, following symlinks, and
/// where `path` is itself a symlink, what it points to, which a test reading the link sees.
pub(super) fn observe(path: &Path, listing: bool) -> String {
	linked(path, held(path, listing, Bits::All))
}

/// What a pure Cargo or rustc input holds now, as [`observe`] says but keeping only the owner's
/// executable bit of a file's mode, as Git does, and none of a directory's: neither Cargo nor rustc
/// reads the rest, which follow the umask a checkout was written under, so two checkouts of one
/// commit share what it observes. What a build script watches keeps [`observe`]'s, since a script
/// can read and embed any of a path's mode.
pub(super) fn source(path: &Path, listing: bool) -> String {
	linked(path, held(path, listing, Bits::Exec))
}

/// Which of a file's or directory's permission bits [`held`] records.
#[derive(Clone, Copy)]
enum Bits {
	/// All of them, which a test can read.
	All,
	/// Only a file's owner executable bit.
	Exec,
}

/// `seen` with, where `path` is itself a symlink, what it points to.
fn linked(path: &Path, seen: String) -> String {
	match std::fs::symlink_metadata(path) {
		Ok(metadata) if metadata.file_type().is_symlink() => match std::fs::read_link(path) {
			Ok(link) => format!("{seen}|link:{}", link.display()),
			Err(err) => format!("{seen}|link-error:{:?}", err.kind()),
		},
		_ => seen,
	}
}

/// What `path` holds now, following symlinks: missing, a directory's permissions (with a digest
/// of its entries' names and types when `listing`), a file's digest, size and permissions, or
/// what else it is, keeping the permission `bits` say.
fn held(path: &Path, listing: bool, bits: Bits) -> String {
	let metadata = match std::fs::metadata(path) {
		Ok(metadata) => metadata,
		Err(err)
			if matches!(
				err.kind(),
				std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
			) =>
		{
			return "missing".to_owned();
		}
		Err(err) => return format!("error:{:?}", err.kind()),
	};
	// A test can check a path's permissions as well as what it holds.
	let mode = metadata.mode() & 0o7777;
	if metadata.is_dir() {
		if !listing {
			return match bits {
				Bits::All => format!("dir:{mode:o}"),
				Bits::Exec => "source:dir".to_owned(),
			};
		}
		let Ok(entries) = std::fs::read_dir(path) else {
			return "error:list".to_owned();
		};
		let mut names: Vec<(Vec<u8>, char)> = Vec::new();
		for entry in entries {
			let Ok(entry) = entry else {
				return "error:list".to_owned();
			};
			let kind = match entry.file_type() {
				Ok(kind) if kind.is_dir() => 'd',
				Ok(kind) if kind.is_file() => 'f',
				Ok(kind) if kind.is_symlink() => 'l',
				Ok(_) => 'o',
				Err(_) => return "error:list".to_owned(),
			};
			names.push((entry.file_name().into_encoded_bytes(), kind));
		}
		names.sort();
		let mut hash = blake3::Hasher::new();
		for (name, kind) in names {
			hash.update(&(name.len() as u64).to_le_bytes());
			hash.update(&name);
			hash.update(&[kind as u8]);
		}
		return match bits {
			Bits::All => format!("list:{}:{mode:o}", hash.finalize().to_hex()),
			Bits::Exec => format!("srclist:{}", hash.finalize().to_hex()),
		};
	}
	if metadata.is_file() {
		let mut hash = blake3::Hasher::new();
		return match hash.update_reader(match std::fs::File::open(path) {
			Ok(file) => file,
			Err(err) => return format!("error:{:?}", err.kind()),
		}) {
			Ok(_) => match bits {
				Bits::All => format!("file:{}:{}:{mode:o}", hash.finalize().to_hex(), metadata.len()),
				Bits::Exec => format!(
					"source:{}:{}:{}",
					hash.finalize().to_hex(),
					metadata.len(),
					if mode & 0o100 != 0 { 'x' } else { '-' }
				),
			},
			Err(err) => format!("error:{:?}", err.kind()),
		};
	}
	let kind = metadata.file_type();
	let kind = if kind.is_fifo() {
		"fifo"
	} else if kind.is_socket() {
		"socket"
	} else if kind.is_char_device() || kind.is_block_device() {
		"device"
	} else {
		"other"
	};
	format!("{kind}:{:o}", metadata.mode())
}

/// Everything under the directory `path` as one digest: what it and each entry below it hold,
/// with the entry's path, as [`observe`] says, never descending into the target directory or through a symlink.
/// As a `package`'s files, hidden entries and nested packages are left out, as Cargo leaves them
/// out of what a build script with no `rerun-if-changed` reruns on. Anything but a directory is
/// what [`observe`] says it is.
pub(super) fn tree(path: &Path, package: bool, roots: &Roots) -> String {
	let Ok(metadata) = std::fs::symlink_metadata(path) else {
		return observe(path, false);
	};
	if !metadata.is_dir() {
		return observe(path, false);
	}
	// A build script can read any directory's permissions as well as a file's, the root's included.
	let mut hash = blake3::Hasher::new();
	let root = observe(path, false);
	hash.update(&(root.len() as u64).to_le_bytes());
	hash.update(root.as_bytes());
	let walked = walk(path, package, roots, |rel, full, kind| {
		let seen = if kind.is_symlink() {
			match std::fs::read_link(full) {
				Ok(link) => format!("link:{}", link.display()),
				Err(_) => return false,
			}
		} else {
			observe(full, false)
		};
		let rel = rel.as_os_str().as_bytes();
		hash.update(&(rel.len() as u64).to_le_bytes());
		hash.update(rel);
		hash.update(&(seen.len() as u64).to_le_bytes());
		hash.update(seen.as_bytes());
		true
	});
	if walked.is_err() {
		return "error:list".to_owned();
	}
	let kind = if package { "package" } else { "tree" };
	format!("{kind}:{}", hash.finalize().to_hex())
}

/// Visits each entry under the directory `path`, in order, as [`tree`] keys them, with its path
/// relative to `path`, its own, and its type: every one but the target directory and, for a
/// `package`, hidden entries and nested packages. Errs where an entry cannot be read, or `visit`
/// returns false.
fn walk(
	path: &Path,
	package: bool,
	roots: &Roots,
	mut visit: impl FnMut(&Path, &Path, std::fs::FileType) -> bool,
) -> Result<(), ()> {
	let mut pending = vec![PathBuf::new()];
	while let Some(below) = pending.pop() {
		let dir = path.join(&below);
		let mut entries: Vec<_> = std::fs::read_dir(&dir)
			.map_err(|_| ())?
			.collect::<Result<_, _>>()
			.map_err(|_| ())?;
		entries.sort_by_key(std::fs::DirEntry::file_name);
		// Pushed in reverse, so the walk visits each directory's entries in order.
		let mut dirs = Vec::new();
		for entry in entries {
			let name = entry.file_name();
			let full = entry.path();
			if package && name.as_encoded_bytes().starts_with(b".") {
				continue;
			}
			if roots.target.contains(&full) {
				continue;
			}
			let kind = entry.file_type().map_err(|_| ())?;
			if kind.is_dir() && package && full.join("Cargo.toml").exists() {
				continue;
			}
			let rel = below.join(&name);
			if kind.is_dir() {
				dirs.push(rel.clone());
			}
			if !visit(&rel, &full, kind) {
				return Err(());
			}
		}
		pending.extend(dirs.into_iter().rev());
	}
	Ok(())
}

/// What a variable holds as an input records it: unset, or a digest of its value with the
/// checkout's paths replaced by their placeholders, so no value itself is stored.
pub(super) fn variable(roots: &Roots, value: Option<&str>) -> String {
	match value {
		None => "unset".to_owned(),
		Some(value) => format!("set:{}", blake3::hash(roots.portable(value).as_bytes()).to_hex()),
	}
}

/// The tests and statuses a pass's output lines name.
fn statuses(lines: &[String]) -> Option<Vec<(String, Status)>> {
	lines
		.iter()
		.map(|line| {
			let line = line.strip_prefix("test ")?;
			if let Some(name) = line.strip_suffix(" ... ok") {
				Some((name.to_owned(), Status::Ok))
			} else {
				Some((line.strip_suffix(" ... ignored")?.to_owned(), Status::Ignored))
			}
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cargo::Scratch;

	/// A workspace with a target directory inside it, as Cargo lays one out by default.
	fn workspace() -> (Scratch, Roots) {
		let scratch = Scratch::create().unwrap();
		let root = scratch.0.join("ws");
		std::fs::create_dir_all(root.join("target/debug")).unwrap();
		std::fs::create_dir_all(root.join("fixtures")).unwrap();
		std::fs::write(root.join("fixtures/a"), "a").unwrap();
		let roots = Roots::new(&root, Some(&root.join("target"))).unwrap();
		(scratch, roots)
	}

	fn launch_env(root: &Path) -> BTreeMap<String, String> {
		BTreeMap::from([
			("CARGO_MANIFEST_DIR".to_owned(), root.to_str().unwrap().to_owned()),
			("DATABASE_URL".to_owned(), "postgres://user:hunter2@db".to_owned()),
		])
	}

	fn trace(records: &[(u8, &Path)], tmp: &Path) -> Trace {
		let mut bytes = Vec::new();
		for (tag, path) in records {
			bytes.push(*tag);
			bytes.extend(path.as_os_str().as_encoded_bytes());
			bytes.push(0);
		}
		Trace {
			records: bytes,
			tmp: tmp.to_owned(),
		}
	}

	#[test]
	fn keys_name_paths_relative_to_their_roots() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		assert_eq!(
			roots.relative(&root.join("fixtures/a")).unwrap(),
			"${workspace}/fixtures/a"
		);
		assert_eq!(
			roots.relative(&root.join("target/debug/x")).unwrap(),
			"${target}/debug/x"
		);
		assert_eq!(
			roots.absolute("${workspace}/fixtures/a").unwrap(),
			root.join("fixtures/a")
		);
		assert_eq!(
			roots.portable(&format!("{}:/bin", root.join("target/debug").display())),
			"${target}/debug:/bin"
		);
		assert!(roots.relative(Path::new("/elsewhere")).is_none());
	}

	#[test]
	fn a_pass_replays_until_an_input_changes_and_from_another_checkout() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		let exe = root.join("target/debug/deps/fx-111");
		std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
		std::fs::write(&exe, "bin").unwrap();
		let store = scratch.0.join("store");
		let cache = Cache::with(&store, None, roots);
		let tests = vec!["a".to_owned(), "b".to_owned()];
		let env = cache.environment(&launch_env(&root));
		let key = cache.key(
			&Launch {
				hash: "bin",
				triple: "x86_64-unknown-linux-gnu",
				dir: root.to_str().unwrap(),
				env: &env,
			},
			&tests,
		);
		assert!(cache.lookup(&key, Some(&exe)).unwrap().is_none());
		let tmp = scratch.0.join("tmp");
		let records = [
			(b'F', root.join("fixtures/./a")),
			(b'M', root.join("fixtures/absent")),
			(b'D', root.join("fixtures")),
			(b'F', tmp.join("scratch")),
			(b'F', PathBuf::from("/proc/self/cgroup")),
			(b'F', PathBuf::from("/proc/self/exe")),
			(b'F', PathBuf::from("/nix/store/x/lib.so")),
		];
		let records: Vec<(u8, &Path)> = records.iter().map(|(tag, path)| (*tag, path.as_path())).collect();
		let statuses = vec![("a".to_owned(), Status::Ok), ("b".to_owned(), Status::Ignored)];
		// A batch that started before its fixtures were last written may have read what they held
		// before, so its pass is not recorded.
		let record = |since| {
			cache
				.record(
					&key,
					Pass {
						executable: &exe,
						traces: &[trace(&records, &tmp)],
						host: &[],
						statuses: &statuses,
						since,
						elapsed: Duration::from_millis(5),
					},
				)
				.unwrap()
		};
		record(SystemTime::UNIX_EPOCH);
		assert!(cache.lookup(&key, Some(&exe)).unwrap().is_none());
		record(SystemTime::now());
		assert_eq!(cache.lookup(&key, Some(&exe)).unwrap().unwrap(), statuses);
		// Pre-build lookup without an executable still hits when no `self:exe` was recorded.
		assert_eq!(cache.lookup(&key, None).unwrap().unwrap(), statuses);
		// Another checkout of the same files, at another path, with its own store pointed at the
		// same one, finds it.
		let other = scratch.0.join("other");
		std::fs::create_dir_all(other.join("target/debug")).unwrap();
		std::fs::create_dir_all(other.join("fixtures")).unwrap();
		std::fs::write(other.join("fixtures/a"), "a").unwrap();
		let moved = Cache::with(&store, None, Roots::new(&other, Some(&other.join("target"))).unwrap());
		let moved_key = moved.key(
			&Launch {
				hash: "bin",
				triple: "x86_64-unknown-linux-gnu",
				dir: other.to_str().unwrap(),
				env: &moved.environment(&launch_env(&other)),
			},
			&tests,
		);
		assert_eq!(moved_key, key);
		assert_eq!(moved.lookup(&moved_key, None).unwrap().unwrap(), statuses);
		// An edited file, a file that appeared, and a new entry in a listed directory each miss.
		std::fs::write(other.join("fixtures/a"), "edited").unwrap();
		assert!(moved.lookup(&moved_key, None).unwrap().is_none());
		std::fs::write(other.join("fixtures/a"), "a").unwrap();
		assert!(moved.lookup(&moved_key, None).unwrap().is_some());
		std::fs::create_dir(other.join("fixtures/absent")).unwrap();
		assert!(moved.lookup(&moved_key, None).unwrap().is_none());
		std::fs::remove_dir(other.join("fixtures/absent")).unwrap();
		std::fs::write(other.join("fixtures/new"), "").unwrap();
		assert!(moved.lookup(&moved_key, None).unwrap().is_none());
		std::fs::remove_file(other.join("fixtures/new")).unwrap();
		assert!(moved.lookup(&moved_key, None).unwrap().is_some());
		// Another binary, test list, timeout, CPU, or io_uring support is another key.
		let env = cache.environment(&launch_env(&root));
		let launch = Launch {
			hash: "bin2",
			triple: "x86_64-unknown-linux-gnu",
			dir: root.to_str().unwrap(),
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests), key);
		let launch = Launch {
			hash: "bin",
			triple: "x86_64-unknown-linux-gnu",
			dir: root.to_str().unwrap(),
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests[..1]), key);
		let mut stricter = Cache::with(&store, None, Roots::new(&root, Some(&root.join("target"))).unwrap());
		stricter.timeout = Duration::from_secs(1);
		assert_ne!(stricter.key(&launch, &tests), key);
		stricter.timeout = cache.timeout;
		stricter.cpu = "sse2".to_owned();
		assert_ne!(stricter.key(&launch, &tests), key);
		stricter.cpu = cache.cpu.clone();
		stricter.io_uring = false;
		assert_ne!(stricter.key(&launch, &tests), key);
		// No value of the environment is in what a key publishes.
		let descriptor = key.descriptor();
		assert!(
			launch_env(&root)
				.values()
				.all(|value| !descriptor.contains(value.as_str()))
		);
	}

	#[test]
	fn self_exe_observation_validates_selected_executable_and_misses_prebuild_replay() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		let deps = root.join("target/debug/deps");
		std::fs::create_dir_all(&deps).unwrap();
		let exe_a = deps.join("fx-aaa");
		let exe_b = deps.join("fx-bbb");
		let child = root.join("target/debug/helper");
		std::fs::write(&exe_a, "loaded-code+debug-v1").unwrap();
		std::fs::write(&exe_b, "loaded-code+debug-v2").unwrap();
		std::fs::write(&child, "child-bin").unwrap();

		let store = scratch.0.join("store");
		let cache = Cache::with(&store, None, roots);
		let tmp = scratch.0.join("tmp");
		let tests = vec!["reads_self".to_owned()];
		let env = cache.environment(&launch_env(&root));
		let key = cache.key(
			&Launch {
				hash: "same-loaded-elf",
				triple: "x86_64-unknown-linux-gnu",
				dir: root.to_str().unwrap(),
				env: &env,
			},
			&tests,
		);
		let statuses = vec![("reads_self".to_owned(), Status::Ok)];

		// Opening the batch's own executable records a logical `self:exe` observation, not a literal
		// `target/debug/deps/<hash>` path.
		let inputs = cache.inputs(&[trace(&[(b'O', &exe_a)], &tmp)], &[], &exe_a).unwrap();
		assert_eq!(inputs.len(), 1);
		assert_eq!(inputs[0].path, SELF_EXE);
		assert_eq!(inputs[0].seen, observe(&exe_a, false));

		cache
			.record(
				&key,
				Pass {
					executable: &exe_a,
					traces: &[trace(&[(b'O', &exe_a)], &tmp)],
					host: &[],
					statuses: &statuses,
					since: SystemTime::now(),
					elapsed: Duration::from_millis(5),
				},
			)
			.unwrap();

		// Lookup with the same selected executable hits.
		assert_eq!(cache.lookup(&key, Some(&exe_a)).unwrap().unwrap(), statuses);
		// Lookup with a different executable (same loaded-ELF key, different full-file bytes) misses
		// even though `exe_a` is still on disk.
		assert!(cache.lookup(&key, Some(&exe_b)).unwrap().is_none());
		// Pre-build replay (no selected executable on disk) misses.
		assert!(cache.lookup(&key, None).unwrap().is_none());

		// A child binary resolved from `/proc/self/exe` inside the child records the child's binary,
		// not `self:exe`.
		let child_inputs = cache.inputs(&[trace(&[(b'O', &child)], &tmp)], &[], &exe_a).unwrap();
		assert_eq!(child_inputs.len(), 1);
		assert_eq!(child_inputs[0].path, "${target}/debug/helper");
	}

	#[test]
	fn refuses_what_it_cannot_key() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		let exe = root.join("target/debug/deps/fx-000");
		let cache = Cache::with(&scratch.0.join("store"), None, roots);
		let tmp = scratch.0.join("tmp");
		let refused = |tag: u8, path: &Path, host: &[PathBuf]| {
			cache
				.inputs(&[trace(&[(tag, path)], &tmp)], host, &exe)
				.expect_err(&path.display().to_string())
		};
		let outside = scratch.0.join("outside");
		std::fs::write(&outside, "host").unwrap();
		assert!(refused(b'F', &outside, &[]).contains("outside the workspace"));
		assert!(
			cache
				.inputs(
					&[trace(&[(b'F', &outside)], &tmp)],
					std::slice::from_ref(&scratch.0),
					&exe
				)
				.is_ok()
		);
		assert!(refused(b'F', Path::new("/dev/urandom"), &[]).contains("deterministic randomness"));
		assert!(refused(b'F', Path::new("/proc/1/environ"), &[]).contains("outside the workspace"));
		assert!(refused(b'X', Path::new("/usr/bin/sudo"), &[]).contains("without the test preload"));
		assert!(refused(b'G', &root.join("fixtures"), &[]).contains("getdents64"));
		// A workspace symlink that leads out of it reads the host.
		std::os::unix::fs::symlink(&outside, root.join("fixtures/link")).unwrap();
		assert!(refused(b'F', &root.join("fixtures/link"), &[]).contains("leads outside"));
		assert!(refused(b'F', Path::new("relative"), &[]).contains("relative"));
		// The checkout's ancestors, which a shell stats finding its way, key nothing.
		let ancestor = trace(&[(b'F', scratch.0.as_path()), (b'M', Path::new("/"))], &tmp);
		assert!(cache.inputs(&[ancestor], &[], &exe).unwrap().is_empty());
		// So does `proptest` looking in each of them for the source of a crate, when it finds none;
		// a file there, or any other name, is a host file outside the workspace.
		let missing = |name: &str| {
			trace(
				&[(b'M', &scratch.0.join(name)), (b'M', &Path::new("/").join(name))],
				&tmp,
			)
		};
		for name in ["lib.rs", "main.rs"] {
			assert!(cache.inputs(&[missing(name)], &[], &exe).unwrap().is_empty());
		}
		assert!(refused(b'F', &scratch.0.join("lib.rs"), &[]).contains("outside the workspace"));
		assert!(refused(b'M', &scratch.0.join("build.rs"), &[]).contains("outside the workspace"));
		assert!(refused(b'M', &scratch.0.join("deep/lib.rs"), &[]).contains("outside the workspace"));
		// A missing `lib.rs` inside the workspace is an input, which creating it changes.
		let inside = cache
			.inputs(&[trace(&[(b'M', &root.join("lib.rs"))], &tmp)], &[], &exe)
			.unwrap();
		assert_eq!(inside.len(), 1);
	}

	#[test]
	fn keys_a_pass_on_whether_sysgenid_exists_without_reading_it() {
		let (scratch, roots) = workspace();
		let exe = scratch.0.join("ws/target/debug/deps/fx-000");
		let cache = Cache::with(&scratch.0.join("store"), None, roots);
		let tmp = scratch.0.join("tmp");
		let device = Path::new(SYSGENID);
		// A host with the device stats it and is denied its open; one without finds nothing.
		for tag in *b"FM" {
			let inputs = cache.inputs(&[trace(&[(tag, device)], &tmp)], &[], &exe).unwrap();
			assert_eq!(inputs.len(), 1);
			assert_eq!(inputs[0].path, SYSGENID);
			assert_eq!(
				current(cache.roots(), &inputs[0]).as_deref(),
				Some(inputs[0].seen.as_str())
			);
		}
		// Listing it, or any other device the host has, is still refused.
		for (tag, path) in [(b'D', SYSGENID), (b'F', "/dev/kmsg"), (b'F', "/dev/sysgenid/x")] {
			assert!(
				cache
					.inputs(&[trace(&[(tag, Path::new(path))], &tmp)], &[], &exe)
					.is_err_and(|why| why.contains("outside the workspace")),
				"{path}"
			);
		}
	}

	#[test]
	fn observes_files_listings_and_absence() {
		let (scratch, _) = workspace();
		let dir = scratch.0.join("ws/fixtures");
		// A test can check a file's or directory's permissions, or where a link leads, as well as
		// what it holds.
		use std::os::unix::fs::PermissionsExt;
		let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
		mode(&dir.join("a"), 0o644);
		let file = observe(&dir.join("a"), false);
		assert!(file.starts_with("file:") && file.contains(":1:"), "{file}");
		mode(&dir.join("a"), 0o600);
		assert_ne!(observe(&dir.join("a"), false), file);
		std::fs::write(dir.join("c"), "a").unwrap();
		std::fs::set_permissions(dir.join("c"), std::fs::Permissions::from_mode(0o600)).unwrap();
		std::os::unix::fs::symlink("a", dir.join("link")).unwrap();
		let linked = observe(&dir.join("link"), false);
		std::fs::remove_file(dir.join("link")).unwrap();
		std::os::unix::fs::symlink("c", dir.join("link")).unwrap();
		assert_ne!(observe(&dir.join("link"), false), linked);
		mode(&dir, 0o700);
		let (stated, listed) = (observe(&dir, false), observe(&dir, true));
		assert!(
			stated.starts_with("dir:") && listed.starts_with("list:"),
			"{stated} {listed}"
		);
		mode(&dir, 0o755);
		assert_ne!(observe(&dir, false), stated);
		assert_ne!(observe(&dir, true), listed);
		let listed = observe(&dir, true);
		std::fs::write(dir.join("b"), "").unwrap();
		assert_ne!(observe(&dir, true), listed);
		assert_eq!(observe(&dir.join("absent"), false), "missing");
		assert_eq!(observe(&dir.join("a/below-a-file"), false), "missing");
	}

	#[test]
	fn a_source_ignores_the_umask_but_not_its_executable_bit() {
		let (scratch, roots) = workspace();
		let dir = scratch.0.join("ws/fixtures");
		use std::os::unix::fs::PermissionsExt;
		let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
		let file = dir.join("a");
		// What a checkout under umask 0022 and one under 0002 write.
		mode(&file, 0o644);
		mode(&dir, 0o755);
		let seen = [source(&file, false), source(&dir, false), source(&dir, true)];
		let exact = [observe(&file, false), tree(&dir, false, &roots)];
		assert!(
			seen[0].starts_with("source:") && seen[0].ends_with(":1:-"),
			"{}",
			seen[0]
		);
		assert_eq!(seen[1], "source:dir");
		assert!(seen[2].starts_with("srclist:"), "{}", seen[2]);
		mode(&file, 0o664);
		mode(&dir, 0o775);
		assert_eq!([source(&file, false), source(&dir, false), source(&dir, true)], seen);
		// A test, and a build script, can read any bit, a watched subdirectory's included.
		assert_ne!([observe(&file, false), tree(&dir, false, &roots)], exact);
		let watched = scratch.0.join("ws");
		let before = tree(&watched, false, &roots);
		mode(&dir, 0o755);
		assert_ne!(tree(&watched, false, &roots), before);
		mode(&dir, 0o775);
		// Each re-observes as it was recorded.
		for (path, seen) in [&file, &dir, &dir].into_iter().zip(&seen) {
			let input = Input {
				path: roots.relative(path).unwrap(),
				seen: seen.clone(),
			};
			assert_eq!(current(&roots, &input).as_ref(), Some(seen));
		}
		mode(&file, 0o764);
		assert!(source(&file, false).ends_with(":1:x"));
		mode(&file, 0o664);
		std::fs::write(dir.join("b"), "").unwrap();
		assert_ne!(source(&dir, true), seen[2]);
		std::fs::write(&file, "b").unwrap();
		assert_ne!(source(&file, false), seen[0]);
		assert_eq!(source(&dir.join("absent"), false), "missing");
	}

	#[test]
	fn a_change_to_where_a_path_leads_touches_it() {
		use std::os::unix::fs::MetadataExt;
		let (scratch, _) = workspace();
		let dir = scratch.0.join("ws/fixtures");
		std::os::unix::fs::symlink("a", dir.join("link")).unwrap();
		// Only the fixtures directory changed, as removing an entry of it does.
		let fixtures = std::fs::metadata(&dir).unwrap().ino();
		let changed = |metadata: &std::fs::Metadata| metadata.ino() == fixtures;
		assert!(!touched(&dir.join("link"), &changed));
		assert!(touched(&dir.join("absent"), &changed));
		// A link whose target went, as one deleted while a batch ran.
		std::fs::remove_file(dir.join("a")).unwrap();
		assert!(touched(&dir.join("link"), &changed));
	}

	#[test]
	fn a_link_repointed_in_any_component_touches_a_path() {
		use std::os::unix::fs::MetadataExt;
		let (scratch, _) = workspace();
		let dir = scratch.0.join("ws/fixtures");
		for release in ["v1", "v2"] {
			std::fs::create_dir_all(dir.join(release)).unwrap();
			std::fs::write(dir.join(release).join("data"), release).unwrap();
		}
		std::os::unix::fs::symlink("v1", dir.join("current")).unwrap();
		std::os::unix::fs::symlink("current/data", dir.join("fixture")).unwrap();
		// Repointed by renaming a new link over it, as a deploy swaps releases, so only the new
		// link changed.
		std::os::unix::fs::symlink("v2", dir.join("next")).unwrap();
		let next = std::fs::symlink_metadata(dir.join("next")).unwrap().ino();
		let changed = |metadata: &std::fs::Metadata| metadata.ino() == next;
		assert!(!touched(&dir.join("fixture"), &changed));
		std::fs::rename(dir.join("next"), dir.join("current")).unwrap();
		assert!(touched(&dir.join("fixture"), &changed));
		// Where the fixture is gone from what the link now leads to.
		std::fs::remove_file(dir.join("v2/data")).unwrap();
		assert!(touched(&dir.join("fixture"), &changed));
	}

	#[test]
	fn a_component_swapped_for_a_file_touches_a_path_through_it() {
		use std::os::unix::fs::MetadataExt;
		let (scratch, _) = workspace();
		let dir = scratch.0.join("ws/fixtures");
		std::fs::create_dir(dir.join("gate")).unwrap();
		std::fs::write(dir.join("data"), "data").unwrap();
		let path = dir.join("gate/../data");
		let unchanged = |_: &std::fs::Metadata| false;
		assert!(!touched(&path, &unchanged));
		// Swapped for a regular file while a batch ran, so the kernel now fails `gate/..` with
		// ENOTDIR, though `data` is as it was.
		std::fs::remove_dir(dir.join("gate")).unwrap();
		std::fs::write(dir.join("gate"), "").unwrap();
		let gate = std::fs::metadata(dir.join("gate")).unwrap().ino();
		let changed = |metadata: &std::fs::Metadata| metadata.ino() == gate;
		assert!(touched(&path, &changed));
	}
}
