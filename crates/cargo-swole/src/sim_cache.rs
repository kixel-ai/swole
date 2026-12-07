//! Shared exact sim results. Cargo observations qualify the pre-build index, and a
//! benchmark's own observations qualify its result independently.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::fingerprint::{Fingerprint, GuestLibraries, HostFlags, elf_strings};
use crate::inputs::{self, Opened};
use crate::mbx::Remote;
use crate::reuse::{self, Entry, PortableFile, RustProbe};
use crate::task_cache::{Input, Key, TaskCache};
use crate::test::cache::{Roots, current, unsettled};
use crate::test::packages::{Built, Request};
use crate::{Counter, Counts, Found, Job, Options, Prepared, Replay, cargo, inspect, preload};

const INDEX: &str = "swole-sim-pkg-v4";
const BENCHMARK: &str = "swole-sim-bench-v2";
const KEY_FILE: &str = "SWOLE_SIM_ENV_KEY_FILE";

#[derive(Deserialize, Serialize)]
struct Listing {
	targets: BTreeMap<String, Target>,
	listers: Vec<Target>,
	skipped: BTreeSet<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Target {
	binary: String,
	cwd: String,
	owned: BTreeMap<String, String>,
	libc: String,
	libc_path: PathBuf,
	/// Inputs to loader selection, including absent earlier search candidates.
	libraries: BTreeMap<String, Option<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	loader_settings: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	launch_layout: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct FileInput {
	line: String,
	kind: PortableFile,
	/// Resolved pathname for an open, which the benchmark's file report needs.
	resolved: Option<String>,
}

/// One hit, with its report's .text size even when Cargo has created no executable yet.
type Hits = BTreeMap<String, (Found, u64)>;

pub(crate) struct Cache {
	tasks: TaskCache,
	request: Request,
	roots: Roots,
	probe: Fingerprint,
	primary: Option<Key>,
	tools: String,
	env_key: Option<[u8; 32]>,
	flags: HostFlags,
	sources: Option<Vec<Input>>,
	targets: BTreeMap<PathBuf, Option<Target>>,
	pending: Vec<(Key, Vec<Input>, String)>,
	started: SystemTime,
	can_discover: bool,
}

impl Cache {
	fn new(dir: &Path, options: &Options, probe: &Fingerprint) -> Option<Self> {
		let remote = match Remote::configured() {
			Ok(Some(remote)) => remote,
			Ok(None) => return None,
			Err(why) => {
				eprintln!("swole: cannot configure the shared sim cache: {why}");
				return None;
			}
		};
		let (workspace, target) = cargo::workspace_layout(dir, &options.cargo).ok()?;
		let request = Request::sim(dir, &options.cargo, &target).ok()??;
		if workspace.canonicalize().ok()? != request.root {
			return None;
		}
		let roots = Roots::new(&request.root, Some(&target)).ok()?;
		let flags = cargo::sim_flags(dir, &options.cargo, &request.root).ok()?;
		let mut vars = Map::new();
		let mut insert = |name: &str, value: String| {
			vars.insert(name.to_owned(), Value::from(value));
		};
		insert("schema", INDEX.to_owned());
		insert("fingerprint", probe.label());
		// Sim reports the difference between the native and guest listings.
		insert(
			"native_cpu",
			blake3::hash(crate::fingerprint::host_cpu().as_bytes())
				.to_hex()
				.to_string(),
		);
		insert("rustflags", flags_key(&roots, &flags));
		insert("heap", preload::heap_hash(true));
		let tools = match probe.valgrind_dir() {
			Some(dir) => reuse::tools(Path::new(dir)).ok()?,
			None => crate::swolesim::CACHE.to_owned(),
		};
		insert("tools", tools.clone());
		insert(
			"selection",
			blake3::hash(json!(options.benchmarks).to_string().as_bytes())
				.to_hex()
				.to_string(),
		);
		request.sim_key(&mut vars);
		// The pre-build index needs a portable attestation of both native and guest
		// listings. SwoleSim currently replays each measured benchmark after discovery.
		let primary = probe.valgrind_dir().and_then(|_| {
			cargo::sim_default_linker(dir, &options.cargo)
				.ok()
				.filter(|default| *default)
				.and_then(|_| build_tools(dir, &flags))
				.map(|tools| {
					vars.insert("build_tools".to_owned(), tools.into());
					Key::new("swole sim build", &[], vars, BTreeMap::new())
				})
		});
		let env_key = std::env::var_os(KEY_FILE).and_then(|path| {
			let key = read_key(Path::new(&path));
			if key.is_none() {
				eprintln!("swole: {KEY_FILE} must name a readable 32-byte key for shared sim environment inputs");
			}
			key
		});
		let can_discover = remote.reads();
		let tasks = TaskCache::with(crate::cache().ok()?.join("sim-cache"), "swole-sim", Some(remote)).ok()?;
		Some(Self {
			tasks,
			request,
			roots,
			probe: probe.clone(),
			primary,
			tools,
			env_key,
			flags,
			sources: None,
			targets: BTreeMap::new(),
			pending: Vec::new(),
			started: SystemTime::now(),
			can_discover,
		})
	}

	/// Runs the ordinary measurement path with the results a verified build can replay.
	pub(crate) fn measure(
		dir: &Path,
		options: &Options,
		counter: &Counter,
		strict: bool,
	) -> Option<Result<Counts, String>> {
		let crate::CounterKind::Sim(probe) = &counter.kind else {
			return None;
		};
		if options.no_cache || !options.programs.is_empty() {
			return None;
		}
		let dir = dir.canonicalize().ok()?;
		let mut cache = Self::new(&dir, options, probe)?;
		Some(cache.count(&dir, options, counter, strict))
	}

	fn count(&mut self, dir: &Path, options: &Options, counter: &Counter, strict: bool) -> Result<Counts, String> {
		// A fresh count refuses it as each job launches; a replay, before any job does.
		if self.probe.valgrind_dir().is_some()
			&& let Some(value) = std::env::var_os(crate::IA32CAP)
		{
			return Err(crate::ia32cap_set(&value));
		}
		if let Some((prepared, hits)) = self.before_build(dir, options)? {
			return crate::measure_jobs_with(&prepared, options, counter, strict, Replay { hits, record: None });
		}
		// Creating the target is part of Cargo's normal build. Do it before timing the
		// build so a previously absent sibling target directory is not a source edit.
		if let Some(target) = self.roots.target().first()
			&& std::fs::create_dir_all(target).is_ok()
		{
			self.started = SystemTime::now();
		}
		let mut built = Built::default();
		let mut source_error = None;
		let mut discovered = cargo::discover(dir, &cargo::Build { args: &options.cargo }, None, |message| {
			if source_error.is_none() {
				source_error = built.note(message).err();
			}
			Ok(())
		})?;
		if self.primary.is_some()
			&& source_error.is_none()
			&& discovered.rustflags == self.flags
			&& self.request.root.join("Cargo.lock").is_file()
		{
			let compile = discovered
				.build_env()
				.iter()
				.map(|line| self.compile_input(line))
				.collect::<Option<Vec<_>>>();
			self.sources = compile.and_then(|compile| {
				let mut inputs = built
					.sim_inputs(&self.roots, &self.request, |name| self.env_input("env", "build", name))
					.ok()?;
				inputs.extend(compile);
				Some(inputs)
			});
		}
		let preload = self.probe.valgrind_dir().map(|_| preload::sim()).transpose()?;
		let skipped = if preload.is_some() {
			discovered.under_valgrind()?
		} else {
			crate::swolesim::relist(&mut discovered, &self.probe.cpu)?
		};
		// Check the build before measurement makes target/swole for its own scratch files.
		// With --target-dir elsewhere, that first mkdir can change a source directory's ctime.
		self.sources = self
			.sources
			.take()
			.filter(|inputs| unsettled(&self.roots, inputs, self.started, false).is_none());
		let prepared = Prepared {
			dir: dir.to_owned(),
			jobs: discovered.jobs(),
			skipped,
		};
		let mut hits = BTreeMap::new();
		let mut candidates = BTreeMap::new();
		for job in prepared.jobs.iter().filter(|job| wanted(options, &job.label)) {
			let program = PathBuf::from(job.command.get_program());
			if job.valgrind_only || !job.watched() {
				continue;
			}
			if !self.targets.contains_key(&program) {
				let target = self.target(job, preload.as_deref());
				self.targets.insert(program.clone(), target);
			}
			if let Some(Some(target)) = self.targets.get(&program)
				&& self.can_discover
				&& let Some(hit) = self.find(&job.label, target, &crate::launched(&job.command))?
			{
				hits.insert(job.label.clone(), hit);
				candidates.insert(job.label.clone(), program);
			}
		}
		let mut record = |job: &Job, found: &Found| {
			if self.record(job, found) {
				candidates.insert(job.label.clone(), PathBuf::from(job.command.get_program()));
			}
		};
		let counts = crate::measure_jobs_with(
			&prepared,
			options,
			counter,
			strict,
			Replay {
				hits,
				record: Some(&mut record),
			},
		)?;
		let selected = prepared.jobs.iter().filter(|job| wanted(options, &job.label)).count();
		self.publish(&discovered, prepared.skipped, candidates, selected, preload.as_deref())?;
		Ok(counts)
	}

	fn before_build(&self, dir: &Path, options: &Options) -> Result<Option<(Prepared, Hits)>, String> {
		if !self.can_discover || std::env::var_os("SWOLE_HEAP").is_some() {
			return Ok(None);
		}
		let Some(primary) = &self.primary else { return Ok(None) };
		let Some((listing, build)) = self.tasks.find(
			primary,
			|input| self.build_input(input),
			|inputs, lines| {
				let [line] = lines else {
					return None;
				};
				let listing = serde_json::from_str::<Listing>(line).ok()?;
				let names = inputs.iter().filter_map(|input| input.path.strip_prefix("compile:"));
				Some((
					listing,
					names
						.map(|name| match std::env::var(name) {
							Ok(value) => format!("{name}={value}"),
							Err(_) => name.to_owned(),
						})
						.collect::<BTreeSet<_>>(),
				))
			},
		)?
		else {
			return Ok(None);
		};
		if !listing.listers.iter().all(|target| self.verify_loader(target)) {
			return Ok(None);
		}
		let ambient: BTreeMap<_, _> = std::env::vars_os().collect();
		let mut jobs = Vec::new();
		let mut hits = BTreeMap::new();
		for (name, target) in listing.targets {
			if !wanted(options, &name) || !self.verify_loader(&target) {
				return Ok(None);
			}
			let Some(hit) = self.find(&name, &target, &ambient)? else {
				return Ok(None);
			};
			let Some(cwd) = self.roots.absolute(&target.cwd) else {
				return Ok(None);
			};
			let owned = target
				.owned
				.iter()
				.map(|(path, label)| Some((self.roots.absolute(path)?, label.clone())))
				.collect::<Option<_>>();
			let Some(owned) = owned else {
				return Ok(None);
			};
			let mut command = Command::new("");
			command.current_dir(cwd);
			jobs.push(Job {
				label: name.clone(),
				command,
				expect: Some(name.clone()),
				codspeed: false,
				valgrind_only: false,
				build: build.clone(),
				owned,
				scratch: BTreeSet::new(),
				rustflags: self.flags.clone(),
			});
			hits.insert(name, hit);
		}
		let prepared = Prepared {
			dir: dir.to_owned(),
			jobs,
			skipped: listing.skipped,
		};
		Ok((!hits.is_empty()).then_some((prepared, hits)))
	}

	fn compile_input(&self, line: &str) -> Option<Input> {
		let (name, value) = line
			.split_once('=')
			.map_or((line, None), |(name, value)| (name, Some(OsStr::new(value))));
		(std::env::var_os(name).as_deref() == value).then_some(())?;
		self.env_input("compile", "build", name)
	}

	fn env_input(&self, prefix: &str, phase: &str, name: &str) -> Option<Input> {
		Some(Input {
			path: format!("{prefix}:{name}"),
			seen: self.environment(phase, name, std::env::var_os(name).as_deref())?,
		})
	}

	fn build_input(&self, input: &Input) -> Option<String> {
		if let Some(name) = input
			.path
			.strip_prefix("env:")
			.or_else(|| input.path.strip_prefix("compile:"))
		{
			return self.environment("build", name, std::env::var_os(name).as_deref());
		}
		if let Some(name) = input.path.strip_prefix("list:") {
			return self.environment("list", name, std::env::var_os(name).as_deref());
		}
		current(&self.roots, input)
	}

	fn environment(&self, phase: &str, name: &str, value: Option<&OsStr>) -> Option<String> {
		// rustc always declares this dependency itself. Its default mode needs no secret.
		if phase == "build" && name == "RUSTC_BOOTSTRAP" && value.is_none() {
			return Some("compiler:unset".to_owned());
		}
		// Unset, as a count requires, sim sets its own mask, which needs no secret either.
		if self.probe.valgrind_dir().is_some()
			&& matches!(phase, "run" | "list")
			&& name == crate::IA32CAP
			&& value.is_none()
		{
			return Some("ia32cap:masked".to_owned());
		}
		let mut hash = blake3::Hasher::new_keyed(self.env_key.as_ref()?);
		for field in [phase.as_bytes(), name.as_bytes()] {
			hash.update(&(field.len() as u64).to_le_bytes()).update(field);
		}
		match value {
			None => hash.update(&[0]),
			Some(value) => hash.update(&[1]).update(value.as_encoded_bytes()),
		};
		Some(format!("keyed:{}", hash.finalize().to_hex()))
	}

	fn key(&self, name: &str, target: &Target) -> Key {
		let mut vars = json!({
			"schema": BENCHMARK,
			"binary": target.binary,
			"cwd": target.cwd,
			"fingerprint": self.probe.with_libc(target.libc.clone()).label(),
			"loader": blake3::hash(json!(target.libraries).to_string().as_bytes()).to_hex().to_string(),
			"heap": preload::heap_hash(true),
			"tools": self.tools,
		});
		if let Some(settings) = &target.loader_settings {
			vars["loader_settings"] = Value::from(settings.clone());
		}
		if let Some(layout) = &target.launch_layout {
			vars["launch_layout"] = Value::from(layout.clone());
		}
		Key::new(
			"swole sim",
			&[name.to_owned()],
			vars.as_object().expect("key vars are a map").clone(),
			BTreeMap::new(),
		)
	}

	fn target(&self, job: &Job, preload: Option<&Path>) -> Option<Target> {
		if let Some(preload) = preload {
			return self.loader_target(&job.command, &job.owned, preload);
		}
		// The worker records and verifies actual loaded objects alongside the other
		// setup inputs. Its result may only replay with the same guest libc.
		let env = crate::launched(&job.command);
		let mut loader_settings = blake3::Hasher::new();
		for (name, value) in &env {
			let name = name.as_encoded_bytes();
			if crate::swolesim::loader_variable(name) {
				loader_settings.update(name);
				loader_settings.update(b"\0");
				if name == crate::LIBRARY_PATH.as_bytes() {
					let paths = value.as_bytes();
					let separator = |byte: &u8| matches!(byte, b':' | b';');
					let mut separators = paths.iter().filter(|byte| separator(byte));
					for raw in paths.split(separator) {
						let path = Path::new(OsStr::from_bytes(raw));
						// Only launch aliases have a length independent of the checkout.
						let owned = crate::Launch::links_library_path(path, &job.owned);
						let portable = if owned { self.roots.relative(path) } else { None };
						loader_settings.update(if owned { b"link\0" } else { b"path\0" });
						loader_settings.update(portable.as_deref().map_or(raw, str::as_bytes));
						loader_settings.update(&[separators.next().copied().unwrap_or(0)]);
					}
				} else {
					loader_settings.update(value.as_encoded_bytes());
				}
				loader_settings.update(b"\0");
			}
		}
		Some(Target {
			binary: self.binary(Path::new(job.command.get_program()))?,
			cwd: self.roots.relative(job.command.get_current_dir()?)?,
			owned: BTreeMap::new(),
			libc: self.probe.libc.clone(),
			libc_path: PathBuf::new(),
			libraries: BTreeMap::new(),
			loader_settings: Some(loader_settings.finalize().to_hex().to_string()),
			launch_layout: Some(crate::swolesim::launch_layout(env.keys().map(OsString::as_os_str))),
		})
	}

	fn guest_traced(&self, name: &str, value: Option<&OsStr>) -> Option<String> {
		if self.probe.valgrind_dir().is_some() && name == crate::IA32CAP && value.is_none() {
			traced(Some(OsStr::new(crate::NO_RDRAND)))
		} else {
			traced(value)
		}
	}

	fn loader_target(&self, command: &Command, owned: &BTreeMap<PathBuf, String>, preload: &Path) -> Option<Target> {
		let program = Path::new(command.get_program());
		if reuse::imports_environ(program).ok()? {
			return None;
		}
		let cwd = command.get_current_dir()?;
		let env = crate::launched(command);
		if custom_loader(&env)
			|| env.get(OsStr::new("VALGRIND_LIB")).map(OsString::as_os_str)
				!= std::env::var_os("VALGRIND_LIB").as_deref()
		{
			return None;
		}
		let loader = PathBuf::from(reuse::glibc_loader(program).ok()??);
		let guest = GuestLibraries::resolve(program, preload, Path::new(self.probe.valgrind_dir()?), cwd, &env)?;
		let mapped = guest.paths.iter().map(PathBuf::from).collect::<BTreeSet<_>>();
		let libc_path = mapped
			.iter()
			.find(|path| path.file_name().is_some_and(|name| name == "libc.so.6"))?
			.clone();
		for path in &mapped {
			if path == preload || path == &libc_path || path == &loader || path.starts_with(self.probe.valgrind_dir()?)
			{
				continue;
			}
			if reuse::imports_environ(path).ok()? {
				return None;
			}
		}
		let libraries = self.loader_inputs(program, preload, &loader, &guest, &env)?;
		let owned = owned
			.iter()
			.map(|(path, label)| {
				Some((
					self.roots.relative(path).unwrap_or(path.to_str()?.to_owned()),
					label.clone(),
				))
			})
			.collect::<Option<_>>()?;
		Some(Target {
			binary: self.binary(program)?,
			cwd: self.roots.relative(cwd)?,
			owned,
			libc: guest.libc,
			libc_path,
			libraries,
			loader_settings: None,
			launch_layout: None,
		})
	}

	fn verify_loader(&self, target: &Target) -> bool {
		// A pre-build hit needs a live local witness for the benchmark's libc, even when
		// the process that probed the host links another one.
		if custom_loader(&std::env::vars_os().collect())
			|| std::env::var_os("LD_LIBRARY_PATH").is_some()
			|| std::env::var_os("GLIBC_TUNABLES").is_some()
		{
			return false;
		}
		if !target
			.libraries
			.iter()
			.all(|(path, was)| self.roots.absolute(path).and_then(|path| loader_input(&path)).as_ref() == Some(was))
		{
			return false;
		}
		let build_id = || {
			use object::Object as _;
			let cache = object::read::ReadCache::new(std::fs::File::open(&target.libc_path).ok()?);
			let file = object::File::parse(&cache).ok()?;
			Some(
				file.build_id()
					.ok()??
					.iter()
					.map(|byte| format!("{byte:02x}"))
					.collect::<String>(),
			)
		};
		build_id().is_some_and(|id| target.libc.ends_with(&format!("(build-id {id})")))
	}

	fn loader_inputs(
		&self,
		program: &Path,
		preload: &Path,
		loader: &Path,
		guest: &GuestLibraries,
		env: &BTreeMap<OsString, OsString>,
	) -> Option<BTreeMap<String, Option<String>>> {
		use object::elf;
		let mut directories = guest.defaults.iter().cloned().collect::<BTreeSet<_>>();
		if directories.is_empty() || !guest.sysconf.is_absolute() {
			return None;
		}
		let mut needed = BTreeSet::from(["libgcc_s.so.1".to_owned()]);
		for object in guest.paths.iter().map(Path::new).chain([program]) {
			for (tag, value) in elf_strings(object, |tag, value| {
				Some((tag, std::str::from_utf8(value).ok()?.to_owned()))
			})? {
				match tag {
					elf::DT_RPATH | elf::DT_RUNPATH if value.is_empty() => {}
					elf::DT_RPATH | elf::DT_RUNPATH => {
						for path in value.split(':') {
							let path = Path::new(path);
							if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&b'$') {
								return None;
							}
							directories.insert(path.to_owned());
						}
					}
					elf::DT_NEEDED if !value.contains(['/', '$']) => {
						needed.insert(value);
					}
					elf::DT_SONAME => {}
					_ => return None,
				}
			}
		}
		if let Some(paths) = env.get(OsStr::new("LD_LIBRARY_PATH")) {
			for path in std::env::split_paths(paths) {
				if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&b'$') {
					return None;
				}
				// Cargo adds the target directories and its toolchain's sysroot.
				if !self.roots.target().iter().any(|root| path.starts_with(root))
					&& !path.starts_with("/nix/store")
					&& !path.components().any(|part| part.as_os_str() == "rustlib")
				{
					return None;
				}
				directories.insert(path);
			}
		}
		let cache = guest.sysconf.join("ld.so.cache");
		let system_preload = guest.sysconf.join("ld.so.preload");
		if system_preload.try_exists().ok()? {
			return None;
		}
		let cached = loader_input(&cache)?;
		let mut paths = BTreeSet::from([loader.to_owned(), cache.clone(), system_preload]);
		paths.insert(Path::new(self.probe.valgrind_dir()?).join("vgpreload_callgrind-amd64-linux.so"));
		if cached.is_some() {
			let tool = crate::which("ldconfig").unwrap_or_else(|| PathBuf::from("/sbin/ldconfig"));
			let out = Command::new(tool)
				.args(["-p", "-C"])
				.arg(&cache)
				.env("LC_ALL", "C")
				.output()
				.ok()?;
			if !out.status.success() {
				return None;
			}
			for line in std::str::from_utf8(&out.stdout).ok()?.lines() {
				if line.split_whitespace().next().is_some_and(|name| needed.contains(name)) {
					let (_, path) = line.rsplit_once(" => ")?;
					let path = PathBuf::from(path);
					if !path.is_absolute() {
						return None;
					}
					paths.insert(path);
				}
			}
		}
		for dir in &directories {
			for prefix in [
				"",
				"glibc-hwcaps/x86-64-v2",
				"glibc-hwcaps/x86-64-v3",
				"glibc-hwcaps/x86-64-v4",
			] {
				paths.extend(needed.iter().map(|name| dir.join(prefix).join(name)));
			}
		}
		paths.extend(guest.paths.iter().map(PathBuf::from).filter(|path| path != preload));
		paths
			.into_iter()
			.map(|path| {
				let seen = loader_input(&path)?;
				Some((self.roots.relative(&path).unwrap_or(path.to_str()?.to_owned()), seen))
			})
			.collect()
	}

	fn binary(&self, path: &Path) -> Option<String> {
		use object::{Object as _, ObjectSegment as _};
		let file = std::fs::File::open(path).ok()?;
		// SAFETY: Cargo is done writing this benchmark, and swole does not modify it.
		let bytes = unsafe { memmap2::Mmap::map(&file) }.ok()?;
		let object = object::File::parse(&*bytes).ok()?;
		for segment in object.segments() {
			let data = segment.data().ok()?;
			if self
				.roots
				.checkout()
				.iter()
				.chain(self.roots.target())
				.any(|root| memchr::memmem::find(data, root.as_os_str().as_encoded_bytes()).is_some())
			{
				return None;
			}
		}
		Some(blake3::hash(&bytes).to_hex().to_string())
	}

	fn find(
		&self,
		name: &str,
		target: &Target,
		env: &BTreeMap<OsString, OsString>,
	) -> Result<Option<(Found, u64)>, String> {
		self.tasks.find(
			&self.key(name, target),
			|input| {
				if let Some(name) = input.path.strip_prefix("run:") {
					return self.environment("run", name, env.get(OsStr::new(name)).map(OsString::as_os_str));
				}
				if let Some(path) = input.path.strip_prefix("library:") {
					return reuse::hash_file(&self.roots.absolute(path)?).ok();
				}
				let observed: FileInput = serde_json::from_str(&input.path).ok()?;
				observed.current(&self.roots)
			},
			|inputs, lines| {
				let [line] = lines else {
					return None;
				};
				let value: Value = serde_json::from_str(line).ok()?;
				let mut found = reuse::decode(&value["found"]).ok()?;
				if found.threaded || found.name != name || found.libc.as_deref() != Some(&target.libc) {
					return None;
				}
				for input in inputs {
					if let Some(name) = input.path.strip_prefix("run:") {
						let value = self.guest_traced(name, env.get(OsStr::new(name)).map(OsString::as_os_str));
						found
							.inputs
							.env
							.insert(name.to_owned(), BTreeSet::from([value.clone()]));
						found.inputs.first.insert(name.to_owned(), BTreeSet::from([value]));
					} else if let Some(path) = input.path.strip_prefix("library:") {
						found
							.inputs
							.libraries
							.insert(self.roots.absolute(path)?, input.seen.clone());
					} else {
						let file: FileInput = serde_json::from_str(&input.path).ok()?;
						file.replay(&self.roots, &mut found.inputs)?;
					}
				}
				Some((found, value["text"].as_u64()?))
			},
		)
	}

	/// Stages a result after the local cache verified its observations.
	fn record(&mut self, job: &Job, found: &Found) -> bool {
		let program = Path::new(job.command.get_program());
		let Some(Some(target)) = self.targets.get(program) else {
			return false;
		};
		let Some((observed, text)) = self.portable(job, found, target) else {
			return false;
		};
		self.pending.push((self.key(&job.label, target), observed, text));
		true
	}

	fn portable(&self, job: &Job, found: &Found, target: &Target) -> Option<(Vec<Input>, String)> {
		if found.libc.as_deref() != Some(&target.libc)
			|| found.inputs.opaque_input
			|| (self.probe.valgrind_dir().is_none() && found.inputs.cache_partial)
			|| !found.inputs.cgroup_callers.is_empty()
			|| !found.inputs.cgroup_stat_callers.is_empty()
			|| !found.inputs.quota_callers.is_empty()
			|| found.inputs.launched_env.iter().any(|name| !harness_var(name))
		{
			return None;
		}
		let env = crate::launched(&job.command);
		let program = Path::new(job.command.get_program());
		if !found.inputs.task_callers.is_empty() {
			let threads = RustProbe::load(program, |name| name == "swole::perf::threads")?;
			if found
				.inputs
				.task_callers
				.iter()
				.any(|stack| stack.as_deref().is_none_or(|stack| !threads.contains(stack)))
			{
				return None;
			}
		}
		let mut observed = Vec::new();
		for (path, hash) in &found.inputs.libraries {
			if reuse::hash_file(path).ok().as_ref() != Some(hash) {
				return None;
			}
			let portable = self.roots.relative(path).unwrap_or(path.to_str()?.to_owned());
			observed.push(Input {
				path: format!("library:{portable}"),
				seen: hash.clone(),
			});
		}
		for (name, seen) in &found.inputs.env {
			let value = env.get(OsStr::new(name)).map(OsString::as_os_str);
			if value != std::env::var_os(name).as_deref() || seen != &BTreeSet::from([self.guest_traced(name, value)]) {
				return None;
			}
			observed.push(Input {
				path: format!("run:{name}"),
				seen: self.environment("run", name, value)?,
			});
		}
		let sizing = (!found.inputs.stat_callers.is_empty()).then(|| Sizing::load(program));
		let mut loader_objects = BTreeMap::new();
		for line in &found.inputs.files {
			let entry = Entry::parse(line)?;
			let path = Path::new(&entry.path);
			if !path.is_absolute() || pseudo(path) {
				return None;
			}
			let has_proof = sizing.as_ref().is_some_and(|sizing| {
				found.inputs.stat_callers.get(line).is_some_and(|callers| {
					!callers.is_empty()
						&& callers
							.iter()
							.all(|caller| caller.as_deref().is_some_and(|caller| sizing.proves(&entry, caller)))
				})
			});
			let kind = entry.portable(has_proof).or_else(|| {
				// A successful stat outside the loader makes the SwoleSim trace partial.
				(self.probe.valgrind_dir().is_none() && entry.loader_stat()).then_some(PortableFile::LoaderStat)
			})?;
			let resolved = if kind == PortableFile::Contents {
				let mut paths = found.inputs.opened.get(line)?.iter().map(Opened::portable);
				let path = paths.next()??;
				if !paths.all(|next| next == Some(path)) {
					return None;
				}
				Some(self.roots.relative(path).unwrap_or(path.to_str()?.to_owned()))
			} else {
				None
			};
			let portable = self.roots.relative(path).unwrap_or_else(|| entry.path.clone());
			let prefix = format!("{} {} ", entry.call, entry.errno);
			let rest = line.strip_prefix(&prefix)?.strip_prefix(&entry.path)?;
			let input = FileInput {
				line: format!("{prefix}{portable}{rest}"),
				kind,
				resolved,
			};
			let seen = if kind == PortableFile::LoaderStat {
				let (resolved, digest) = loader_stat(&self.roots, path)?;
				// The loader compares regular-file identities to deduplicate objects. With
				// distinct digests, different canonical paths cannot alias the same inode.
				if let Some(digest) = &digest
					&& loader_objects
						.insert(digest.clone(), resolved.clone())
						.is_some_and(|was| was != resolved)
				{
					return None;
				}
				serde_json::to_string(&(resolved, digest)).ok()?
			} else {
				input.current(&self.roots)?
			};
			if kind == PortableFile::Contents
				&& found
					.inputs
					.opened
					.get(line)?
					.iter()
					.any(|open| open.portable().is_none())
			{
				return None;
			}
			observed.push(Input {
				seen,
				path: serde_json::to_string(&input).ok()?,
			});
		}
		let mut encoded = reuse::encode(found).ok()?;
		// Reconstruct report inputs from the local matches. The blob never contains the
		// preload's unkeyed environment hashes or the original checkout's file identities.
		encoded["env"] = json!({});
		encoded["first"] = json!({});
		encoded["files"] = json!([]);
		encoded["opens"] = json!([]);
		encoded["libraries"] = json!({});
		let text = inspect::Texts::default().of(job)?;
		Some((observed, json!({ "found": encoded, "text": text }).to_string()))
	}

	fn publish(
		&mut self,
		discovered: &cargo::Discovered,
		skipped: BTreeSet<String>,
		candidates: BTreeMap<String, PathBuf>,
		selected: usize,
		preload: Option<&Path>,
	) -> Result<(), String> {
		// Per-benchmark results name an actual executable even when its build or listing is opaque.
		for (key, inputs, result) in self.pending.drain(..) {
			self.tasks.store(&key, &inputs, &[result], Duration::ZERO)?;
		}
		let (Some(primary), Some(mut inputs), Some(preload)) = (&self.primary, self.sources.take(), preload) else {
			return Ok(());
		};
		if candidates.is_empty() || candidates.len() != selected {
			return Ok(());
		}
		// The executable's build and observations must agree with what now occupies the workspace.
		// Cargo is allowed to create its resolved lockfile.
		if inputs
			.iter()
			.any(|input| self.build_input(input).as_deref() != Some(&input.seen))
		{
			return Ok(());
		}
		let Some((listers, observations)) = self.listing_inputs(discovered, preload) else {
			return Ok(());
		};
		inputs.extend(observations);
		inputs.sort();
		inputs.dedup();
		let targets = candidates
			.into_iter()
			.map(|(name, path)| {
				(
					name,
					self.targets[&path]
						.as_ref()
						.expect("a replayable candidate has a verified target")
						.clone(),
				)
			})
			.collect();
		let listing = serde_json::to_string(&Listing {
			targets,
			listers,
			skipped,
		})
		.expect("a listing serializes");
		self.tasks.store(primary, &inputs, &[listing], Duration::ZERO)
	}

	/// Watches both listings, including targets that currently produce no rows. They have to
	/// agree with the ordinary discovery that supplied the names and the skips.
	fn listing_inputs(&self, found: &cargo::Discovered, guest: &Path) -> Option<(Vec<Target>, Vec<Input>)> {
		if found.unlisted {
			return None;
		}
		let native = preload::install().ok()?;
		let mut listers = Vec::new();
		let mut observed = Vec::new();
		for listed in &found.listed {
			let command = listed.list_command(&found.root);
			let program = Path::new(command.get_program());
			if !listed.swole() {
				return None;
			}
			let target = match self.targets.get(program) {
				Some(target) => target.clone()?,
				None => self.loader_target(&command, &BTreeMap::new(), guest)?,
			};
			if !self.verify_loader(&target) {
				return None;
			}
			listers.push(target);
			for (is_guest, preload) in [(false, native.as_path()), (true, guest)] {
				let scratch = cargo::Scratch::create().ok()?;
				let trace = listed.attest(&found.root, is_guest, preload, &scratch.0)?;
				if trace.cache_partial
					|| trace.opaque_input
					|| !trace.files.is_empty()
					|| !trace.cgroup_callers.is_empty()
					|| !trace.cgroup_stat_callers.is_empty()
					|| !trace.task_callers.is_empty()
					|| trace.launched_env.iter().any(|name| !harness_var(name))
				{
					return None;
				}
				let env = crate::launched(&command);
				for (name, values) in trace.env {
					let value = std::env::var_os(&name);
					let seen = match is_guest {
						true => self.guest_traced(&name, value.as_deref()),
						false => traced(value.as_deref()),
					};
					if values != BTreeSet::from([seen]) || env.get(OsStr::new(&name)) != value.as_ref() {
						return None;
					}
					observed.push(self.env_input("list", "list", &name)?);
				}
			}
		}
		Some((listers, observed))
	}
}

struct Sizing {
	read: Option<RustProbe>,
	statx: Option<RustProbe>,
}

impl Sizing {
	fn load(program: &Path) -> Self {
		Self {
			read: RustProbe::load(program, |name| name == "std::fs::read::inner"),
			statx: RustProbe::load(program, |name| name == "std::sys::fs::unix::try_statx"),
		}
	}

	fn proves(&self, entry: &Entry, stack: &str) -> bool {
		let Some(first) = stack.get(..16) else {
			return false;
		};
		let Some(read) = &self.read else {
			return false;
		};
		read.contains(first)
			|| entry.call == "statx"
				&& self.statx.as_ref().is_some_and(|statx| statx.contains(first))
				&& stack.get(16..32).is_some_and(|second| read.contains(second))
	}
}

impl FileInput {
	fn current(&self, roots: &Roots) -> Option<String> {
		let mut entry = Entry::parse(&self.line)?;
		let path = roots.absolute(&entry.path)?;
		match self.kind {
			PortableFile::LoaderStat => {
				let (resolved, digest) = loader_stat(roots, &path)?;
				serde_json::to_string(&(resolved, digest)).ok()
			}
			PortableFile::Missing => {
				entry.path = path.to_str()?.to_owned();
				(entry.errno != 0 && entry.observe(None).ok()? == format!("error {}", entry.errno))
					.then(|| format!("missing:{}", entry.errno))
			}
			PortableFile::Size => {
				let meta = path.metadata().ok()?;
				meta.is_file().then(|| format!("size:{}", meta.len()))
			}
			PortableFile::Contents => {
				let resolved = roots.absolute(self.resolved.as_deref()?)?;
				if path.canonicalize().ok()? != resolved || pseudo(&resolved) {
					return None;
				}
				Some(format!("contents:{}", hash_file(&resolved)?))
			}
		}
	}

	fn replay(&self, roots: &Roots, trace: &mut inputs::Trace) -> Option<()> {
		let entry = Entry::parse(&self.line)?;
		let path = roots.absolute(&entry.path)?;
		let prefix = format!("{} {} ", entry.call, entry.errno);
		let suffix = self.line.strip_prefix(&prefix)?.strip_prefix(&entry.path)?;
		let line = format!("{prefix}{}{suffix}", path.to_str()?);
		if let Some(resolved) = &self.resolved {
			let resolved = roots.absolute(resolved)?;
			let open = Opened::replay(&line, &entry.call, path, resolved)?;
			trace.opened.entry(line.clone()).or_default().insert(open);
		}
		trace.files.insert(line);
		Some(())
	}
}

/// Loader metadata is portable when it identifies a regular object or a search directory.
fn loader_stat(roots: &Roots, path: &Path) -> Option<(String, Option<String>)> {
	let resolved = path.canonicalize().ok()?;
	if pseudo(&resolved) {
		return None;
	}
	let meta = resolved.metadata().ok()?;
	let digest = if meta.is_file() {
		Some(hash_file(&resolved)?)
	} else if meta.is_dir() {
		None
	} else {
		return None;
	};
	Some((
		roots.relative(&resolved).unwrap_or(resolved.to_str()?.to_owned()),
		digest,
	))
}

/// Overrides can select drivers and files outside the default toolchain closure.
pub(crate) fn native_override(name: &str) -> bool {
	native_variable(name).is_some()
}

fn native_variable(name: &str) -> Option<&str> {
	let name = name
		.strip_prefix("HOST_")
		.or_else(|| name.strip_prefix("TARGET_"))
		.unwrap_or(name);
	[
		"CC",
		"CXX",
		"LD",
		"AS",
		"AR",
		"RANLIB",
		"CFLAGS",
		"CXXFLAGS",
		"LDFLAGS",
		"COMPILER_PATH",
		"GCC_EXEC_PREFIX",
		"LIBRARY_PATH",
		"CPATH",
		"C_INCLUDE_PATH",
		"CPLUS_INCLUDE_PATH",
		"CROSS_COMPILE",
		"RUSTC_LINKER",
	]
	.into_iter()
	.find(|kind| name == *kind || name.strip_prefix(kind).is_some_and(|suffix| suffix.starts_with('_')))
}

fn build_tools(dir: &Path, flags: &HostFlags) -> Option<String> {
	// Arbitrary linker arguments may name response files, scripts, or object files. Their
	// contents are not in rustc dep-info, but the resulting executable is checked after build.
	if flags.flags.iter().any(|flag| {
		let flag = flag.replace('_', "-");
		flag.starts_with('@')
			|| flag.split([' ', '=']).any(|word| {
				matches!(
					word.trim_start_matches("-C"),
					"link-arg" | "link-args" | "linker" | "linker-flavor"
				)
			}) || flag.starts_with("-L")
			|| flag.starts_with("--library-path")
	}) {
		return None;
	}
	// A compiler driver can select other binaries, headers, and startup objects. Use the
	// immutable Nix toolchain closure as its identity. Mutable toolchains still share by the
	// executable they actually produced.
	let path = std::env::var_os("PATH")?;
	let resolve = |program: &Path| {
		use std::os::unix::fs::PermissionsExt as _;
		let executable = |file: &Path| {
			file.metadata()
				.is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
		};
		if program.is_absolute() {
			executable(program).then(|| program.to_owned())
		} else if program.file_name() == Some(program.as_os_str()) {
			std::env::split_paths(&path)
				.map(|part| dir.join(part).join(program))
				.find(|file| executable(file))
		} else {
			None
		}
	};
	let mut tools = BTreeMap::new();
	let pinned = |path: PathBuf| {
		let path = path.canonicalize().ok()?;
		path.starts_with("/nix/store").then_some(path)
	};
	for program in ["cc", "c++", "gcc", "g++", "ld", "as", "ar", "ranlib"] {
		if let Some(executable) = resolve(Path::new(program)) {
			tools.insert(program.to_owned(), pinned(executable)?);
		} else if matches!(program, "cc" | "ld") {
			return None;
		}
	}
	for (name, value) in std::env::vars_os() {
		let name = name.to_str()?;
		let Some(kind) = native_variable(name).filter(|_| !value.is_empty()) else {
			continue;
		};
		if !matches!(kind, "CC" | "CXX" | "LD" | "AS" | "AR" | "RANLIB") {
			return None;
		}
		tools.insert(name.to_owned(), pinned(resolve(Path::new(&value))?)?);
	}
	Some(
		blake3::hash(serde_json::to_string(&tools).ok()?.as_bytes())
			.to_hex()
			.to_string(),
	)
}

fn wanted(options: &Options, name: &str) -> bool {
	options.benchmarks.as_ref().is_none_or(|names| names.contains(name))
}

fn custom_loader(env: &BTreeMap<OsString, OsString>) -> bool {
	Path::new("/etc/ld.so.preload").exists()
		|| env.iter().any(|(name, value)| {
			let name = name.as_encoded_bytes();
			(!value.is_empty()
				&& name.starts_with(b"LD_")
				&& !matches!(
					name,
					b"LD_LIBRARY_PATH" | b"LD_FOR_BUILD" | b"LD_FOR_HOST" | b"LD_FOR_TARGET"
				)) || name.starts_with(b"MALLOC_")
		})
}

fn flags_key(roots: &Roots, flags: &HostFlags) -> String {
	let normalized: Vec<String> = flags
		.flags
		.iter()
		.map(|flag| {
			if let Some((path, replacement)) = flag
				.strip_prefix("--remap-path-prefix=")
				.and_then(|flag| flag.rsplit_once('='))
			{
				let path = roots.relative(Path::new(path)).unwrap_or_else(|| path.to_owned());
				format!("--remap-path-prefix={path}={replacement}")
			} else {
				flag.clone()
			}
		})
		.collect();
	blake3::hash(json!([normalized, flags.resolved]).to_string().as_bytes())
		.to_hex()
		.to_string()
}

fn hash_file(path: &Path) -> Option<String> {
	let file = std::fs::OpenOptions::new()
		.read(true)
		.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
		.open(path)
		.ok()?;
	if !file.metadata().ok()?.is_file() {
		return None;
	}
	Some(
		blake3::Hasher::new()
			.update_reader(file)
			.ok()?
			.finalize()
			.to_hex()
			.to_string(),
	)
}

fn read_key(path: &Path) -> Option<[u8; 32]> {
	let mut file = std::fs::OpenOptions::new()
		.read(true)
		.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
		.open(path)
		.ok()?;
	let metadata = file.metadata().ok()?;
	if !metadata.is_file() || metadata.len() != 32 {
		return None;
	}
	let mut key = [0; 32];
	file.read_exact(&mut key).ok()?;
	Some(key)
}

fn loader_input(path: &Path) -> Option<Option<String>> {
	match path.try_exists() {
		Ok(false) => Some(None),
		Ok(true) => hash_file(path).map(Some),
		Err(_) => None,
	}
}

fn traced(value: Option<&OsStr>) -> Option<String> {
	value.map(|value| crate::inputs::traced_hash(value.as_encoded_bytes()))
}

fn pseudo(path: &Path) -> bool {
	["/proc", "/sys", "/dev"].iter().any(|root| path.starts_with(root))
}

fn harness_var(name: &str) -> bool {
	matches!(
		name,
		"SWOLE_BENCH"
			| "SWOLE_LIST"
			| "SWOLE_VERSION"
			| "SWOLE_TIME"
			| "SWOLE_PROFILE"
			| "SWOLE_COUNTERS"
			| "SWOLE_INHERIT"
			| "SWOLE_ONE_CPU"
			| "SWOLE_ITERATIONS"
			| "SWOLE_HEAP"
	)
}
