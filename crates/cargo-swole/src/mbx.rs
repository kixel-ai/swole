//! A client of mbx-cache's v1 HTTP API, the remote cache mbx shares builds through, configured as
//! mbx itself is: `swole test` shares passing test batches through it, and anything else swole
//! caches across hosts can.
//!
//! The remote is an optimization: once a request fails, swole says so once and goes on without
//! it, so an offline peer costs a miss, never a failed or hung run.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The mbx executable whose scheduler is enabled, unless this process already runs inside a
/// reservation.
fn scheduler_with(disabled: bool, narrowed: bool, mbx: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
	if disabled || narrowed {
		return None;
	}
	let mbx = mbx?;
	setting(Some(&mbx), "scheduler.enabled")
		.is_some_and(|value| value == "true")
		.then_some(mbx)
}

pub(crate) fn scheduler() -> Option<std::path::PathBuf> {
	static SCHEDULER: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
	SCHEDULER
		.get_or_init(|| {
			scheduler_with(
				std::env::var_os("MBX_SCHED_DISABLE").is_some(),
				affinity_narrowed(),
				crate::which("mbx"),
			)
		})
		.clone()
}

/// Whether the caller's CPU affinity is a strict subset of the host's online CPUs.
#[cfg(target_os = "linux")]
fn affinity_narrowed() -> bool {
	let Ok(allowed) = crate::perf::allowed() else {
		return false;
	};
	let Ok(online) = std::fs::read_to_string("/sys/devices/system/cpu/online") else {
		return false;
	};
	let Ok(online) = crate::perf::cpus(&online) else {
		return false;
	};
	allowed_is_narrower(&allowed, &online)
}

#[cfg(not(target_os = "linux"))]
fn affinity_narrowed() -> bool {
	false
}

#[cfg(any(target_os = "linux", test))]
fn allowed_is_narrower(allowed: &[usize], online: &[usize]) -> bool {
	allowed.len() < online.len() && allowed.iter().all(|cpu| online.contains(cpu))
}

/// The mbx executable when its scheduler also paces test batches.
fn tests_with(mbx: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
	let mbx = mbx?;
	setting(Some(&mbx), "scheduler.tests")
		.is_some_and(|value| value == "true")
		.then_some(mbx)
}

pub(crate) fn tests() -> Option<std::path::PathBuf> {
	tests_with(scheduler())
}

pub use mbx_cache_protocol::{ActionResult, Digest, TaskActionManifest};

/// How long a connection may take: a peer that is offline never answers, and the cache is only
/// worth waiting for while it is faster than running the tests.
const CONNECT: Duration = Duration::from_secs(2);

/// How long a whole request may take, as mbx's own `http.timeout` defaults.
const REQUEST: Duration = Duration::from_secs(30);

/// The most a blob read may hold: the protocol's inline limit, far above what any test entry
/// stores.
const MAX_BLOB: u64 = 16 << 20;

/// How many times a stale manifest update is read, merged and written again before giving up.
const MERGES: usize = 8;

/// The remote cache mbx is configured with, when it has one.
pub struct Remote {
	base: String,
	namespace: String,
	token: Option<String>,
	reads: bool,
	writes: bool,
	retries: u32,
	agent: ureq::Agent,
	/// Whether the server checked out as one speaking the protocol this client does.
	checked: OnceLock<bool>,
	/// Whether a request failed, after which the remote is left alone for the rest of the run.
	down: AtomicBool,
}

/// The remote failed or was found unusable, which it already said: go on without it.
#[derive(Debug)]
pub struct Unavailable;

/// What a conditional manifest write found.
pub enum Written {
	Done,
	/// Another writer changed the manifest since it was read.
	Stale,
}

/// One of mbx's settings, as `mbx settings get` resolves it from the environment and mbx's global
/// configuration, or from the environment alone where mbx is not installed.
fn setting(mbx: Option<&Path>, key: &str) -> Option<String> {
	let value = match mbx {
		Some(mbx) => Command::new(mbx)
			.args(["settings", "get", key])
			.stdin(Stdio::null())
			.stderr(Stdio::null())
			.output()
			.ok()
			.filter(|out| out.status.success())
			.and_then(|out| String::from_utf8(out.stdout).ok()),
		None => std::env::var(format!("MBX_{}", key.to_uppercase().replace('.', "_"))).ok(),
	}?;
	let value = value.trim();
	(!value.is_empty()).then(|| value.to_owned())
}

impl Remote {
	/// The remote mbx is configured with, or `None` without one. Configuration mbx would refuse
	/// fails the run.
	pub fn configured() -> Result<Option<Self>, String> {
		let mbx = crate::which("mbx");
		let get = |key| setting(mbx.as_deref(), key);
		let Some(url) = get("remote.url") else {
			return Ok(None);
		};
		let Some(base) = url.strip_prefix("http://") else {
			eprintln!(
				"swole: the test cache speaks plain HTTP, so it skips mbx's remote cache at {url}: reach it through mbx-cache's local forwarder"
			);
			return Ok(None);
		};
		let base = format!("http://{}", base.trim_end_matches('/'));
		let namespace =
			get("remote.namespace").ok_or("mbx's remote cache has a URL but no namespace (remote.namespace)")?;
		let token = match get("remote.token") {
			Some(token) => Some(token),
			None => match get("remote.token_file") {
				Some(file) => Some(
					std::fs::read_to_string(&file)
						.map_err(|e| format!("cannot read mbx's remote.token_file {file}: {e}"))?
						.trim()
						.to_owned(),
				),
				None => None,
			},
		};
		let mode = get("remote.mode");
		let (reads, writes) = match mode.as_deref().unwrap_or("read-write") {
			"read-write" => (true, true),
			"read-only" => (true, false),
			"write-only" => (false, true),
			mode => {
				return Err(format!(
					"mbx's remote.mode is {mode}, not read-write, read-only, or write-only"
				));
			}
		};
		// As mbx does, a host publishes only once trusted to: mbx's own policy for an untrusted one
		// reads its CI system's variables, which swole does not model.
		let trusted = get("remote.trust_writes").is_some_and(|value| value == "true");
		let retries = match get("http.retries") {
			Some(text) => text
				.parse()
				.map_err(|_| format!("mbx's http.retries is {text}, not a count"))?,
			None => 0,
		};
		Ok(Some(Self::new(
			base,
			namespace,
			token,
			reads,
			writes && trusted,
			retries,
		)))
	}

	fn new(base: String, namespace: String, token: Option<String>, reads: bool, writes: bool, retries: u32) -> Self {
		let agent = ureq::Agent::config_builder()
			.timeout_connect(Some(CONNECT))
			.timeout_global(Some(REQUEST))
			.http_status_as_error(false)
			.max_redirects(0)
			.build()
			.into();
		Self {
			base,
			namespace,
			token,
			reads,
			writes,
			retries,
			agent,
			checked: OnceLock::new(),
			down: AtomicBool::new(false),
		}
	}

	/// Whether this host may publish to the remote.
	pub fn writes(&self) -> bool {
		self.writes
	}

	/// Whether this host reads from the remote.
	pub fn reads(&self) -> bool {
		self.reads
	}

	/// Leaves the remote alone from now on, saying why once.
	fn fail(&self, why: &str) -> Unavailable {
		if !self.down.swap(true, Ordering::Relaxed) {
			eprintln!("swole: mbx's remote cache at {} {why}: going on without it", self.base);
		}
		Unavailable
	}

	/// Sends one request, retrying a transport failure or a server's own `retries` times; a
	/// response the caller handles, any status, comes back as it is.
	fn send(
		&self,
		what: &str,
		request: impl Fn(&ureq::Agent) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
	) -> Result<ureq::http::Response<ureq::Body>, Unavailable> {
		if self.down.load(Ordering::Relaxed) || !self.check() {
			return Err(Unavailable);
		}
		self.raw(what, request)
	}

	fn raw(
		&self,
		what: &str,
		request: impl Fn(&ureq::Agent) -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
	) -> Result<ureq::http::Response<ureq::Body>, Unavailable> {
		let mut attempt = 0;
		loop {
			let failure = match request(&self.agent) {
				Ok(response) if !response.status().is_server_error() && response.status() != 429 => {
					return Ok(response);
				}
				Ok(response) => format!("answered {what} with {}", response.status()),
				Err(err) => format!("failed {what}: {err}"),
			};
			if attempt == self.retries {
				return Err(self.fail(&failure));
			}
			attempt += 1;
			std::thread::sleep(Duration::from_millis(100) * attempt);
		}
	}

	fn url(&self, path: &str) -> String {
		format!("{}/v1/{path}", self.base)
	}

	fn get(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
		self.headers(self.agent.get(self.url(path)))
	}

	fn put(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
		self.headers(self.agent.put(self.url(path)))
	}

	fn headers<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
		let request = request
			.header(mbx_cache_protocol::PROTOCOL_HEADER, "1")
			.header(mbx_cache_protocol::NAMESPACE_HEADER, &self.namespace);
		match &self.token {
			Some(token) => request.header("authorization", format!("Bearer {token}")),
			None => request,
		}
	}

	/// Whether the server speaks protocol 1 with task actions and manifests, checked once.
	fn check(&self) -> bool {
		*self.checked.get_or_init(|| {
			let response = self.raw("its capabilities", |_| self.get("capabilities").call());
			let Ok(mut response) = response else {
				return false;
			};
			if !response.status().is_success() {
				self.fail(&format!("answered its capabilities with {}", response.status()));
				return false;
			}
			let capabilities = response
				.body_mut()
				.with_config()
				.limit(1 << 20)
				.read_to_vec()
				.ok()
				.and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok());
			let Some(capabilities) = capabilities else {
				self.fail("sent capabilities that are not JSON");
				return false;
			};
			let task = &capabilities["action_kinds"]["task"];
			let fits = capabilities["protocol"]["major"] == 1
				&& task["action_schema"] == 1
				&& task["metadata_schema"] == 1
				&& capabilities["features"]["action_manifests"] == true;
			if !fits {
				self.fail("does not take task action schema 1 with action manifests");
			}
			fits
		})
	}

	/// The blob `digest`, when the remote holds it whole and intact.
	pub fn blob(&self, digest: &Digest) -> Result<Option<Vec<u8>>, Unavailable> {
		if !self.reads || digest.size > MAX_BLOB {
			return Ok(None);
		}
		let mut response = self.send("a blob read", |_| self.get(&format!("blobs/{}", digest.key())).call())?;
		match response.status().as_u16() {
			404 => return Ok(None),
			200 => {}
			status => return Err(self.fail(&format!("answered a blob read with {status}"))),
		}
		let body = response
			.body_mut()
			.with_config()
			.limit(MAX_BLOB)
			.read_to_vec()
			.map_err(|e| self.fail(&format!("failed a blob read: {e}")))?;
		// Content is checked, never trusted.
		Ok(digest.matches_bytes(&body).unwrap_or(false).then_some(body))
	}

	/// Stores `bytes`, whose digest is `digest`. A conflict or failed If-None-Match means another
	/// writer already stored the same bytes under that digest.
	pub fn put_blob(&self, digest: &Digest, bytes: &[u8]) -> Result<(), Unavailable> {
		let response = self.send("a blob write", |_| {
			self.put(&format!("blobs/{}", digest.key()))
				.header("if-none-match", "*")
				.header("content-type", mbx_cache_protocol::BLOB_MEDIA_TYPE)
				.send(bytes)
		})?;
		match response.status().as_u16() {
			200 | 201 | 204 | 409 | 412 => Ok(()),
			status => Err(self.fail(&format!("refused a blob write with {status}"))),
		}
	}

	/// The result recorded for `action`, if any.
	pub fn action_result(&self, action: &Digest) -> Result<Option<ActionResult>, Unavailable> {
		if !self.reads {
			return Ok(None);
		}
		let mut response = self.send("an action result read", |_| {
			self.get(&format!("action-results/{}", action.key())).call()
		})?;
		match response.status().as_u16() {
			404 => return Ok(None),
			200 => {}
			status => return Err(self.fail(&format!("answered an action result read with {status}"))),
		}
		let body = response
			.body_mut()
			.with_config()
			.limit(1 << 20)
			.read_to_vec()
			.map_err(|e| self.fail(&format!("failed an action result read: {e}")))?;
		let result: ActionResult =
			serde_json::from_slice(&body).map_err(|_| self.fail("sent an action result that is not one"))?;
		Ok((result.action == *action).then_some(result))
	}

	/// Publishes `result`, whose descriptor and metadata blobs it already holds. A result another
	/// writer published first for the same action stands.
	pub fn put_action_result(&self, result: &ActionResult) -> Result<(), Unavailable> {
		let body = serde_json::to_vec(result).expect("an action result serializes");
		let response = self.send("an action result write", |_| {
			self.put(&format!("action-results/{}", result.action.key()))
				.header("if-none-match", "*")
				.header("content-type", mbx_cache_protocol::ACTION_RESULT_MEDIA_TYPE)
				.send(&body[..])
		})?;
		match response.status().as_u16() {
			200 | 201 | 204 | 409 | 412 => Ok(()),
			status => Err(self.fail(&format!("refused an action result write with {status}"))),
		}
	}

	/// The manifest of the task `identity` and its entity tag, if the remote holds one.
	pub fn manifest(&self, identity: &str) -> Result<Option<(TaskActionManifest, String)>, Unavailable> {
		let selector = TaskActionManifest::selector(identity).map_err(|_| Unavailable)?.1;
		let mut response = self.send("a manifest read", |_| {
			self.get(&format!("action-manifests/{}", selector.key())).call()
		})?;
		match response.status().as_u16() {
			404 => return Ok(None),
			200 => {}
			status => return Err(self.fail(&format!("answered a manifest read with {status}"))),
		}
		let etag = response
			.headers()
			.get("etag")
			.and_then(|value| value.to_str().ok())
			.map(|value| value.trim_matches('"').to_owned())
			.ok_or_else(|| self.fail("sent a manifest without an entity tag"))?;
		let body = response
			.body_mut()
			.with_config()
			.limit(32 << 20)
			.read_to_vec()
			.map_err(|e| self.fail(&format!("failed a manifest read: {e}")))?;
		let manifest: TaskActionManifest =
			serde_json::from_slice(&body).map_err(|_| self.fail("sent a manifest that is not one"))?;
		Ok((manifest.task == identity).then_some((manifest, etag)))
	}

	/// Writes `manifest`, creating it when `etag` is `None` and otherwise replacing the version
	/// that tag names.
	fn put_manifest(&self, manifest: &TaskActionManifest, etag: Option<&str>) -> Result<Written, Unavailable> {
		let body = serde_json::to_vec(manifest).expect("a manifest serializes");
		let response = self.send("a manifest write", |_| {
			let request = self
				.put(&format!("action-manifests/{}", manifest.selector_digest().key()))
				.header("content-type", mbx_cache_protocol::TASK_ACTION_MANIFEST_MEDIA_TYPE);
			let request = match etag {
				Some(etag) => request.header("if-match", format!("\"{etag}\"")),
				None => request.header("if-none-match", "*"),
			};
			request.send(&body[..])
		})?;
		match response.status().as_u16() {
			200 | 201 | 204 => Ok(Written::Done),
			412 => Ok(Written::Stale),
			status => Err(self.fail(&format!("refused a manifest write with {status}"))),
		}
	}

	/// Folds `merge` into the remote's manifest for `identity`: reads it, merges, and writes it
	/// back unless another writer changed it in between, in which case it starts over, so no
	/// writer's predictions are lost.
	pub fn update_manifest(
		&self,
		identity: &str,
		merge: impl Fn(Option<TaskActionManifest>) -> TaskActionManifest,
	) -> Result<(), Unavailable> {
		for _ in 0..MERGES {
			let (current, etag) = match self.manifest(identity)? {
				Some((manifest, etag)) => (Some(manifest), Some(etag)),
				None => (None, None),
			};
			let merged = merge(current);
			if let Written::Done = self.put_manifest(&merged, etag.as_deref())? {
				return Ok(());
			}
		}
		Err(self.fail(&format!("kept changing a manifest under {MERGES} merges")))
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use std::io::{BufRead, BufReader, Read, Write};
	use std::net::TcpListener;

	fn mbx_script(name: &str, enabled: bool, tests: bool) -> std::path::PathBuf {
		let path = std::env::temp_dir().join(format!("swole-mbx-{}-{name}", std::process::id()));
		crate::script(
			&path,
			&format!(
				"#!/bin/sh\ncase \"$3\" in scheduler.enabled) echo {enabled};; scheduler.tests) echo {tests};; esac\n"
			),
		);
		path
	}

	#[test]
	fn scheduler_uses_enabled_without_requiring_tests() {
		let mbx = mbx_script("enabled", true, false);
		assert_eq!(scheduler_with(false, false, Some(mbx.clone())), Some(mbx.clone()));
		assert_eq!(tests_with(Some(mbx.clone())), None);
		let _ = std::fs::remove_file(mbx);
	}

	#[test]
	fn scheduler_disable_bypasses_enabled_setting() {
		let mbx = mbx_script("disabled", true, true);
		assert_eq!(scheduler_with(true, false, Some(mbx.clone())), None);
		let _ = std::fs::remove_file(mbx);
	}

	#[test]
	fn scheduler_tests_requires_enabled_scheduler() {
		let mbx = mbx_script("tests", false, true);
		assert_eq!(scheduler_with(false, false, Some(mbx.clone())), None);
		let _ = std::fs::remove_file(mbx);
	}

	#[test]
	fn narrowed_affinity_bypasses_scheduler() {
		assert!(allowed_is_narrower(&[1], &[0, 1]));
		assert!(!allowed_is_narrower(&[0, 1], &[0, 1]));
		assert!(!allowed_is_narrower(&[1, 2], &[0, 1]));
		let mbx = mbx_script("narrowed", true, true);
		assert_eq!(scheduler_with(false, true, Some(mbx.clone())), None);
		let _ = std::fs::remove_file(mbx);
	}

	#[test]
	fn accepts_http_412_when_publishing_an_action_result() {
		let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
		let address = listener.local_addr().unwrap();
		let server = std::thread::spawn(move || {
			let (stream, _) = listener.accept().unwrap();
			let mut reader = BufReader::new(stream.try_clone().unwrap());
			let mut writer = stream;
			for (status, body) in [
				(200, br#"{"protocol":{"major":1},"action_kinds":{"task":{"action_schema":1,"metadata_schema":1}},"features":{"action_manifests":true}}"#.to_vec()),
				(412, Vec::new()),
			] {
				let mut line = String::new();
				reader.read_line(&mut line).unwrap();
				assert!(line.starts_with("GET ") || line.starts_with("PUT "));
				let mut length = 0;
				loop {
					line.clear();
					reader.read_line(&mut line).unwrap();
					if line == "\r\n" {
						break;
					}
					if let Some(value) = line.strip_prefix("content-length:") {
						length = value.trim().parse().unwrap();
					}
				}
				let mut request = vec![0; length];
				reader.read_exact(&mut request).unwrap();
				let reason = if status == 200 { "OK" } else { "Precondition Failed" };
				write!(writer, "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\n\r\n", body.len()).unwrap();
				writer.write_all(&body).unwrap();
				writer.flush().unwrap();
			}
		});

		let remote = Remote::new(format!("http://{address}"), "test".to_owned(), None, true, true, 0);
		let result = ActionResult {
			action: Digest::blake3(b"action"),
			metadata: None,
			output_root: None,
			version: 1,
		};
		assert!(remote.put_action_result(&result).is_ok());
		server.join().unwrap();
	}
}
