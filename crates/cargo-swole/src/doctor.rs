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
	/// Whether it holds `CAP_PERFMON` or `CAP_SYS_ADMIN`, or on Windows, runs elevated.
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
		// Windows has no capability to hold, only elevation, which the ETW session needs: it reports
		// `elevated` beside a `cap_perfmon` it never holds, so schema version 1's key stays.
		let mut value = if cfg!(windows) {
			json!({ "path": self.path, "cap_perfmon": false, "elevated": self.perfmon })
		} else {
			json!({ "path": self.path, "cap_perfmon": self.perfmon })
		};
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
	let quick = perf::Host::probe(crate::Mode::Quick)?;
	let bench = perf::Host::probe(crate::Mode::Bench)?;
	let exe = Executable::current(bench.perfmon)?;
	let mut checks = vec![quick_counters(&quick, &exe)];
	checks.extend(bench_counters(&bench, &exe));
	checks.push(tracing(&bench, &exe, crate::offcpu::Tracing::probe().err().as_ref()));
	checks.push(governor(&bench));
	checks.extend(valgrind());
	checks.push(stack());
	checks.push(tmp());
	checks.push(objdump());
	checks.extend(test()?);
	if json {
		println!("{:#}", document(Some(&exe), &checks));
	} else {
		print!("{}", text(&exe, &checks));
	}
	Ok(())
}

/// The checks of a `quick` or `sim` run, from what its counter probed.
pub fn counted(counter: &crate::Counter) -> Result<Vec<Check>, String> {
	Ok(match counter.host() {
		Some(host) => vec![quick_counters(host, &Executable::current(host.perfmon)?)],
		None => vec![hidden(
			counter.simulator().expect("a counter without a host is sim's"),
			&counter.hidden_cpu_features(),
		)],
	})
}

/// The checks of a `bench` run, from what it probed: its counters, its trace, and the governor of
/// the core it leased, or none.
pub fn timed(
	host: &perf::Host,
	tracing: Option<&crate::offcpu::Untraced>,
	#[cfg_attr(not(target_os = "linux"), expect(unused_variables, reason = "no core to lease"))] reservation: Option<
		&crate::cores::Reservation,
	>,
) -> Result<Vec<Check>, String> {
	let exe = Executable::current(host.perfmon)?;
	let mut checks = bench_counters(host, &exe).to_vec();
	checks.push(self::tracing(host, &exe, tracing));
	#[cfg(target_os = "linux")]
	checks.push(reservation.map_or_else(ungoverned, |reservation| cpufreq(reservation.cpufreq())));
	#[cfg(not(target_os = "linux"))]
	checks.push(ungoverned());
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
	let perfmon = if exe.perfmon { "yes" } else { "no" };
	let held = if cfg!(windows) { "elevated" } else { "CAP_PERFMON" };
	writeln!(out, "executable: {} ({held}: {perfmon})", exe.path.display()).expect("a String takes every write");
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

/// What grants Windows' counters, whose ETW session only an elevated process may start.
const ELEVATE: &str = "run swole from an elevated terminal (Run as administrator)";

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

/// A check that needs the counters `host` could not open: denied where the setting refuses every
/// counter and a grant at `level` would fix it, else unsupported.
fn uncounted(check: Check, host: &perf::Host, exe: &Executable, level: i32, why: &str) -> Check {
	// Above 2 the kernel refuses every counter; otherwise the PMU or the kernel lacks one.
	if host.paranoid.is_some_and(|paranoid| paranoid > 2) && !host.perfmon {
		check.found(State::Denied, why).fix(privilege(host, exe, level))
	} else {
		check.found(State::Unsupported, why)
	}
}

/// `quick`'s counters, from the probe of its own PMU, which on a hybrid host may differ from bench's.
fn quick_counters(host: &perf::Host, exe: &Executable) -> Check {
	let check = Check::new("quick_counters", &["quick"], "quick's native instruction counts");
	match &host.perf {
		Ok(perf) => check.found(
			State::Available,
			format!("PMU {} on CPUs {}", perf.pmu.name, perf::list(&perf.pmu.cpus)),
		),
		Err(why) => uncounted(check, host, exe, 2, why),
	}
}

/// `bench`'s counters, the kernel's among them, and `cycles:pp` sampling, each with the setting it
/// needs: 2 for user space's counters, 1 for the kernel's, and 0 for sampling whole CPUs.
fn bench_counters(host: &perf::Host, exe: &Executable) -> [Check; 3] {
	let counters = Check::new(
		"bench_counters",
		&["bench"],
		"bench's hardware counters beside its times, and the top-down breakdown",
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
		// Windows counts through an ETW session only an elevated swole may start.
		Err(why) if cfg!(windows) && !host.perfmon => {
			let why = format!("no perf counters, since {why}");
			let elevate = |check: Check| check.found(State::Denied, why.clone()).fix(vec![ELEVATE.to_owned()]);
			return [
				elevate(counters),
				elevate(kernel),
				sampling.found(State::Unsupported, "sampling is Linux's"),
			];
		}
		Err(why) => {
			let why = format!("no perf counters, since {why}");
			return [
				uncounted(counters, host, exe, 2, &why),
				uncounted(kernel, host, exe, 1, &why),
				uncounted(sampling, host, exe, 0, &why),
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
			.fix(privilege(host, exe, 1))
	};
	let sampling = match &perf.sampling {
		Ok(found) => sampling.found(
			State::Available,
			format!("{} by {}", perf::Sampling::NAME, found.sampler.name()),
		),
		Err(why) if grants(host, 0) => sampling.found(State::Unsupported, why.clone()),
		Err(why) => sampling.found(State::Denied, why.clone()).fix(privilege(host, exe, 0)),
	};
	[counters, kernel, sampling]
}

/// Where `bench` traces its benchmarks' threads off the CPU, from why the trace's own probe
/// refused, if it did.
fn tracing(host: &perf::Host, exe: &Executable, refused: Option<&crate::offcpu::Untraced>) -> Check {
	use crate::offcpu::Cause;
	let check = Check::new(
		"offcpu_tracing",
		&["bench"],
		"tier L-1: bench's off-CPU waits, where each benchmark's threads block on futexes and wakeups",
	);
	let Some(refused) = refused else {
		return check.found(State::Available, "context switches, wakeups, and futex calls");
	};
	let tracefs = |options: &str| match refused.cause {
		Cause::Unmounted => vec![format!(
			"sudo mount -t tracefs -o {options} tracefs /sys/kernel/tracing, and at boot, in /etc/fstab: tracefs \
			 /sys/kernel/tracing tracefs {options} 0 0"
		)],
		_ => vec![format!(
			"sudo mount -o remount,{options} /sys/kernel/tracing, and at boot, in /etc/fstab: tracefs \
			 /sys/kernel/tracing tracefs {options} 0 0"
		)],
	};
	let fix = match refused.cause {
		Cause::Unsupported => return check.found(State::Unsupported, refused.why.clone()),
		// The privilege comes next once tracefs is readable, so both are named at once.
		Cause::Unmounted | Cause::Unreadable => {
			[tracefs(&format!("gid={},mode=0750", gid())), privilege(host, exe, -1)].concat()
		}
		Cause::Unprivileged => privilege(host, exe, -1),
	};
	check.found(State::Denied, refused.why.clone()).fix(fix)
}

/// The effective group, which the remediations grant tracefs and cpufreq to, both Linux-only.
fn gid() -> u32 {
	#[cfg(target_os = "linux")]
	// SAFETY: getegid only reads the process's credentials.
	return unsafe { libc::getegid() };
	#[cfg(not(target_os = "linux"))]
	0
}

const GOVERNOR: &str = "cpufreq_governor";
const GOVERNOR_UNLOCKS: &str = "bench times under the performance governor, steadier than the host's own";

/// Whether `bench` may set the `performance` governor on the core it leases first, read as a
/// lease reads it.
#[cfg(target_os = "linux")]
fn governor(host: &perf::Host) -> Check {
	let pmu = host.perf.as_ref().ok().map(|perf| &perf.pmu);
	match crate::cores::cpufreq(pmu) {
		Ok(found) => cpufreq(&found),
		Err(why) => Check::new(GOVERNOR, &["bench"], GOVERNOR_UNLOCKS).found(State::Indeterminate, why),
	}
}

#[cfg(not(target_os = "linux"))]
fn governor(_: &perf::Host) -> Check {
	ungoverned()
}

/// The governor where swole sets none.
fn ungoverned() -> Check {
	Check::new(GOVERNOR, &["bench"], GOVERNOR_UNLOCKS).found(State::Unsupported, "swole sets a governor on Linux alone")
}

/// The governor check of what a lease found of its core.
#[cfg(target_os = "linux")]
fn cpufreq(found: &crate::cores::Cpufreq) -> Check {
	use crate::cores::Cpufreq;
	let check = Check::new(GOVERNOR, &["bench"], GOVERNOR_UNLOCKS);
	match found {
		Cpufreq::Writable => check.found(State::Available, "swole may set the performance governor"),
		Cpufreq::Absent => check.found(State::Unsupported, "the CPU swole times on has no cpufreq policy"),
		Cpufreq::Shared(other) => check.found(
			State::Unsupported,
			format!("the core's cpufreq policy also sets CPU {other}, which another run may time on"),
		),
		Cpufreq::NoPerformance(policy) => check.found(
			State::Unsupported,
			format!("{}'s driver offers no performance governor", policy.display()),
		),
		Cpufreq::Denied(path) => {
			// Each file the driver has: a governor, and on some drivers an energy preference.
			let names: Vec<&str> = ["scaling_governor", "energy_performance_preference"]
				.into_iter()
				.filter(|name| path.with_file_name(name).exists())
				.collect();
			let mut fix = Vec::new();
			for name in &names {
				let files = format!("/sys/devices/system/cpu/cpufreq/policy*/{name}");
				fix.push(format!("sudo chgrp {} {files}; sudo chmod g+w {files}", gid()));
			}
			let rules: Vec<String> = names
				.iter()
				.map(|name| format!("z /sys/devices/system/cpu/cpufreq/policy*/{name} 0664 root {} -", gid()))
				.collect();
			fix.push(format!(
				"at boot, in /etc/tmpfiles.d/swole-cpufreq.conf, a line each: {}",
				rules.join(" | ")
			));
			check
				.found(State::Denied, format!("swole may not write {}", path.display()))
				.fix(fix)
		}
	}
}

/// Valgrind, which `sim` and `inspect` count under, and the CPU features it hides.
fn valgrind() -> Vec<Check> {
	let check = Check::new(
		"valgrind",
		&["sim", "inspect", "bisect"],
		"sim's deterministic counts, and inspect's annotated hot code",
	);
	let version =
		match crate::valgrind_version() {
			Ok(version) => version,
			Err(why) => {
				return vec![check.found(State::Unsupported, why).fix([
					"install Valgrind 3.20 or newer (a swole checkout's `nix develop` provides it)".to_owned(),
				])];
			}
		};
	let features = match crate::fingerprint::Fingerprint::probe_hidden_cpu_features() {
		Ok(features) => hidden("Valgrind", &features),
		Err(why) => Check::new(FEATURES, &["sim"], FEATURES_UNLOCK).found(State::Indeterminate, why),
	};
	vec![check.found(State::Available, version), features]
}

const FEATURES: &str = "valgrind_cpu_features";
const FEATURES_UNLOCK: &str =
	"sim counts the paths code picks by every CPU feature this host has, and lists every benchmark the host does";

/// The host's CPU features the CPU `simulator` presents lacks.
fn hidden(simulator: &str, features: &[&str]) -> Check {
	let check = Check::new(FEATURES, &["sim"], FEATURES_UNLOCK);
	if features.is_empty() {
		return check.found(
			State::Available,
			format!("{simulator}'s CPU shows every feature this host has"),
		);
	}
	// The simulator's CPU, which no host setting changes.
	check.found(
		State::Unsupported,
		format!(
			"{simulator} hides {}, so sim counts code's fallback paths and lists no benchmark gated on them",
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

	// `perf_event_paranoid` and `CAP_PERFMON` are Linux's; Windows' counters take elevation.
	#[cfg(not(windows))]
	#[test]
	fn a_paranoid_kernel_denies_every_counter_and_says_how_to_grant_each() {
		let host3 = host(Some(3), false, "above 2");
		let swole = exe("/usr/bin/swole");
		let [counted, kernel, sampling] = bench_counters(&host3, &swole);
		// Each needs its own level: user space's counters 2, the kernel's 1, sampling whole CPUs 0.
		for (check, level) in [(&counted, 2), (&kernel, 1), (&sampling, 0)] {
			assert_eq!(check.state, State::Denied, "{check:?}");
			assert_eq!(
				check.fix,
				["sudo setcap cap_perfmon=ep /usr/bin/swole".to_owned(), paranoid(level)],
				"{check:?}"
			);
		}
		assert!(counted.detail.contains("above 2"), "{counted:?}");
		assert_eq!(
			quick_counters(&host3, &swole).fix,
			bench_counters(&host3, &swole)[0].fix
		);
		// With the capability, or no perf events at all, no setting grants them.
		for host in [host(Some(3), true, "no PMU"), host(None, false, "no perf events")] {
			let [counted, kernel, sampling] = bench_counters(&host, &swole);
			for check in [counted, kernel, sampling, quick_counters(&host, &swole)] {
				assert_eq!(check.state, State::Unsupported, "{check:?}");
				assert!(check.fix.is_empty(), "{check:?}");
			}
		}
	}

	#[cfg(windows)]
	#[test]
	fn an_unelevated_windows_terminal_is_denied_counters_and_told_to_elevate() {
		let swole = exe("swole.exe");
		let [counted, kernel, sampling] = bench_counters(&host(None, false, "not elevated"), &swole);
		for check in [&counted, &kernel] {
			assert_eq!(check.state, State::Denied, "{check:?}");
			assert_eq!(check.fix, [ELEVATE], "{check:?}");
		}
		assert_eq!(sampling.state, State::Unsupported, "{sampling:?}");
		assert!(hint(&[counted, kernel, sampling]).is_some());
		// Elevated, a refused probe is the host's, which no elevation grants.
		for check in bench_counters(&host(None, true, "no PMU"), &swole) {
			assert_eq!(check.state, State::Unsupported, "{check:?}");
		}
		assert_eq!(swole.json()["elevated"], false);
		assert_eq!(swole.json()["cap_perfmon"], false);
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
	fn tracing_names_the_fix_its_probe_found_wanting() {
		use crate::offcpu::{Cause, Untraced};
		let host2 = host(Some(2), false, "");
		let swole = exe("/usr/bin/swole");
		let refused = |cause| Untraced {
			cause,
			why: "why".to_owned(),
		};
		let check = tracing(&host2, &swole, Some(&refused(Cause::Unsupported)));
		assert_eq!(check.state, State::Unsupported);
		assert!(check.fix.is_empty());
		let unmounted = tracing(&host2, &swole, Some(&refused(Cause::Unmounted)));
		assert!(
			unmounted.fix[0].starts_with("sudo mount -t tracefs -o gid="),
			"{unmounted:?}"
		);
		let unreadable = tracing(&host2, &swole, Some(&refused(Cause::Unreadable)));
		assert!(
			unreadable.fix[0].starts_with("sudo mount -o remount,gid="),
			"{unreadable:?}"
		);
		// tracefs and the privilege at once, since the privilege is checked next.
		assert_eq!(unreadable.fix[1..], [swole.grant(), vec![paranoid(-1)]].concat());
		let privileged = tracing(&host(Some(-1), false, ""), &swole, Some(&refused(Cause::Unreadable)));
		assert_eq!(privileged.fix.len(), 1, "{privileged:?}");
		let unprivileged = tracing(&host2, &swole, Some(&refused(Cause::Unprivileged)));
		assert_eq!(unprivileged.state, State::Denied);
		assert_eq!(unprivileged.fix, [swole.grant(), vec![paranoid(-1)]].concat());
	}

	#[cfg(target_os = "linux")]
	#[test]
	fn the_cpufreq_fix_names_only_the_files_the_driver_has() {
		let dir = std::env::temp_dir().join(format!("swole-doctor-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("scaling_governor"), "powersave\n").unwrap();
		let check = cpufreq(&crate::cores::Cpufreq::Denied(dir.join("scaling_governor")));
		assert_eq!(check.state, State::Denied);
		assert!(
			check
				.fix
				.iter()
				.all(|fix| !fix.contains("energy_performance_preference")),
			"{check:?}"
		);
		assert!(!check.fix.iter().any(|fix| fix.contains("&&")), "{check:?}");
		std::fs::write(dir.join("energy_performance_preference"), "balance\n").unwrap();
		let check = cpufreq(&crate::cores::Cpufreq::Denied(dir.join("scaling_governor")));
		assert!(check.fix[1].contains("energy_performance_preference"), "{check:?}");
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn a_nix_store_executable_is_granted_through_a_wrapper() {
		let fix = exe("/nix/store/abc-swole/bin/swole").grant();
		assert!(fix[0].contains("security.wrappers.swole"), "{fix:?}");
		assert!(!fix[0].contains("setcap"), "{fix:?}");
	}

	#[test]
	fn hidden_cpu_features_degrade_sim_with_nothing_to_grant() {
		assert_eq!(hidden("Valgrind", &[]).state, State::Available);
		let check = hidden("Valgrind", &["sha", "gfni"]);
		assert_eq!(check.state, State::Unsupported);
		assert!(check.detail.contains("sha, gfni"), "{check:?}");
		assert!(check.fix.is_empty());
	}

	#[test]
	fn hints_and_documents_only_what_is_not_available() {
		let available = hidden("Valgrind", &[]);
		let checks = [available, hidden("Valgrind", &["sha"])];
		// Nothing a host grants changes what Valgrind hides, so no hint.
		assert_eq!(hint(&checks), None);
		// Denied, by `perf_event_paranoid` on Linux, or on Windows for want of elevation.
		let [counted, ..] = bench_counters(&host(Some(3), false, "above 2"), &exe("/usr/bin/swole"));
		let hint = hint(&[checks[1].clone(), counted]).unwrap();
		assert!(hint.starts_with("hint: "), "{hint}");
		assert!(hint.contains("(bench_counters denied)"), "{hint}");
		assert!(hint.contains("`swole doctor`"), "{hint}");
		let document = document(None, &checks);
		assert_eq!(document["schema_version"], 1);
		assert_eq!(document["degraded"], json!(["valgrind_cpu_features"]));
		assert_eq!(document["checks"][1]["state"], "unsupported");
		assert!(document.get("executable").is_none(), "{document}");
		let exe = exe("/usr/bin/swole");
		assert_eq!(
			super::document(Some(&exe), &checks)["executable"],
			if cfg!(windows) {
				json!({ "path": "/usr/bin/swole", "cap_perfmon": false, "elevated": false })
			} else {
				json!({ "path": "/usr/bin/swole", "cap_perfmon": false })
			}
		);
	}
}
