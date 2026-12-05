//! Shared task manifests and action results on top of the mbx-cache v1 client.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
