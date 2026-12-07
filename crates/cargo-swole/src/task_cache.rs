//! Shared task manifests and action results on top of the mbx-cache v1 client.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::mbx::{ActionResult, Digest, Remote, TaskActionManifest};

/// The most input sets one manifest keeps, newest first.
const PREDICTIONS: usize = 32;
const WORKSPACE: &str = "${workspace}";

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

/// A local task store backed by the configured remote cache.
pub(crate) struct TaskCache {
	store: Store,
	adapter: &'static str,
	remote: OnceLock<Result<Option<Remote>, String>>,
}

impl TaskCache {
	pub(crate) fn new(dir: PathBuf, adapter: &'static str) -> Result<Self, String> {
		Ok(Self {
			store: Store::new(dir)?,
			adapter,
			remote: OnceLock::new(),
		})
	}

	/// A store whose remote is already known, as `sim`'s cache and the tests set it.
	#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
	pub(crate) fn with(dir: PathBuf, adapter: &'static str, remote: Option<Remote>) -> Result<Self, String> {
		Ok(Self {
			store: Store::new(dir)?,
			adapter,
			remote: OnceLock::from(Ok(remote)),
		})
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

	/// Matches the invocation inputs before reading the action result.
	pub(crate) fn find<T>(
		&self,
		key: &Key,
		current: impl Fn(&Input) -> Option<String>,
		accept: impl Fn(&[Input], &[String]) -> Option<T>,
	) -> Result<Option<T>, String> {
		if let Some(found) = self.find_in(key, self.store.manifest(&key.identity), &current, &accept)? {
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
			if prediction.adapter != self.adapter {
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

	pub(crate) fn store(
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
			adapter: self.adapter.to_owned(),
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

/// The most bytes a [`Store`] keeps before a sweep evicts its least recently used entries.
const CAP: u64 = 1 << 30;
/// How long a written or hit entry stays fresh: a sweep never deletes a fresh file, so a writer's
/// blobs outlive the gap before its result and manifest name them, and a hit refreshes an entry's
/// time only once it is this old.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// How often a sweep runs while writes keep coming, across every process sharing a store.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
const STAMP: &str = "sweep";

/// This host's own cache, under swole's cache directory: blobs by digest, results by action, and
/// manifests by task identity, each written whole by a rename, so a reader never sees half of one
/// and concurrent writers each leave a whole one.
///
/// Writes keep it near [`CAP`] bytes: every [`SWEEP_EVERY`], or sooner after a burst of writes,
/// the process that takes the stamp file's lock evicts the least recently used manifests and
/// results, then the blobs none still names. A reader that loses an entry to a sweep sees a miss.
struct Store {
	dir: PathBuf,
	cap: u64,
	fresh: Duration,
	throttle: Mutex<Throttle>,
}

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

impl Store {
	fn new(dir: PathBuf) -> Result<Self, String> {
		Self::bounded(dir, CAP, FRESH)
	}

	fn bounded(dir: PathBuf, cap: u64, fresh: Duration) -> Result<Self, String> {
		for sub in ["blobs", "results", "manifests"] {
			let path = dir.join(sub);
			std::fs::create_dir_all(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
		}
		Ok(Self {
			dir,
			cap,
			fresh,
			throttle: Mutex::default(),
		})
	}

	fn path(&self, sub: &str, digest: &Digest) -> PathBuf {
		self.dir.join(sub).join(name(digest))
	}

	/// Writes `bytes` to `path` whole. The local cache is an optimization: a failed write loses
	/// an entry, which costs a later run a miss.
	fn write(&self, path: &Path, bytes: &[u8]) {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		let tmp = path.with_extension(format!(
			"tmp-{}-{}",
			std::process::id(),
			NEXT.fetch_add(1, Ordering::Relaxed)
		));
		let written = std::fs::File::create(&tmp).and_then(|mut file| file.write_all(bytes));
		if written.and_then(|()| std::fs::rename(&tmp, path)).is_err() {
			let _ = std::fs::remove_file(&tmp);
			return;
		}
		let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
		self.after_write(len);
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

	fn blob(&self, digest: &Digest) -> Option<Vec<u8>> {
		let bytes = std::fs::read(self.path("blobs", digest)).ok()?;
		digest.matches_bytes(&bytes).unwrap_or(false).then_some(bytes)
	}

	fn put_blob(&self, digest: &Digest, bytes: &[u8]) {
		self.write(&self.path("blobs", digest), bytes);
	}

	fn result(&self, action: &Digest) -> Option<ActionResult> {
		let bytes = self.read(&self.path("results", action))?;
		serde_json::from_slice(&bytes)
			.ok()
			.filter(|result: &ActionResult| result.action == *action)
	}

	fn put_result(&self, result: &ActionResult) {
		let bytes = serde_json::to_vec(result).expect("an action result serializes");
		self.write(&self.path("results", &result.action), &bytes);
	}

	fn manifest(&self, identity: &str) -> Option<TaskActionManifest> {
		let bytes = self.read(&self.dir.join("manifests").join(identity))?;
		serde_json::from_slice(&bytes).ok()
	}

	fn put_manifest(&self, manifest: &TaskActionManifest) {
		let bytes = serde_json::to_vec(manifest).expect("a manifest serializes");
		self.write(&self.dir.join("manifests").join(&manifest.task), &bytes);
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

#[cfg(test)]
mod tests {
	use super::*;

	fn cache(dir: &Path, cap: u64, fresh: Duration) -> TaskCache {
		TaskCache {
			store: Store::bounded(dir.to_owned(), cap, fresh).unwrap(),
			adapter: "test",
			remote: OnceLock::from(Ok(None)),
		}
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

	fn find(cache: &TaskCache, n: usize) -> Option<Vec<String>> {
		cache
			.find(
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
		sweeper.store.sweep();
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
		sweeper.store.put_blob(&orphan, b"remote inputs");
		set_time(&sweeper.store.path("blobs", &orphan), SystemTime::UNIX_EPOCH);
		let kept = files(&dir.0).len();
		sweeper.store.sweep();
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
		sweeper.store.sweep();
		assert_reachable(&dir.0);
		assert!(shared.exists());
		assert_eq!(find(&sweeper, 0), None);
		assert_eq!(find(&sweeper, 1), Some(output(1)));
		for path in files(&dir.0) {
			set_time(&path, SystemTime::UNIX_EPOCH);
		}
		sweeper.store.sweep();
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
		cache.store.sweep();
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
