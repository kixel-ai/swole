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
//! enumeration, a program the preload cannot follow, and a binary holding the checkout's path.
//! A file the test reached by a path the preload does not see, such as through glibc's internal
//! opens or io_uring, is outside what any preload can observe.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
	/// The target directory's spellings, before the workspace's, which it may lie within.
	target: Vec<PathBuf>,
	workspace: Vec<PathBuf>,
}

impl Roots {
	pub(super) fn new(workspace: &Path, target: &Path) -> Result<Self, String> {
		let spellings = |path: &Path| -> Result<Vec<PathBuf>, String> {
			let canonical = path
				.canonicalize()
				.map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
			let mut all = vec![clean(path), canonical];
			all.dedup();
			Ok(all)
		};
		Ok(Self {
			target: spellings(target)?,
			workspace: spellings(workspace)?,
		})
	}

	/// The checkout's path, in each spelling, which no test binary may hold.
	pub(super) fn checkout(&self) -> &[PathBuf] {
		&self.workspace
	}

	fn named(&self) -> impl Iterator<Item = (&Path, &'static str)> {
		let target = self.target.iter().map(|path| (path.as_path(), TARGET));
		target.chain(self.workspace.iter().map(|path| (path.as_path(), WORKSPACE)))
	}

	/// `path` under its root's placeholder, when it is under one.
	fn relative(&self, path: &Path) -> Option<String> {
		self.named().find_map(|(root, name)| {
			let rest = path.strip_prefix(root).ok()?;
			let rest = rest.to_str()?;
			Some(match rest.is_empty() {
				true => name.to_owned(),
				false => format!("{name}/{rest}"),
			})
		})
	}

	/// The path a placeholder `named` stands for here.
	fn absolute(&self, named: &str) -> Option<PathBuf> {
		let (root, rest) = match named.split_once('/') {
			Some((root, rest)) => (root, rest),
			None => (named, ""),
		};
		let base = match root {
			WORKSPACE => &self.workspace[0],
			TARGET => &self.target[0],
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

/// What every key of a run shares.
pub(super) struct Cache {
	store: Store,
	remote: Option<Remote>,
	roots: Roots,
	cpu: String,
	preload: String,
	timeout: Duration,
	ignored: bool,
	/// How many batches replayed a pass.
	pub(super) hits: AtomicUsize,
}

/// What a batch's pass is keyed by, besides the files it observed.
pub(super) struct Key {
	identity: String,
	/// The action descriptor's fields, less the inputs.
	fields: serde_json::Map<String, Value>,
	tests: Vec<String>,
}

/// One file or directory a batch observed, and what it held.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Input {
	/// Its path under a root's placeholder.
	path: String,
	/// What it held, as [`observe`] says.
	seen: String,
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
	pub(super) dir: &'a Path,
	pub(super) env: &'a BTreeMap<String, String>,
}

impl Cache {
	pub(super) fn new(roots: Roots, preload: &Path, timeout: Duration, ignored: bool) -> Result<Self, String> {
		let preload = std::fs::read(preload).map_err(|e| format!("cannot read {}: {e}", preload.display()))?;
		Ok(Self {
			store: Store::new(crate::cache()?.join("test"))?,
			remote: Remote::configured()?,
			roots,
			cpu: cpu()?,
			preload: blake3::hash(&preload).to_hex().to_string(),
			timeout,
			ignored,
			hits: AtomicUsize::new(0),
		})
	}

	#[cfg(test)]
	fn with(store: &Path, remote: Option<Remote>, roots: Roots) -> Self {
		Self {
			store: Store::new(store.to_owned()).unwrap(),
			remote,
			roots,
			cpu: "avx2 sse2".to_owned(),
			preload: "preload".to_owned(),
			timeout: Duration::from_secs(60),
			ignored: false,
			hits: AtomicUsize::new(0),
		}
	}

	pub(super) fn roots(&self) -> &Roots {
		&self.roots
	}

	/// The key of running `tests` of the binary `launch` describes.
	pub(super) fn key(&self, launch: &Launch, tests: &[String]) -> Key {
		let env: BTreeMap<String, Value> = launch
			.env
			.iter()
			.map(|(name, value)| (name.clone(), Value::from(self.roots.portable(value))))
			.collect();
		let dir = self.roots.portable(&launch.dir.to_string_lossy());
		let vars = json!({
			"binary": launch.hash,
			"cpu": self.cpu,
			"dir": dir,
			"ignored": self.ignored.to_string(),
			"preload": self.preload,
			"schema": SCHEMA,
			"target": launch.triple,
			"timeout_ns": self.timeout.as_nanos().to_string(),
		});
		let identity = blake3::hash(&serde_json::to_vec(&json!([vars, env, tests])).expect("JSON serializes"))
			.to_hex()
			.to_string();
		let mut vars = vars;
		vars["identity"] = Value::from(identity.clone());
		let fields = json!({
			"version": 1,
			"kind": "task",
			"task": "swole test",
			"phase": "normal",
			"run": tests,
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
			tests: tests.to_vec(),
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

	/// The blob `digest`, from this host's store or else the remote's, which this host then keeps.
	fn blob(&self, digest: &Digest) -> Option<Vec<u8>> {
		if let Some(bytes) = self.store.blob(digest) {
			return Some(bytes);
		}
		let bytes = self.remote.as_ref()?.blob(digest).ok()??;
		self.store.put_blob(digest, &bytes);
		Some(bytes)
	}

	/// Each test of `key`'s batch with the status an earlier pass gave it, when one still holds:
	/// its inputs hold what they held.
	pub(super) fn lookup(&self, key: &Key) -> Option<Vec<(String, Status)>> {
		let found = self.find(key, self.store.manifest(&key.identity)).or_else(|| {
			let remote = self.remote.as_ref().filter(|remote| remote.reads())?;
			let (manifest, _) = remote.manifest(&key.identity).ok()??;
			self.find(key, Some(manifest))
		})?;
		self.hits.fetch_add(1, Ordering::Relaxed);
		Some(found)
	}

	fn find(&self, key: &Key, manifest: Option<TaskActionManifest>) -> Option<Vec<(String, Status)>> {
		let manifest = manifest.filter(|manifest| manifest.task == key.identity)?;
		let mut seen = BTreeMap::new();
		for prediction in &manifest.predictions {
			if prediction.adapter != ADAPTER {
				continue;
			}
			let Some(inputs) = self.blob(&prediction.invocation) else {
				continue;
			};
			let Some(inputs) = parse_inputs(&inputs) else {
				continue;
			};
			// Another host's manifest can name any action: only one whose descriptor this key and
			// these inputs build counts.
			if Self::action(key, &prediction.invocation).1 != prediction.action {
				continue;
			}
			let holds = inputs.iter().all(|input| {
				let now = seen.entry(input.path.clone()).or_insert_with(|| {
					let listing = input.seen.starts_with("list:");
					self.roots.absolute(&input.path).map(|path| observe(&path, listing))
				});
				now.as_deref() == Some(input.seen.as_str())
			});
			if !holds {
				continue;
			}
			if let Some(found) = self.result(key, &prediction.action) {
				return Some(found);
			}
		}
		None
	}

	/// The tests and statuses the result recorded for `action` replays.
	fn result(&self, key: &Key, action: &Digest) -> Option<Vec<(String, Status)>> {
		let result = match self.store.result(action) {
			Some(result) => result,
			None => {
				let result = self.remote.as_ref()?.action_result(action).ok()??;
				self.store.put_result(&result);
				result
			}
		};
		let metadata = self.blob(result.metadata.as_ref()?)?;
		let replayed = replay(&metadata, &key.identity)?;
		// A result for any other set of tests is not this batch's.
		let names: Vec<&String> = replayed.iter().map(|(name, _)| name).collect();
		(names == key.tests.iter().collect::<Vec<_>>()).then_some(replayed)
	}

	/// Records that `key`'s batch passed with `statuses` in `elapsed`, having observed `traces`, in
	/// which paths under the `host` directories, the launch's library and program paths, key nothing:
	/// here, and on the remote where this host publishes. Errs, naming what it observed, when the
	/// cache cannot key what it observed, which fails the batch.
	pub(super) fn record(
		&self,
		key: &Key,
		traces: &[Trace],
		host: &[PathBuf],
		statuses: &[(String, Status)],
		elapsed: Duration,
	) -> Result<(), String> {
		let inputs = self.inputs(traces, host)?;
		let inputs_bytes = serde_json::to_vec(
			&inputs
				.iter()
				.map(|input| json!([input.path, input.seen]))
				.collect::<Vec<_>>(),
		)
		.expect("JSON serializes");
		let inputs_digest = Digest::blake3(&inputs_bytes);
		let (descriptor, action) = Self::action(key, &inputs_digest);
		let output: Vec<Value> = statuses
			.iter()
			.map(|(name, status)| {
				let status = match status {
					Status::Ok => "ok",
					Status::Ignored => "ignored",
					Status::Failed => unreachable!("only a passing batch is recorded"),
				};
				json!({"stream": "stdout", "line": format!("test {name} ... {status}")})
			})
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
		if let Some(remote) = self.remote.as_ref().filter(|remote| remote.writes()) {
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

/// What `path` holds now, following symlinks, as an input records it: missing, a directory (with
/// a digest of its entries' names and types when `listing`), a file's digest, or what else it is.
fn observe(path: &Path, listing: bool) -> String {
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
	if metadata.is_dir() {
		if !listing {
			return "dir".to_owned();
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
		return format!("list:{}", hash.finalize().to_hex());
	}
	if metadata.is_file() {
		let mut hash = blake3::Hasher::new();
		return match hash.update_reader(match std::fs::File::open(path) {
			Ok(file) => file,
			Err(err) => return format!("error:{:?}", err.kind()),
		}) {
			Ok(_) => format!("file:{}:{}", hash.finalize().to_hex(), metadata.len()),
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

fn parse_inputs(bytes: &[u8]) -> Option<Vec<Input>> {
	let pairs: Vec<(String, String)> = serde_json::from_slice(bytes).ok()?;
	Some(pairs.into_iter().map(|(path, seen)| Input { path, seen }).collect())
}

/// The tests and statuses a pass's metadata recorded, if it is task metadata of `identity`.
fn replay(metadata: &[u8], identity: &str) -> Option<Vec<(String, Status)>> {
	let metadata: Value = serde_json::from_slice(metadata).ok()?;
	if metadata["kind"] != "task" || metadata["task_identity"] != identity {
		return None;
	}
	metadata["output"]
		.as_array()?
		.iter()
		.map(|line| {
			let line = line["line"].as_str()?.strip_prefix("test ")?;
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
		let roots = Roots::new(&root, &root.join("target")).unwrap();
		(scratch, roots)
	}

	fn launch_env(root: &Path) -> BTreeMap<String, String> {
		BTreeMap::from([("CARGO_MANIFEST_DIR".to_owned(), root.to_str().unwrap().to_owned())])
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
		let env = launch_env(&root);
		let key = cache.key(
			&Launch {
				hash: "bin",
				triple: "x86_64-unknown-linux-gnu",
				dir: &root,
				env: &env,
			},
			&tests,
		);
		assert!(cache.lookup(&key).is_none());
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
		cache
			.record(&key, &[trace(&records, &tmp)], &[], &statuses, Duration::from_millis(5))
			.unwrap();
		assert_eq!(cache.lookup(&key).unwrap(), statuses);
		// Another checkout of the same files, at another path, with its own store pointed at the
		// same one, finds it.
		let other = scratch.0.join("other");
		std::fs::create_dir_all(other.join("target/debug")).unwrap();
		std::fs::create_dir_all(other.join("fixtures")).unwrap();
		std::fs::write(other.join("fixtures/a"), "a").unwrap();
		let moved = Cache::with(&store, None, Roots::new(&other, &other.join("target")).unwrap());
		let moved_key = moved.key(
			&Launch {
				hash: "bin",
				triple: "x86_64-unknown-linux-gnu",
				dir: &other,
				env: &launch_env(&other),
			},
			&tests,
		);
		assert_eq!(moved_key.identity, key.identity);
		assert_eq!(moved.lookup(&moved_key).unwrap(), statuses);
		// An edited file, a file that appeared, and a new entry in a listed directory each miss.
		std::fs::write(other.join("fixtures/a"), "edited").unwrap();
		assert!(moved.lookup(&moved_key).is_none());
		std::fs::write(other.join("fixtures/a"), "a").unwrap();
		assert!(moved.lookup(&moved_key).is_some());
		std::fs::create_dir(other.join("fixtures/absent")).unwrap();
		assert!(moved.lookup(&moved_key).is_none());
		std::fs::remove_dir(other.join("fixtures/absent")).unwrap();
		std::fs::write(other.join("fixtures/new"), "").unwrap();
		assert!(moved.lookup(&moved_key).is_none());
		std::fs::remove_file(other.join("fixtures/new")).unwrap();
		assert!(moved.lookup(&moved_key).is_some());
		// Another binary, test list, or timeout is another key.
		let env = launch_env(&root);
		let launch = Launch {
			hash: "bin2",
			triple: "x86_64-unknown-linux-gnu",
			dir: &root,
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests).identity, key.identity);
		let launch = Launch {
			hash: "bin",
			triple: "x86_64-unknown-linux-gnu",
			dir: &root,
			env: &env,
		};
		assert_ne!(cache.key(&launch, &tests[..1]).identity, key.identity);
		let mut stricter = Cache::with(&store, None, Roots::new(&root, &root.join("target")).unwrap());
		stricter.timeout = Duration::from_secs(1);
		assert_ne!(stricter.key(&launch, &tests).identity, key.identity);
		stricter.timeout = cache.timeout;
		stricter.cpu = "sse2".to_owned();
		assert_ne!(stricter.key(&launch, &tests).identity, key.identity);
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
		let file = observe(&dir.join("a"), false);
		assert!(file.starts_with("file:") && file.ends_with(":1"), "{file}");
		assert_eq!(observe(&dir, false), "dir");
		let listed = observe(&dir, true);
		std::fs::write(dir.join("b"), "").unwrap();
		assert_ne!(observe(&dir, true), listed);
		assert_eq!(observe(&dir.join("absent"), false), "missing");
		assert_eq!(observe(&dir.join("a/below-a-file"), false), "missing");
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
