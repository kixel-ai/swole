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
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use super::libtest::Status;
use crate::cargo::resolve;
use crate::mbx::{ActionResult, Digest, Remote, TaskActionManifest};

/// The most input sets one manifest keeps, newest first.
const PREDICTIONS: usize = 32;

/// What a task's result is keyed by, besides the inputs it observed.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) struct Key {
	identity: String,
	/// The action descriptor's fields, less the inputs.
	fields: serde_json::Map<String, Value>,
	/// What the task runs: a batch's tests, or a package.
	pub(crate) run: Vec<String>,
}

/// One file, directory, or variable a task observed, and what it held.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Input {
	/// Its path under a root's placeholder, an absolute path outside every root, or `env:NAME`.
	pub(crate) path: String,
	/// What it held, as [`observe`], [`tree`] or [`variable`] says.
	pub(crate) seen: String,
}

impl Key {
	/// The key of `task` running `run`, keyed by `vars` and the environment `env`.
	pub(crate) fn new(
		task: &str,
		run: &[String],
		vars: serde_json::Map<String, Value>,
		env: BTreeMap<String, Value>,
	) -> Key {
		let identity = blake3::hash(&serde_json::to_vec(&json!([task, vars, env, run])).expect("JSON serializes"))
			.to_hex()
			.to_string();
		let mut vars = vars;
		vars.insert("identity".to_owned(), Value::from(identity.clone()));
		let fields = json!({
			"version": 1,
			"kind": "task",
			"task": task,
			"phase": "normal",
			"run": run,
			"args": [],
			"shell": null,
			"outputs": [],
			"root": WORKSPACE,
			"dependency_keys": [],
			"command_inputs": [],
			"environment": env,
			"vars": vars,
			"tools": [concat!("swole@", env!("CARGO_PKG_VERSION"))],
			"os": std::env::consts::OS,
			"arch": std::env::consts::ARCH,
		});
		let Value::Object(fields) = fields else { unreachable!() };
		Self {
			identity,
			fields,
			run: run.to_vec(),
		}
	}

	#[cfg(test)]
	pub(crate) fn descriptor(&self) -> String {
		serde_json::to_string(&self.fields).expect("JSON serializes")
	}
}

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

/// A trace's temporary directory, as the test spells it and as it resolves.
struct Tmp {
	spelled: PathBuf,
	resolved: PathBuf,
	/// Whether the trace still owns it, so it must exist.
	alive: bool,
}

impl Tmp {
	fn new(trace: &Trace) -> Self {
		let spelled = clean(&trace.tmp);
		Self {
			resolved: resolve(&spelled),
			spelled,
			alive: trace.scratch.is_some(),
		}
	}

	/// Whether `path` is spelled under it, wherever a symlink there leads.
	fn names(&self, path: &Path) -> bool {
		path.starts_with(&self.spelled) || path.starts_with(&self.resolved)
	}

	/// Whether the `resolved` path is in it.
	fn holds(&self, resolved: &Path) -> bool {
		resolved.starts_with(&self.resolved)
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

fn parent_components_unresolved(path: &Path, resolved: &Path) -> bool {
	path.components().any(|part| part == Component::ParentDir)
		&& resolved.components().any(|part| part == Component::ParentDir)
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

/// The most bytes a [`Store`] keeps before a sweep evicts its least recently used entries.
const CAP: u64 = 1 << 30;
/// How long a written or hit entry stays fresh: a sweep never deletes a fresh file, so a writer's
/// blobs outlive the gap before its result and manifest name them, and a hit refreshes an entry's
/// time only once it is this old.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// How often a sweep runs while writes keep coming, across every process sharing a store.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
const STAMP: &str = "sweep";

/// What this process wrote since it last checked whether a sweep is due.
#[derive(Default)]
struct Throttle {
	/// When it last checked, so most writes skip even the stamp's `stat`.
	checked: Option<Instant>,
	/// Bytes written since.
	written: u64,
}

/// One file a sweep found.
struct Found {
	path: PathBuf,
	len: u64,
	modified: SystemTime,
}

/// The test cache's store, with the roots its keys name paths by and the local and remote cache
/// persistence it uses for both batches and package manifests.
pub(crate) struct Store {
	dir: PathBuf,
	cap: u64,
	fresh: Duration,
	throttle: Mutex<Throttle>,
	roots: Roots,
	remote: OnceLock<Result<Option<Remote>, String>>,
	#[cfg(test)]
	on_sweep: Option<fn(&Store)>,
}

impl Store {
	/// The test cache's store on this host, naming paths by `roots`.
	pub(crate) fn open(roots: Roots) -> Result<Self, String> {
		Self::new(crate::cache()?.join("test"), roots, OnceLock::new(), CAP, FRESH)
	}

	/// A store whose remote is already known, as the tests set it.
	#[cfg(test)]
	pub(super) fn with(store: &Path, remote: Option<Remote>, roots: Roots) -> Self {
		Self::new(store.to_owned(), roots, OnceLock::from(Ok(remote)), CAP, FRESH).unwrap()
	}

	fn new(
		dir: PathBuf,
		roots: Roots,
		remote: OnceLock<Result<Option<Remote>, String>>,
		cap: u64,
		fresh: Duration,
	) -> Result<Self, String> {
		for sub in ["blobs", "results", "manifests"] {
			let path = dir.join(sub);
			std::fs::create_dir_all(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
		}
		Ok(Self {
			dir,
			cap,
			fresh,
			throttle: Mutex::default(),
			roots,
			remote,
			#[cfg(test)]
			on_sweep: None,
		})
	}

	#[cfg(test)]
	fn bounded(dir: PathBuf, cap: u64, fresh: Duration) -> Self {
		let roots = Roots::new(&dir, None).unwrap();
		Self::new(dir, roots, OnceLock::from(Ok(None)), cap, fresh).unwrap()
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
		self.lookup(key, |input| self.current(input, executable), |_, lines| accept(lines))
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
		let inputs_bytes = serde_json::to_vec(
			&inputs
				.iter()
				.map(|input| json!([input.path, input.seen]))
				.collect::<Vec<_>>(),
		)
		.expect("JSON serializes");
		let inputs_digest = Digest::blake3(&inputs_bytes);
		let (descriptor, action) = Self::action(key, &inputs_digest);
		let output: Vec<Value> = output
			.iter()
			.map(|line| json!({"stream": "stdout", "line": line}))
			.collect();
		let metadata = serde_json::to_vec(&json!({
			"version": 1,
			"kind": "task",
			"task_identity": key.identity,
			"roots": [],
			"output": output,
			"restored_bytes": 0,
			"execution_duration_ns": u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
		}))
		.expect("JSON serializes");
		let metadata_digest = Digest::blake3(&metadata);
		let result = ActionResult {
			action: action.clone(),
			metadata: Some(metadata_digest.clone()),
			output_root: None,
			version: 1,
		};
		let blobs = [
			(&inputs_digest, &inputs_bytes),
			(&Digest::blake3(&descriptor), &descriptor),
			(&metadata_digest, &metadata),
		];
		for (digest, bytes) in blobs {
			self.put_blob(digest, bytes);
		}
		self.put_result(&result);
		let prediction = mbx_cache_protocol::ActionPrediction {
			invocation: inputs_digest.clone(),
			action,
			adapter: ADAPTER.to_owned(),
			payload: "{}".to_owned(),
		};
		let merge = |manifest: Option<TaskActionManifest>| merged(&key.identity, manifest, &prediction);
		self.update_manifest(&key.identity, merge);
		if let Some(remote) = self.remote()?.filter(|remote| remote.writes()) {
			// Each step needs the last: a result needs its blobs, and a manifest its result.
			let _ = (|| {
				for (digest, bytes) in blobs {
					remote.put_blob(digest, bytes)?;
				}
				remote.put_action_result(&result)?;
				remote.update_manifest(&key.identity, merge)
			})();
		}
		Ok(())
	}

	/// The remote, once mbx's settings are read; settings mbx would refuse fail the run.
	fn remote(&self) -> Result<Option<&Remote>, String> {
		match self.remote.get_or_init(Remote::configured) {
			Ok(remote) => Ok(remote.as_ref()),
			Err(why) => Err(why.clone()),
		}
	}

	/// The canonical descriptor of `key`'s action over the inputs blob `inputs`, and its digest.
	fn action(key: &Key, inputs: &Digest) -> (Vec<u8>, Digest) {
		let mut fields = key.fields.clone();
		fields.insert(
			"source_hash".to_owned(),
			Value::from(format!("{}:{}:{}", inputs.algorithm, inputs.hash, inputs.size)),
		);
		// serde_json sorts an object's keys, as the canonical form mbx-cache checks does.
		let bytes = serde_json::to_vec(&Value::Object(fields)).expect("JSON serializes");
		let digest = Digest::blake3(&bytes);
		(bytes, digest)
	}

	/// Matches the invocation inputs before reading the action result.
	fn lookup<T>(
		&self,
		key: &Key,
		current: impl Fn(&Input) -> Option<String>,
		accept: impl Fn(&[Input], &[String]) -> Option<T>,
	) -> Result<Option<T>, String> {
		if let Some(found) = self.find_in(key, self.manifest(&key.identity), &current, &accept)? {
			return Ok(Some(found));
		}
		let Some(remote) = self.remote()?.filter(|remote| remote.reads()) else {
			return Ok(None);
		};
		let Ok(Some((manifest, _))) = remote.manifest(&key.identity) else {
			return Ok(None);
		};
		self.find_in(key, Some(manifest), &current, &accept)
	}

	fn find_in<T>(
		&self,
		key: &Key,
		manifest: Option<TaskActionManifest>,
		current: &impl Fn(&Input) -> Option<String>,
		accept: &impl Fn(&[Input], &[String]) -> Option<T>,
	) -> Result<Option<T>, String> {
		let Some(manifest) = manifest.filter(|manifest| manifest.task == key.identity) else {
			return Ok(None);
		};
		let mut seen = BTreeMap::new();
		for prediction in &manifest.predictions {
			if prediction.adapter != ADAPTER {
				continue;
			}
			// Another host's manifest can name any action: only one whose descriptor this key and
			// these inputs build counts.
			if Self::action(key, &prediction.invocation).1 != prediction.action {
				continue;
			}
			let Some(inputs) = self.blob(&prediction.invocation)? else {
				continue;
			};
			let Some(inputs) = parse_inputs(&inputs) else {
				continue;
			};
			let holds = inputs.iter().all(|input| {
				let now = seen
					.entry((
						input.path.clone(),
						input.seen.split_once(':').map(|(mode, _)| mode.to_owned()),
					))
					.or_insert_with(|| current(input));
				now.as_deref() == Some(input.seen.as_str())
			});
			if !holds {
				continue;
			}
			if let Some(lines) = self.result(key, &prediction.action)?
				&& let Some(found) = accept(&inputs, &lines)
			{
				return Ok(Some(found));
			}
		}
		Ok(None)
	}

	/// The output lines the result recorded for `key`'s `action` holds.
	fn result(&self, key: &Key, action: &Digest) -> Result<Option<Vec<String>>, String> {
		let result = match self.result_file(action) {
			Some(result) => result,
			None => {
				let Some(remote) = self.remote()? else { return Ok(None) };
				let Ok(Some(result)) = remote.action_result(action) else {
					return Ok(None);
				};
				self.put_result(&result);
				result
			}
		};
		let Some(metadata) = result.metadata.as_ref() else {
			return Ok(None);
		};
		let Some(metadata) = self.blob(metadata)? else {
			return Ok(None);
		};
		Ok(lines(&metadata, &key.identity))
	}

	fn blob(&self, digest: &Digest) -> Result<Option<Vec<u8>>, String> {
		if let Some(bytes) = self.blob_file(digest) {
			return Ok(Some(bytes));
		}
		let Some(remote) = self.remote()? else { return Ok(None) };
		let Ok(Some(bytes)) = remote.blob(digest) else {
			return Ok(None);
		};
		self.put_blob(digest, &bytes);
		Ok(Some(bytes))
	}

	fn result_file(&self, action: &Digest) -> Option<ActionResult> {
		let bytes = self.read(&self.path("results", action))?;
		serde_json::from_slice(&bytes)
			.ok()
			.filter(|result: &ActionResult| result.action == *action)
	}

	fn blob_file(&self, digest: &Digest) -> Option<Vec<u8>> {
		let bytes = std::fs::read(self.path("blobs", digest)).ok()?;
		digest.matches_bytes(&bytes).unwrap_or(false).then_some(bytes)
	}

	fn put_blob(&self, digest: &Digest, bytes: &[u8]) {
		self.write(&self.path("blobs", digest), bytes);
	}

	fn put_result(&self, result: &ActionResult) {
		let bytes = serde_json::to_vec(result).expect("an action result serializes");
		self.write(&self.path("results", &result.action), &bytes);
	}

	fn manifest(&self, identity: &str) -> Option<TaskActionManifest> {
		let bytes = self.read(&self.dir.join("manifests").join(identity))?;
		serde_json::from_slice(&bytes).ok()
	}

	/// Lock the read, merge and rename together. One lock beside the manifests directory
	/// survives both atomic replacements and eviction, without leaving a file per evicted task.
	fn update_manifest(&self, identity: &str, merge: impl FnOnce(Option<TaskActionManifest>) -> TaskActionManifest) {
		let Ok(lock) = std::fs::File::options()
			.create(true)
			.truncate(false)
			.write(true)
			.open(self.dir.join("manifests.lock"))
		else {
			return;
		};
		if lock.lock().is_err() {
			return;
		}
		let lock = crate::lifecycle::LockedFile::new(lock);
		let manifest = merge(self.manifest(identity));
		let bytes = serde_json::to_vec(&manifest).expect("a manifest serializes");
		let len = Self::write_raw(&self.dir.join("manifests").join(identity), &bytes);
		// A sweep can read every manifest and result. Let other writers proceed before it starts.
		drop(lock);
		if let Some(len) = len {
			self.after_write(len);
		}
	}

	fn path(&self, sub: &str, digest: &Digest) -> PathBuf {
		self.dir.join(sub).join(name(digest))
	}

	/// Writes `bytes` to `path` whole. The local cache is an optimization: a failed write loses
	/// an entry, which costs a later run a miss.
	fn write(&self, path: &Path, bytes: &[u8]) {
		if let Some(len) = Self::write_raw(path, bytes) {
			self.after_write(len);
		}
	}

	/// Atomically writes `bytes` without doing any cache maintenance. Callers holding a lock can
	/// release it before [`Self::after_write`] walks the store.
	fn write_raw(path: &Path, bytes: &[u8]) -> Option<u64> {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		let tmp = path.with_extension(format!(
			"tmp-{}-{}",
			std::process::id(),
			NEXT.fetch_add(1, Ordering::Relaxed)
		));
		let written = std::fs::File::create(&tmp).and_then(|mut file| file.write_all(bytes));
		if written.and_then(|()| std::fs::rename(&tmp, path)).is_err() {
			let _ = std::fs::remove_file(&tmp);
			return None;
		}
		Some(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
	}

	/// Reads `path`, refreshing its time when a hit finds it stale, so a sweep keeps it.
	fn read(&self, path: &Path) -> Option<Vec<u8>> {
		let mut file = std::fs::File::open(path).ok()?;
		let mut bytes = Vec::new();
		file.read_to_end(&mut bytes).ok()?;
		let stale = file
			.metadata()
			.and_then(|meta| meta.modified())
			.is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= self.fresh));
		if stale && let Ok(file) = std::fs::File::options().write(true).open(path) {
			let _ = file.set_modified(SystemTime::now());
		}
		Some(bytes)
	}

	/// Sweeps when this store's stamp says one is due, or this process alone wrote an eighth of
	/// the cap since it last checked.
	fn after_write(&self, len: u64) {
		let burst = {
			let mut throttle = self.throttle.lock().unwrap_or_else(|e| e.into_inner());
			throttle.written = throttle.written.saturating_add(len);
			let burst = throttle.written >= self.cap / 8;
			if !burst && throttle.checked.is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
				return;
			}
			*throttle = Throttle {
				checked: Some(Instant::now()),
				written: 0,
			};
			burst
		};
		let Ok(stamp) = std::fs::File::options()
			.create(true)
			.truncate(false)
			.write(true)
			.open(self.dir.join(STAMP))
		else {
			return;
		};
		// Another process sweeping now covers this write too.
		if stamp.try_lock().is_err() {
			return;
		}
		let stamp = crate::lifecycle::LockedFile::new(stamp);
		let due = stamp
			.metadata()
			.and_then(|meta| meta.modified())
			.map_or(true, |at| at.elapsed().map_or(true, |age| age >= SWEEP_EVERY));
		if burst || due {
			self.sweep();
			let _ = stamp.set_modified(SystemTime::now());
		}
	}

	/// Whether a file modified at `modified` was written or hit within [`Self::fresh`].
	fn fresh(&self, modified: SystemTime) -> bool {
		modified.elapsed().map_or(true, |age| age < self.fresh)
	}

	/// Over the cap, evicts the least recently used manifests and results until the store holds
	/// three quarters of it, and unlinks every blob none of the rest names. Fresh files stay.
	fn sweep(&self) {
		#[cfg(test)]
		if let Some(check) = self.on_sweep {
			check(self);
		}
		let list = |sub: &str| -> Vec<Found> {
			let Ok(entries) = std::fs::read_dir(self.dir.join(sub)) else {
				return Vec::new();
			};
			entries
				.filter_map(|entry| {
					let entry = entry.ok()?;
					let meta = entry.metadata().ok()?;
					meta.is_file().then(|| Found {
						path: entry.path(),
						len: meta.len(),
						modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
					})
				})
				.collect()
		};
		// Unlinks `path` unless a writer or hit refreshed it since the listing.
		let remove = |path: &Path| {
			let refreshed = std::fs::metadata(path)
				.and_then(|meta| meta.modified())
				.map_or(true, |modified| self.fresh(modified));
			if !refreshed {
				let _ = std::fs::remove_file(path);
			}
			!refreshed
		};
		let mut total = 0u64;
		let mut blobs = BTreeMap::new();
		let mut entries = Vec::new();
		for (sub, is_blob) in [("blobs", true), ("results", false), ("manifests", false)] {
			for found in list(sub) {
				let tmp = found
					.path
					.extension()
					.is_some_and(|ext| ext.to_string_lossy().starts_with("tmp-"));
				if tmp {
					// A writer that died between its write and its rename left a stale one.
					if self.fresh(found.modified) || !remove(&found.path) {
						total += found.len;
					}
					continue;
				}
				total += found.len;
				if is_blob {
					let name = found
						.path
						.file_name()
						.unwrap_or_default()
						.to_string_lossy()
						.into_owned();
					blobs.insert(name, (found, 0usize));
				} else {
					entries.push((found, sub == "manifests"));
				}
			}
		}
		// Under the cap, a sweep keeps even orphans, such as the inputs a remote manifest named.
		if total <= self.cap {
			return;
		}
		// Every entry's blobs, counted before choosing any to evict, so a fresh entry keeps its own.
		let names: Vec<Vec<String>> = entries
			.iter()
			.map(|(found, manifest)| {
				let names = std::fs::read(&found.path)
					.ok()
					.map(|bytes| {
						if *manifest {
							manifest_blobs(&bytes)
						} else {
							result_blobs(&bytes)
						}
					})
					.unwrap_or_default();
				for name in &names {
					if let Some((_, refs)) = blobs.get_mut(name) {
						*refs += 1;
					}
				}
				names
			})
			.collect();
		let mut doomed = Vec::new();
		let mut drop_blob = |name: &str, blobs: &mut BTreeMap<String, (Found, usize)>, total: &mut u64| {
			if let Some((found, refs)) = blobs.get(name)
				&& *refs == 0
				&& !self.fresh(found.modified)
			{
				*total = total.saturating_sub(found.len);
				let (found, _) = blobs.remove(name).expect("just found");
				doomed.push((name.to_owned(), found.path));
			}
		};
		let orphans: Vec<String> = blobs
			.iter()
			.filter(|(_, (_, refs))| *refs == 0)
			.map(|(n, _)| n.clone())
			.collect();
		for name in orphans {
			drop_blob(&name, &mut blobs, &mut total);
		}
		let low = self.cap / 4 * 3;
		let mut order: Vec<usize> = (0..entries.len())
			.filter(|&i| !self.fresh(entries[i].0.modified))
			.collect();
		order.sort_by_key(|&i| entries[i].0.modified);
		let mut evicted = Vec::new();
		for i in order {
			if total <= low {
				break;
			}
			total = total.saturating_sub(entries[i].0.len);
			for name in &names[i] {
				if let Some((_, refs)) = blobs.get_mut(name) {
					*refs = refs.saturating_sub(1);
				}
				drop_blob(name, &mut blobs, &mut total);
			}
			evicted.push(i);
		}
		// Entries go before the blobs they name, so no reader finds one missing its blobs; an entry
		// a hit refreshed since the listing stays, and so do its blobs.
		let mut kept = std::collections::BTreeSet::new();
		for i in evicted {
			if !remove(&entries[i].0.path) {
				kept.extend(&names[i]);
			}
		}
		for (name, path) in doomed {
			if !kept.contains(&name) {
				remove(&path);
			}
		}
	}
}

fn parse_inputs(bytes: &[u8]) -> Option<Vec<Input>> {
	let pairs: Vec<(String, String)> = serde_json::from_slice(bytes).ok()?;
	Some(pairs.into_iter().map(|(path, seen)| Input { path, seen }).collect())
}

/// The output lines task metadata of `identity` recorded, if `metadata` is that.
fn lines(metadata: &[u8], identity: &str) -> Option<Vec<String>> {
	let metadata: Value = serde_json::from_slice(metadata).ok()?;
	if metadata["kind"] != "task" || metadata["task_identity"] != identity {
		return None;
	}
	metadata["output"]
		.as_array()?
		.iter()
		.map(|line| Some(line["line"].as_str()?.to_owned()))
		.collect()
}

/// `manifest`, of `identity`, with `prediction` first and the oldest past the limit gone.
fn merged(
	identity: &str,
	manifest: Option<TaskActionManifest>,
	prediction: &mbx_cache_protocol::ActionPrediction,
) -> TaskActionManifest {
	let mut predictions = vec![prediction.clone()];
	if let Some(manifest) = manifest.filter(|manifest| manifest.task == identity) {
		predictions.extend(
			manifest
				.predictions
				.into_iter()
				.filter(|other| other.invocation != prediction.invocation),
		);
	}
	predictions.truncate(PREDICTIONS);
	TaskActionManifest {
		version: 1,
		task: identity.to_owned(),
		predictions,
	}
}

/// A file name in a [`Store`]'s directory for `digest`.
fn name(digest: &Digest) -> String {
	format!("{}-{}-{}", digest.algorithm, digest.hash, digest.size)
}

/// The blobs a stored manifest names: each prediction's inputs.
fn manifest_blobs(bytes: &[u8]) -> Vec<String> {
	serde_json::from_slice::<TaskActionManifest>(bytes)
		.map(|manifest| manifest.predictions.iter().map(|p| name(&p.invocation)).collect())
		.unwrap_or_default()
}

/// The blobs a stored result names: its descriptor, which the action digest hashes, its metadata,
/// and its output tree.
fn result_blobs(bytes: &[u8]) -> Vec<String> {
	serde_json::from_slice::<ActionResult>(bytes)
		.map(|result| {
			[
				Some(&result.action),
				result.metadata.as_ref(),
				result.output_root.as_ref(),
			]
			.into_iter()
			.flatten()
			.map(name)
			.collect()
		})
		.unwrap_or_default()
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
	pub(super) scratch: Option<crate::cargo::Scratch>,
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
			store: Store::with(store, remote, roots),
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
			// Keep the batch scratch owned by the trace until every record has been classified and
			// the cache entry has been written.
			let _ = &trace.scratch;
			let tmp = Tmp::new(trace);
			for record in trace
				.records
				.split(|byte| *byte == 0)
				.filter(|record| !record.is_empty())
			{
				let (&tag, raw) = record.split_first().expect("the record is not empty");
				let raw = Path::new(std::ffi::OsStr::from_bytes(raw));
				match self.classify(tag, raw, &tmp, host, &exe) {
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
		tmp: &Tmp,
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
		// `/proc/self` and `/proc/thread-self` are intentionally matched by their lexical spelling.
		// Resolving either in this process names swole itself, rather than the test process whose
		// trace is being classified. Parent components and the root/cwd aliases escape that stable
		// pseudo-filesystem view and cannot be allowed to bypass the host refusal.
		let proc = ["/proc/self", "/proc/thread-self"]
			.into_iter()
			.find_map(|prefix| path.strip_prefix(prefix).ok());
		if let Some(rest) = proc {
			let task_escape = {
				let mut components = rest.components();
				let mut escaped = false;
				while let Some(Component::Normal(part)) = components.next() {
					if part == "task"
						&& components.next().is_some()
						&& matches!(components.next(), Some(Component::Normal(name)) if name == "root" || name == "cwd")
					{
						escaped = true;
						break;
					}
				}
				escaped
			};
			let escaped = rest.components().any(|part| part == Component::ParentDir)
				|| rest == Path::new("root")
				|| rest == Path::new("cwd")
				|| rest.starts_with("root/")
				|| rest.starts_with("cwd/")
				|| task_escape;
			if escaped {
				return Err(format!(
					"read {shown}, which escapes the test process pseudo-filesystem"
				));
			}
		}
		let resolved = proc.map_or_else(|| resolve(&path), Path::to_owned);
		if parent_components_unresolved(&path, &resolved) {
			return Err(format!("read {shown}, whose parent components could not be resolved"));
		}
		if tmp.alive && tmp.names(&path) && !tmp.spelled.exists() {
			return Err(format!(
				"read {shown}, but the test temporary path disappeared before it was classified"
			));
		}
		if tag == b'P' {
			let named = self
				.store
				.roots
				.relative(&path)
				.or_else(|| self.store.roots.relative(&resolved))
				.or_else(|| path.to_str().map(str::to_owned))
				.ok_or_else(|| format!("cannot key non-UTF-8 PATH miss {shown}"))?;
			return Ok(Some((named, false)));
		}
		if resolved == Path::new(SYSGENID) && matches!(tag, b'F' | b'M' | b'O') {
			return Ok(Some((SYSGENID.to_owned(), false)));
		}
		let rooted = self.store.roots.relative(&path).is_some();
		let pseudo_path = proc.as_ref().map_or(&resolved, |_| &path);
		if !rooted
			&& (pseudo_path.starts_with("/proc") || pseudo_path.starts_with("/sys") || pseudo_path.starts_with("/dev"))
		{
			if PSEUDO.iter().any(|allowed| pseudo_path.starts_with(allowed)) {
				return Ok(None);
			}
			if resolved == Path::new("/dev/urandom") || resolved == Path::new("/dev/random") {
				return Err(format!(
					"read {shown}, which bypasses the preload's deterministic randomness: draw from getrandom, as std and rand do"
				));
			}
			return Err(format!("read {shown}, a host file outside the workspace"));
		}
		// A shell or `git` looking for the directory it runs in stats each of the checkout's ancestors,
		// which no two checkouts share and whose existence a test cannot depend on.
		if !rooted
			&& tag != b'D'
			&& tag != b'G'
			&& self
				.store
				.roots
				.workspace
				.iter()
				.any(|root| root.starts_with(&resolved) && *root != resolved)
		{
			return Ok(None);
		}
		// `proptest` probes each ancestor for the source file of the crate it finds a failure in.
		if !rooted
			&& tag == b'M'
			&& resolved
				.file_name()
				.is_some_and(|name| ANCESTOR_SOURCES.iter().any(|source| name == *source))
			&& resolved.parent().is_some_and(|parent| {
				self.store
					.roots
					.workspace
					.iter()
					.any(|root| root.starts_with(parent) && root != parent)
			}) {
			return Ok(None);
		}
		if tmp.holds(&resolved) && (!rooted || tmp.names(&path)) {
			return Ok(None);
		}
		// Resolve ordinary `..` paths before applying any outside exemption. This keeps a workspace
		// fixture such as `crate/../testdata/x` under its workspace key and prevents a temporary or
		// system spelling from dropping through to an unrelated host path.
		if tag == b'O' && (exe.matches(&self.store.roots, &path) || exe.matches(&self.store.roots, &resolved)) {
			return Ok(Some((SELF_EXE.to_owned(), false)));
		}
		let allowed = |path: &Path| {
			tmp.names(path)
				|| SYSTEM.iter().any(|allowed| path.starts_with(allowed))
				|| host.iter().any(|dir| path.starts_with(dir))
		};
		let parent = path.components().any(|part| part == Component::ParentDir);
		let exempt = |candidate: &Path| !parent && allowed(&path) || allowed(candidate);
		let named_path = if path.components().any(|part| part == Component::ParentDir) {
			&resolved
		} else {
			&path
		};
		let named = self
			.store
			.roots
			.relative(named_path)
			.or_else(|| self.store.roots.relative(&resolved));
		let Some(named) = named else {
			return match exempt(&resolved) {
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
/// with the entry's path, as [`observe`] says, never descending into the target directory. Symlink
/// targets are followed, with directory identity preventing cycles.
/// As a `package`'s files, hidden entries and nested packages are left out, as Cargo leaves them
/// out of what a build script with no `rerun-if-changed` reruns on. Anything but a directory is
/// what [`observe`] says it is.
pub(super) fn tree(path: &Path, package: bool, roots: &Roots) -> String {
	let Ok(metadata) = std::fs::metadata(path) else {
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
	let walked = walk(path, package, roots, |rel, full, _kind| {
		let seen = observe(full, false);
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
	let mut visited = std::collections::BTreeSet::new();
	while let Some(below) = pending.pop() {
		let dir = path.join(&below);
		let metadata = std::fs::metadata(&dir).map_err(|_| ())?;
		if !metadata.is_dir() {
			continue;
		}
		let identity = (metadata.dev(), metadata.ino());
		if !visited.insert(identity) {
			continue;
		}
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
			let target_dir = kind.is_dir()
				|| (kind.is_symlink() && std::fs::metadata(&full).is_ok_and(|metadata| metadata.is_dir()));
			if target_dir && package && full.join("Cargo.toml").exists() {
				continue;
			}
			let rel = below.join(&name);
			if target_dir {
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
			scratch: None,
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
		assert!(
			refused(b'D', scratch.0.as_path(), &[]).contains("outside the workspace"),
			"ancestor listings must not be silently exempted"
		);
		// A workspace symlink that leads out of it reads the host.
		std::os::unix::fs::symlink(&outside, root.join("fixtures/link")).unwrap();
		assert!(refused(b'F', &root.join("fixtures/link"), &[]).contains("leads outside"));
		std::os::unix::fs::symlink("/usr/bin/env", root.join("fixtures/system-link")).unwrap();
		assert!(
			cache
				.inputs(&[trace(&[(b'F', &root.join("fixtures/system-link"))], &tmp)], &[], &exe)
				.is_ok()
		);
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
		let path_miss = cache
			.inputs(&[trace(&[(b'P', Path::new("/missing/path/tool"))], &tmp)], &[], &exe)
			.unwrap();
		assert_eq!(path_miss[0].path, "/missing/path/tool");
		let workspace_tmp = root.join("tmp");
		std::fs::create_dir(&workspace_tmp).unwrap();
		std::fs::write(workspace_tmp.join("scratch"), "scratch").unwrap();
		assert!(
			cache
				.inputs(
					&[trace(&[(b'F', &workspace_tmp.join("scratch"))], &workspace_tmp)],
					&[],
					&exe,
				)
				.unwrap()
				.is_empty()
		);
		let tmp_root = scratch.0.join("tmp-root");
		let inner = tmp_root.join("inner");
		std::fs::create_dir_all(&inner).unwrap();
		let removed = inner.join("removed");
		std::fs::write(&removed, "x").unwrap();
		std::fs::remove_file(&removed).unwrap();
		let live = scratch.0.join("live-scratch");
		std::fs::create_dir(&live).unwrap();
		let removed_trace = Trace {
			records: (*b"O")
				.into_iter()
				.chain(removed.as_os_str().as_encoded_bytes().iter().copied())
				.chain([0])
				.collect(),
			tmp: tmp_root.clone(),
			scratch: Some(crate::cargo::Scratch(live.clone())),
		};
		assert!(cache.inputs(&[removed_trace], &[], &exe).unwrap().is_empty());
		// A trace whose owned temporary directory disappeared before classification cannot be
		// matched against a workspace target through a stale spelling.
		let gone = scratch.0.join("gone-tmp");
		std::fs::create_dir(&gone).unwrap();
		std::fs::remove_dir(&gone).unwrap();
		let missing = gone.join("missing");
		let gone_trace = Trace {
			records: (*b"O")
				.into_iter()
				.chain(missing.as_os_str().as_encoded_bytes().iter().copied())
				.chain([0])
				.collect(),
			tmp: gone.clone(),
			scratch: Some(crate::cargo::Scratch(gone)),
		};
		let gone = cache
			.inputs(&[gone_trace], &[], &exe)
			.expect_err("deleted TMPDIR must refuse");
		assert!(gone.contains("temporary path disappeared"), "{gone}");
		let link = inner.join("fixture-link");
		std::os::unix::fs::symlink(root.join("fixtures/a"), &link).unwrap();
		std::fs::remove_dir_all(&inner).unwrap();
		let mut records = Vec::new();
		for (tag, path) in [(b'O', link.as_path()), (b'O', root.join("fixtures/a").as_path())] {
			records.push(tag);
			records.extend(path.as_os_str().as_encoded_bytes());
			records.push(0);
		}
		let linked_trace = Trace {
			records,
			tmp: tmp_root,
			scratch: Some(crate::cargo::Scratch(live)),
		};
		let linked = cache.inputs(&[linked_trace], &[], &exe).unwrap();
		assert!(linked.iter().any(|input| input.path.ends_with("fixtures/a")));
		// A missing `lib.rs` inside the workspace is an input, which creating it changes.
		let inside = cache
			.inputs(&[trace(&[(b'M', &root.join("lib.rs"))], &tmp)], &[], &exe)
			.unwrap();
		assert_eq!(inside.len(), 1);
		// Parent components are resolved before exemptions, while the process pseudo-filesystem
		// keeps its traced lexical spelling and rejects root/cwd escapes.
		let fixture = root.join("fixtures/a");
		let parent = cache
			.inputs(
				&[trace(&[(b'F', &root.join("fixtures/../fixtures/a"))], &tmp)],
				&[],
				&exe,
			)
			.unwrap();
		assert_eq!(parent[0].path, cache.roots().relative(&fixture).unwrap());
		for path in [
			"/proc/self/../1/status",
			"/proc/self/root/etc/passwd",
			"/proc/self/cwd/Cargo.toml",
			"/proc/thread-self/../1/status",
			"/usr/../dev/urandom",
		] {
			let why = refused(b'F', Path::new(path), &[]);
			assert!(
				why.contains("outside") || why.contains("escapes") || why.contains("deterministic"),
				"{path}: {why}"
			);
		}
		assert!(
			cache
				.inputs(
					&[trace(
						&[
							(b'F', Path::new("/proc/self/cgroup")),
							(b'F', Path::new("/etc/resolv.conf"))
						],
						&tmp,
					)],
					&[],
					&exe,
				)
				.is_ok()
		);
		for tag in *b"DG" {
			assert!(
				cache
					.inputs(&[trace(&[(tag, scratch.0.as_path())], &tmp)], &[], &exe)
					.is_err()
			);
		}
	}

	/// A run resolves its temporary directory first, but a caller can pass any spelling, such as
	/// one under macOS's `/var`, a symlink to `/private/var`.
	#[test]
	fn ignores_only_what_stays_in_a_tmp_under_a_symlinked_ancestor() {
		use std::os::unix::fs::symlink;

		let scratch = Scratch::create().unwrap();
		let real = scratch.0.join("real");
		std::fs::create_dir_all(real.join("ws/tmp")).unwrap();
		std::fs::write(real.join("ws/tmp/scratch"), "scratch").unwrap();
		std::fs::write(real.join("ws/source"), "source").unwrap();
		std::fs::write(real.join("outside"), "host").unwrap();
		let link = scratch.0.join("link");
		symlink(&real, &link).unwrap();
		symlink("../source", real.join("ws/tmp/to-source")).unwrap();
		symlink("../../outside", real.join("ws/tmp/to-outside")).unwrap();
		symlink("tmp/scratch", real.join("ws/into-tmp")).unwrap();

		let real = real.canonicalize().unwrap();
		let (exe, store) = (link.join("ws/target/debug/deps/fx-000"), scratch.0.join("store"));
		let rooted = Cache::with(&store, None, Roots::new(&link.join("ws"), None).unwrap());
		// The trace holds the symlinked spelling, and a record can name either.
		let tmp = link.join("ws/tmp");
		for base in [&link, &real] {
			let inputs = |path: &str| rooted.inputs(&[trace(&[(b'F', &base.join(path))], &tmp)], &[], &exe);
			assert!(inputs("ws/tmp/scratch").unwrap().is_empty());
			assert_eq!(inputs("ws/tmp/to-source").unwrap().len(), 1);
			assert!(inputs("ws/tmp/to-outside").unwrap_err().contains("leads outside"));
			let into = inputs("ws/into-tmp").unwrap();
			assert_eq!(into.len(), 1);
			assert!(into[0].path.ends_with("/into-tmp"), "{}", into[0].path);
		}

		// The same holds of a temporary directory outside the workspace.
		std::fs::create_dir(real.join("other")).unwrap();
		symlink("../ws/tmp/scratch", real.join("other/into-tmp")).unwrap();
		symlink("../../other", real.join("ws/tmp/to-other")).unwrap();
		let cache = Cache::with(&store, None, Roots::new(&link.join("other"), None).unwrap());
		for base in [&link, &real] {
			let inputs = |path: &str| cache.inputs(&[trace(&[(b'F', &base.join(path))], &tmp)], &[], &exe);
			assert!(inputs("ws/tmp/scratch").unwrap().is_empty());
			assert_eq!(inputs("ws/tmp/to-other").unwrap().len(), 1);
			assert!(inputs("other/../ws/tmp/scratch").unwrap().is_empty());
			// Only naming a link here reads nothing outside: the preload records a followed one's
			// target by itself, which is refused.
			assert!(inputs("ws/tmp/to-outside").unwrap().is_empty());
			assert!(inputs("outside").unwrap_err().contains("outside the workspace"));
			assert_eq!(inputs("other/into-tmp").unwrap().len(), 1);
		}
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
	fn tree_follows_symlinked_directories_without_looping() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		let target = scratch.0.join("target");
		std::fs::create_dir_all(target.join("nested")).unwrap();
		std::fs::write(target.join("nested/value"), "one").unwrap();
		std::os::unix::fs::symlink(target.join("nested"), root.join("fixtures/linked")).unwrap();
		std::os::unix::fs::symlink(".", target.join("nested/loop")).unwrap();
		let before = tree(&root.join("fixtures"), false, &roots);
		std::fs::write(target.join("nested/value"), "two").unwrap();
		assert_ne!(tree(&root.join("fixtures"), false, &roots), before);
		let root_link = root.join("fixtures-root");
		std::os::unix::fs::symlink(&target, &root_link).unwrap();
		let before = tree(&root_link, false, &roots);
		std::fs::write(target.join("nested/value"), "three").unwrap();
		assert_ne!(tree(&root_link, false, &roots), before);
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

#[cfg(test)]
mod test;

#[cfg(test)]
mod store_tests {
	use super::*;

	fn cache(dir: &Path, cap: u64, fresh: Duration) -> Store {
		Store::bounded(dir.to_owned(), cap, fresh)
	}

	fn key(n: usize) -> Key {
		Key::new("task", &[n.to_string()], serde_json::Map::new(), BTreeMap::new())
	}

	fn inputs(n: usize) -> Vec<Input> {
		vec![Input {
			path: format!("{WORKSPACE}/input"),
			seen: format!("file:{n}"),
		}]
	}

	/// The output `n` records: big enough that metadata outweighs the rest.
	fn output(n: usize) -> Vec<String> {
		vec![format!("{n}:{}", "x".repeat(4096))]
	}

	fn find(cache: &Store, n: usize) -> Option<Vec<String>> {
		cache
			.lookup(
				&key(n),
				|input| Some(input.seen.clone()),
				|_, lines| Some(lines.to_vec()),
			)
			.unwrap()
	}

	fn files(dir: &Path) -> Vec<PathBuf> {
		["blobs", "results", "manifests"]
			.iter()
			.flat_map(|sub| std::fs::read_dir(dir.join(sub)).unwrap())
			.map(|entry| entry.unwrap().path())
			.collect()
	}

	fn bytes(dir: &Path) -> u64 {
		files(dir)
			.iter()
			.map(|path| std::fs::metadata(path).unwrap().len())
			.sum()
	}

	fn set_time(path: &Path, at: SystemTime) {
		std::fs::File::options()
			.write(true)
			.open(path)
			.unwrap()
			.set_modified(at)
			.unwrap();
	}

	/// Every surviving manifest and result names only blobs the store still holds, and every blob
	/// is named by one of them.
	fn assert_reachable(dir: &Path) {
		let mut named = std::collections::BTreeSet::new();
		for (sub, blobs) in [
			("manifests", manifest_blobs as fn(&[u8]) -> Vec<String>),
			("results", result_blobs),
		] {
			for entry in std::fs::read_dir(dir.join(sub)).unwrap() {
				let bytes = std::fs::read(entry.unwrap().path()).unwrap();
				named.extend(blobs(&bytes));
			}
		}
		let held: std::collections::BTreeSet<String> = std::fs::read_dir(dir.join("blobs"))
			.unwrap()
			.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
			.collect();
		// A result's descriptor blob is named by its action and written with it.
		assert!(
			named.is_superset(&held),
			"orphaned blobs: {:?}",
			held.difference(&named)
		);
		assert!(held.is_superset(&named), "missing blobs: {:?}", named.difference(&held));
	}

	#[test]
	fn sweeps_least_recently_used_entries_to_three_quarters_of_the_cap() {
		let dir = crate::cargo::Scratch::create().unwrap();
		let writer = cache(&dir.0, u64::MAX, Duration::ZERO);
		for n in 0..20 {
			writer.store(&key(n), &inputs(n), &output(n), Duration::ZERO).unwrap();
			// Task n was last used n hours after the epoch, so task 0 is the least recent.
			let at = SystemTime::UNIX_EPOCH + Duration::from_secs(3600 * (n as u64 + 1));
			for path in files(&dir.0) {
				if std::fs::metadata(&path).unwrap().modified().unwrap() > at {
					set_time(&path, at);
				}
			}
		}
		assert_reachable(&dir.0);
		let before = bytes(&dir.0);
		let cap = before / 2;
		let sweeper = cache(&dir.0, cap, Duration::ZERO);
		// A hit makes task 0 the most recent.
		assert_eq!(find(&sweeper, 0), Some(output(0)));
		sweeper.sweep();
		let after = bytes(&dir.0);
		assert!(after <= cap / 4 * 3, "{after} bytes left over a cap of {cap}");
		// Each task holds about a twentieth: eviction stops once it reaches the low-water mark.
		assert!(
			after + before / 20 > cap / 4 * 3,
			"{after} bytes left, evicted too much"
		);
		assert_reachable(&dir.0);
		assert_eq!(find(&sweeper, 0), Some(output(0)));
		assert_eq!(find(&sweeper, 1), None);
		assert_eq!(find(&sweeper, 19), Some(output(19)));
		// Under the cap, a sweep keeps everything, even a blob only a remote manifest named.
		let orphan = Digest::blake3(b"remote inputs");
		sweeper.put_blob(&orphan, b"remote inputs");
		set_time(&sweeper.path("blobs", &orphan), SystemTime::UNIX_EPOCH);
		let kept = files(&dir.0).len();
		sweeper.sweep();
		assert_eq!(files(&dir.0).len(), kept);
	}

	#[test]
	fn keeps_a_shared_blob_until_its_last_entry_goes() {
		let dir = crate::cargo::Scratch::create().unwrap();
		let hour = Duration::from_secs(3600);
		let writer = cache(&dir.0, u64::MAX, hour);
		// Both tasks observed the same inputs, so their manifests share the inputs' blob.
		writer.store(&key(0), &inputs(7), &output(0), Duration::ZERO).unwrap();
		for path in files(&dir.0) {
			set_time(&path, SystemTime::UNIX_EPOCH);
		}
		writer.store(&key(1), &inputs(7), &output(1), Duration::ZERO).unwrap();
		// Only task 1's entries are fresh: its blobs, the shared one included, stay by reference.
		for entry in std::fs::read_dir(dir.0.join("blobs")).unwrap() {
			set_time(&entry.unwrap().path(), SystemTime::UNIX_EPOCH);
		}
		let shared = dir.0.join("blobs").join(name(&Digest::blake3(
			&serde_json::to_vec(&[["${workspace}/input", "file:7"]]).unwrap(),
		)));
		assert!(shared.exists());
		// A sweep down to nothing evicts only task 0, and keeps the blobs task 1 names.
		let sweeper = cache(&dir.0, 0, hour);
		sweeper.sweep();
		assert_reachable(&dir.0);
		assert!(shared.exists());
		assert_eq!(find(&sweeper, 0), None);
		assert_eq!(find(&sweeper, 1), Some(output(1)));
		for path in files(&dir.0) {
			set_time(&path, SystemTime::UNIX_EPOCH);
		}
		sweeper.sweep();
		assert_eq!(files(&dir.0), Vec::<PathBuf>::new());
	}

	#[test]
	fn concurrent_writes_and_finds_survive_sweeps() {
		let dir = crate::cargo::Scratch::create().unwrap();
		// A zero cap sweeps everything stale on every write.
		let cache = cache(&dir.0, 0, Duration::ZERO);
		std::thread::scope(|scope| {
			for thread in 0..4 {
				let cache = &cache;
				scope.spawn(move || {
					for round in 0..50 {
						let n = thread * 1000 + round % 5;
						cache.store(&key(n), &inputs(n), &output(n), Duration::ZERO).unwrap();
						// A hit returns what was stored; a sweep can only turn it into a miss.
						if let Some(found) = find(cache, n) {
							assert_eq!(found, output(n));
						}
					}
				});
			}
		});
		cache.sweep();
		assert_eq!(files(&dir.0), Vec::<PathBuf>::new());
	}

	#[test]
	fn keeps_the_newest_predictions() {
		let prediction = |n: u8| mbx_cache_protocol::ActionPrediction {
			invocation: Digest::blake3(&[n]),
			action: Digest::blake3(&[n, n]),
			adapter: "test".to_owned(),
			payload: "{}".to_owned(),
		};
		let identity = "a".repeat(64);
		let mut manifest = None;
		for n in 0..40 {
			manifest = Some(merged(&identity, manifest, &prediction(n)));
		}
		let manifest = manifest.unwrap();
		assert_eq!(manifest.predictions.len(), PREDICTIONS);
		assert_eq!(manifest.predictions[0], prediction(39));
		assert!(manifest.validate());
		// Recording the same inputs again moves them first, once.
		let again = merged(&identity, Some(manifest), &prediction(20));
		assert_eq!(again.predictions[0], prediction(20));
		assert_eq!(again.predictions.iter().filter(|p| **p == prediction(20)).count(), 1);
	}
}
