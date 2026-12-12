//! The environment a count is comparable within.
//!
//! Valgrind presents a CPU derived from the host's, and code that picks a path by CPU
//! feature, such as glibc's string functions or Rust's runtime detection, counts
//! differently on another. So does another Valgrind, and glibc's tunables, which can mask
//! features under the same CPU, and the preload every count runs with, whose code runs inside
//! what is counted, and the cache and branch simulation and the cycle model its estimated
//! cycles come from. So do the rustflags a benchmark was built with, whichever file or variable
//! on this host they came from, which can pick instructions (`-C target-cpu=native`), and the
//! CPU and target features `rustc` resolves them to from the real CPU. Each count
//! names the fingerprint of all of them, so counts from two environments never share a series.

use std::collections::BTreeMap;
use std::process::Command;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
#[path = "../mapped_libc.rs"]
mod mapped_libc;

/// The rustflags the host gave a build, and what `rustc` resolves them to on this host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostFlags {
	pub flags: Vec<String>,
	/// The CPU `-C target-cpu=native` names and the target features `rustc` enables for the
	/// flags, which `rustc` reads from the real CPU, where a count sees only what Valgrind
	/// presents of it. Empty unless the flags set a `target-cpu` or `target-feature`.
	pub resolved: Vec<String>,
}

/// How swole launches each counted process, which places its stack and so moves its counts.
/// Change it, appending to it, whenever the launch changes, so counts from before and after
/// never share a series.
pub const LAUNCH: &str = "hardlink or copy at /tmp/swole-<16 hex>/<name>, owned LD_LIBRARY_PATH entries as links at \
	.lib/<index> beside it, a harness benchmark's rdtsc, rdtscp, rdrand, and rdseed written as ud2 and emulated, \
	OPENSSL_ia32cap=~0x4000000000000000, no CodSpeed cfg or CODSPEED_CARGO_WORKSPACE_ROOT";

/// The CPUs each counted process may run on, as `available_parallelism` sees them, which a
/// benchmark can size its work by. Change it whenever that changes, as [`LAUNCH`].
pub const CPUS: &str = "one allowed CPU, cgroup membership empty";

/// The inputs of a fingerprint, and its label.
#[derive(Clone)]
pub struct Fingerprint {
	pub arch: &'static str,
	backend: Backend,
	/// The libc build mapped in the benchmark processes.
	pub libc: String,
	/// `GLIBC_TUNABLES` as the benchmarks inherit it, when set.
	pub tunables: Option<String>,
	/// What the CPU identifies as under Valgrind, one line a leaf.
	pub cpu: String,
	/// What the CPU identifies as natively, read where this was probed, for the features Valgrind hides.
	/// Not an input: no count depends on it.
	pub host_cpu: String,
	/// The simulated caches and branch predictor, and the cycles estimated from them.
	pub simulation: String,
	/// How swole launches a counted process, [`LAUNCH`] when probed.
	pub launch: &'static str,
	/// The CPUs a counted process may run on, [`CPUS`] when probed.
	pub cpus: &'static str,
	/// The rustflags the host gives the benchmarks' build, the environment's or Cargo's
	/// configuration's: known only once they are built, so empty when probed.
	pub rustflags: HostFlags,
}

/// Whether `SWOLE_SIM_BACKEND` selects SwoleSim over Valgrind.
pub(crate) fn swolesim() -> Result<bool, String> {
	match std::env::var_os("SWOLE_SIM_BACKEND") {
		None => Ok(false),
		Some(value) if value == "swolesim" => Ok(true),
		Some(value) => Err(format!("unsupported SWOLE_SIM_BACKEND={value:?}; expected swolesim")),
	}
}

#[derive(Clone)]
enum Backend {
	Valgrind {
		version: String,
		dir: String,
		preload: String,
	},
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	SwoleSim,
}

impl Fingerprint {
	/// Probes this environment: runs this executable's [`cpu`] under the same Valgrind tool
	/// and options the benchmarks run under.
	pub fn probe() -> Result<Self, String> {
		match swolesim()? {
			false => Self::probe_valgrind(),
			true => {
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				{
					let libc = libc()?.ok_or("cannot identify the worker's libc")?;
					let libc = libc
						.split_once(" (build-id ")
						.and_then(|(_, id)| id.strip_suffix(')'))
						.map_or_else(|| libc.clone(), |id| format!("build-id {id}"));
					Ok(Self {
						arch: std::env::consts::ARCH,
						backend: Backend::SwoleSim,
						libc,
						tunables: std::env::var("GLIBC_TUNABLES").ok(),
						cpu: crate::swolesim::cpu(),
						host_cpu: cpu(),
						simulation: format!("{}; {}", crate::swolesim::EVENTS, crate::callgrind::CYCLES),
						launch: "fixed guest mappings and stack, no vDSO",
						cpus: CPUS,
						rustflags: HostFlags::default(),
					})
				}
				#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
				Err("SwoleSim requires x86-64 Linux".to_owned())
			}
		}
	}

	/// The simulator `sim` counts under, as messages name it.
	pub(crate) fn simulator(&self) -> &'static str {
		match &self.backend {
			Backend::Valgrind { .. } => "Valgrind",
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Backend::SwoleSim => "SwoleSim",
		}
	}

	pub(crate) fn valgrind_dir(&self) -> Option<&str> {
		match &self.backend {
			Backend::Valgrind { dir, .. } => Some(dir),
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Backend::SwoleSim => None,
		}
	}

	fn probe_valgrind() -> Result<Self, String> {
		let arch = std::env::consts::ARCH;
		if arch != "x86_64" {
			return Err(format!(
				"{arch} is not supported: only x86_64's CPU, as Valgrind presents it, is fingerprinted"
			));
		}
		let exe = crate::perf::helper()?;
		let preload = crate::preload::sim()?;
		let mut probe = crate::valgrind(crate::Dump::Function)?;
		crate::resolve_valgrind_lib(&mut probe)?;
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		let cached = ProbeKey::read(&probe, &exe, &preload);
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		if let Some(record) = cached.as_ref().and_then(ProbeKey::record) {
			return Ok(Self::from_probe(record));
		}
		let version = crate::valgrind_version()?;
		let probe = probe
			.arg("--callgrind-out-file=/dev/null")
			.arg(&exe)
			.arg(crate::PROBE)
			.env("LD_PRELOAD", &preload);
		let out = run(probe, "the CPU probe under Valgrind")?;
		let log = std::str::from_utf8(&out.stderr).map_err(|_| "the CPU probe's Valgrind log is not UTF-8")?;
		let loader =
			crate::preload::Loader::parse(log).map_err(|why| format!("the CPU probe under Valgrind: {why}"))?;
		let cpu =
			String::from_utf8(out.stdout).map_err(|_| "the CPU probe under Valgrind printed something not UTF-8")?;
		let record = ProbeRecord {
			valgrind: version.to_owned(),
			valgrind_dir: loader.valgrind,
			libc: loader.libc,
			cpu,
		};
		#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
		if let Some(key) = cached
			&& key.matches(&record)
			&& ProbeKey::read(probe, &exe, &preload).as_ref() == Some(&key)
		{
			record.write(&key.path);
		}
		Ok(Self::from_probe(record))
	}

	/// The host's CPU features the CPU Valgrind presents lacks, from [`cpu`] run under the Valgrind
	/// options every count runs under but without the preload or the probe's cache, so it writes
	/// nothing: Valgrind presents one CPU whatever the guest loads.
	pub fn probe_hidden_cpu_features() -> Result<Vec<&'static str>, String> {
		let arch = std::env::consts::ARCH;
		if arch != "x86_64" {
			return Err(format!("{arch} is not supported: only x86_64's CPU is compared"));
		}
		let mut probe = crate::valgrind(crate::Dump::Function)?;
		crate::resolve_valgrind_lib(&mut probe)?;
		let probe = probe
			.arg("--callgrind-out-file=/dev/null")
			.arg(crate::perf::helper()?)
			.arg(crate::PROBE);
		let out = run(probe, "the CPU probe under Valgrind")?;
		let guest =
			String::from_utf8(out.stdout).map_err(|_| "the CPU probe under Valgrind printed something not UTF-8")?;
		Ok(hidden_cpu_features(&cpu(), &guest))
	}

	fn from_probe(record: ProbeRecord) -> Self {
		Self {
			arch: std::env::consts::ARCH,
			backend: Backend::Valgrind {
				version: record.valgrind,
				dir: record.valgrind_dir,
				preload: crate::preload::sim_hash(),
			},
			libc: record.libc,
			tunables: std::env::var("GLIBC_TUNABLES").ok(),
			cpu: record.cpu,
			host_cpu: cpu(),
			simulation: simulation(),
			launch: LAUNCH,
			cpus: CPUS,
			rustflags: HostFlags::default(),
		}
	}

	/// This fingerprint with the rustflags a build was given.
	pub fn with_rustflags(&self, rustflags: &HostFlags) -> Self {
		Self {
			rustflags: rustflags.clone(),
			..self.clone()
		}
	}

	/// Uses the libc recorded by the benchmarks in place of the probe's own.
	pub fn with_libc(&self, libc: String) -> Self {
		let mut updated = self.clone();
		updated.libc = libc;
		updated
	}

	/// Every input, a line each, but the CPU's, a line a leaf.
	pub fn describe(&self) -> String {
		let (backend, preload) = match &self.backend {
			Backend::Valgrind { version, dir, preload } => (
				format!("valgrind: {version}\nvalgrind library directory: {dir}\n"),
				format!("preload: {preload}\n"),
			),
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Backend::SwoleSim => (
				format!(
					"backend: {}\nguest CPUID policy: {}\n",
					crate::swolesim::BACKEND,
					crate::swolesim::POLICY
				),
				String::new(),
			),
		};
		format!(
			"arch: {}\n{backend}libc: {}\nGLIBC_TUNABLES: {}\n{preload}simulation: {}\nlaunch: {}\ncpus: {}\n{}cpu:\n{}",
			self.arch,
			self.libc,
			self.tunables.as_deref().unwrap_or("(unset)"),
			self.simulation,
			self.launch,
			self.cpus,
			rustflags_line(&self.rustflags),
			self.cpu
		)
	}

	/// The fingerprint as a measure names it: the architecture and a hash of every input.
	pub fn label(&self) -> String {
		let mut hash = Fnv::default();
		hash.write(self.arch);
		match &self.backend {
			Backend::Valgrind { version, dir, .. } => {
				hash.write(version);
				hash.write(dir);
			}
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Backend::SwoleSim => {
				hash.write(crate::swolesim::BACKEND);
				hash.write(crate::swolesim::POLICY);
			}
		}
		hash.write(&self.libc);
		match &self.tunables {
			Some(tunables) => hash.write(&format!("GLIBC_TUNABLES={tunables}")),
			None => hash.write("GLIBC_TUNABLES unset"),
		}
		hash.write(&self.cpu);
		match &self.backend {
			Backend::Valgrind { preload, .. } => hash.write(preload),
			#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
			Backend::SwoleSim => {}
		}
		hash.write(&self.simulation);
		hash.write(self.launch);
		hash.write(self.cpus);
		// Only when set, so the label of a build with none is the host's alone.
		if !self.rustflags.flags.is_empty() {
			hash.write(&rustflags_line(&self.rustflags));
		}
		format!("{}-{:012x}", self.arch, hash.0 >> 16)
	}
}

#[derive(serde::Deserialize, serde::Serialize)]
struct ProbeRecord {
	valgrind: String,
	valgrind_dir: String,
	libc: String,
	cpu: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(PartialEq, Eq)]
struct ProbeKey {
	path: PathBuf,
	dir: PathBuf,
	libc: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl ProbeKey {
	/// Local proof of the executable, tools, loader and CPU used by the guest probe.
	fn read(probe: &Command, helper: &Path, preload: &Path) -> Option<Self> {
		let cwd = std::env::current_dir().ok()?;
		let mut env = crate::launched(probe);
		env.remove(std::ffi::OsStr::new("LD_PRELOAD"));
		if env
			.get(std::ffi::OsStr::new("LD_LIBRARY_PATH"))
			.is_some_and(|paths| platform_token(paths.as_encoded_bytes()))
		{
			return None;
		}
		let launcher = Path::new(probe.get_program()).canonicalize().ok()?;
		let dir = tool_dir(&launcher, &cwd, &env).ok()?;
		let mut hash = blake3::Hasher::new();
		let mut field = |bytes: &[u8]| {
			hash.update(&(bytes.len() as u64).to_le_bytes());
			hash.update(bytes);
		};
		field(b"swole-local-probe-v2");
		field(probe.get_program().as_encoded_bytes());
		field(dir.as_os_str().as_encoded_bytes());
		// A rebuild in place changes Valgrind's tools without changing the launcher or any path.
		for name in [
			"callgrind-amd64-linux",
			"none-amd64-linux",
			"vgpreload_core-amd64-linux.so",
		] {
			field(blake3::hash(&std::fs::read(dir.join(name)).ok()?).as_bytes());
		}
		field(cpu().as_bytes());
		field(&std::fs::read("/proc/sys/kernel/random/boot_id").ok()?);
		for (name, value) in env.iter().filter(|(name, _)| {
			let name = name.as_encoded_bytes();
			name.starts_with(b"LD_") || name.starts_with(b"VALGRIND_") || name == b"GLIBC_TUNABLES"
		}) {
			field(name.as_encoded_bytes());
			field(value.as_encoded_bytes());
		}
		// A custom preload or audit object can change the loader itself.
		if ["LD_AUDIT", "LD_PRELOAD"]
			.iter()
			.any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
			|| Path::new("/etc/ld.so.preload").exists()
		{
			return None;
		}
		let mut files = std::collections::BTreeSet::from([launcher.clone(), helper.to_owned(), preload.to_owned()]);
		for program in [&launcher, &dir.join("callgrind-amd64-linux")] {
			if glibc_loader(program).ok()?.is_some() {
				let mut list = library_command(program, &cwd, &env);
				list.env("LD_TRACE_LOADED_OBJECTS", "1");
				files.extend(library_paths(&mut list, &cwd).ok()?.into_iter().map(PathBuf::from));
			}
		}
		let guest = GuestLibraries::resolve(helper, preload, &dir, &cwd, &env)?;
		files.extend(guest.paths.into_iter().map(PathBuf::from));
		for path in files {
			if elf_platform_token(&path)? {
				return None;
			}
			field(path.as_os_str().as_encoded_bytes());
			let digest = blake3::Hasher::new()
				.update_reader(std::fs::File::open(path).ok()?)
				.ok()?
				.finalize();
			field(digest.as_bytes());
		}
		let path = crate::cache()
			.ok()?
			.join(format!("probe-{}.json", hash.finalize().to_hex()));
		Some(Self {
			path,
			dir,
			libc: guest.libc,
		})
	}

	fn matches(&self, record: &ProbeRecord) -> bool {
		self.dir == Path::new(&record.valgrind_dir) && self.libc == record.libc
	}

	fn record(&self) -> Option<ProbeRecord> {
		let record: ProbeRecord = serde_json::from_slice(&std::fs::read(&self.path).ok()?).ok()?;
		crate::supported(&record.valgrind).ok()?;
		self.matches(&record).then_some(record)
	}
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn platform_token(bytes: &[u8]) -> bool {
	[b"$PLATFORM".as_slice(), b"${PLATFORM}"]
		.iter()
		.any(|token| memchr::memmem::find(bytes, token).is_some())
}

/// The guest's AT_PLATFORM can expand differently in an ELF dependency or search path.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn elf_platform_token(path: &Path) -> Option<bool> {
	elf_strings(path, |_, value| Some(platform_token(value))).map(|entries| entries.into_iter().any(|found| found))
}

/// Visits the strings in an ELF's dynamic segment, including for binaries without sections.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn elf_strings<T>(
	path: &Path,
	mut read: impl FnMut(object::elf::DynamicTag, &[u8]) -> Option<T>,
) -> Option<Vec<T>> {
	use object::elf;
	use object::read::elf::{Dyn as _, FileHeader as _, ProgramHeader as _};
	use object::read::{ReadCache, ReadRef as _};
	let file = ReadCache::new(std::fs::File::open(path).ok()?);
	let header = elf::FileHeader64::<object::Endianness>::parse(&file).ok()?;
	let endian = header.endian().ok()?;
	let segments = header.program_headers(endian, &file).ok()?;
	let Some(dynamic) = segments
		.iter()
		.find(|segment| segment.p_type(endian) == elf::PT_DYNAMIC)
	else {
		return Some(Vec::new());
	};
	let dynamic = dynamic.dynamic(endian, &file).ok()??;
	let value = |tag| {
		dynamic
			.iter()
			.take_while(|entry| entry.tag(endian) != elf::DT_NULL)
			.find(|entry| entry.tag(endian) == tag)
			.map(|entry| entry.val(endian))
	};
	let address = value(elf::DT_STRTAB)?;
	let size = value(elf::DT_STRSZ)?;
	let offset = segments
		.iter()
		.filter(|segment| segment.p_type(endian) == elf::PT_LOAD)
		.find_map(|segment| {
			let (start, len) = segment.file_range(endian);
			let displacement = address.checked_sub(segment.p_vaddr(endian))?;
			if displacement.checked_add(size)? > len {
				return None;
			}
			start.checked_add(displacement)
		})?;
	let strings = (&file).read_bytes_at(offset, size).ok()?;
	dynamic
		.iter()
		.take_while(|entry| entry.tag(endian) != elf::DT_NULL)
		.map(|entry| (entry.tag(endian), entry.val(endian)))
		.filter(|(tag, _)| {
			matches!(
				*tag,
				elf::DT_NEEDED
					| elf::DT_RPATH | elf::DT_RUNPATH
					| elf::DT_AUDIT | elf::DT_DEPAUDIT
					| elf::DT_AUXILIARY
					| elf::DT_FILTER
					| elf::DT_SONAME
			)
		})
		.map(|(tag, offset)| {
			let string = strings.get(usize::try_from(offset).ok()?..)?;
			read(tag, string.get(..memchr::memchr(0, string)?)?)
		})
		.collect()
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) struct GuestLibraries {
	pub(crate) paths: Vec<String>,
	pub(crate) libc: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl GuestLibraries {
	pub(crate) fn resolve(
		helper: &Path,
		preload: &Path,
		dir: &Path,
		cwd: &Path,
		env: &std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
	) -> Option<Self> {
		use object::Object as _;
		let loader = glibc_loader(helper).ok()??;
		let loader = Path::new(&loader);
		let diagnostic = Command::new(loader)
			.env_clear()
			.arg("--list-diagnostics")
			.output()
			.ok()?;
		if !diagnostic.status.success() {
			return None;
		}
		let diagnostic = std::str::from_utf8(&diagnostic.stdout).ok()?;
		let value = |key| {
			diagnostic.lines().find_map(|line| {
				let (name, value) = line.split_once('=')?;
				(name == key).then_some(value)?.strip_prefix('"')?.strip_suffix('"')
			})
		};
		let version = value("version.version")?;
		let mut version_parts = version.split('.').map(|part| part.parse::<u32>().ok());
		// Older glibc also searches legacy CPU-specific paths that the mask cannot disable.
		if (version_parts.next()??, version_parts.next()??) < (2, 37)
			|| value("dl_hwcaps_subdirs")? != "x86-64-v4:x86-64-v3:x86-64-v2"
		{
			return None;
		}
		let mut preloads = vec![dir.join("vgpreload_core-amd64-linux.so")];
		let tool_preload = dir.join("vgpreload_callgrind-amd64-linux.so");
		if tool_preload.try_exists().ok()? {
			preloads.push(tool_preload);
		}
		preloads.push(preload.to_owned());
		let preloads = preloads.iter().map(|path| path.to_str()).collect::<Option<Vec<_>>>()?;
		if preloads
			.iter()
			.any(|path| path.contains([' ', ':']) || platform_token(path.as_bytes()))
		{
			return None;
		}
		let preload_arg = preloads.join(":");
		let list = |hwcaps| {
			let mut command = library_command(loader, cwd, env);
			command
				.args([
					"--list",
					"--preload",
					&preload_arg,
					"--glibc-hwcaps-mask",
					"",
					"--glibc-hwcaps-prepend",
					hwcaps,
				])
				.arg(helper);
			library_paths(&mut command, cwd).ok()
		};
		let paths = list("")?;
		// Prepend each possible guest level explicitly. The loader's mask only filters levels
		// already enabled on the native CPU, which can differ from the guest's.
		for hwcaps in ["x86-64-v2", "x86-64-v3:x86-64-v2", "x86-64-v4:x86-64-v3:x86-64-v2"] {
			if list(hwcaps)? != paths {
				return None;
			}
		}
		if !preloads.iter().all(|need| paths.iter().any(|path| path == need)) {
			return None;
		}
		let mut libcs = paths
			.iter()
			.filter(|path| Path::new(path).file_name().is_some_and(|name| name == "libc.so.6"));
		let libc = libcs.next()?;
		if libcs.next().is_some() {
			return None;
		}
		let cache = object::read::ReadCache::new(std::fs::File::open(libc).ok()?);
		let elf = object::File::parse(&cache).ok()?;
		let build_id = elf
			.build_id()
			.ok()??
			.iter()
			.map(|byte| format!("{byte:02x}"))
			.collect::<String>();
		Some(Self {
			paths,
			libc: format!("glibc {version} (build-id {build_id})"),
		})
	}
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl ProbeRecord {
	fn write(&self, path: &Path) {
		let bytes = serde_json::to_vec(self).expect("a probe record serializes");
		let partial = path.with_extension(format!("tmp-{}", std::process::id()));
		if std::fs::write(&partial, bytes)
			.and_then(|()| std::fs::rename(&partial, path))
			.is_err()
		{
			let _ = std::fs::remove_file(&partial);
		}
	}
}

/// The rustflags a build was given and what `rustc` resolved them to, as lines of a
/// fingerprint's description, or nothing when it was given none.
fn rustflags_line(rustflags: &HostFlags) -> String {
	// A flag with a space in it would read as two, so each is quoted as Debug quotes it.
	let quoted = |items: &[String]| {
		items
			.iter()
			.map(|item| format!("{item:?}"))
			.collect::<Vec<_>>()
			.join(" ")
	};
	if rustflags.flags.is_empty() {
		String::new()
	} else if rustflags.resolved.is_empty() {
		format!("rustflags: {}\n", quoted(&rustflags.flags))
	} else {
		format!(
			"rustflags: {}\nresolved: {}\n",
			quoted(&rustflags.flags),
			quoted(&rustflags.resolved)
		)
	}
}

/// The simulation every count runs under, as one line: Callgrind's options for it, then the
/// estimated cycles' model.
fn simulation() -> String {
	format!(
		"{}; cycles = {}",
		crate::callgrind::SIMULATION.join(" "),
		crate::callgrind::CYCLES
	)
}

/// The environment a native measure, bench's time, is comparable within: the
/// CPU's model, how many CPUs swole may run on, and what the host lets swole count, the perf
/// settings, PMU, and counters its probe found, so a series never mixes two kinds of host or two
/// sets of counters; the loaded libc and glibc tunables every benchmark inherits, which pick its
/// string and memory routines; and the cpufreq governor it times under.
#[derive(Clone)]
pub struct Native {
	pub arch: &'static str,
	/// The CPU's model, as the system describes it.
	pub model: String,
	/// How many CPUs swole may run on.
	pub cpus: usize,
	pub host: crate::perf::Host,
	/// The loaded libc identity and hash on Linux, so counts never mix across libc builds.
	pub libc: Option<String>,
	/// `GLIBC_TUNABLES`, as every benchmark inherits it.
	pub tunables: Option<String>,
	/// The cpufreq governor of the CPU a bench times on, read once it holds the bench lock.
	pub governor: Option<String>,
	/// The rustflags the host gives the benchmarks' build, known only once they are built.
	pub rustflags: HostFlags,
}

impl Native {
	/// Probes this host for `bench`.
	pub fn probe() -> Result<Self, String> {
		Ok(Self {
			arch: std::env::consts::ARCH,
			model: model()?,
			cpus: std::thread::available_parallelism()
				.map_err(|e| format!("cannot count the CPUs: {e}"))?
				.get(),
			host: crate::perf::Host::probe()?,
			libc: libc()?,
			tunables: std::env::var("GLIBC_TUNABLES").ok(),
			governor: None,
			rustflags: HostFlags::default(),
		})
	}

	/// Returns a copy of this host description with the rustflags a build was given.
	pub fn with_rustflags(&self, rustflags: &HostFlags) -> Self {
		Self {
			rustflags: rustflags.clone(),
			..self.clone()
		}
	}

	/// Returns a copy of this host description using the loaded libc reported by the benchmarks.
	pub fn with_libc(&self, libc: Option<String>) -> Self {
		let mut updated = self.clone();
		updated.libc = libc;
		updated
	}

	/// Every input, a line each, as the label hashes them.
	pub fn describe(&self) -> String {
		self.describe_on(cfg!(target_os = "linux"))
	}

	/// [`Self::describe`] as a Linux host or another writes it: only Linux has glibc's tunables
	/// and perf's settings, and names its CPU in `/proc/cpuinfo`'s lines rather than one brand.
	fn describe_on(&self, linux: bool) -> String {
		let mut out = format!("arch: {}\nCPUs: {}\n", self.arch, self.cpus);
		if linux {
			out.push_str(&format!(
				"GLIBC_TUNABLES: {}\n",
				self.tunables.as_deref().unwrap_or("(unset)")
			));
		}
		if let Some(libc) = &self.libc {
			out.push_str(&format!("libc: {libc}\n"));
		}
		if linux {
			out.push_str(&self.host.describe());
		}
		if let Some(governor) = &self.governor {
			out.push_str(&format!("governor: {governor}\n"));
		}
		out.push_str(&rustflags_line(&self.rustflags));
		if linux {
			out.push_str(&format!("model:\n{}", self.model));
		} else {
			out.push_str(&format!("model: {}\n", self.model.trim_end()));
		}
		out
	}

	/// The fingerprint as a measure names it: the architecture and a hash of every input.
	pub fn label(&self) -> String {
		let mut hash = Fnv::default();
		hash.write(&self.describe());
		format!("{}-{:012x}", self.arch, hash.0 >> 16)
	}
}

/// The runner's own mapped libc, for the native host probe.
#[cfg(target_os = "linux")]
fn libc() -> Result<Option<String>, String> {
	let mut id = Vec::new();
	mapped_libc::read(&mut |part| {
		id.extend_from_slice(part);
		true
	})
	.map_err(|why| format!("cannot identify mapped libc: {why}"))?;
	Ok(Some(String::from_utf8(id).expect("the libc identity is ASCII")))
}

#[cfg(not(target_os = "linux"))]
fn libc() -> Result<Option<String>, String> {
	Ok(None)
}

/// Validates a benchmark process's `swole libc <record>` identity read from its mapped ELF image:
/// `static`, `build-id <hex>`, or `glibc <version> (build-id <hex>)`.
pub fn validate_libc_record(record: &str) -> Result<String, String> {
	let is_hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
	if record == "static" {
		return Ok(record.to_owned());
	}
	if let Some(hex) = record.strip_prefix("build-id ")
		&& is_hex(hex)
	{
		return Ok(record.to_owned());
	}
	if let Some(rest) = record.strip_prefix("glibc ")
		&& let Some((version, tail)) = rest.split_once(" (build-id ")
		&& let Some(hex) = tail.strip_suffix(')')
		&& !version.is_empty()
		&& !version.chars().any(char::is_whitespace)
		&& is_hex(hex)
	{
		return Ok(record.to_owned());
	}
	Err(format!("a harness target printed malformed libc identity {record:?}"))
}

/// Validates that every benchmark process reported a verified mapped libc identity (when required,
/// i.e. on Linux) and that all reported identities match a single libc build.
pub fn require_single_libc<'a>(
	seen: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
	required: bool,
) -> Result<Option<String>, String> {
	let mut unique = std::collections::BTreeSet::new();
	for (label, libc) in seen {
		match libc {
			Some(libc) => {
				unique.insert(libc);
			}
			None if required => {
				return Err(format!(
					"{label} did not report its mapped libc identity, so swole cannot verify its fingerprint"
				));
			}
			None => {}
		}
	}
	match unique.len() {
		0 => Ok(None),
		1 => Ok(unique.into_iter().next().map(str::to_owned)),
		_ => {
			let list: Vec<&str> = unique.into_iter().collect();
			Err(format!(
				"benchmarks loaded different libc builds ({}), so they cannot share one fingerprint",
				list.join(", ")
			))
		}
	}
}

/// The CPU's model as Linux describes each logical CPU, by the fields that name it.
#[cfg(target_os = "linux")]
fn model() -> Result<String, String> {
	const MODEL: [&str; 9] = [
		"vendor_id",
		"cpu family",
		"model",
		"model name",
		"stepping",
		"CPU implementer",
		"CPU variant",
		"CPU part",
		"CPU revision",
	];
	let info = std::fs::read_to_string("/proc/cpuinfo").map_err(|e| format!("cannot read /proc/cpuinfo: {e}"))?;
	// Each line once: a host's CPUs mostly repeat each other's, and `cpus` counts them.
	let mut model = String::new();
	for line in info
		.lines()
		.filter(|line| line.split_once(':').is_some_and(|(key, _)| MODEL.contains(&key.trim())))
	{
		if !model.lines().any(|seen| seen == line) {
			model.push_str(line);
			model.push('\n');
		}
	}
	if model.is_empty() {
		return Err("/proc/cpuinfo names no CPU model".to_owned());
	}
	Ok(model)
}

/// The CPU's model as macOS names it.
#[cfg(target_os = "macos")]
fn model() -> Result<String, String> {
	let out = Command::new("sysctl")
		.args(["-n", "machdep.cpu.brand_string"])
		.output()
		.map_err(|e| format!("cannot run sysctl: {e}"))?;
	if !out.status.success() {
		return Err(format!("sysctl failed ({})", out.status));
	}
	String::from_utf8(out.stdout).map_err(|_| "sysctl named the CPU in something not UTF-8".to_owned())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn model() -> Result<String, String> {
	use std::arch::x86_64::__cpuid;
	if __cpuid(0x8000_0000).eax < 0x8000_0004 {
		return Err("CPU lacks the CPUID brand string".into());
	}
	let mut brand = Vec::with_capacity(48);
	for leaf in 0x8000_0002..=0x8000_0004 {
		let r = __cpuid(leaf);
		for word in [r.eax, r.ebx, r.ecx, r.edx] {
			brand.extend(word.to_le_bytes());
		}
	}
	let name = std::str::from_utf8(&brand)
		.map_err(|_| "CPUID brand string is not UTF-8")?
		.trim_end_matches('\0')
		.trim();
	if name.is_empty() {
		return Err("CPUID brand string is empty".into());
	}
	Ok(name.to_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", all(windows, target_arch = "x86_64"))))]
fn model() -> Result<String, String> {
	Err("swole names CPUs on Linux and macOS alone".to_owned())
}

fn run(command: &mut Command, what: &str) -> Result<std::process::Output, String> {
	let out = command.output().map_err(|e| format!("cannot run {what}: {e}"))?;
	if !out.status.success() {
		return Err(format!(
			"{what} failed ({}): {}",
			out.status,
			String::from_utf8_lossy(&out.stderr)
		));
	}
	Ok(out)
}

/// The CPU's identification, every CPUID leaf and its first 16 subleaves, one line each,
/// with the fields that name the core it ran on masked, since those change from one run to
/// the next on a host that passes them through.
#[cfg(target_arch = "x86_64")]
pub fn cpu() -> String {
	use std::arch::x86_64::__cpuid_count;
	use std::fmt::Write;

	let mut out = String::new();
	for base in [0, 0x8000_0000u32] {
		let max = __cpuid_count(base, 0).eax;
		// A leaf range past its base is not one: on a CPU without extended leaves, the
		// extended base answers as the highest basic leaf.
		let max = if max < base { base } else { max.min(base + 0xff) };
		for leaf in base..=max {
			for sub in 0..16 {
				let mut r = __cpuid_count(leaf, sub);
				match leaf {
					// The initial APIC ID.
					1 => r.ebx &= 0x00ff_ffff,
					// The x2APIC ID.
					0xb | 0x1f | 0x8000_0026 => r.edx = 0,
					// A hybrid CPU's core type.
					0x1a => r.eax = 0,
					// AMD's extended APIC ID and its core and node IDs.
					0x8000_001e => (r.eax, r.ebx, r.ecx) = (0, r.ebx & !0xff, r.ecx & !0xff),
					_ => {}
				}
				writeln!(
					out,
					"{leaf:08x}.{sub:x} {:08x} {:08x} {:08x} {:08x}",
					r.eax, r.ebx, r.ecx, r.edx
				)
				.expect("a String takes every write");
			}
		}
	}
	out
}

#[cfg(not(target_arch = "x86_64"))]
pub fn cpu() -> String {
	unreachable!("probe refuses every other architecture first")
}

/// The x86_64 features a benchmark commonly picks a path by, each as `is_x86_feature_detected!`
/// names it, with the CPUID leaf, subleaf, register (0 to 3 for eax to edx), and bit reporting it.
const FEATURES: &[(&str, u32, u32, usize, u32)] = &[
	("pclmulqdq", 1, 0, 2, 1),
	("ssse3", 1, 0, 2, 9),
	("fma", 1, 0, 2, 12),
	("sse4.1", 1, 0, 2, 19),
	("sse4.2", 1, 0, 2, 20),
	("movbe", 1, 0, 2, 22),
	("popcnt", 1, 0, 2, 23),
	("aes", 1, 0, 2, 25),
	("avx", 1, 0, 2, 28),
	("f16c", 1, 0, 2, 29),
	("rdrand", 1, 0, 2, 30),
	("bmi1", 7, 0, 1, 3),
	("avx2", 7, 0, 1, 5),
	("bmi2", 7, 0, 1, 8),
	("avx512f", 7, 0, 1, 16),
	("avx512dq", 7, 0, 1, 17),
	("rdseed", 7, 0, 1, 18),
	("adx", 7, 0, 1, 19),
	("avx512ifma", 7, 0, 1, 21),
	("avx512cd", 7, 0, 1, 28),
	("sha", 7, 0, 1, 29),
	("avx512bw", 7, 0, 1, 30),
	("avx512vl", 7, 0, 1, 31),
	("avx512vbmi", 7, 0, 2, 1),
	("avx512vbmi2", 7, 0, 2, 6),
	("gfni", 7, 0, 2, 8),
	("vaes", 7, 0, 2, 9),
	("vpclmulqdq", 7, 0, 2, 10),
	("avx512vnni", 7, 0, 2, 11),
	("avx512bitalg", 7, 0, 2, 12),
	("avx512vpopcntdq", 7, 0, 2, 14),
	("avxvnni", 7, 1, 0, 4),
	("avx512bf16", 7, 1, 0, 5),
	("sha512", 7, 1, 0, 0),
	("lzcnt", 0x8000_0001, 0, 2, 5),
];

/// The features of [`FEATURES`] the CPU [`cpu`] described as `host` has and the one it described
/// as `guest` lacks, such as the host's beside Valgrind's, which presents fewer: code that picks a
/// path by them takes another under `sim`. A leaf a description lacks reports no feature. These are
/// CPUID's bits alone: unlike `is_x86_feature_detected!`, they ignore whether the OS enabled AVX's
/// state, which only a host whose OS disables it, and so whose native code never takes the path
/// either, would differ by.
pub fn hidden_cpu_features(host: &str, guest: &str) -> Vec<&'static str> {
	let (host, guest) = (cpuid(host), cpuid(guest));
	FEATURES
		.iter()
		.filter(|(_, leaf, sub, reg, bit)| {
			let has = |leaves: &BTreeMap<(u32, u32), [u32; 4]>| {
				leaves
					.get(&(*leaf, *sub))
					.is_some_and(|regs| regs[*reg] >> bit & 1 == 1)
			};
			has(&host) && !has(&guest)
		})
		.map(|(name, ..)| *name)
		.collect()
}

/// Each leaf and subleaf of a [`cpu`] description, with its four registers, skipping any line
/// that is not one.
fn cpuid(text: &str) -> BTreeMap<(u32, u32), [u32; 4]> {
	let hex = |field: &str| u32::from_str_radix(field, 16).ok();
	text.lines()
		.filter_map(|line| {
			let mut fields = line.split_whitespace();
			let (leaf, sub) = fields.next()?.split_once('.')?;
			let mut regs = [0; 4];
			for reg in &mut regs {
				*reg = hex(fields.next()?)?;
			}
			Some(((hex(leaf)?, hex(sub)?), regs))
		})
		.collect()
}

impl Fingerprint {
	/// The CPU features this host has and the simulator hides from what `sim` counts, as
	/// [`hidden_cpu_features`] names them.
	pub fn hidden_cpu_features(&self) -> Vec<&'static str> {
		hidden_cpu_features(&self.host_cpu, &self.cpu)
	}
}

/// 64-bit FNV-1a, a stable hash with no dependency; a label needs no resistance to collisions
/// someone engineers.
pub struct Fnv(pub u64);

impl Default for Fnv {
	fn default() -> Self {
		Self(0xcbf2_9ce4_8422_2325)
	}
}

impl Fnv {
	/// Hashes `field`, then a separator no field holds, so no two lists of fields collide by
	/// where one ends.
	pub fn write(&mut self, field: &str) {
		self.bytes(field.as_bytes());
	}

	/// Hashes `field` as [`write`](Self::write) does, for bytes that are not text.
	pub fn bytes(&mut self, field: &[u8]) {
		for &byte in field.iter().chain(&[0]) {
			self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
		}
	}
}

/// The directory a job's Valgrind loads its tool and preloads from: its `VALGRIND_LIB`, or where
/// the launcher was built to look.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn tool_dir(
	launcher: &Path,
	cwd: &Path,
	env: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> Result<PathBuf, String> {
	Ok(match env.get(std::ffi::OsStr::new("VALGRIND_LIB")) {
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

/// The glibc loader named by this executable, if dynamic.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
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
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn library_command(
	program: &Path,
	cwd: &Path,
	env: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) -> Command {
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
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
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
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn interpreter(path: &Path) -> Result<Option<String>, String> {
	use std::os::unix::fs::FileExt;
	let bad = || format!("{} is not an x86-64 ELF executable", path.display());
	let read = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
	let file = std::fs::File::open(path).map_err(read)?;
	let mut header = [0u8; 64];
	file.read_exact_at(&mut header, 0).map_err(|_| bad())?;
	// ELF, 64-bit, little-endian, and x86-64 (EM_X86_64).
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

#[cfg(test)]
impl Fingerprint {
	pub fn fixture() -> Self {
		Fingerprint {
			arch: "x86_64",
			backend: Backend::Valgrind {
				version: "valgrind-3.27.1".to_owned(),
				dir: "/usr/libexec/valgrind".to_owned(),
				preload: "0123456789ab".to_owned(),
			},
			libc: "glibc 2.44 (build-id ab01)".to_owned(),
			tunables: None,
			cpu: "00000000.0 0000000d 756e6547 6c65746e 49656e69\n".to_owned(),
			host_cpu: "00000000.0 0000000d 756e6547 6c65746e 49656e69\n".to_owned(),
			simulation: simulation(),
			launch: LAUNCH,
			cpus: CPUS,
			rustflags: HostFlags::default(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	#[test]
	fn lists_the_libraries_a_program_loads() {
		let exe = std::env::current_exe().unwrap();
		let env: BTreeMap<_, _> = std::env::vars_os().collect();
		// The test binary is dynamically linked, with libc at least.
		let loader = glibc_loader(&exe)
			.unwrap()
			.expect("a dynamic executable names its loader");
		assert!(loader.contains("ld-linux"), "{loader}");
		let mut list = library_command(&exe, Path::new("/"), &env);
		list.env_remove("LD_PRELOAD").env("LD_TRACE_LOADED_OBJECTS", "1");
		let paths = library_paths(&mut list, Path::new("/")).unwrap();
		assert!(paths.iter().any(|path| path.ends_with("/libc.so.6")), "{paths:?}");
		// A program that is missing, or a file that is no executable, names none.
		assert!(glibc_loader(Path::new("/nonexistent/program")).is_err());
		assert!(interpreter(Path::new("/etc/hostname")).is_err());
	}

	fn given(flags: &[&str], resolved: &[&str]) -> HostFlags {
		let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect();
		HostFlags {
			flags: owned(flags),
			resolved: owned(resolved),
		}
	}

	#[test]
	fn the_label_names_the_architecture_and_is_stable() {
		let label = Fingerprint::fixture().label();
		assert_eq!(label, Fingerprint::fixture().label());
		assert!(
			label.starts_with("x86_64-") && label.len() == "x86_64-".len() + 12,
			"{label}"
		);
	}

	#[test]
	fn every_input_moves_the_label() {
		let base = Fingerprint::fixture().label();
		let mut tuned = Fingerprint::fixture();
		tuned.tunables = Some(String::new());
		let valgrind = |edit: fn(&mut String, &mut String, &mut String)| {
			let mut fingerprint = Fingerprint::fixture();
			match &mut fingerprint.backend {
				Backend::Valgrind { version, dir, preload } => edit(version, dir, preload),
				#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
				Backend::SwoleSim => unreachable!("fixture uses Valgrind"),
			}
			fingerprint
		};
		let other = valgrind(|version, _, _| *version = "valgrind-3.28.0".to_owned());
		let relocated = valgrind(|_, dir, _| *dir = "/opt/libexec/valgrind".to_owned());
		let mut libc = Fingerprint::fixture();
		libc.libc = "glibc 2.44 (build-id ab02)".to_owned();
		let mut cpu = Fingerprint::fixture();
		cpu.cpu.push('\n');
		let preload = valgrind(|_, _, preload| *preload = "ba9876543210".to_owned());
		let mut simulated = Fingerprint::fixture();
		simulated.simulation = simulation().replace("--LL=8388608", "--LL=16777216");
		let mut launched = Fingerprint::fixture();
		launched.launch = "argv[0] as built";
		let mut pinned = Fingerprint::fixture();
		pinned.cpus = "every allowed CPU";
		let flags = |flags: &[&str]| Fingerprint::fixture().with_rustflags(&given(flags, &[]));
		let native = flags(&["-Ctarget-cpu=native"]);
		let other_flags = flags(&["-Ctarget-cpu=skylake"]);
		let split = flags(&["-C", "target-cpu=native"]);
		let spaced = flags(&["-Ctarget-cpu=native -Cdebuginfo=0"]);
		let unspaced = flags(&["-Ctarget-cpu=native", "-Cdebuginfo=0"]);
		// The same flags resolve differently on a host whose real CPU has other features, which
		// Valgrind's CPUID can hide.
		let resolved =
			|features: &[&str]| Fingerprint::fixture().with_rustflags(&given(&["-Ctarget-cpu=native"], features));
		let avx512 = resolved(&["target-cpu=icelake-server", "target_feature=\"avx512f\""]);
		let avx2 = resolved(&["target-cpu=icelake-server", "target_feature=\"avx2\""]);
		assert_ne!(avx512.label(), avx2.label());
		assert_ne!(avx512.label(), native.label());
		assert_eq!(
			avx512.label(),
			resolved(&["target-cpu=icelake-server", "target_feature=\"avx512f\""]).label()
		);
		assert!(avx512.describe().contains("resolved: \"target-cpu=icelake-server\" "));
		assert_ne!(spaced.label(), unspaced.label());
		for changed in [
			tuned,
			other,
			relocated,
			libc,
			cpu,
			preload,
			simulated,
			launched,
			pinned,
			native,
			other_flags,
			split,
			spaced,
			avx512,
		] {
			assert_ne!(changed.label(), base);
		}
	}

	#[test]
	fn native_describes_linux_inputs_on_linux_alone() {
		let native = Native {
			arch: "x86_64",
			model: "Intel(R) Core(TM) i9-14900K".to_owned(),
			cpus: 32,
			host: crate::perf::Host {
				paranoid: Some(2),
				perfmon: false,
				pmus: vec!["cpu".to_owned()],
				perf: Err("no PMU".to_owned()),
			},
			libc: None,
			tunables: Some("glibc.malloc.arena_max=1".to_owned()),
			governor: None,
			rustflags: HostFlags::default(),
		};
		let other = native.describe_on(false);
		assert!(other.ends_with("\nmodel: Intel(R) Core(TM) i9-14900K\n"), "{other}");
		for linux_only in ["GLIBC_TUNABLES", "perf_event_paranoid", "CAP_PERFMON", "PMUs", "perf:"] {
			assert!(!other.contains(linux_only), "{other}");
		}
		let linux = native.describe_on(true);
		assert!(linux.ends_with("model:\nIntel(R) Core(TM) i9-14900K"), "{linux}");
		for linux_only in [
			"GLIBC_TUNABLES: glibc.malloc.arena_max=1\n",
			"kernel.perf_event_paranoid: 2\n",
		] {
			assert!(linux.contains(linux_only), "{linux}");
		}
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn native_fingerprint_includes_loaded_libc() {
		let found = libc().unwrap().expect("expected mapped libc on Linux");
		assert!(found.contains("build-id ") || found == "static", "{found}");
		let mut a = Native::probe().unwrap();
		let mut b = Native::probe().unwrap();
		a.libc = Some("glibc 2.39 (build-id 000000000001)".to_owned());
		b.libc = Some("glibc 2.40 (build-id 000000000002)".to_owned());
		assert_ne!(a.label(), b.label());
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn native_fingerprint_includes_rustflags() {
		let host = Native::probe().unwrap();
		let flags = |flags: &[&str]| host.with_rustflags(&given(flags, &[]));
		let native = flags(&["-Ctarget-cpu=native"]);
		assert_ne!(native.label(), host.label());
		assert_ne!(native.label(), flags(&["-Ctarget-cpu=skylake"]).label());
		assert!(native.describe().contains("rustflags: \"-Ctarget-cpu=native\"\n"));
		assert_eq!(flags(&[]).label(), host.label());
	}

	#[test]
	fn names_each_feature_the_host_has_and_the_guest_hides() {
		// ADX and BMI2 in leaf 7's ebx, AVX in leaf 1's ecx, LZCNT in 0x80000001's ecx.
		let host = "00000001.0 00000000 00000000 10000000 00000000\n\
		            00000007.0 00000000 00080100 00000000 00000000\n\
		            80000001.0 00000000 00000000 00000020 00000000\n";
		// The guest keeps AVX and BMI2, hides ADX, and lacks the extended leaf altogether.
		let guest = "00000001.0 00000000 00000000 10000000 00000000\n\
		             00000007.0 00000000 00000100 00000000 00000000\n";
		assert_eq!(hidden_cpu_features(host, guest), ["adx", "lzcnt"]);
		assert_eq!(hidden_cpu_features(host, host), Vec::<&str>::new());
		// A feature only the guest reports is not hidden.
		assert_eq!(hidden_cpu_features(guest, host), Vec::<&str>::new());
	}

	#[test]
	fn a_fingerprint_names_hidden_features_from_the_cpu_it_probed() {
		// Not the live host's: on a host with features Valgrind hides, or off x86_64 where the live
		// CPUID has none to read, this still reads the fixture's.
		let mut fixture = Fingerprint::fixture();
		assert_eq!(fixture.hidden_cpu_features(), Vec::<&str>::new());
		fixture.host_cpu = "00000007.0 00000000 00080000 00000000 00000000\n".to_owned();
		assert_eq!(fixture.hidden_cpu_features(), ["adx"]);
	}

	#[test]
	fn validates_mapped_libc_and_rejects_missing_or_mixed_builds() {
		let a = validate_libc_record("glibc 2.43 (build-id aabbccdd0011)").unwrap();
		let b = validate_libc_record("glibc 2.44 (build-id 112233445566)").unwrap();
		assert_eq!(validate_libc_record("build-id deadbeef").unwrap(), "build-id deadbeef");
		assert_eq!(validate_libc_record("static").unwrap(), "static");
		assert!(validate_libc_record("malformed").is_err());
		assert!(validate_libc_record("glibc 2.44 (build-id nothex!)").is_err());
		assert!(validate_libc_record("build-id ").is_err());

		assert_eq!(
			require_single_libc([("x", Some(a.as_str())), ("y", Some(a.as_str()))], true).unwrap(),
			Some(a.clone())
		);
		assert_eq!(
			require_single_libc(std::iter::empty::<(&str, Option<&str>)>(), true).unwrap(),
			None
		);
		// Missing libc identity is rejected when verification is required (Linux).
		let missing = require_single_libc([("old", None), ("new", Some(a.as_str()))], true).unwrap_err();
		assert!(missing.contains("did not report its mapped libc identity"), "{missing}");
		// Missing libc identity is ignored off Linux.
		assert_eq!(require_single_libc([("mac", None)], false).unwrap(), None);
		// Mixed libc builds are rejected.
		let mixed = require_single_libc([("x", Some(a.as_str())), ("y", Some(b.as_str()))], true).unwrap_err();
		assert!(mixed.contains("different libc builds"), "{mixed}");

		let base = Native::probe().unwrap();
		assert_ne!(base.with_libc(Some(a)).label(), base.with_libc(Some(b)).label());
	}
}
