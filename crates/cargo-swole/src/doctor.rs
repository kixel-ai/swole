//! `swole doctor`: every optional capability this host gives swole, what each missing one would
//! unlock, and how to grant it, read with the probes the runs themselves trust and changing
//! nothing; and the checks a run reports beside its measures when it runs degraded.

use std::fmt::Write;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::perf;

pub const USAGE: &str = "\
usage: swole doctor [--json]

Reports every optional capability this host gives swole, read with the probes the runs use and
changing nothing: perf counters, inspect --native's sampling, the CPU features SwoleSim
hides, the stack limit, an executable /tmp, and swole test's sandbox and io_uring. Each check is
available, denied (a permission or setting grants it), unsupported (the hardware or kernel lacks
it), or indeterminate (a probe it needs could not run). Each unavailable check says what it
would unlock and the commands that grant it. Exits 0 whatever is missing, and fails only when
a probe itself errs.

options:
  --json  print the checks as JSON, as a run's --report holds them under `capabilities`";

/// The version of the JSON [`document`] writes, raised on any change a reader must handle.
pub const SCHEMA_VERSION: u32 = 4;

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
	Available,
	/// A permission or setting the host can grant.
	Denied,
	/// The hardware or kernel lacks it.
	Unsupported,
	/// A probe it needs could not run, as one another refusal blocks.
	Indeterminate,
}

impl State {
	pub fn name(self) -> &'static str {
		match self {
			Self::Available => "available",
			Self::Denied => "denied",
			Self::Unsupported => "unsupported",
			Self::Indeterminate => "indeterminate",
		}
	}
}

/// One capability, and what this host gives of it.
#[derive(Clone, Debug)]
pub struct Check {
	pub name: &'static str,
	/// The commands it changes.
	pub affects: &'static [&'static str],
	pub state: State,
	/// What its probe found, in the probe's words.
	pub detail: String,
	/// What it gives swole where available.
	pub unlocks: &'static str,
	/// Commands that grant it, where any does.
	pub fix: Vec<String>,
}

impl Check {
	fn new(name: &'static str, affects: &'static [&'static str], unlocks: &'static str) -> Self {
		Self {
			name,
			affects,
			state: State::Available,
			detail: String::new(),
			unlocks,
			fix: Vec::new(),
		}
	}

	fn found(mut self, state: State, detail: impl Into<String>) -> Self {
		self.state = state;
		self.detail = detail.into();
		self
	}

	fn fix(mut self, fix: impl IntoIterator<Item = String>) -> Self {
		self.fix.extend(fix);
		self
	}

	fn json(&self) -> Value {
		json!({
			"name": self.name,
			"state": self.state.name(),
			"affects": self.affects,
			"detail": self.detail,
			"unlocks": self.unlocks,
			"fix": self.fix,
		})
	}
}

/// The executable the checks probed, whose privileges they are.
#[derive(Clone, Debug)]
pub struct Executable {
	pub path: PathBuf,
	/// Whether it holds `CAP_PERFMON` or `CAP_SYS_ADMIN`.
	pub perfmon: bool,
	/// The executable to grant `CAP_PERFMON`: this one, or for `cargo-swole` the `swole` beside it.
	grant: PathBuf,
	/// Why the executable to run differs from this one, when it does.
	note: Option<String>,
}

impl Executable {
	/// This process's executable, holding `perfmon` or not.
	pub fn current(perfmon: bool) -> Result<Self, String> {
		let path = std::env::current_exe().map_err(|e| format!("cannot locate swole itself: {e}"))?;
		// `cargo swole` runs `cargo-swole`, which never holds the capability, since swole runs its
		// helpers through it, so grant and run the `swole` beside it.
		let cargo = path.file_name().is_some_and(|name| name == "cargo-swole");
		let grant = if cargo {
			path.with_file_name("swole")
		} else {
			path.clone()
		};
		#[cfg(target_os = "linux")]
		let note = (cargo && !perfmon && perf::capable(&grant)).then(|| {
			format!(
				"{} holds file capabilities that {} lacks: run `swole`, not `cargo swole`",
				grant.display(),
				path.display()
			)
		});
		#[cfg(not(target_os = "linux"))]
		let note = None;
		Ok(Self {
			path,
			perfmon,
			grant,
			note,
		})
	}

	/// The commands that grant it `CAP_PERFMON`: `setcap`, or on a read-only Nix store, a NixOS wrapper.
	fn grant(&self) -> Vec<String> {
		if self.grant.starts_with("/nix/store") {
			vec![
				"NixOS: security.wrappers.swole = { source = \"${swole}/bin/swole\"; capabilities = \"cap_perfmon+ep\"; \
				 owner = \"root\"; group = \"root\"; }; then run /run/wrappers/bin/swole"
					.to_owned(),
			]
		} else if self.grant == self.path {
			vec![format!("sudo setcap cap_perfmon=ep {}", self.grant.display())]
		} else {
			vec![format!(
				"sudo setcap cap_perfmon=ep {}, then run `swole`, not `cargo swole`",
				self.grant.display()
			)]
		}
	}

	fn json(&self) -> Value {
		let mut value = json!({ "path": self.path, "cap_perfmon": self.perfmon });
		if let Some(note) = &self.note {
			value["note"] = note.clone().into();
		}
		value
	}
}

/// Runs `swole doctor`.
pub fn doctor(args: &[String]) -> Result<(), String> {
	let json = match args {
		[] => false,
		[flag] if flag == "--json" => true,
		_ => return Err(USAGE.to_owned()),
	};
	let bench = perf::Host::probe()?;
	let exe = Executable::current(bench.perfmon)?;
	let mut checks = vec![bench_counters(&bench, &exe, perf::COUNTS)];
	checks.push(sampling(&bench, &exe, crate::inspect::native::probe()));
	checks.push(sim_cpu_features());
	checks.push(stack());
	checks.push(tmp());
	checks.extend(test()?);
	if json {
		crate::print_json(&document(Some(&exe), &checks))?;
	} else {
		crate::write_stdout(&text(&exe, &checks))?;
	}
	Ok(())
}

/// The checks of a `sim` run, from what its counter probed.
pub fn counted(counter: &crate::Counter) -> Vec<Check> {
	vec![hidden(&counter.hidden_cpu_features())]
}

/// The checks of a `bench` run, from what it probed: its counters.
pub fn timed(host: &perf::Host) -> Result<Vec<Check>, String> {
	let exe = Executable::current(host.perfmon)?;
	Ok(vec![bench_counters(host, &exe, perf::COUNTS)])
}

/// The `hint:` line a run prints when the host could grant any of `checks` it lacks, naming each:
/// one only the hardware or a missing tool lacks, the run's own stderr already says, and no host
/// setting changes.
pub fn hint(checks: &[Check]) -> Option<String> {
	let degraded: Vec<String> = checks
		.iter()
		.filter(|check| matches!(check.state, State::Denied | State::Indeterminate))
		.map(|check| format!("{} {}", check.name, check.state.name()))
		.collect();
	(!degraded.is_empty()).then(|| {
		format!(
			"hint: this host limits the run ({}): `swole doctor` says what each unlocks and how to grant it",
			degraded.join(", ")
		)
	})
}

/// Prints [`hint`]'s line on stderr, if any, once a process, though a run may probe again.
pub fn warn(checks: &[Check]) {
	static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
	if let Some(hint) = hint(checks)
		&& !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed)
	{
		eprintln!("{hint}");
	}
}

/// The checks as JSON: what `swole doctor --json` prints, with the executable it probed, and a
/// run's `--report` holds under `capabilities`.
pub fn document(exe: Option<&Executable>, checks: &[Check]) -> Value {
	let degraded: Vec<&str> = checks
		.iter()
		.filter(|check| check.state != State::Available)
		.map(|check| check.name)
		.collect();
	let mut document = json!({
		"schema_version": SCHEMA_VERSION,
		"degraded": degraded,
		"checks": checks.iter().map(Check::json).collect::<Vec<_>>(),
	});
	if let Some(exe) = exe {
		document["executable"] = exe.json();
	}
	document
}

/// The checks as `swole doctor` prints them: a line each, and under each that is not available,
/// what it unlocks and how to grant it.
fn text(exe: &Executable, checks: &[Check]) -> String {
	let mut out = String::new();
	if LINUX {
		let perfmon = if exe.perfmon { "yes" } else { "no" };
		writeln!(out, "executable: {} (CAP_PERFMON: {perfmon})", exe.path.display())
	} else {
		writeln!(out, "executable: {}", exe.path.display())
	}
	.expect("a String takes every write");
	if let Some(note) = &exe.note {
		writeln!(out, "note: {note}").expect("a String takes every write");
	}
	for check in checks {
		writeln!(
			out,
			"{:<13} {} ({}): {}",
			check.state.name(),
			check.name,
			check.affects.join(", "),
			check.detail
		)
		.expect("a String takes every write");
		if check.state == State::Available {
			continue;
		}
		writeln!(out, "  unlocks: {}", check.unlocks).expect("a String takes every write");
		for fix in &check.fix {
			writeln!(out, "  fix: {fix}").expect("a String takes every write");
		}
	}
	let degraded = checks.iter().filter(|check| check.state != State::Available).count();
	writeln!(out, "{degraded} of {} checks not available", checks.len()).expect("a String takes every write");
	out
}

/// `kernel.perf_event_paranoid` lowered to `level`.
fn paranoid(level: i32) -> String {
	format!("sudo sysctl kernel.perf_event_paranoid={level}")
}

/// Whether `host` grants what `level` of `kernel.perf_event_paranoid` or `CAP_PERFMON` does.
fn grants(host: &perf::Host, level: i32) -> bool {
	host.perfmon || host.paranoid.is_some_and(|paranoid| paranoid <= level)
}

/// What grants a capability that needs `level` of `kernel.perf_event_paranoid`, unless `host`
/// already does: the executable's `CAP_PERFMON`, or the setting lowered.
fn privilege(host: &perf::Host, exe: &Executable, level: i32) -> Vec<String> {
	if grants(host, level) {
		return Vec::new();
	}
	[exe.grant(), vec![paranoid(level)]].concat()
}

/// `bench`'s counters of user space, which need `kernel.perf_event_paranoid` at most 2 on a target
/// that `counts` them at all.
fn bench_counters(host: &perf::Host, exe: &Executable, counts: bool) -> Check {
	let check = Check::new(
		"bench_counters",
		&["bench"],
		"bench's hardware counters beside its times",
	);
	let why = match &host.perf {
		Ok(perf) => {
			let found = format!("PMU {} on CPUs {}", perf.pmu.name, perf::list(&perf.pmu.cpus));
			return check.found(State::Available, found);
		}
		Err(why) => format!("no perf counters, since {why}"),
	};
	// Above 2 the kernel refuses every counter; otherwise the target, the PMU, or the kernel lacks
	// them, which no privilege grants.
	if counts && host.paranoid.is_some_and(|paranoid| paranoid > 2) && !host.perfmon {
		check.found(State::Denied, why).fix(privilege(host, exe, 2))
	} else {
		check.found(State::Unsupported, why)
	}
}

/// `swole inspect --native`'s `cycles:pp` sampling, from its own probe's `found` sampler or why
/// it refused: it samples whole CPUs, so a denial needs setting 0, and no counter `bench` reads.
fn sampling(host: &perf::Host, exe: &Executable, found: Result<perf::Sampler, perf::Unsampled>) -> Check {
	let check = Check::new(
		"sampling",
		&["inspect --native"],
		"inspect --native's source lines and instructions, from cycles:pp samples",
	);
	match found {
		Ok(sampler) => check.found(
			State::Available,
			format!("{} by {}", perf::Sampling::NAME, sampler.name()),
		),
		Err(denied @ perf::Unsampled::Denied(_)) if !grants(host, 0) => {
			check.found(State::Denied, denied.why()).fix(privilege(host, exe, 0))
		}
		Err(perf::Unsampled::Mlock(err)) => check
			.found(
				State::Denied,
				format!(
					"sampling {} could not lock its ring buffers ({err})",
					perf::Sampling::NAME
				),
			)
			.fix(["sudo sysctl kernel.perf_event_mlock_kb=1024".to_owned()]),
		// No setting left to lower, so whatever refused it, such as a container's seccomp or an LSM,
		// is the host's to say.
		Err(perf::Unsampled::Denied(err)) => check.found(
			State::Indeterminate,
			format!(
				"the host already grants sampling {}, yet the kernel refused it ({err}), as a seccomp or LSM policy would",
				perf::Sampling::NAME
			),
		),
		Err(perf::Unsampled::Unsupported(why)) => check.found(State::Unsupported, why),
	}
}

/// The effective group, which io_uring's group gate compares.
#[cfg(target_os = "linux")]
fn gid() -> u32 {
	// SAFETY: getegid only reads the process's credentials.
	unsafe { libc::getegid() }
}

/// Whether this host is Linux, whose executables hold file capabilities.
const LINUX: bool = cfg!(target_os = "linux");

/// The host's CPU features SwoleSim's guest CPUID hides, where SwoleSim runs.
fn sim_cpu_features() -> Check {
	#[cfg(swole_sim)]
	{
		let cpus = match crate::cores::performance() {
			Ok(cpus) => cpus,
			Err(err) => {
				return Check::new(FEATURES, &["sim", "inspect"], FEATURES_UNLOCK).found(State::Indeterminate, err);
			}
		};
		let (simulated, guest) = match crate::perf::with_affinity(&cpus, || {
			let guest = crate::swolesim::cpu()?;
			let host = crate::fingerprint::cpu();
			Ok((crate::fingerprint::hidden_cpu_features(&host, &guest), guest))
		}) {
			Ok(found) => found,
			Err(err) => {
				return Check::new(FEATURES, &["sim", "inspect"], FEATURES_UNLOCK).found(State::Indeterminate, err);
			}
		};
		let mut check = hidden(&simulated);
		check.detail += &simulator(&guest);
		check
	}
	#[cfg(not(swole_sim))]
	Check::new(FEATURES, &["sim", "inspect"], FEATURES_UNLOCK).found(State::Unsupported, crate::SIM_HOST)
}

/// What the fingerprint pins of the simulator: its backend and its policy for the guest's CPU, and
/// on aarch64, whose `cpu` is a few lines and not a CPUID table, the capabilities the guest reads.
#[cfg(swole_sim)]
fn simulator(cpu: &str) -> String {
	let mut text = format!(" ({}, {}", crate::swolesim::BACKEND, crate::swolesim::POLICY);
	for (key, hex) in cpu.lines().filter_map(|line| line.split_once(": ")) {
		if let ("hwcap" | "hwcap2", Ok(caps)) = (key, u64::from_str_radix(hex, 16)) {
			write!(text, ", AT_{} {caps:#x}", key.to_uppercase()).expect("a String takes every write");
		}
	}
	text + ")"
}

const FEATURES: &str = "sim_cpu_features";
const FEATURES_UNLOCK: &str =
	"sim counts the paths code picks by this host's ISA features, and lists the benchmarks gated on them";

/// The host's CPU features the CPU SwoleSim presents lacks: unsupported when it cannot translate
/// one, and available when it hides only the random sources, as it does on every host so counts
/// repeat.
fn hidden(features: &[&str]) -> Check {
	let check = Check::new(FEATURES, &["sim", "inspect"], FEATURES_UNLOCK);
	let (random, isa): (Vec<&str>, Vec<&str>) = features
		.iter()
		.partition(|feature| matches!(**feature, "rdrand" | "rdseed" | "rng"));
	let random = random.join(", ");
	if isa.is_empty() {
		let mut detail = "SwoleSim's CPU shows every ISA feature this host has".to_owned();
		if !random.is_empty() {
			detail += &format!(", and hides {random} by design, so counts repeat");
		}
		return check.found(State::Available, detail);
	}
	let mut detail = format!(
		"SwoleSim hides {}, so sim counts code's fallback paths and lists no benchmark gated on them",
		isa.join(", ")
	);
	if !random.is_empty() {
		detail += &format!("; it also hides {random} by design, so counts repeat");
	}
	// SwoleSim's CPU, which no host setting changes.
	check.found(State::Unsupported, detail)
}

/// Whether `exec` has room for a padded `bench` launch.
fn stack() -> Check {
	let check = Check::new(
		"stack_limit",
		&["bench"],
		"a padded job's launch, which bench pads so its addresses repeat",
	);
	#[cfg(target_os = "linux")]
	{
		let launch = crate::bench::LAUNCH;
		match std::fs::read_to_string("/proc/self/limits")
			.map_err(|e| format!("cannot read /proc/self/limits: {e}"))
			.and_then(|limits| crate::fits(&limits, launch))
		{
			Ok(()) => check.found(State::Available, "the stack limit holds a padded launch"),
			Err(why) => check
				.found(State::Denied, why)
				.fix([format!("ulimit -s {}", 4 * launch / 1024)]),
		}
	}
	#[cfg(target_os = "macos")]
	{
		// SAFETY: sysconf takes only the selector for the argument and environment size limit.
		let limit = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
		arg_max(check, limit)
	}
	#[cfg(not(unix))]
	check.found(State::Unsupported, "swole pads launches on Unix alone")
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn arg_max(check: Check, limit: libc::c_long) -> Check {
	let Ok(bytes) = usize::try_from(limit) else {
		return check.found(State::Indeterminate, "sysconf could not determine ARG_MAX");
	};
	let launch = crate::bench::LAUNCH;
	if bytes >= launch {
		check.found(
			State::Available,
			format!("ARG_MAX of {bytes} bytes holds a padded launch"),
		)
	} else {
		check.found(
			State::Denied,
			format!("ARG_MAX of {bytes} bytes is below the {launch} bytes a padded launch takes"),
		)
	}
}

/// Whether `/tmp` lets `sim` launch each benchmark from it.
fn tmp() -> Check {
	let check = Check::new(
		"tmp_exec",
		&["sim"],
		"sim launches each benchmark from /tmp, so its path is as long on every checkout",
	);
	#[cfg(target_os = "linux")]
	match crate::noexec() {
		Ok(()) => check.found(State::Available, "/tmp lets swole execute"),
		Err(why) => check
			.found(State::Denied, why)
			.fix(["sudo mount -o remount,exec /tmp".to_owned()]),
	}
	#[cfg(not(target_os = "linux"))]
	check.found(State::Unsupported, "sim needs Linux")
}

/// Whether `swole test` can sandbox each batch, and set up an io_uring inside it.
#[cfg(target_os = "linux")]
fn test() -> Result<[Check; 2], String> {
	use crate::test::sandbox::Step;
	let sandbox = Check::new(
		"test_sandbox",
		&["test"],
		"swole test isolates each batch's network, filesystem, and environment, so a test cannot reach the host",
	);
	let uring = Check::new(
		"test_io_uring",
		&["test"],
		"a sandboxed test that sets up an io_uring runs it, rather than passing vacuously without one",
	);
	let opt_out = "or run swole test --no-sandbox, which runs tests unisolated".to_owned();
	// Batches run through the helper, whose own confinement decides what they may do.
	let helper = perf::helper()?;
	let sandbox = match crate::test::sandbox::probe(&helper)? {
		Ok(()) => sandbox.found(
			State::Available,
			"user namespaces, read-only mounts, and Landlock ABI 2",
		),
		Err((Step::Namespaces, why)) => sandbox
			.found(
				State::Denied,
				format!("{} cannot set up the test namespaces: {why}", helper.display()),
			)
			.fix(userns(&helper))
			.fix([opt_out.clone()]),
		Err((Step::Mounts, why)) => sandbox
			.found(
				State::Unsupported,
				format!("cannot make the test filesystem read-only outside TMPDIR: {why}"),
			)
			.fix([opt_out.clone()]),
		Err((Step::Landlock, why)) => sandbox
			.found(
				State::Unsupported,
				format!("cannot restrict the test filesystem with Landlock ABI 2: {why}"),
			)
			.fix([opt_out.clone()]),
	};
	let uring = match crate::test::cache::io_uring() {
		Ok(true) => uring.found(State::Available, "a sandboxed test may set up an io_uring"),
		// The setting explains a refusal only where it refuses; a seccomp filter or a kernel
		// without io_uring is nothing a host setting grants.
		Ok(false) if uring_disabled() => uring
			.found(
				State::Denied,
				"kernel.io_uring_disabled refuses a sandboxed test an io_uring",
			)
			.fix(["sudo sysctl kernel.io_uring_disabled=0".to_owned()]),
		Ok(false) => uring.found(
			State::Unsupported,
			"io_uring_setup fails in a user namespace, as under a seccomp filter or a kernel without io_uring",
		),
		// This executable probes io_uring in a user namespace of its own, which its confinement may
		// refuse though the batch helper's allows one, as when only `cargo-swole` holds a profile.
		Err(why) => uring
			.found(State::Indeterminate, why)
			.fix(userns(&helper))
			.fix([opt_out]),
	};
	Ok([sandbox, uring])
}

#[cfg(not(target_os = "linux"))]
fn test() -> Result<[Check; 1], String> {
	Ok([Check::new("test_sandbox", &["test"], "swole test isolates each batch")
		.found(State::Unsupported, "swole test sandboxes batches on Linux alone")])
}

/// Whether `kernel.io_uring_disabled` refuses this process's credentials an io_uring: 2 refuses
/// everyone, and 1 everyone outside `kernel.io_uring_group`, which a sandboxed test keeps.
#[cfg(target_os = "linux")]
fn uring_disabled() -> bool {
	let read = |path: &str| std::fs::read_to_string(path).ok().map(|text| text.trim().to_owned());
	match read("/proc/sys/kernel/io_uring_disabled").as_deref() {
		Some("1") => {
			let Some(group) = read("/proc/sys/kernel/io_uring_group").and_then(|gid| gid.parse::<u32>().ok()) else {
				return true;
			};
			// SAFETY: a null buffer of no size only asks how many groups there are, and the second
			// call writes at most as many as the buffer holds.
			let groups = unsafe {
				let count = libc::getgroups(0, std::ptr::null_mut());
				let mut groups = vec![0; count.max(0) as usize];
				let count = libc::getgroups(count.max(0), groups.as_mut_ptr());
				groups.truncate(count.max(0) as usize);
				groups
			};
			gid() != group && !groups.contains(&group)
		}
		Some("2") => true,
		_ => false,
	}
}

/// The settings that grant swole's test runs an unprivileged user namespace, by which refuses it:
/// this executable probes io_uring in one, and `helper` sets up each batch's.
#[cfg(target_os = "linux")]
fn userns(helper: &Path) -> Vec<String> {
	let read = |path: &str| std::fs::read_to_string(path).ok().map(|text| text.trim().to_owned());
	let mut fix = Vec::new();
	if read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").as_deref() == Some("1") {
		let mut exes = vec![helper.to_owned()];
		if let Ok(exe) = std::env::current_exe()
			&& exe != helper
		{
			exes.push(exe);
		}
		let profiles: Vec<String> = exes
			.iter()
			.enumerate()
			.map(|(i, exe)| format!("profile swole{i} {} flags=(unconfined) {{ userns, }}", exe.display()))
			.collect();
		fix.push(format!(
			"AppArmor restricts unprivileged user namespaces: allow swole alone with /etc/apparmor.d/swole holding \
			 `abi <abi/4.0>, include <tunables/global> {}`, then sudo apparmor_parser -r /etc/apparmor.d/swole",
			profiles.join(" ")
		));
		fix.push("or for every program: sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0".to_owned());
	}
	if read("/proc/sys/kernel/unprivileged_userns_clone").as_deref() == Some("0") {
		fix.push("sudo sysctl kernel.unprivileged_userns_clone=1".to_owned());
	}
	if read("/proc/sys/user/max_user_namespaces").as_deref() == Some("0") {
		fix.push("sudo sysctl user.max_user_namespaces=65536".to_owned());
	}
	fix
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;

	fn host(paranoid: Option<i32>, perfmon: bool, why: &str) -> perf::Host {
		perf::Host {
			paranoid,
			perfmon,
			pmus: Vec::new(),
			perf: Err(why.to_owned()),
		}
	}

	fn exe(grant: &str) -> Executable {
		Executable {
			path: PathBuf::from(grant),
			perfmon: false,
			grant: PathBuf::from(grant),
			note: None,
		}
	}

	#[test]
	fn a_paranoid_kernel_denies_every_counter_and_says_how_to_grant_each() {
		let host3 = host(Some(3), false, "above 2");
		let swole = exe("/usr/bin/swole");
		let counted = bench_counters(&host3, &swole, true);
		let sampled = sampling(&host3, &swole, Err(perf::Unsampled::Denied("denied".to_owned())));
		// Each needs its own level: user space's counters 2, sampling whole CPUs 0.
		for (check, level) in [(&counted, 2), (&sampled, 0)] {
			assert_eq!(check.state, State::Denied, "{check:?}");
			assert_eq!(
				check.fix,
				["sudo setcap cap_perfmon=ep /usr/bin/swole".to_owned(), paranoid(level)],
				"{check:?}"
			);
		}
		assert!(counted.detail.contains("above 2"), "{counted:?}");
		// With the capability, or no perf events at all, no setting grants them.
		for host in [host(Some(3), true, "no PMU"), host(None, false, "no perf events")] {
			for check in [
				bench_counters(&host, &swole, true),
				sampling(&host, &swole, Err(perf::Unsampled::Unsupported("no PMU".to_owned()))),
			] {
				assert_eq!(check.state, State::Unsupported, "{check:?}");
				assert!(check.fix.is_empty(), "{check:?}");
			}
		}
		// A target swole counts nothing on, such as macOS, is unsupported however paranoid.
		let elsewhere = bench_counters(&host3, &swole, false);
		assert_eq!(elsewhere.state, State::Unsupported, "{elsewhere:?}");
		assert!(elsewhere.fix.is_empty(), "{elsewhere:?}");
	}

	// A host that already grants sampling, yet refuses it, as a default Podman container's seccomp
	// does: no setting is left to suggest, so the check cannot say denied.
	#[cfg(not(windows))]
	#[test]
	fn a_refusal_the_host_already_grants_is_indeterminate() {
		let swole = exe("/usr/bin/swole");
		for granted in [host(Some(0), false, "paranoid 0"), host(Some(2), true, "CAP_PERFMON")] {
			let sampled = sampling(
				&granted,
				&swole,
				Err(perf::Unsampled::Denied(
					"Operation not permitted (os error 1)".to_owned(),
				)),
			);
			assert_eq!(sampled.state, State::Indeterminate, "{sampled:?}");
			assert!(sampled.fix.is_empty(), "{sampled:?}");
			assert!(
				sampled.detail.contains("(Operation not permitted (os error 1))"),
				"{sampled:?}"
			);
		}
	}

	#[test]
	fn mlock_denial_is_denied_with_an_mlock_fix() {
		let swole = exe("/usr/bin/swole");
		let sampled = sampling(
			&host(Some(0), false, "paranoid 0"),
			&swole,
			Err(perf::Unsampled::Mlock("EPERM: mlock limit".to_owned())),
		);
		assert_eq!(sampled.state, State::Denied, "{sampled:?}");
		assert!(sampled.detail.contains("ring buffers"), "{sampled:?}");
		assert!(
			sampled.fix.iter().any(|fix| fix.contains("kernel.perf_event_mlock_kb")),
			"{sampled:?}"
		);
	}

	#[test]
	fn cargo_swole_is_told_to_grant_and_run_swole() {
		let mut cargo = exe("/usr/bin/cargo-swole");
		cargo.grant = PathBuf::from("/usr/bin/swole");
		assert_eq!(
			cargo.grant(),
			["sudo setcap cap_perfmon=ep /usr/bin/swole, then run `swole`, not `cargo swole`"]
		);
	}

	#[test]
	fn a_nix_store_executable_is_granted_through_a_wrapper() {
		let fix = exe("/nix/store/abc-swole/bin/swole").grant();
		assert!(fix[0].contains("security.wrappers.swole"), "{fix:?}");
		assert!(!fix[0].contains("setcap"), "{fix:?}");
	}

	#[test]
	fn hidden_cpu_features_degrade_sim_with_nothing_to_grant() {
		assert_eq!(hidden(&[]).state, State::Available);
		let check = hidden(&["sha", "gfni"]);
		assert_eq!(check.state, State::Unsupported);
		assert!(check.detail.contains("sha, gfni"), "{check:?}");
		assert!(!check.detail.contains("by design"), "{check:?}");
		assert!(check.fix.is_empty());
	}

	#[test]
	fn random_sources_hidden_by_design_do_not_degrade_sim() {
		for features in [&["rdrand", "rdseed"][..], &["rdrand"], &["rdseed"]] {
			let check = hidden(features);
			assert_eq!(check.state, State::Available, "{check:?}");
			let named = format!("hides {} by design", features.join(", "));
			assert!(check.detail.contains(&named), "{check:?}");
			let checks = [check];
			assert_eq!(document(None, &checks)["degraded"], json!([]));
			let text = text(&exe("/usr/bin/swole"), &checks);
			assert!(text.ends_with("\n0 of 1 checks not available\n"), "{text}");
		}
		// Beside an ISA feature, as the table of features interleaves them, each is named apart.
		let check = hidden(&["rdrand", "rdseed", "amx-tile", "apxf"]);
		assert_eq!(check.state, State::Unsupported);
		assert!(check.detail.contains("hides amx-tile, apxf, so"), "{check:?}");
		assert!(check.detail.contains("hides rdrand, rdseed by design"), "{check:?}");
	}

	#[test]
	fn hints_and_documents_only_what_is_not_available() {
		let available = hidden(&[]);
		let checks = [available, hidden(&["sha"])];
		// Nothing a host grants changes what SwoleSim hides, so no hint.
		assert_eq!(hint(&checks), None);
		// Denied by `perf_event_paranoid`.
		let counted = bench_counters(&host(Some(3), false, "above 2"), &exe("/usr/bin/swole"), true);
		let hint = hint(&[checks[1].clone(), counted.clone()]).unwrap();
		assert!(hint.starts_with("hint: "), "{hint}");
		assert!(hint.contains("(bench_counters denied)"), "{hint}");
		assert!(hint.contains("`swole doctor`"), "{hint}");
		let mut executable = exe("/usr/bin/swole");
		executable.note = Some("grant the runner".into());
		crate::schema::assert_contract(
			&document(Some(&executable), &[checks[1].clone(), counted]),
			"doctor",
			include_str!("schema/doctor.json"),
		);
		let document = document(None, &checks);
		assert_eq!(document["schema_version"], 4);
		assert_eq!(document["degraded"], json!(["sim_cpu_features"]));
		assert_eq!(document["checks"][1]["state"], "unsupported");
		assert!(document.get("executable").is_none(), "{document}");
		let exe = exe("/usr/bin/swole");
		assert_eq!(
			super::document(Some(&exe), &checks)["executable"],
			json!({ "path": "/usr/bin/swole", "cap_perfmon": false })
		);
	}
}
