//! The test cache: a batch whose every test passed in the hermetic sandbox, under the preload's
//! clock and randomness, is recorded with the files its processes observed, here and in mbx's
//! remote cache, and a later run that would launch the same batch of the same binary, whose
//! observed files still hold what they held, replays the pass instead.
//!
//! A batch is found in two steps, as mbx finds a build: its task identity (the binary's bytes,
//! the batch, and how it runs) selects a manifest of the input sets earlier passes observed, and
//! the first set the workspace still matches names the action whose result is the pass. Inputs
//! are named relative to the workspace and the target directory, so another checkout of the
//! same commit, at another path, finds the same passes.
//!
//! What the cache cannot key fails the batch rather than being cached unseen: a read outside the
//! workspace, its temporary directory and the host's immutable system paths, a raw directory
//! enumeration, and a program the preload cannot follow. A file the test reached by a path the
//! preload does not see, such as through glibc's internal opens or io_uring, is outside what any
//! preload can observe.
//!
//! The same two steps find a build's package manifests (packages.rs), whose inputs are the files
//! and variables a build read, and whose results name the test binaries it made.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::libtest::Status;
use crate::mbx::{ActionResult, Digest, Remote, TaskActionManifest};

/// Names the scheme every key and blob below follows; a change to any of them changes it.
const SCHEMA: &str = "swole-test-v1";

/// The most input sets one manifest keeps, newest first: each edit to a file a batch reads adds
/// one, and only recent ones can still match.
const PREDICTIONS: usize = 32;

/// The adapter that owns a prediction's payload, as mbx-cache names one.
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

/// The roots a key names paths under, each as Cargo spells it and as it resolves.
pub(super) struct Roots {
	/// The target directory's spellings, before the workspace's, which it may lie within; none
	/// until it is known.
	target: Vec<PathBuf>,
	workspace: Vec<PathBuf>,
}

impl Roots {
	pub(super) fn new(workspace: &Path, target: Option<&Path>) -> Result<Self, String> {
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
	pub(super) fn checkout(&self) -> &[PathBuf] {
		&self.workspace
	}

	/// The target directory's path, in each spelling.
	pub(super) fn target(&self) -> &[PathBuf] {
		&self.target
	}

	fn named(&self) -> impl Iterator<Item = (&Path, &'static str)> {
		let target = self.target.iter().map(|path| (path.as_path(), TARGET));
		target.chain(self.workspace.iter().map(|path| (path.as_path(), WORKSPACE)))
	}

	/// `path` under its root's placeholder, when it is under one.
	pub(super) fn relative(&self, path: &Path) -> Option<String> {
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
	pub(super) fn absolute(&self, named: &str) -> Option<PathBuf> {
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
	pub(super) fn portable(&self, text: &str) -> String {
		let mut text = text.to_owned();
		for (root, name) in self.named() {
			if let Some(root) = root.to_str() {
				text = text.replace(root, name);
			}
		}
		text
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
pub(super) fn io_uring() -> Result<bool, String> {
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

/// What every key of a run shares.
pub(super) struct Cache {
	store: Store,
	/// mbx's remote, read from its settings only once a lookup misses here or a pass is recorded,
	/// since reading them takes longer than a warm run.
	remote: OnceLock<Result<Option<Remote>, String>>,
	roots: Roots,
	cpu: String,
	io_uring: bool,
	preload: String,
	timeout: Duration,
	ignored: bool,
	/// How many batches replayed a pass.
	pub(super) hits: AtomicUsize,
}

/// What a task's result is keyed by, besides the inputs it observed.
pub(super) struct Key {
	identity: String,
	/// The action descriptor's fields, less the inputs.
	fields: serde_json::Map<String, Value>,
	/// What the task runs: a batch's tests, or a package.
	run: Vec<String>,
}

/// One file, directory, or variable a task observed, and what it held.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Input {
	/// Its path under a root's placeholder, an absolute path outside every root, or `env:NAME`.
	pub(super) path: String,
	/// What it held, as [`observe`], [`tree`] or [`variable`] says.
	pub(super) seen: String,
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
}

impl Mode {
	fn of(seen: &str) -> Self {
		match seen.split_once(':').map(|(kind, _)| kind) {
			Some("list") => Self::Listing,
			Some("tree") => Self::Tree,
			Some("package") => Self::Package,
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
			store: Store::new(crate::cache()?.join("test"))?,
			remote: OnceLock::new(),
			roots,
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
			store: Store::new(store.to_owned()).unwrap(),
			remote: OnceLock::from(Ok(remote)),
			roots,
			cpu: "avx2 sse2".to_owned(),
			io_uring: true,
			preload: "preload".to_owned(),
			timeout: Duration::from_secs(60),
			ignored: false,
			hits: AtomicUsize::new(0),
		}
	}

	pub(super) fn roots(&self) -> &Roots {
		&self.roots
	}

	pub(super) fn roots_mut(&mut self) -> &mut Roots {
		&mut self.roots
	}

	/// The remote, once mbx's settings are read; settings mbx would refuse fail the run.
	fn remote(&self) -> Result<Option<&Remote>, String> {
		match self.remote.get_or_init(Remote::configured) {
			Ok(remote) => Ok(remote.as_ref()),
			Err(why) => Err(why.clone()),
		}
	}

	/// What every key of this run holds: the scheme, the host's CPU, the preload, and how tests
	/// run.
	fn shared(&self, schema: &str) -> serde_json::Map<String, Value> {
		let Value::Object(vars) = json!({
			"cpu": self.cpu,
			"ignored": self.ignored.to_string(),
			"io_uring": self.io_uring.to_string(),
			"preload": self.preload,
			"schema": schema,
			"timeout_ns": self.timeout.as_nanos().to_string(),
		}) else {
			unreachable!()
		};
		vars
	}

	/// The key of `task` running `run`, keyed by `vars` and the environment `env`.
	fn task(
		&self,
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
		Key {
			identity,
			fields,
			run: run.to_vec(),
		}
	}

	/// A launch's environment `env` as a key holds it: each value a digest, as [`variable`] takes
	/// it, so no value, a credential's included, is ever stored or published.
	pub(super) fn environment(&self, env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
		env.iter()
			.map(|(name, value)| (name.clone(), variable(&self.roots, Some(value))))
			.collect()
	}

	/// The key of running `tests` of the binary `launch` describes.
	pub(super) fn key(&self, launch: &Launch, tests: &[String]) -> Key {
		let env: BTreeMap<String, Value> = launch
			.env
			.iter()
			.map(|(name, value)| (name.clone(), Value::from(value.as_str())))
			.collect();
		let mut vars = self.shared(SCHEMA);
		vars.insert("binary".to_owned(), Value::from(launch.hash));
		vars.insert("dir".to_owned(), Value::from(self.roots.portable(launch.dir)));
		vars.insert("target".to_owned(), Value::from(launch.triple));
		self.task("swole test", tests, vars, env)
	}

	/// The key of a build's manifest of `package`, built as `vars` and `env` say.
	pub(super) fn package_key(
		&self,
		package: &str,
		vars: serde_json::Map<String, Value>,
		env: BTreeMap<String, Value>,
	) -> Key {
		let mut all = self.shared(super::packages::SCHEMA);
		all.extend(vars);
		self.task("swole test build", &[package.to_owned()], all, env)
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

	/// The blob `digest`, from this host's store or else the remote's, which this host then keeps.
	fn blob(&self, digest: &Digest) -> Result<Option<Vec<u8>>, String> {
		if let Some(bytes) = self.store.blob(digest) {
			return Ok(Some(bytes));
		}
		let Some(remote) = self.remote()? else { return Ok(None) };
		let Ok(Some(bytes)) = remote.blob(digest) else {
			return Ok(None);
		};
		self.store.put_blob(digest, &bytes);
		Ok(Some(bytes))
	}

	/// Each test of `key`'s batch with the status an earlier pass gave it, when one still holds:
	/// its inputs hold what they held.
	pub(super) fn lookup(&self, key: &Key) -> Result<Option<Vec<(String, Status)>>, String> {
		let found = self.find(key, |lines| {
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

	/// What `accept` makes of the output an earlier run of `key`'s task recorded, from the first
	/// of its input sets that still holds, here or else on the remote.
	pub(super) fn find<T>(&self, key: &Key, accept: impl Fn(&[String]) -> Option<T>) -> Result<Option<T>, String> {
		if let Some(found) = self.find_in(key, self.store.manifest(&key.identity), &accept)? {
			return Ok(Some(found));
		}
		let Some(remote) = self.remote()?.filter(|remote| remote.reads()) else {
			return Ok(None);
		};
		let Ok(Some((manifest, _))) = remote.manifest(&key.identity) else {
			return Ok(None);
		};
		self.find_in(key, Some(manifest), &accept)
	}

	fn find_in<T>(
		&self,
		key: &Key,
		manifest: Option<TaskActionManifest>,
		accept: &impl Fn(&[String]) -> Option<T>,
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
					.entry((input.path.clone(), Mode::of(&input.seen)))
					.or_insert_with(|| self.current(input));
				now.as_deref() == Some(input.seen.as_str())
			});
			if !holds {
				continue;
			}
			if let Some(lines) = self.result(key, &prediction.action)?
				&& let Some(found) = accept(&lines)
			{
				return Ok(Some(found));
			}
		}
		Ok(None)
	}

	/// What `input` holds now, observed as it was when recorded.
	fn current(&self, input: &Input) -> Option<String> {
		if let Some(name) = input.path.strip_prefix("env:") {
			return Some(variable(&self.roots, std::env::var(name).ok().as_deref()));
		}
		let path = self.roots.absolute(&input.path)?;
		Some(match Mode::of(&input.seen) {
			Mode::Plain => observe(&path, false),
			Mode::Listing => observe(&path, true),
			Mode::Tree => tree(&path, false, &self.roots),
			Mode::Package => tree(&path, true, &self.roots),
		})
	}

	/// The output lines the result recorded for `key`'s `action` holds.
	fn result(&self, key: &Key, action: &Digest) -> Result<Option<Vec<String>>, String> {
		let result = match self.store.result(action) {
			Some(result) => result,
			None => {
				let Some(remote) = self.remote()? else { return Ok(None) };
				let Ok(Some(result)) = remote.action_result(action) else {
					return Ok(None);
				};
				self.store.put_result(&result);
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

	/// Records that `key`'s batch, started at `since`, passed with `statuses` in `elapsed`, having
	/// observed `traces`, in which paths under the `host` directories, the launch's library and
	/// program paths, key nothing: here, and on the remote where this host publishes. Errs, naming
	/// what it observed, when the cache cannot key what it observed, which fails the batch.
	pub(super) fn record(
		&self,
		key: &Key,
		traces: &[Trace],
		host: &[PathBuf],
		statuses: &[(String, Status)],
		since: SystemTime,
		elapsed: Duration,
	) -> Result<(), String> {
		let inputs = self.inputs(traces, host)?;
		if let Some(input) = self.unsettled(&inputs, since) {
			eprintln!(
				"swole: {} changed while a batch that read it ran, so its pass is not cached",
				input.path
			);
			return Ok(());
		}
		let output: Vec<String> = statuses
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
		self.store(key, &inputs, &output, elapsed)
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
			self.store.put_blob(digest, bytes);
		}
		self.store.put_result(&result);
		let prediction = mbx_cache_protocol::ActionPrediction {
			invocation: inputs_digest.clone(),
			action,
			adapter: ADAPTER.to_owned(),
			payload: "{}".to_owned(),
		};
		let merge = |manifest: Option<TaskActionManifest>| merged(&key.identity, manifest, &prediction);
		self.store.put_manifest(&merge(self.store.manifest(&key.identity)));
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

	/// The first of `inputs` in the workspace that changed after `since`, whose contents now a task
	/// that started then may not have read. The target directory's are Cargo's, which the build
	/// that wrote them finished before. Linux stamps a change by a clock up to a tick behind, so one
	/// in the first tick after `since`, before the task could start reading, may pass.
	pub(super) fn unsettled<'a>(&self, inputs: &'a [Input], since: SystemTime) -> Option<&'a Input> {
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
			if !input.path.starts_with(WORKSPACE) {
				return false;
			}
			let Some(path) = self.roots.absolute(&input.path) else {
				return false;
			};
			match Mode::of(&input.seen) {
				Mode::Plain | Mode::Listing => after(&path),
				Mode::Tree | Mode::Package => {
					after(&path)
						|| walk(
							&path,
							Mode::of(&input.seen) == Mode::Package,
							&self.roots,
							|_, full, _| !after(full),
						)
						.is_err()
				}
			}
		})
	}

	/// What the batch observed, as inputs, or why the cache cannot key it.
	fn inputs(&self, traces: &[Trace], host: &[PathBuf]) -> Result<Vec<Input>, String> {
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
				match self.classify(tag, raw, &trace.tmp, host) {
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
				let absolute = self.roots.absolute(&path).expect("an input is under a root");
				Input {
					seen: observe(&absolute, listing),
					path,
				}
			})
			.collect();
		inputs.sort();
		Ok(inputs)
	}

	/// What a trace record says to key: a path and whether its listing was read, nothing for a
	/// path that cannot move the result, or why the cache cannot key it.
	fn classify(&self, tag: u8, raw: &Path, tmp: &Path, host: &[PathBuf]) -> Result<Option<(String, bool)>, String> {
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
			.roots
			.workspace
			.iter()
			.any(|root| root.starts_with(&path) && *root != path)
		{
			return Ok(None);
		}
		if path.starts_with(tmp) {
			return Ok(None);
		}
		let resolved = resolve(&path);
		let allowed = |path: &Path| {
			path.starts_with(tmp)
				|| SYSTEM.iter().any(|allowed| path.starts_with(allowed))
				|| host.iter().any(|dir| path.starts_with(dir))
		};
		let named = self.roots.relative(&path).or_else(|| self.roots.relative(&resolved));
		let Some(named) = named else {
			return match allowed(&path) || allowed(&resolved) {
				true => Ok(None),
				false => Err(format!("read {shown}, a host file outside the workspace")),
			};
		};
		if self.roots.relative(&resolved).is_none() && !allowed(&resolved) {
			return Err(format!(
				"read {shown}, which leads outside the workspace, to {}",
				resolved.display()
			));
		}
		match tag {
			b'G' => Err(format!(
				"listed {named} with a raw getdents64, whose order and entries the preload cannot track: use readdir, as std::fs::read_dir does"
			)),
			b'F' | b'M' => Ok(Some((named, false))),
			b'D' => Ok(Some((named, true))),
			tag => Err(format!("the preload traced {shown} with an unknown tag {tag}")),
		}
	}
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

/// `path` as the filesystem resolves it: its longest existing ancestor canonicalized, with the
/// components past it as they are.
fn resolve(path: &Path) -> PathBuf {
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

/// What `path` holds now, as an input records it: what [`held`] says, following symlinks, and
/// where `path` is itself a symlink, what it points to, which a test reading the link sees.
pub(super) fn observe(path: &Path, listing: bool) -> String {
	let seen = held(path, listing);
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
/// what else it is.
fn held(path: &Path, listing: bool) -> String {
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
			return format!("dir:{mode:o}");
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
		return format!("list:{}:{mode:o}", hash.finalize().to_hex());
	}
	if metadata.is_file() {
		let mut hash = blake3::Hasher::new();
		return match hash.update_reader(match std::fs::File::open(path) {
			Ok(file) => file,
			Err(err) => return format!("error:{:?}", err.kind()),
		}) {
			Ok(_) => format!("file:{}:{}:{mode:o}", hash.finalize().to_hex(), metadata.len()),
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

/// Everything under the directory `path` as one digest: each entry's path below it and what it
/// holds, as [`observe`] says, never descending into the target directory or through a symlink.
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
	let mut hash = blake3::Hasher::new();
	let walked = walk(path, package, roots, |rel, full, kind| {
		let seen = if kind.is_dir() {
			"dir".to_owned()
		} else if kind.is_symlink() {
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

/// This host's own cache, under swole's cache directory: blobs by digest, results by action, and
/// manifests by task identity, each written whole by a rename, so a reader never sees half of one
/// and concurrent writers each leave a whole one.
struct Store {
	dir: PathBuf,
}

impl Store {
	fn new(dir: PathBuf) -> Result<Self, String> {
		for sub in ["blobs", "results", "manifests"] {
			let path = dir.join(sub);
			std::fs::create_dir_all(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
		}
		Ok(Self { dir })
	}

	fn path(&self, sub: &str, digest: &Digest) -> PathBuf {
		self.dir
			.join(sub)
			.join(format!("{}-{}-{}", digest.algorithm, digest.hash, digest.size))
	}

	/// Writes `bytes` to `path` whole. The local cache is an optimization: a failed write loses
	/// an entry, which costs a later run a miss.
	fn write(path: &Path, bytes: &[u8]) {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		let tmp = path.with_extension(format!(
			"tmp-{}-{}",
			std::process::id(),
			NEXT.fetch_add(1, Ordering::Relaxed)
		));
		let written = std::fs::File::create(&tmp).and_then(|mut file| file.write_all(bytes));
		if written.and_then(|()| std::fs::rename(&tmp, path)).is_err() {
			let _ = std::fs::remove_file(&tmp);
		}
	}

	fn blob(&self, digest: &Digest) -> Option<Vec<u8>> {
		let bytes = std::fs::read(self.path("blobs", digest)).ok()?;
		digest.matches_bytes(&bytes).unwrap_or(false).then_some(bytes)
	}

	fn put_blob(&self, digest: &Digest, bytes: &[u8]) {
		Self::write(&self.path("blobs", digest), bytes);
	}

	fn result(&self, action: &Digest) -> Option<ActionResult> {
		let bytes = std::fs::read(self.path("results", action)).ok()?;
		serde_json::from_slice(&bytes)
			.ok()
			.filter(|result: &ActionResult| result.action == *action)
	}

	fn put_result(&self, result: &ActionResult) {
		let bytes = serde_json::to_vec(result).expect("an action result serializes");
		Self::write(&self.path("results", &result.action), &bytes);
	}

	fn manifest(&self, identity: &str) -> Option<TaskActionManifest> {
		let bytes = std::fs::read(self.dir.join("manifests").join(identity)).ok()?;
		serde_json::from_slice(&bytes).ok()
	}

	fn put_manifest(&self, manifest: &TaskActionManifest) {
		let bytes = serde_json::to_vec(manifest).expect("a manifest serializes");
		Self::write(&self.dir.join("manifests").join(&manifest.task), &bytes);
	}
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
		assert!(cache.lookup(&key).unwrap().is_none());
		let tmp = scratch.0.join("tmp");
		let records = [
			(b'F', root.join("fixtures/./a")),
			(b'M', root.join("fixtures/absent")),
			(b'D', root.join("fixtures")),
			(b'F', tmp.join("scratch")),
			(b'F', PathBuf::from("/proc/self/cgroup")),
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
					&[trace(&records, &tmp)],
					&[],
					&statuses,
					since,
					Duration::from_millis(5),
				)
				.unwrap()
		};
		record(SystemTime::UNIX_EPOCH);
		assert!(cache.lookup(&key).unwrap().is_none());
		record(SystemTime::now());
		assert_eq!(cache.lookup(&key).unwrap().unwrap(), statuses);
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
		assert_eq!(moved_key.identity, key.identity);
		assert_eq!(moved.lookup(&moved_key).unwrap().unwrap(), statuses);
		// An edited file, a file that appeared, and a new entry in a listed directory each miss.
		std::fs::write(other.join("fixtures/a"), "edited").unwrap();
		assert!(moved.lookup(&moved_key).unwrap().is_none());
		std::fs::write(other.join("fixtures/a"), "a").unwrap();
		assert!(moved.lookup(&moved_key).unwrap().is_some());
		std::fs::create_dir(other.join("fixtures/absent")).unwrap();
		assert!(moved.lookup(&moved_key).unwrap().is_none());
		std::fs::remove_dir(other.join("fixtures/absent")).unwrap();
		std::fs::write(other.join("fixtures/new"), "").unwrap();
		assert!(moved.lookup(&moved_key).unwrap().is_none());
		std::fs::remove_file(other.join("fixtures/new")).unwrap();
		assert!(moved.lookup(&moved_key).unwrap().is_some());
		// Another binary, test list, timeout, CPU, or io_uring support is another key.
		let env = cache.environment(&launch_env(&root));
		let launch = Launch {
			hash: "bin2",
			triple: "x86_64-unknown-linux-gnu",
			dir: root.to_str().unwrap(),
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests).identity, key.identity);
		let launch = Launch {
			hash: "bin",
			triple: "x86_64-unknown-linux-gnu",
			dir: root.to_str().unwrap(),
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests[..1]).identity, key.identity);
		let mut stricter = Cache::with(&store, None, Roots::new(&root, Some(&root.join("target"))).unwrap());
		stricter.timeout = Duration::from_secs(1);
		assert_ne!(stricter.key(&launch, &tests).identity, key.identity);
		stricter.timeout = cache.timeout;
		stricter.cpu = "sse2".to_owned();
		assert_ne!(stricter.key(&launch, &tests).identity, key.identity);
		stricter.cpu = cache.cpu.clone();
		stricter.io_uring = false;
		assert_ne!(stricter.key(&launch, &tests).identity, key.identity);
		// No value of the environment is in what a key publishes.
		let descriptor = serde_json::to_string(&key.fields).unwrap();
		assert!(
			launch_env(&root)
				.values()
				.all(|value| !descriptor.contains(value.as_str()))
		);
	}

	#[test]
	fn refuses_what_it_cannot_key() {
		let (scratch, roots) = workspace();
		let root = scratch.0.join("ws");
		let cache = Cache::with(&scratch.0.join("store"), None, roots);
		let tmp = scratch.0.join("tmp");
		let refused = |tag: u8, path: &Path, host: &[PathBuf]| {
			cache
				.inputs(&[trace(&[(tag, path)], &tmp)], host)
				.expect_err(&path.display().to_string())
		};
		let outside = scratch.0.join("outside");
		std::fs::write(&outside, "host").unwrap();
		assert!(refused(b'F', &outside, &[]).contains("outside the workspace"));
		assert!(
			cache
				.inputs(&[trace(&[(b'F', &outside)], &tmp)], std::slice::from_ref(&scratch.0))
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
		assert!(cache.inputs(&[ancestor], &[]).unwrap().is_empty());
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

	#[test]
	fn keeps_the_newest_predictions() {
		let prediction = |n: u8| mbx_cache_protocol::ActionPrediction {
			invocation: Digest::blake3(&[n]),
			action: Digest::blake3(&[n, n]),
			adapter: ADAPTER.to_owned(),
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
