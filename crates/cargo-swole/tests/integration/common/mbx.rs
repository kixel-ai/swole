//! An in-process mbx-cache v1 server for `swole test`'s cache, holding what the real one holds
//! and refusing what it refuses: a task action descriptor or metadata blob that is not canonical
//! JSON of schema 1, a result before its blobs, and a manifest write whose entity tag is stale.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use mbx_cache_protocol::{ActionResult, TaskActionManifest};

#[derive(Default)]
pub struct State {
	blobs: BTreeMap<String, Vec<u8>>,
	pub duplicate_blobs: usize,
	results: BTreeMap<String, Vec<u8>>,
	manifests: BTreeMap<String, (Vec<u8>, String)>,
	/// Every request, as `METHOD path`.
	pub requests: Vec<String>,
}

impl State {
	/// How many results it holds for `task`'s actions, whose descriptor blob each names it.
	pub fn results(&self, task: &str) -> usize {
		self.results
			.keys()
			.filter(|action| {
				self.blobs
					.get(*action)
					.and_then(|descriptor| serde_json::from_slice::<serde_json::Value>(descriptor).ok())
					.is_some_and(|descriptor| descriptor["task"] == task)
			})
			.count()
	}
}

pub struct Server {
	pub url: String,
	pub state: Arc<Mutex<State>>,
}

pub fn serve() -> Server {
	let listener = TcpListener::bind("127.0.0.1:0").unwrap();
	let url = format!("http://{}", listener.local_addr().unwrap());
	let state = Arc::new(Mutex::new(State::default()));
	let shared = state.clone();
	std::thread::spawn(move || {
		for stream in listener.incoming() {
			let Ok(stream) = stream else { continue };
			let state = shared.clone();
			std::thread::spawn(move || connection(stream, &state));
		}
	});
	Server { url, state }
}

fn connection(stream: TcpStream, state: &Mutex<State>) {
	let mut reader = BufReader::new(stream.try_clone().unwrap());
	let mut writer = stream;
	loop {
		let mut line = String::new();
		if reader.read_line(&mut line).unwrap_or(0) == 0 {
			return;
		}
		let mut parts = line.split_whitespace();
		let (method, path) = (parts.next().unwrap().to_owned(), parts.next().unwrap().to_owned());
		let mut headers = BTreeMap::new();
		loop {
			let mut header = String::new();
			reader.read_line(&mut header).unwrap();
			let header = header.trim_end();
			if header.is_empty() {
				break;
			}
			let (name, value) = header.split_once(':').unwrap();
			headers.insert(name.trim().to_lowercase(), value.trim().to_owned());
		}
		let length: usize = headers.get("content-length").map_or(0, |n| n.parse().unwrap());
		let mut body = vec![0; length];
		reader.read_exact(&mut body).unwrap();
		let (status, extra, reply) = handle(state, &method, &path, &headers, body);
		let extra: String = extra
			.iter()
			.map(|(name, value)| format!("{name}: {value}\r\n"))
			.collect();
		let head = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\n{extra}\r\n", reply.len());
		if writer
			.write_all(head.as_bytes())
			.and_then(|()| writer.write_all(&reply))
			.is_err()
		{
			return;
		}
	}
}

type Reply = (u16, Vec<(&'static str, String)>, Vec<u8>);

fn handle(state: &Mutex<State>, method: &str, path: &str, headers: &BTreeMap<String, String>, body: Vec<u8>) -> Reply {
	let mut state = state.lock().unwrap();
	state.requests.push(format!("{method} {path}"));
	let refuse = |status: u16, why: &str| (status, Vec::new(), why.as_bytes().to_vec());
	if headers.get("mbx-cache-protocol").map(String::as_str) != Some("1")
		|| !headers.contains_key("mbx-cache-namespace")
	{
		return refuse(400, "protocol and namespace headers are required");
	}
	if path == "/v1/capabilities" {
		let capabilities = serde_json::json!({
			"protocol": {"major": 1, "minor": 0},
			"action_kinds": {"task": {"action_schema": 1, "metadata_schema": 1}},
			"features": {"action_manifests": true},
		});
		return (200, Vec::new(), serde_json::to_vec(&capabilities).unwrap());
	}
	let Some((kind, key)) = path.strip_prefix("/v1/").and_then(|rest| rest.split_once('/')) else {
		return refuse(404, "no such endpoint");
	};
	let key = key.to_owned();
	let immutable = headers.get("if-none-match").map(String::as_str) == Some("*");
	match (method, kind) {
		("GET", "blobs") => match state.blobs.get(&key) {
			Some(blob) => (200, Vec::new(), blob.clone()),
			None => refuse(404, "blob not found"),
		},
		("PUT", "blobs") => {
			let (_, hash, size) = split(&key);
			if !immutable || blake3::hash(&body).to_hex().as_str() != hash || body.len() as u64 != size {
				return refuse(400, "a blob write needs If-None-Match: * and its digest's bytes");
			}
			if state.blobs.contains_key(&key) {
				// Exercise both ways a peer can reject a conditional create that lost a race.
				state.duplicate_blobs += 1;
				let status = if state.duplicate_blobs == 1 { 409 } else { 412 };
				return refuse(status, "the blob already exists");
			}
			state.blobs.insert(key, body);
			(201, Vec::new(), Vec::new())
		}
		("GET", "action-results") => match state.results.get(&key) {
			Some(result) => (200, Vec::new(), result.clone()),
			None => refuse(404, "action result not found"),
		},
		("PUT", "action-results") => {
			let Ok(result) = serde_json::from_slice::<ActionResult>(&body) else {
				return refuse(400, "not an action result");
			};
			if !immutable || result.action.key() != key || result.version != 1 || result.output_root.is_some() {
				return refuse(400, "action result does not match request");
			}
			let descriptor = state.blobs.get(&key).cloned();
			let metadata = result
				.metadata
				.as_ref()
				.and_then(|digest| state.blobs.get(&digest.key()).cloned());
			if let Err(why) = task_action(descriptor).and_then(|()| task_metadata(metadata)) {
				return refuse(422, &why);
			}
			if let Some(existing) = state.results.get(&key) {
				return match *existing == body {
					true => (204, Vec::new(), Vec::new()),
					false => refuse(409, "an immutable action result already exists"),
				};
			}
			state.results.insert(key, body);
			(201, Vec::new(), Vec::new())
		}
		("GET", "action-manifests") => match state.manifests.get(&key) {
			Some((manifest, etag)) => (200, vec![("etag", format!("\"{etag}\""))], manifest.clone()),
			None => refuse(404, "action manifest not found"),
		},
		("PUT", "action-manifests") => {
			let Ok(manifest) = serde_json::from_slice::<TaskActionManifest>(&body) else {
				return refuse(400, "not an action manifest");
			};
			if !manifest.validate() || manifest.selector_digest().key() != key {
				return refuse(400, "action manifest does not match request");
			}
			let current = state.manifests.get(&key).map(|(_, etag)| format!("\"{etag}\""));
			let fresh = match headers.get("if-match") {
				Some(tag) => current.as_ref() == Some(tag),
				None => immutable && current.is_none(),
			};
			if !fresh {
				return refuse(412, "action manifest changed; read and merge it before retrying");
			}
			let etag = blake3::hash(&body).to_hex().to_string();
			state.manifests.insert(key, (body, etag.clone()));
			(201, vec![("etag", format!("\"{etag}\""))], Vec::new())
		}
		_ => refuse(405, "unsupported"),
	}
}

fn split(key: &str) -> (&str, &str, u64) {
	let mut parts = key.splitn(3, '/');
	let algorithm = parts.next().unwrap();
	let hash = parts.next().unwrap();
	(algorithm, hash, parts.next().unwrap().parse().unwrap())
}

/// Refuses a blob that is not the canonical JSON object serde_json writes back byte for byte.
fn canonical(blob: Option<Vec<u8>>, what: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
	let blob = blob.ok_or(format!("{what} blob is missing"))?;
	let value: serde_json::Value = serde_json::from_slice(&blob).map_err(|_| format!("{what} is invalid JSON"))?;
	if serde_json::to_vec(&value).unwrap() != blob {
		return Err(format!("{what} is not canonical JSON"));
	}
	match value {
		serde_json::Value::Object(object) => Ok(object),
		_ => Err(format!("{what} must be a JSON object")),
	}
}

/// mbx-cache's `validate_task_action`: every field of schema 1, of its type.
fn task_action(blob: Option<Vec<u8>>) -> Result<(), String> {
	let action = canonical(blob, "action descriptor")?;
	for field in [
		"version",
		"kind",
		"task",
		"phase",
		"run",
		"args",
		"shell",
		"outputs",
		"root",
		"source_hash",
		"environment",
		"vars",
		"tools",
		"os",
		"arch",
	] {
		if !action.contains_key(field) {
			return Err(format!("task action field {field:?} is required"));
		}
	}
	let strings = |field: &str| {
		action[field]
			.as_array()
			.is_some_and(|items| items.iter().all(|item| item.is_string()))
	};
	let map = |field: &str, nullable: bool| {
		action[field].as_object().is_some_and(|map| {
			map.values()
				.all(|value| value.is_string() || (nullable && value.is_null()))
		})
	};
	let valid = action["version"] == 1
		&& action["kind"] == "task"
		&& matches!(action["phase"].as_str(), Some("normal" | "post"))
		&& ["task", "root", "source_hash", "os", "arch"]
			.iter()
			.all(|field| action[*field].is_string())
		&& ["run", "args", "outputs", "tools"].iter().all(|field| strings(field))
		&& (action["shell"].is_null() || action["shell"].is_string())
		&& map("environment", true)
		&& map("vars", false);
	match valid {
		true => Ok(()),
		false => Err("invalid task action values".to_owned()),
	}
}

/// mbx-cache's `TaskMetadata`, which denies unknown fields.
fn task_metadata(blob: Option<Vec<u8>>) -> Result<(), String> {
	let metadata = canonical(blob, "client metadata")?;
	let mut fields: Vec<&str> = metadata.keys().map(String::as_str).collect();
	fields.sort_unstable();
	let lines = metadata["output"].as_array().is_some_and(|lines| {
		lines.iter().all(|line| {
			line.as_object().is_some_and(|line| {
				line.len() == 2
					&& matches!(line["stream"].as_str(), Some("stdout" | "stderr"))
					&& line["line"].is_string()
			})
		})
	});
	let valid = fields
		== [
			"execution_duration_ns",
			"kind",
			"output",
			"restored_bytes",
			"roots",
			"task_identity",
			"version",
		] && metadata["version"] == 1
		&& metadata["kind"] == "task"
		&& metadata["task_identity"].is_string()
		&& metadata["roots"].is_array()
		&& metadata["restored_bytes"].is_u64()
		&& metadata["execution_duration_ns"].is_u64()
		&& lines;
	match valid {
		true => Ok(()),
		false => Err("invalid task metadata".to_owned()),
	}
}
