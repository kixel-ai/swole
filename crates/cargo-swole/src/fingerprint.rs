//! The environment a count is comparable within.
//!
//! SwoleSim presents a CPU derived from the host's, and code that picks a path by CPU feature,
//! such as glibc's string functions or Rust's runtime detection, counts differently on another.
//! So does another SwoleSim, or another policy for the CPUID it presents, and glibc's tunables,
//! which can mask features under the same CPU, and the libc every count loads, and the cache and
//! branch simulation and the cycle model its estimated cycles come from. So do the rustflags a benchmark was built with, whichever file or variable
//! on this host they came from, which can pick instructions (`-C target-cpu=native`), and the
//! CPU and target features `rustc` resolves them to from the real CPU. Each count
//! names the fingerprint of all of them, so counts from two environments never share a series.

use std::collections::BTreeMap;

/// The rustflags the host gave a build, and what `rustc` resolves them to on this host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostFlags {
	pub flags: Vec<String>,
	/// The CPU `-C target-cpu=native` names and the target features `rustc` enables for the
	/// flags, which `rustc` reads from the real CPU, where a count sees only what SwoleSim
	/// presents of it. Empty unless the flags set a `target-cpu` or `target-feature`.
	pub resolved: Vec<String>,
}

/// How SwoleSim launches each counted process, which places its stack and mappings and so moves
/// its counts. Change it whenever the launch changes, so counts from before and after never share
/// a series.
pub const LAUNCH: &str = "fixed guest mappings and stack, no vDSO, LD_BIND_NOW=1";

/// The CPUs each counted process may run on, as `available_parallelism` sees them, which a
/// benchmark can size its work by. Change it whenever that changes, as [`LAUNCH`].
pub const CPUS: &str = "one allowed CPU, cgroup membership empty";

/// The memory each counted process sees in `/proc/meminfo`, which a benchmark can size its work
/// by. Change it whenever that changes, as [`LAUNCH`].
pub const MEMORY: &str = "16 GiB total and available, no swap";

/// Default rustc remaps can move panic locations and the data that follows them. Hash the
/// scheme, which changes when those defaults do, independently of the host's actual paths.
const REMAPS: &str = "workspace and Cargo registry v1";

/// The inputs of a fingerprint, and its label.
#[derive(Clone)]
pub struct Fingerprint {
	pub arch: &'static str,
	/// The SwoleSim that counts, by name and version.
	backend: &'static str,
	/// How SwoleSim derives the CPUID it presents from the host's.
	policy: &'static str,
	/// The libc build mapped in the benchmark processes.
	pub libc: String,
	/// `GLIBC_TUNABLES` as the benchmarks inherit it, when set.
	pub tunables: Option<String>,
	/// What the CPU identifies as under SwoleSim, one line a leaf.
	pub cpu: String,
	/// What the CPU identifies as natively, read where this was probed, for the features SwoleSim
	/// hides. Not an input: no count depends on it.
	pub host_cpu: String,
	/// The simulated caches and branch predictor, and the cycles estimated from them.
	pub simulation: String,
	/// How swole launches a counted process, [`LAUNCH`] when probed.
	pub launch: &'static str,
	/// The CPUs a counted process may run on, [`CPUS`] when probed.
	pub cpus: &'static str,
	/// The memory a counted process sees, [`MEMORY`] when probed.
	pub memory: &'static str,
	/// The build's default path remaps, [`REMAPS`] when probed.
	remaps: &'static str,
	/// The rustflags the host gives the benchmarks' build, the environment's or Cargo's
	/// configuration's: known only once they are built, so empty when probed.
	pub rustflags: HostFlags,
}

impl Fingerprint {
	/// Probes this environment: the CPU SwoleSim presents, beside the host's, and swole's own
	/// libc, which [`Self::with_libc`] replaces with the benchmarks' once they report it.
	#[cfg(swole_sim)]
	pub fn probe() -> Result<Self, String> {
		let preferred = crate::sim_cpu()?;
		crate::perf::with_affinity(&[preferred], || {
			let libc = libc()?.ok_or("cannot identify the worker's libc")?;
			let libc = libc
				.split_once(" (build-id ")
				.and_then(|(_, id)| id.strip_suffix(')'))
				.map_or_else(|| libc.clone(), |id| format!("build-id {id}"));
			Ok(Self {
				arch: std::env::consts::ARCH,
				backend: crate::swolesim::BACKEND,
				policy: crate::swolesim::POLICY,
				libc,
				tunables: std::env::var("GLIBC_TUNABLES").ok(),
				cpu: crate::swolesim::cpu()?,
				host_cpu: cpu(),
				simulation: format!("{}; {}", crate::swolesim::EVENTS, ::swolesim::sim::CYCLES),
				launch: LAUNCH,
				cpus: CPUS,
				memory: MEMORY,
				remaps: REMAPS,
				rustflags: HostFlags::default(),
			})
		})
	}

	#[cfg(not(swole_sim))]
	pub fn probe() -> Result<Self, String> {
		Err(crate::SIM_HOST.to_owned())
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
		format!(
			"arch: {}\nbackend: {}\nguest CPU policy: {}\nlibc: {}\nGLIBC_TUNABLES: {}\nsimulation: {}\nlaunch: {}\ncpus: {}\nmemory: {}\nremaps: {}\n{}cpu:\n{}",
			self.arch,
			self.backend,
			self.policy,
			self.libc,
			self.tunables.as_deref().unwrap_or("(unset)"),
			self.simulation,
			self.launch,
			self.cpus,
			self.memory,
			self.remaps,
			rustflags_line(&self.rustflags),
			self.cpu
		)
	}

	/// The fingerprint as a measure names it: the architecture and a hash of every input.
	pub fn label(&self) -> String {
		let mut hash = Fnv::default();
		hash.write(self.arch);
		hash.write(self.backend);
		hash.write(self.policy);
		hash.write(&self.libc);
		match &self.tunables {
			Some(tunables) => hash.write(&format!("GLIBC_TUNABLES={tunables}")),
			None => hash.write("GLIBC_TUNABLES unset"),
		}
		hash.write(&self.cpu);
		hash.write(&self.simulation);
		hash.write(self.launch);
		hash.write(self.cpus);
		hash.write(self.memory);
		hash.write(self.remaps);
		// Only when set, so the label of a build with none is the host's alone.
		if !self.rustflags.flags.is_empty() {
			hash.write(&rustflags_line(&self.rustflags));
		}
		format!("{}-{:012x}", self.arch, hash.0 >> 16)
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
	crate::mapped_libc::read()
		.map(Some)
		.map_err(|why| format!("cannot identify mapped libc: {why}"))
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
	use crate::lifecycle::Capture as _;
	let out = std::process::Command::new("sysctl")
		.args(["-n", "machdep.cpu.brand_string"])
		.capture()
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
	Err("swole names CPUs on Linux, macOS, and x86_64 Windows alone".to_owned())
}

/// The CPU's identification, every CPUID leaf and its first 16 subleaves, one line each,
/// with the fields that name the core it ran on masked, since those change from one run to
/// the next on a host that passes them through.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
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

/// The CPU as Linux describes it to a program: the capabilities in the auxiliary vector, which are
/// what an aarch64 program picks its paths by.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub fn cpu() -> String {
	// SAFETY: getauxval reads this process's own auxiliary vector.
	let [hwcap, hwcap2] = [libc::AT_HWCAP, libc::AT_HWCAP2].map(|entry| unsafe { libc::getauxval(entry) });
	format!("hwcap: {hwcap:016x}\nhwcap2: {hwcap2:016x}\n")
}

/// The x86_64 features a benchmark commonly picks a path by, and every one SwoleSim hides, each as
/// `is_x86_feature_detected!` names it (or Linux's `/proc/cpuinfo` where Rust detects none), with
/// the CPUID leaf, subleaf, register (0 to 3 for eax to edx), and bit reporting it.
pub(crate) const FEATURES: &[(&str, u32, u32, usize, u32)] = &[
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
	("avx512pf", 7, 0, 1, 26),
	("avx512er", 7, 0, 1, 27),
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
	("avx512_4vnniw", 7, 0, 3, 2),
	("avx512_4fmaps", 7, 0, 3, 3),
	("avx512vp2intersect", 7, 0, 3, 8),
	("amx-bf16", 7, 0, 3, 22),
	("avx512fp16", 7, 0, 3, 23),
	("amx-tile", 7, 0, 3, 24),
	("amx-int8", 7, 0, 3, 25),
	("avxvnni", 7, 1, 0, 4),
	("avx512bf16", 7, 1, 0, 5),
	("amx-fp16", 7, 1, 0, 21),
	("sha512", 7, 1, 0, 0),
	("amx-complex", 7, 1, 3, 8),
	("avx10.1", 7, 1, 3, 19),
	("apxf", 7, 1, 3, 21),
	("lzcnt", 0x8000_0001, 0, 2, 5),
];

/// The aarch64 features a benchmark commonly picks a path by, each as Linux's `/proc/cpuinfo` names
/// it, with the [`cpu`] line and bit reporting it. Omit the baseline `fp` and `asimd`,
/// and `evtstrm` and `cpuid`, which report no instruction.
pub(crate) const HWCAPS: &[(&str, &str, u32)] = &[
	("aes", "hwcap", 3),
	("pmull", "hwcap", 4),
	("sha1", "hwcap", 5),
	("sha2", "hwcap", 6),
	("crc32", "hwcap", 7),
	("atomics", "hwcap", 8),
	("fphp", "hwcap", 9),
	("asimdhp", "hwcap", 10),
	("asimdrdm", "hwcap", 12),
	("jscvt", "hwcap", 13),
	("fcma", "hwcap", 14),
	("lrcpc", "hwcap", 15),
	("dcpop", "hwcap", 16),
	("sha3", "hwcap", 17),
	("sm3", "hwcap", 18),
	("sm4", "hwcap", 19),
	("asimddp", "hwcap", 20),
	("sha512", "hwcap", 21),
	("sve", "hwcap", 22),
	("asimdfhm", "hwcap", 23),
	("dit", "hwcap", 24),
	("uscat", "hwcap", 25),
	("ilrcpc", "hwcap", 26),
	("flagm", "hwcap", 27),
	("ssbs", "hwcap", 28),
	("sb", "hwcap", 29),
	("paca", "hwcap", 30),
	("pacg", "hwcap", 31),
	("dcpodp", "hwcap2", 0),
	("sve2", "hwcap2", 1),
	("sveaes", "hwcap2", 2),
	("svepmull", "hwcap2", 3),
	("svebitperm", "hwcap2", 4),
	("svesha3", "hwcap2", 5),
	("svesm4", "hwcap2", 6),
	("flagm2", "hwcap2", 7),
	("frint", "hwcap2", 8),
	("svei8mm", "hwcap2", 9),
	("svef32mm", "hwcap2", 10),
	("svef64mm", "hwcap2", 11),
	("svebf16", "hwcap2", 12),
	("i8mm", "hwcap2", 13),
	("bf16", "hwcap2", 14),
	("dgh", "hwcap2", 15),
	("rng", "hwcap2", 16),
	("bti", "hwcap2", 17),
	("mte", "hwcap2", 18),
	("ecv", "hwcap2", 19),
	("afp", "hwcap2", 20),
	("rpres", "hwcap2", 21),
	("mte3", "hwcap2", 22),
	("sme", "hwcap2", 23),
	("sve2p1", "hwcap2", 36),
	("sme2", "hwcap2", 37),
	("mops", "hwcap2", 43),
];

/// The features of [`FEATURES`] and [`HWCAPS`] the CPU [`cpu`] described as `host` has and the one it described
/// as `guest` lacks, such as the host's beside SwoleSim's, which presents fewer: code that picks a
/// path by them takes another under `sim`. A leaf a description lacks reports no feature. These are
/// CPUID's bits alone: unlike `is_x86_feature_detected!`, they ignore whether the OS enabled AVX's
/// state, which only a host whose OS disables it, and so whose native code never takes the path
/// either, would differ by.
pub fn hidden_cpu_features(host: &str, guest: &str) -> Vec<&'static str> {
	let leaves = (cpuid(host), cpuid(guest));
	let x86 = FEATURES.iter().filter_map(|(name, leaf, sub, reg, bit)| {
		let has = |leaves: &BTreeMap<(u32, u32), [u32; 4]>| {
			leaves
				.get(&(*leaf, *sub))
				.is_some_and(|regs| regs[*reg] >> bit & 1 == 1)
		};
		(has(&leaves.0) && !has(&leaves.1)).then_some(*name)
	});
	let arm = HWCAPS.iter().filter_map(|(name, line, bit)| {
		let has = |text: &str| {
			text.lines()
				.filter_map(|found| found.split_once(": "))
				.find(|(key, _)| key == line)
				.and_then(|(_, hex)| u64::from_str_radix(hex, 16).ok())
				.is_some_and(|caps| caps >> bit & 1 == 1)
		};
		(has(host) && !has(guest)).then_some(*name)
	});
	x86.chain(arm).collect()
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

#[cfg(test)]
impl Fingerprint {
	pub fn fixture() -> Self {
		Fingerprint {
			arch: "x86_64",
			backend: "SwoleSim v1",
			policy: "host CPUID v1",
			libc: "glibc 2.44 (build-id ab01)".to_owned(),
			tunables: None,
			cpu: "00000000.0 0000000d 756e6547 6c65746e 49656e69\n".to_owned(),
			host_cpu: "00000000.0 0000000d 756e6547 6c65746e 49656e69\n".to_owned(),
			simulation: "caches and branches; cycles".to_owned(),
			launch: LAUNCH,
			cpus: CPUS,
			memory: MEMORY,
			remaps: REMAPS,
			rustflags: HostFlags::default(),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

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
	#[cfg(swole_sim)]
	fn changed_counts_start_a_new_series() {
		// Each changed what some guest counts.
		for backend in ["SwoleSim v4", "SwoleSim v6"] {
			let mut previous = Fingerprint::fixture();
			previous.backend = backend;
			let mut current = previous.clone();
			current.backend = crate::swolesim::BACKEND;
			assert_ne!(current.label(), previous.label());
		}
	}

	#[test]
	fn cycle_model_change_starts_a_new_series() {
		let mut old = Fingerprint::fixture();
		old.simulation =
			"caches and branches; Ir + 10 (I1mr + D1mr + D1mw) + 100 (ILmr + DLmr + DLmw) + 20 (Bcm + Bim)".to_owned();
		let mut current = Fingerprint::fixture();
		current.simulation = format!("caches and branches; {}", ::swolesim::sim::CYCLES);
		assert_ne!(old.simulation, current.simulation);
		assert_ne!(old.label(), current.label());
	}

	#[test]
	fn every_input_moves_the_label() {
		let base = Fingerprint::fixture().label();
		let mut tuned = Fingerprint::fixture();
		tuned.tunables = Some(String::new());
		let mut other = Fingerprint::fixture();
		other.backend = "SwoleSim v2";
		let mut policy = Fingerprint::fixture();
		policy.policy = "host CPUID v2";
		let mut libc = Fingerprint::fixture();
		libc.libc = "glibc 2.44 (build-id ab02)".to_owned();
		let mut cpu = Fingerprint::fixture();
		cpu.cpu.push('\n');
		let mut simulated = Fingerprint::fixture();
		simulated.simulation = "caches, branches and prefetches; cycles".to_owned();
		let mut launched = Fingerprint::fixture();
		launched.launch = "argv[0] as built";
		let mut pinned = Fingerprint::fixture();
		pinned.cpus = "every allowed CPU";
		let mut sized = Fingerprint::fixture();
		sized.memory = "8 GiB total and available, no swap";
		let mut remapped = Fingerprint::fixture();
		remapped.remaps = "workspace only";
		let flags = |flags: &[&str]| Fingerprint::fixture().with_rustflags(&given(flags, &[]));
		let native = flags(&["-Ctarget-cpu=native"]);
		let other_flags = flags(&["-Ctarget-cpu=skylake"]);
		let split = flags(&["-C", "target-cpu=native"]);
		let spaced = flags(&["-Ctarget-cpu=native -Cdebuginfo=0"]);
		let unspaced = flags(&["-Ctarget-cpu=native", "-Cdebuginfo=0"]);
		// The same flags resolve differently on a host whose real CPU has other features, which
		// SwoleSim's CPUID can hide.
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
			policy,
			libc,
			cpu,
			simulated,
			launched,
			pinned,
			sized,
			remapped,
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
	fn names_each_hwcap_the_host_has_and_the_guest_hides() {
		// FP, Advanced SIMD, AES and LSE atomics, then SVE2 and the random source.
		let host = "hwcap: 000000000000010b\nhwcap2: 0000000000010002\n";
		let guest = "hwcap: 0000000000000003\nhwcap2: 0000000000000000\nctr_el0: 0000000000040004\n";
		assert_eq!(hidden_cpu_features(host, guest), ["aes", "atomics", "sve2", "rng"]);
		assert_eq!(hidden_cpu_features(host, host), Vec::<&str>::new());
		assert_eq!(hidden_cpu_features(guest, host), Vec::<&str>::new());
		// A feature SwoleSim hides and nothing names would leave a fallback path unexplained.
		for (line, bits) in [("hwcap", 0..32), ("hwcap2", 0..24)] {
			for bit in bits.filter(|bit| line == "hwcap2" || ![0, 1, 2, 11].contains(bit)) {
				assert!(
					HWCAPS.iter().any(|&(_, l, b)| (l, b) == (line, bit)),
					"{line} bit {bit} is hidden but unnamed"
				);
			}
		}
	}

	/// The guest's capabilities are the host's that SwoleSim supports, so they and the policy they
	/// follow name the series.
	#[test]
	#[cfg(all(swole_sim, target_arch = "aarch64"))]
	fn the_fingerprint_pins_the_guest_hwcaps() {
		let probed = Fingerprint::probe().unwrap();
		// SAFETY: getauxval only reads this process's own vector.
		let guest = unsafe { libc::getauxval(libc::AT_HWCAP) } & 0x32_11fb;
		assert!(
			probed
				.cpu
				.starts_with(&format!("hwcap: {guest:016x}\nhwcap2: 0000000000000000\n"))
		);
		let hidden = probed.hidden_cpu_features();
		for feature in [
			"aes", "pmull", "sha1", "sha2", "atomics", "crc32", "asimddp", "asimdrdm", "sha3", "sha512",
		] {
			assert!(!hidden.contains(&feature), "{feature} in {hidden:?}");
		}
		let text = probed.describe();
		for input in [&probed.cpu, crate::swolesim::BACKEND, crate::swolesim::POLICY] {
			assert!(text.contains(input.trim_end()), "{input} in {text}");
		}
		assert!(probed.label().starts_with("aarch64-"));
		// What the host has and the guest does not moves nothing.
		let mut other = probed.clone();
		other.host_cpu = "hwcap: ffffffffffffffff\nhwcap2: ffffffffffffffff\n".to_owned();
		assert_eq!(other.label(), probed.label());
		// Another guest's, such as a host without AES shows, starts a series of its own.
		for (hwcap, hwcap2) in [3, 7, 8, 12, 17, 20, 21]
			.map(|bit| (guest ^ (1u64 << bit), 0))
			.into_iter()
			.chain([(guest, 1)])
		{
			let mut moved = probed.clone();
			moved.cpu = probed.cpu.replace(
				&format!("hwcap: {guest:016x}\nhwcap2: {:016x}\n", 0),
				&format!("hwcap: {hwcap:016x}\nhwcap2: {hwcap2:016x}\n"),
			);
			assert_ne!(moved.label(), probed.label());
		}
	}

	#[test]
	fn a_fingerprint_names_hidden_features_from_the_cpu_it_probed() {
		// Not the live host's: on a host with features SwoleSim hides, or off x86_64 where the live
		// CPUID has none to read, this still reads the fixture's.
		let mut fixture = Fingerprint::fixture();
		assert_eq!(fixture.hidden_cpu_features(), Vec::<&str>::new());
		fixture.host_cpu = "00000007.0 00000000 00080000 00000000 00000000\n".to_owned();
		assert_eq!(fixture.hidden_cpu_features(), ["adx"]);
	}
}

#[cfg(test)]
mod test;
