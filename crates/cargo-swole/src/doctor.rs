//! `swole doctor`: every optional capability this host gives swole, what each missing one would
//! unlock, and how to grant it, read with the probes the runs themselves trust and changing
//! nothing; and the checks a run reports beside its measures when it runs degraded.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::perf;

pub const USAGE: &str = "\
usage: swole doctor [--json]

Reports every optional capability this host gives swole, read with the probes the runs use and
changing nothing: perf counters and their tier, cycles:pp sampling, off-CPU tracing, the cpufreq
governor, Valgrind and the CPU features it hides, objdump, the stack limit, an executable /tmp,
and swole test's sandbox and io_uring. Each check is available, denied (a permission or setting
grants it), unsupported (the hardware, kernel, or a missing tool lacks it), or indeterminate (a
probe it needs could not run), and each that is not available says what it would unlock and the
commands that grant it. Exits 0 whatever is missing, and fails only when a probe itself errs.

options:
  --json  print the checks as JSON, as a run's --report holds them under `capabilities`";

/// The version of the JSON [`document`] writes, raised on any change a reader must handle.
pub const SCHEMA_VERSION: u32 = 1;

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
	Available,
	/// A permission or setting the host can grant.
	Denied,
	/// The hardware, the kernel, or a missing tool lacks it.
	Unsupported,
	/// A probe it needs could not run, as one another refusal blocks.
	#[cfg_attr(
		not(target_os = "linux"),
		expect(dead_code, reason = "only swole test's probes are blocked so")
	)]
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
		// `cargo swole` runs `cargo-swole`, which never holds the capability: a granted helper
		// would be refused by Valgrind, so grant and run the `swole` beside it.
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
		} else {
			vec![format!("sudo setcap cap_perfmon=ep {}", self.grant.display())]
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
	let host = perf::Host::probe(crate::Mode::Bench)?;
	let exe = Executable::current(host.perfmon)?;
	let checks = probe(&host, &exe)?;
	if json {
		println!("{:#}", document(Some(&exe), &checks));
	} else {
		print!("{}", text(&exe, &checks));
	}
	Ok(())
}

/// Every check, each with the probe its runs trust. Runs no other thread meanwhile, since the
/// sandbox's probe forks.
fn probe(host: &perf::Host, exe: &Executable) -> Result<Vec<Check>, String> {
	let mut checks = counters(host, exe).to_vec();
	checks.push(tracing(host, exe, &crate::offcpu::Tracing::probe().map(drop)));
	checks.push(governor(host)?);
	checks.extend(valgrind());
	checks.push(stack());
	checks.push(tmp());
	checks.push(objdump());
	checks.extend(test()?);
	Ok(checks)
}

/// The checks of a `quick` or `sim` run, from what its counter probed.
pub fn counted(counter: &crate::Counter) -> Result<Vec<Check>, String> {
	match counter.host() {
		// quick counts user space alone, so the kernel's counters and sampling change nothing.
		Some(host) => Ok(vec![counters(host, &Executable::current(host.perfmon)?)[0].clone()]),
		None => Ok(vec![hidden(&counter.hidden_cpu_features())]),
	}
}

/// The checks of a `bench` run, from what it probed, and its core's governor, read again.
pub fn timed(host: &perf::Host, tracing: &Result<(), String>) -> Result<Vec<Check>, String> {
	let exe = Executable::current(host.perfmon)?;
	let mut checks = counters(host, &exe).to_vec();
	checks.push(self::tracing(host, &exe, tracing));
	checks.push(governor(host)?);
	Ok(checks)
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

/// Prints [`hint`]'s line on stderr, if any.
pub fn warn(checks: &[Check]) {
	if let Some(hint) = hint(checks) {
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
	let perfmon = if exe.perfmon { "yes" } else { "no" };
	writeln!(out, "executable: {} (CAP_PERFMON: {perfmon})", exe.path.display()).expect("a String takes every write");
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

const COUNTERS: &str = "perf_counters";

/// `kernel.perf_event_paranoid` lowered to `level`.
fn paranoid(level: i32) -> String {
	format!("sudo sysctl kernel.perf_event_paranoid={level}")
}

/// Whether `host` grants what `level` of `kernel.perf_event_paranoid` or `CAP_PERFMON` does.
fn grants(host: &perf::Host, level: i32) -> bool {
	host.perfmon || host.paranoid.is_some_and(|paranoid| paranoid <= level)
}

/// The perf counters, the kernel's among them, and `cycles:pp` sampling.
fn counters(host: &perf::Host, exe: &Executable) -> [Check; 3] {
	let counters = Check::new(
		COUNTERS,
		&["quick", "bench"],
		"quick's instruction counts, and bench's hardware counters beside its times",
	);
	let kernel = Check::new(
		"perf_kernel",
		&["bench"],
		"tier L1: bench counts the kernel's share of each counter, context switches, and CPU migrations",
	);
	let sampling = Check::new(
		"sampling",
		&["bench"],
		"bench's hot functions, and the functions behind a changed time, from cycles:pp samples",
	);
	let perf = match &host.perf {
		Ok(perf) => perf,
		Err(why) => {
			// Above 2 the kernel refuses every counter; otherwise the PMU or the kernel lacks one.
			let (state, fix) = match host.paranoid {
				Some(level) if level > 2 && !host.perfmon => (State::Denied, [vec![paranoid(2)], exe.grant()].concat()),
				_ => (State::Unsupported, Vec::new()),
			};
			let blocked = |check: Check| {
				check
					.found(state, format!("no perf counters, since {why}"))
					.fix(fix.clone())
			};
			return [
				counters.found(state, why.clone()).fix(fix.clone()),
				blocked(kernel),
				blocked(sampling),
			];
		}
	};
	let counters = counters.found(
		State::Available,
		format!("PMU {} on CPUs {}", perf.pmu.name, perf::list(&perf.pmu.cpus)),
	);
	let kernel = if perf.kernel {
		kernel.found(State::Available, "counting user space and the kernel")
	} else {
		kernel
			.found(
				State::Denied,
				"counting user space alone, since kernel.perf_event_paranoid is above 1 and swole lacks CAP_PERFMON",
			)
			.fix([exe.grant(), vec![paranoid(1)]].concat())
	};
	let sampling = match &perf.sampling {
		Ok(by) => sampling.found(State::Available, format!("{} by {}", perf::Sampling::NAME, by.by)),
		Err(why) if grants(host, 0) => sampling.found(State::Unsupported, why.clone()),
		Err(why) => sampling
			.found(State::Denied, why.clone())
			.fix([exe.grant(), vec![paranoid(0)]].concat()),
	};
	[counters, kernel, sampling]
}

/// Where `bench` traces its benchmarks' threads off the CPU, from `probed`, the trace's own probe.
fn tracing(host: &perf::Host, exe: &Executable, probed: &Result<(), String>) -> Check {
	let check = Check::new(
		"offcpu_tracing",
		&["bench"],
		"tier L-1: bench's off-CPU waits, where each benchmark's threads block on futexes and wakeups",
	);
	let Err(why) = probed else {
		return check.found(State::Available, "context switches, wakeups, and futex calls");
	};
	if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
		return check.found(State::Unsupported, why.clone());
	}
	// A nested PID namespace no privilege fixes; tracefs and the privilege a host grants.
	let nested = std::fs::read_link("/proc/self/ns/pid")
		.is_ok_and(|namespace| namespace.as_os_str() != crate::offcpu::INIT_PID_NAMESPACE);
	if nested {
		return check.found(State::Unsupported, why.clone());
	}
	let mut fix = Vec::new();
	let readable = crate::offcpu::TRACEFS
		.iter()
		.any(|root| std::fs::read_dir(Path::new(root).join("events")).is_ok());
	if !readable {
		fix.push(format!(
			"sudo mount -o remount,gid={0},mode=0750 /sys/kernel/tracing, and at boot, in /etc/fstab: tracefs \
			 /sys/kernel/tracing tracefs gid={0},mode=0750 0 0",
			gid()
		));
	}
	if !grants(host, -1) {
		fix.extend(exe.grant());
		fix.push(paranoid(-1));
	}
	let state = if fix.is_empty() {
		State::Unsupported
	} else {
		State::Denied
	};
	check.found(state, why.clone()).fix(fix)
}

/// The effective group, which the remediations grant tracefs and cpufreq to.
fn gid() -> u32 {
	#[cfg(unix)]
	// SAFETY: getegid only reads the process's credentials.
	return unsafe { libc::getegid() };
	#[cfg(not(unix))]
	0
}

/// Whether `bench` may set its core's governor to `performance`, as its lease would.
fn governor(host: &perf::Host) -> Result<Check, String> {
	let check = Check::new(
		"cpufreq_governor",
		&["bench"],
		"bench times under the performance governor, steadier than the host's own",
	);
	#[cfg(target_os = "linux")]
	{
		use crate::cores::Cpufreq;
		let pmu = host.perf.as_ref().ok().map(|perf| &perf.pmu);
		Ok(match crate::cores::cpufreq(pmu)? {
			Cpufreq::Writable => check.found(State::Available, "swole may set the performance governor"),
			Cpufreq::Absent => check.found(State::Unsupported, "no CPU swole may time on has a cpufreq policy"),
			Cpufreq::NoPerformance(policy) => check.found(
				State::Unsupported,
				format!("{}'s driver offers no performance governor", policy.display()),
			),
			Cpufreq::Denied(path) => check
				.found(State::Denied, format!("swole may not write {}", path.display()))
				.fix([
					format!(
						"sudo chgrp {0} /sys/devices/system/cpu/cpufreq/policy*/{{scaling_governor,energy_performance_preference}} \
						 && sudo chmod g+w /sys/devices/system/cpu/cpufreq/policy*/{{scaling_governor,energy_performance_preference}}",
						gid()
					),
					format!(
						"at boot, in /etc/tmpfiles.d/swole-cpufreq.conf: z /sys/devices/system/cpu/cpufreq/policy*/scaling_governor \
						 0664 root {0} - and z /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference 0664 root {0} -",
						gid()
					),
				]),
		})
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = host;
		Ok(check.found(State::Unsupported, "swole sets a governor on Linux alone"))
	}
}

const VALGRIND: &str = "valgrind";

/// Valgrind, which `sim` and `inspect` count under, and the CPU features it hides.
fn valgrind() -> Vec<Check> {
	let check = Check::new(
		VALGRIND,
		&["sim", "inspect", "bisect"],
		"sim's deterministic counts, and inspect's annotated hot code",
	);
	match crate::fingerprint::Fingerprint::probe() {
		Ok(fingerprint) => vec![
			check.found(State::Available, fingerprint.valgrind.clone()),
			hidden(&fingerprint.hidden_cpu_features()),
		],
		Err(why) => vec![
			check
				.found(State::Unsupported, why)
				.fix(["install Valgrind 3.20 or newer (a swole checkout's `nix develop` provides it)".to_owned()]),
		],
	}
}

/// The host's CPU features the CPU Valgrind presents lacks.
fn hidden(features: &[&str]) -> Check {
	let check = Check::new(
		"valgrind_cpu_features",
		&["sim"],
		"sim counts the paths code picks by every CPU feature this host has, and lists every benchmark the host does",
	);
	if features.is_empty() {
		return check.found(State::Available, "Valgrind's CPU shows every feature this host has");
	}
	// Valgrind's emulated CPU, which no host setting changes.
	check.found(
		State::Unsupported,
		format!(
			"Valgrind hides {}, so sim counts code's fallback paths and skips benchmarks gated on them",
			features.join(", ")
		),
	)
}

/// Whether the stack limit lets `exec` take a padded `sim` or `quick` launch.
fn stack() -> Check {
	let check = Check::new(
		"stack_limit",
		&["quick", "sim", "bench"],
		"a padded job's launch, which every run pads so its addresses repeat",
	);
	if !cfg!(target_os = "linux") {
		return check.found(State::Unsupported, "swole pads launches on Linux alone");
	}
	let launch = crate::LAUNCH + crate::VALGRIND_ROOM;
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

/// Whether `/tmp` lets `sim` launch each benchmark from it.
fn tmp() -> Check {
	let check = Check::new(
		"tmp_exec",
		&["sim"],
		"sim launches each benchmark from /tmp, so its path is as long on every checkout",
	);
	#[cfg(unix)]
	match crate::noexec() {
		Ok(()) => check.found(State::Available, "/tmp lets swole execute"),
		Err(why) => check
			.found(State::Denied, why)
			.fix(["sudo mount -o remount,exec /tmp".to_owned()]),
	}
	#[cfg(not(unix))]
	check.found(State::Unsupported, "sim needs Linux")
}

/// Whether `inspect` can disassemble.
fn objdump() -> Check {
	let check = Check::new("objdump", &["inspect"], "inspect's annotated disassembly");
	match crate::inspect::disassembler() {
		Ok(()) => check.found(State::Available, "objdump runs"),
		Err(why) => check
			.found(State::Unsupported, why)
			.fix(["install binutils (a swole checkout's `nix develop` provides it)".to_owned()]),
	}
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
	let sandboxed = crate::test::sandbox::probe()?;
	let sandbox = match &sandboxed {
		Ok(()) => sandbox.found(
			State::Available,
			"user namespaces, read-only mounts, and Landlock ABI 2",
		),
		Err((Step::Namespaces, why)) => sandbox
			.found(State::Denied, format!("cannot set up the test namespaces: {why}"))
			.fix(userns())
			.fix([opt_out]),
		Err((Step::Mounts, why)) => sandbox.found(
			State::Unsupported,
			format!("cannot make the test filesystem read-only outside TMPDIR: {why}"),
		),
		Err((Step::Landlock, why)) => {
			let detail = format!("cannot restrict the test filesystem with Landlock ABI 2: {why}");
			let lsm = std::fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
			if lsm.split(',').any(|name| name.trim() == "landlock") {
				sandbox.found(State::Unsupported, detail).fix([opt_out])
			} else {
				sandbox.found(State::Denied, detail).fix([
					format!(
						"add landlock to the kernel's boot parameter lsm={},landlock",
						lsm.trim()
					),
					opt_out,
				])
			}
		}
	};
	let uring = match crate::test::cache::io_uring() {
		Ok(true) => uring.found(State::Available, "a sandboxed test may set up an io_uring"),
		Ok(false) => uring
			.found(
				State::Denied,
				"kernel.io_uring_disabled refuses a sandboxed test an io_uring",
			)
			.fix(["sudo sysctl kernel.io_uring_disabled=0".to_owned()]),
		Err(why) => uring.found(State::Indeterminate, why),
	};
	Ok([sandbox, uring])
}

#[cfg(not(target_os = "linux"))]
fn test() -> Result<[Check; 1], String> {
	Ok([Check::new("test_sandbox", &["test"], "swole test isolates each batch")
		.found(State::Unsupported, "swole test sandboxes batches on Linux alone")])
}

/// The settings that grant this executable an unprivileged user namespace, by which refuses it.
#[cfg(target_os = "linux")]
fn userns() -> Vec<String> {
	let read = |path: &str| std::fs::read_to_string(path).ok().map(|text| text.trim().to_owned());
	let mut fix = Vec::new();
	if read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").as_deref() == Some("1") {
		let exe = std::env::current_exe().map_or_else(|_| "/path/to/swole".to_owned(), |exe| exe.display().to_string());
		fix.push(format!(
			"AppArmor restricts unprivileged user namespaces: allow swole alone with /etc/apparmor.d/swole holding \
			 `abi <abi/4.0>, include <tunables/global> profile swole {exe} flags=(unconfined) {{ userns, }}`, then \
			 sudo apparmor_parser -r /etc/apparmor.d/swole"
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
	fn a_paranoid_kernel_denies_every_counter_and_says_how_to_grant_them() {
		let [counted, kernel, sampling] = counters(&host(Some(3), false, "above 2"), &exe("/usr/bin/swole"));
		for check in [&counted, &kernel, &sampling] {
			assert_eq!(check.state, State::Denied, "{check:?}");
			assert!(
				check
					.fix
					.contains(&"sudo setcap cap_perfmon=ep /usr/bin/swole".to_owned()),
				"{check:?}"
			);
			assert!(check.fix.contains(&paranoid(2)), "{check:?}");
		}
		assert_eq!(counted.detail, "above 2");
		// With the capability, or no perf events at all, no setting grants them.
		for host in [host(Some(3), true, "no PMU"), host(None, false, "no perf events")] {
			let [counted, kernel, sampling] = counters(&host, &exe("/usr/bin/swole"));
			for check in [counted, kernel, sampling] {
				assert_eq!(check.state, State::Unsupported, "{check:?}");
				assert!(check.fix.is_empty(), "{check:?}");
			}
		}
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
		assert!(check.fix.is_empty());
	}

	#[test]
	fn hints_and_documents_only_what_is_not_available() {
		let available = hidden(&[]);
		let checks = [available, hidden(&["sha"])];
		// Nothing a host grants changes what Valgrind hides, so no hint.
		assert_eq!(hint(&checks), None);
		let [counted, ..] = counters(&host(Some(3), false, "above 2"), &exe("/usr/bin/swole"));
		let hint = hint(&[checks[1].clone(), counted]).unwrap();
		assert!(hint.starts_with("hint: "), "{hint}");
		assert!(hint.contains("(perf_counters denied)"), "{hint}");
		assert!(hint.contains("`swole doctor`"), "{hint}");
		let document = document(None, &checks);
		assert_eq!(document["schema_version"], 1);
		assert_eq!(document["degraded"], json!(["valgrind_cpu_features"]));
		assert_eq!(document["checks"][1]["state"], "unsupported");
		assert!(document.get("executable").is_none(), "{document}");
		let exe = exe("/usr/bin/swole");
		assert_eq!(
			super::document(Some(&exe), &checks)["executable"],
			json!({ "path": "/usr/bin/swole", "cap_perfmon": false })
		);
	}
}
