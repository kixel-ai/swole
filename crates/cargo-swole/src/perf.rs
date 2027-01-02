//! Linux perf counters: what this host lets swole count, probed once before anything builds, and
//! the counters it opens on each job before the job's target runs, which the harness starts and
//! stops around the benchmark's counted sample and reads with `read()`.
//!
//! swole opens every counter itself, in the job's process between `fork` and `exec`, with the
//! privileges it holds, such as a `CAP_PERFMON` it was granted, which `exec`ing an ordinary
//! benchmark target drops: the counters stay open across `exec`, and the target only starts,
//! stops, and reads them. The probe opens the same events with the same privileges to find which
//! the PMU counts, and checks it counts them all at once, in one group.

use std::fmt::Write as _;
use std::path::Path;

use crate::protocol::{self, COUNTERS, INHERIT, Record};

/// Where the kernel lists its PMUs.
pub const PMUS: &str = "/sys/bus/event_source/devices";

/// The core PMU of a hybrid Intel host's performance cores, which a `bench` times on.
pub const PERFORMANCE: &str = "cpu_core";

/// The generic hardware events `bench` counts, in user space alone, each perf's name and config:
/// enough for instructions a cycle and the branch and cache misses per thousand instructions,
/// and few enough for one group every PMU swole counts on schedules at once.
const EVENTS: [(&str, u64); 5] = [
	("instructions", 1),
	("cycles", 0),
	("branches", 4),
	("branch-misses", 5),
	("cache-misses", 3),
];

/// One counter swole opens: a generic hardware event of the PMU, counted in user space alone.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
	/// Its name as perf spells it, with `:u` for user space, such as `instructions:u`.
	pub name: String,
	/// Its config, which names the PMU in its upper half on a host with several.
	config: u64,
}

impl Event {
	/// The generic event `name` of `pmu`, whose config is `config`.
	fn new(pmu: &Pmu, name: &str, config: u64) -> Self {
		Self {
			name: format!("{name}:u"),
			config: u64::from(pmu.extended) << PERF_PMU_TYPE_SHIFT | config,
		}
	}

	/// The `perf_event_attr` that opens it, stopped, counting only the thread that opens it, or
	/// with `every_thread`, every thread it starts too.
	fn attr(&self, every_thread: bool) -> Attr {
		Attr {
			kind: PERF_TYPE_HARDWARE,
			size: size_of::<Attr>() as u32,
			config: self.config,
			read_format: PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_TOTAL_TIME_RUNNING,
			flags: DISABLED | if every_thread { INHERIT_THREADS } else { 0 } | EXCLUDE_KERNEL | EXCLUDE_HV,
			..Attr::default()
		}
	}
}

/// The core PMU whose counters count every job, and the CPUs the jobs run on.
#[derive(Clone, Debug)]
pub struct Pmu {
	/// Its name, such as `cpu_atom`, or `cpu` on a host whose CPUs all share one.
	pub name: String,
	/// The perf type a generic hardware event names it by in its config's upper half, 0 on a host
	/// with one PMU.
	extended: u32,
	/// The CPUs it counts on that swole may run on, which every job is pinned to.
	pub cpus: Vec<usize>,
}

/// What this host lets swole count, which the native fingerprint holds.
#[derive(Clone)]
pub struct Host {
	/// `kernel.perf_event_paranoid`, when the kernel has one.
	pub paranoid: Option<i32>,
	/// Whether swole holds `CAP_PERFMON`, or `CAP_SYS_ADMIN`, which also grants it.
	pub perfmon: bool,
	/// The PMUs the kernel lists.
	pub pmus: Vec<String>,
	/// The counters swole can open, or why it can open none.
	pub perf: Result<Perf, String>,
}

/// The counters this host lets swole open on a job.
#[derive(Clone)]
pub struct Perf {
	pub pmu: Pmu,
	/// The events it counts, in the one group a job opens: the leader, then its siblings, which
	/// the PMU counts together or not at all.
	pub events: Vec<Event>,
	/// The events this PMU does not count.
	pub absent: Vec<String>,
}

/// The event a profile samples instruction pointers with, `cycles:pp`: precise cycles, which the
/// kernel takes with IBS op on an AMD host and with PEBS on an Intel one, in every ring, since IBS
/// filters none. It samples each CPU a benchmark runs on whole, keeping its process's samples
/// alone: an event each thread inherits would start its period afresh with every thread, so a
/// worker that lives shorter than a period would go unseen.
#[derive(Clone, Debug)]
pub struct Sampling {
	/// What takes the samples and how to interpret them.
	pub sampler: Sampler,
	pub(crate) attr: Attr,
}

/// Why this host takes no precise samples.
#[derive(Debug, PartialEq)]
pub enum Unsampled {
	/// A permission or setting the host can grant, with the syscall's error.
	Denied(String),
	/// The sampling ring exceeded Linux's per-user locked-memory budget.
	Mlock(String),
	/// The hardware, the kernel, or the platform lacks it.
	Unsupported(String),
}

impl Unsampled {
	pub fn why(self) -> String {
		match self {
			Self::Denied(err) => format!(
				"sampling {} needs kernel.perf_event_paranoid at most 0 or CAP_PERFMON, since it samples whole CPUs \
				 ({err})",
				Sampling::NAME
			),
			Self::Mlock(err) => format!(
				"sampling {} needs a larger kernel.perf_event_mlock_kb budget for its ring buffers ({err})",
				Sampling::NAME
			),
			Self::Unsupported(why) => why,
		}
	}
}

/// The PMU backend for `cycles:pp`, and what each of its samples weighs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampler {
	/// AMD IBS op, each sample its op's tag-to-complete latency, from the raw `IbsOpData` it carries.
	IbsLatency,
	/// Intel PEBS, each sample its period in cycles.
	Pebs,
}

impl Sampler {
	/// The backend's name in the run's output.
	pub fn name(self) -> &'static str {
		match self {
			Self::IbsLatency => "AMD IBS op",
			Self::Pebs => "PEBS",
		}
	}
}

/// The sampling periods in cycles, in the order a profile tries them while the kernel stops a
/// CPU's sampling for a while because its interrupts came too fast: the first some 20,000 samples
/// a second at 5 GHz, and each about twice the last up to 8,000,009 (~675 Hz on a 5.4 GHz core,
/// fitting cleanly under a 1,000 Hz `perf_event_max_sample_rate` cap). Fixed periods, since the
/// kernel starts one it adjusts toward a rate at a single cycle, and throttles as such a burst
/// comes in. Prime, so no loop's length divides one and lands every sample on the same instruction.
pub const PERIODS: [u64; 6] = [250_007, 500_009, 1_000_003, 2_000_003, 4_000_037, 8_000_009];

/// Assumed peak CPU clock rate (5 GHz) when sysfs cpufreq cannot report a core's maximum frequency.
pub const ASSUMED_MAX_HZ: u64 = 5_000_000_000;

/// The kernel's `perf_event_max_sample_rate` limit in Hz, when readable on Linux.
pub fn max_sample_rate() -> Option<u64> {
	#[cfg(target_os = "linux")]
	{
		std::fs::read_to_string("/proc/sys/kernel/perf_event_max_sample_rate")
			.ok()?
			.trim()
			.parse()
			.ok()
	}
	#[cfg(not(target_os = "linux"))]
	{
		None
	}
}

/// The highest maximum clock frequency in Hz reported by sysfs cpufreq across `cpus`, when readable.
pub fn cpu_max_hz(cpus: &[usize]) -> Option<u64> {
	#[cfg(target_os = "linux")]
	{
		cpus.iter()
			.filter_map(|&cpu| {
				let read_khz = |name: &str| {
					std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/{name}"))
						.ok()?
						.trim()
						.parse::<u64>()
						.ok()
				};
				read_khz("cpuinfo_max_freq")
					.or_else(|| read_khz("scaling_max_freq"))
					.and_then(|khz| khz.checked_mul(1_000))
			})
			.max()
	}
	#[cfg(not(target_os = "linux"))]
	{
		let _ = cpus;
		None
	}
}

/// The suffix of [`PERIODS`] whose worst-case sample rate at the core's peak clock `max_hz`
/// (defaulting to [`ASSUMED_MAX_HZ`]) stays within `max_sample_rate`, skipping periods that would
/// exceed the kernel cap at peak frequency instead of hitting throttle backoff first. Always
/// retains at least the coarsest period as the final fallback.
pub fn periods_for(max_sample_rate: Option<u64>, max_hz: Option<u64>) -> &'static [u64] {
	let Some(rate) = max_sample_rate else {
		return &PERIODS;
	};
	if rate == 0 {
		return &PERIODS[PERIODS.len() - 1..];
	}
	let hz = max_hz.unwrap_or(ASSUMED_MAX_HZ);
	let min_period = hz.div_ceil(rate);
	let start = PERIODS
		.iter()
		.position(|&period| period >= min_period)
		.unwrap_or(PERIODS.len() - 1);
	&PERIODS[start..]
}

impl Sampling {
	/// The event's name, as perf spells it.
	pub const NAME: &str = "cycles:pp";

	/// `pmu`'s precise cycles, unopened: IBS op's on a host that has it, each sample carrying its
	/// op's raw `IbsOpData` to weigh its tag-to-complete latency, since counting dispatches finds where
	/// ops dispatch, not where they wait; PEBS's otherwise, which weigh their cycles.
	#[cfg(target_os = "linux")]
	fn new(pmu: &Pmu) -> Self {
		let (sampler, raw) = if Path::new(PMUS).join("ibs_op").is_dir() {
			(Sampler::IbsLatency, PERF_SAMPLE_RAW)
		} else {
			(Sampler::Pebs, 0)
		};
		Self {
			sampler,
			attr: Attr {
				kind: PERF_TYPE_HARDWARE,
				size: size_of::<Attr>() as u32,
				// Cycles, of this PMU on a host with several.
				config: u64::from(pmu.extended) << PERF_PMU_TYPE_SHIFT,
				sample_period: PERIODS[0],
				sample_type: PERF_SAMPLE_IP | PERF_SAMPLE_TID | PERF_SAMPLE_PERIOD | raw,
				// Read once a profile ends, to check the PMU ran it whole while it was enabled.
				read_format: PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_TOTAL_TIME_RUNNING,
				flags: DISABLED | PRECISE | WATERMARK,
				wakeup_events: WAKE_AT,
				..Attr::default()
			},
		}
	}

	/// The sampling, once it opened on `pmu`'s first CPU and mapped a ring buffer there.
	#[cfg(target_os = "linux")]
	fn check(self, pmu: &Pmu) -> Result<Self, Unsampled> {
		let cpu = pmu.cpus[0] as i32;
		let fd = self.open(cpu).map_err(|err| Self::refused(&err, &pmu.name))?;
		// SAFETY: the kernel returned a new descriptor, which nothing else owns.
		let fd = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) };
		crate::sampling::Ring::map(fd).map_err(Self::ring_error)?;
		Ok(self)
	}

	#[cfg(target_os = "linux")]
	fn ring_error(error: String) -> Unsampled {
		if error.starts_with("EPERM:") {
			Unsampled::Mlock(error)
		} else {
			Unsampled::Unsupported(error)
		}
	}

	/// The PMU `inspect --native` samples on, and the precise sampling it takes, probed alone: what
	/// reads samples from ring buffers needs none of the counters `bench` reads.
	#[cfg(target_os = "linux")]
	pub fn precise() -> Result<(Pmu, Self), Unsampled> {
		// Arm PMUs can accept precise_ip but deliver imprecise samples.
		if !cfg!(target_arch = "x86_64") {
			return Err(Unsampled::Unsupported(
				"swole inspect --native needs precise sampling on x86_64 Linux (Intel PEBS or AMD IBS)".to_owned(),
			));
		}
		let pmu = Pmu::find().map_err(Unsampled::Unsupported)?;
		let sampling = Self::new(&pmu).check(&pmu)?;
		Ok((pmu, sampling))
	}

	#[cfg(not(target_os = "linux"))]
	pub fn precise() -> Result<(Pmu, Self), Unsampled> {
		Err(Unsampled::Unsupported("sampling is Linux's".to_owned()))
	}

	/// Why the PMU `pmu` refused to open the event with `err`.
	#[cfg(target_os = "linux")]
	fn refused(err: &std::io::Error, pmu: &str) -> Unsampled {
		match err.raw_os_error() {
			Some(EACCES | EPERM) => Unsampled::Denied(err.to_string()),
			_ if unsupported(err) => Unsampled::Unsupported(format!(
				"PMU {pmu} takes no precise samples, as a VM without AMD IBS or Intel PEBS does ({err})"
			)),
			_ => Unsampled::Unsupported(format!("cannot sample {}: {err}", Self::NAME)),
		}
	}

	/// The same event, sampling every `period` cycles.
	pub(crate) fn every(&self, period: u64) -> Self {
		let mut sampling = self.clone();
		sampling.attr.sample_period = period;
		sampling
	}

	/// Opens the event, stopped, on `cpu` whole, owned by the calling thread, which starts and
	/// stops it with the rest of its events; closed on `exec`.
	#[cfg(target_os = "linux")]
	pub(crate) fn open(&self, cpu: i32) -> std::io::Result<i32> {
		traced(&self.attr, cpu)
	}
}

impl Host {
	/// Probes this host's counters for `bench`, on a thread pinned to the PMU's CPUs and with the
	/// same privileges as a measurement.
	pub fn probe() -> Result<Self, String> {
		let pmus = match std::fs::read_dir(PMUS) {
			Ok(entries) => {
				let mut names = entries
					.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
					.collect::<Result<Vec<_>, _>>()
					.map_err(|e| format!("cannot list {PMUS}: {e}"))?;
				names.sort();
				names
			}
			Err(_) => Vec::new(),
		};
		let paranoid = std::fs::read_to_string("/proc/sys/kernel/perf_event_paranoid")
			.ok()
			.map(|text| {
				text.trim()
					.parse()
					.map_err(|_| format!("kernel.perf_event_paranoid is {text:?}, not a number"))
			})
			.transpose()?;
		let perfmon = perfmon()?;
		let perf = Perf::probe(paranoid, perfmon);
		Ok(Self {
			paranoid,
			perfmon,
			pmus,
			perf,
		})
	}

	/// What the probe found, a line each, as the fingerprint hashes it and the run prints it on
	/// Linux, the only host with perf settings and counters for swole.
	pub fn describe(&self) -> String {
		let mut out = String::new();
		let perfmon = if self.perfmon { "yes" } else { "no" };
		let paranoid = self.paranoid.map_or("(none)".to_owned(), |level| level.to_string());
		writeln!(out, "kernel.perf_event_paranoid: {paranoid}").expect("a String takes every write");
		writeln!(out, "CAP_PERFMON: {perfmon}").expect("a String takes every write");
		writeln!(out, "PMUs: {}", self.pmus.join(" ")).expect("a String takes every write");
		match &self.perf {
			Ok(perf) => {
				writeln!(out, "PMU: {} on CPUs {}", perf.pmu.name, list(&perf.pmu.cpus))
					.expect("a String takes every write");
				let names: Vec<&str> = perf.events.iter().map(|event| event.name.as_str()).collect();
				writeln!(out, "perf: {}", names.join(" ")).expect("a String takes every write");
				if !perf.absent.is_empty() {
					writeln!(out, "absent: {}", perf.absent.join(" ")).expect("a String takes every write");
				}
			}
			Err(why) => writeln!(out, "perf: none, {why}").expect("a String takes every write"),
		}
		out
	}
}

/// Whether `bench` supports hardware counters on this target.
pub const COUNTS: bool = cfg!(all(
	target_os = "linux",
	any(target_arch = "x86_64", target_arch = "aarch64"),
	target_env = "gnu",
));

/// Why this runner cannot open the hardware counters on another target.
const COUNTS_REQUIREMENT: &str = "swole supports perf counters only on x86_64 or aarch64 Linux with glibc";

impl Perf {
	/// The counters this host lets swole open, or why none.
	#[cfg(target_os = "linux")]
	fn probe(paranoid: Option<i32>, perfmon: bool) -> Result<Self, String> {
		if !COUNTS {
			return Err(COUNTS_REQUIREMENT.to_owned());
		}
		match paranoid {
			_ if perfmon => {}
			Some(level) if level <= 2 => {}
			Some(level) => {
				return Err(format!(
					"kernel.perf_event_paranoid is {level}, above 2, and swole lacks CAP_PERFMON: grant it as swole's \
					 reference says (https://github.com/kixel-ai/swole/blob/main/docs/reference.md#privileges), or lower the setting"
				));
			}
			None => return Err("this kernel has no perf events".to_owned()),
		}
		let pmu = Pmu::find()?;
		let cpus = pmu.cpus.clone();
		// Pinned as a job is, since a PMU of a hybrid host counts only on its own CPUs.
		std::thread::scope(|scope| {
			scope
				.spawn(|| {
					pin(&cpus).map_err(|e| format!("cannot pin the perf probe to CPUs {}: {e}", list(&cpus)))?;
					Self::fit(pmu)
				})
				.join()
				.expect("the perf probe never panics")
		})
	}

	#[cfg(not(target_os = "linux"))]
	fn probe(_: Option<i32>, _: bool) -> Result<Self, String> {
		Err(COUNTS_REQUIREMENT.to_owned())
	}

	/// Which of [`EVENTS`] `pmu` counts on this thread, failing unless it counts them all at once.
	#[cfg(target_os = "linux")]
	fn fit(pmu: Pmu) -> Result<Self, String> {
		let mut events = Vec::new();
		let mut absent = Vec::new();
		for (name, config) in EVENTS {
			let event = Event::new(&pmu, name, config);
			match trial(std::slice::from_ref(&event)) {
				Ok(true) => events.push(event),
				Ok(false) => return Err(format!("PMU {} cannot schedule {} alone", pmu.name, event.name)),
				// The one counter every count needs: its failure is the host's, not one event's.
				Err(err) if events.is_empty() => return Err(refused(&err)),
				Err(err) if unsupported(&err) => absent.push(name.to_owned()),
				Err(err) => return Err(format!("cannot open a perf counter of {}: {err}", event.name)),
			}
		}
		// One group, so no counter is multiplexed against another and the ratios between them
		// hold; a PMU too small for it, or one another user holds counters of, leaves `bench`
		// timing by wall clock alone, saying why, rather than counting part of the time.
		match trial(&events) {
			Ok(true) => {}
			Ok(false) => {
				let names: Vec<&str> = events.iter().map(|event| event.name.as_str()).collect();
				return Err(format!(
					"PMU {} cannot count {} at once, as when the NMI watchdog or another perf session holds its counters",
					pmu.name,
					names.join(" ")
				));
			}
			Err(err) => return Err(format!("cannot open PMU {}'s counters as one group: {err}", pmu.name)),
		}
		Ok(Self { pmu, events, absent })
	}
}

/// Whether opening an event failed because the PMU lacks it, rather than for want of permission.
#[cfg(target_os = "linux")]
fn unsupported(err: &std::io::Error) -> bool {
	matches!(err.raw_os_error(), Some(ENOENT | EOPNOTSUPP | EINVAL))
}

/// Why the first counter failed to open, and what to change.
#[cfg(target_os = "linux")]
fn refused(err: &std::io::Error) -> String {
	format!(
		"cannot open a perf counter of user-space instructions ({err}): this host exposes no counters to a process, \
		 as a VM without its PMU passed through does"
	)
}

impl Pmu {
	/// The core PMU `bench` times on: Intel's `cpu_core`, else the PMU with the highest-capacity
	/// allowed CPU on heterogeneous Arm, then the most allowed CPUs and first name. Each PMU counts
	/// only on its listed CPUs.
	#[cfg(target_os = "linux")]
	fn find() -> Result<Self, String> {
		Self::find_in(Path::new(PMUS), allowed()?, |cpu| {
			if !cfg!(target_arch = "aarch64") {
				return None;
			}
			let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity");
			std::fs::read_to_string(path).ok()?.trim().parse().ok()
		})
	}

	/// Only compare capacities across clusters where the kernel reports them for all candidates.
	#[cfg(target_os = "linux")]
	fn find_in(root: &Path, allowed: Vec<usize>, capacity: impl Fn(usize) -> Option<u32>) -> Result<Self, String> {
		let mut cores = Vec::new();
		let entries = std::fs::read_dir(root).map_err(|e| format!("cannot list {}: {e}", root.display()))?;
		for entry in entries {
			let dir = entry
				.map_err(|e| format!("cannot list {}: {e}", root.display()))?
				.path();
			// Arm core PMUs and hybrid Intel core PMUs list CPUs. Uncore devices such as
			// Arm CMN instead expose a cpumask of CPUs that can service their interrupts.
			let Ok(list) = std::fs::read_to_string(dir.join("cpus")) else {
				continue;
			};
			let name = dir.file_name().expect("listed").to_string_lossy().into_owned();
			let extended = read(&dir.join("type"))?
				.parse()
				.map_err(|_| format!("{}/type is no perf type", dir.display()))?;
			let cpus: Vec<usize> = cpus(&list)
				.map_err(|err| format!("{}/cpus: {err}", dir.display()))?
				.into_iter()
				.filter(|cpu| allowed.contains(cpu))
				.collect();
			cores.push(Pmu { name, extended, cpus });
		}
		// Break ties by the most allowed CPUs, then the first name.
		cores.sort_by(|a, b| b.cpus.len().cmp(&a.cpus.len()).then(a.name.cmp(&b.name)));
		let preferred = cores
			.iter()
			.position(|pmu| pmu.name == PERFORMANCE && !pmu.cpus.is_empty());
		if let Some(i) = preferred {
			cores.swap(0, i);
		} else if cores.len() > 1 {
			// reserve() times on the last allowed CPU of the chosen PMU.
			let ranks: Option<Vec<_>> = cores
				.iter()
				.filter_map(|pmu| pmu.cpus.last())
				.map(|&cpu| capacity(cpu))
				.collect();
			if let Some(ranks) = ranks
				&& let Some((i, _)) = ranks.iter().enumerate().rev().max_by_key(|&(_, rank)| rank)
			{
				cores.swap(0, i);
			}
		}
		let pmu = match cores.len() {
			0 => Pmu {
				name: "cpu".to_owned(),
				extended: 0,
				cpus: allowed,
			},
			// A host with one names it by its CPU's generic events.
			1 => Pmu {
				extended: 0,
				..cores.remove(0)
			},
			_ => cores.remove(0),
		};
		if pmu.cpus.is_empty() {
			return Err(format!("swole may run on none of the CPUs PMU {} counts on", pmu.name));
		}
		Ok(pmu)
	}
}

/// Pins `command` to `cpus` just before it `exec`s.
pub fn pin_command(command: &mut std::process::Command, cpus: &[usize]) {
	#[cfg(target_os = "linux")]
	{
		use std::os::unix::process::CommandExt;
		let mask = mask(cpus);
		// SAFETY: between fork and exec it makes only one system call, which allocates nothing.
		unsafe {
			command.pre_exec(move || set_affinity(&mask));
		}
	}
	#[cfg(not(target_os = "linux"))]
	let _ = (command, cpus);
}

/// Has `command` run on `cpus`, which the PMU counting `events` must count on, and open `events`
/// on itself just before it `exec`s, as one group, telling the harness how many and how they
/// count: with `every_thread`, every thread the job starts inherits them, rather than only the
/// thread that runs the benchmark counting.
pub fn launch(command: &mut std::process::Command, cpus: &[usize], events: &[Event], every_thread: bool) {
	command.env(COUNTERS, events.len().to_string());
	if every_thread {
		command.env(INHERIT, "1");
	} else {
		command.env_remove(INHERIT);
	}
	#[cfg(target_os = "linux")]
	{
		use std::os::unix::process::CommandExt;
		let mask = mask(cpus);
		// Each event's attributes, built before the fork.
		let attrs: Vec<Attr> = events.iter().map(|event| event.attr(every_thread)).collect();
		// SAFETY: between fork and exec it makes only system calls, which allocate nothing.
		unsafe {
			command.pre_exec(move || {
				set_affinity(&mask)?;
				let mut leader = -1;
				for attr in &attrs {
					// Not closed on exec, so the target holds them; each takes the lowest free
					// descriptor, so the target finds them in this order. The first leads the rest.
					let fd = open(attr, leader, 0)?;
					if leader == -1 {
						leader = fd;
					}
				}
				Ok(())
			});
		}
	}
	#[cfg(not(target_os = "linux"))]
	let _ = (command, cpus);
}

/// What one benchmark's count read: its counters' values in the order swole opened them, whether
/// another thread was there, and the benchmark's loaded libc.
#[derive(Debug, PartialEq)]
pub struct Reading {
	pub name: String,
	pub values: Vec<u64>,
	pub threaded: bool,
	pub libc: Option<String>,
}

/// What a harness target's output says each benchmark it counted with `counters` counters read.
pub fn readings(
	stdout: &[u8],
	counters: usize,
	declared: &mut std::collections::BTreeMap<String, crate::metrics::Throughput>,
) -> Result<Vec<Reading>, String> {
	let mut threads = std::collections::BTreeSet::new();
	let mut libc: Option<String> = None;
	let mut readings = Vec::new();
	for record in protocol::records(stdout) {
		match record? {
			Record::Libc(value) => match &libc {
				Some(previous) if previous != &value => {
					return Err(format!(
						"harness reported conflicting libc identities {previous} and {value}"
					));
				}
				None => libc = Some(value),
				Some(_) => {}
			},
			Record::Threaded(name) => {
				threads.insert(name);
			}
			Record::Throughput(name, value) => crate::metrics::Throughput::agree(declared, name, value)?,
			Record::Counted(counted) => {
				let (name, values) = counted.split(counters)?;
				readings.push(Reading {
					name: name.to_owned(),
					values,
					threaded: false,
					libc: None,
				});
			}
			_ => {}
		}
	}
	for reading in &mut readings {
		reading.threaded = threads.contains(reading.name.as_str());
		reading.libc = libc.clone();
	}
	// A threaded case may skip reading counters that cover only the calling thread.
	for name in threads {
		if !readings.iter().any(|reading| reading.name == name) {
			readings.push(Reading {
				name: name.to_owned(),
				values: Vec::new(),
				threaded: true,
				libc: libc.clone(),
			});
		}
	}
	Ok(readings)
}

/// What a process used over a benchmark's calls, or a sample's, as `getrusage` accounts it. Each
/// count is none where it fell over a window, as macOS lets one, which leaves it unknown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
	pub user_ns: u64,
	pub system_ns: u64,
	/// Whether the CPU time splits into user and system as read: not where either fell over a
	/// window, as macOS lets them, whose CPU time is then all in `system_ns`.
	pub split: bool,
	/// The process's peak resident memory, in bytes.
	pub max_rss: u64,
	/// A Windows harness's page faults and process cycles, in place of the Unix counts.
	pub windows: Option<(u64, u64)>,
	pub minor_faults: Option<u64>,
	pub major_faults: Option<u64>,
	pub voluntary_switches: Option<u64>,
	pub involuntary_switches: Option<u64>,
}

impl Default for Usage {
	fn default() -> Self {
		Self {
			user_ns: 0,
			system_ns: 0,
			split: true,
			max_rss: 0,
			windows: None,
			minor_faults: Some(0),
			major_faults: Some(0),
			voluntary_switches: Some(0),
			involuntary_switches: Some(0),
		}
	}
}

impl Usage {
	/// Decode Unix or Windows process usage.
	pub fn parse(fields: &str) -> Result<Self, String> {
		let unknown = || format!("a harness target printed swole rusage {fields}, which no harness prints");
		let value = |field: &str| field.parse::<u64>().map_err(|_| unknown());
		if let Some(windows) = fields.strip_prefix("windows ") {
			let values = windows.split(' ').map(value).collect::<Result<Vec<_>, _>>();
			let Ok(&[user_ns, system_ns, max_rss, faults, cycles]) = values.as_deref() else {
				return Err(format!("invalid Windows process usage: {fields}"));
			};
			return Ok(Self {
				user_ns,
				system_ns,
				max_rss,
				windows: Some((faults, cycles)),
				..Self::default()
			});
		}
		let values: Vec<&str> = fields.split(' ').collect();
		let [
			user_ns,
			system_ns,
			max_rss,
			minor_faults,
			major_faults,
			voluntary_switches,
			involuntary_switches,
		] = values[..]
		else {
			return Err(unknown());
		};
		// A count that fell over the window, which the harness prints as `-`. A harness from before
		// `-` subtracted a fallen macOS count and wrapped past any count a `long` holds.
		let count = |field: &str| match field {
			"-" => Ok(None),
			field => value(field).map(|count| i64::try_from(count).is_ok().then_some(count)),
		};
		// A user time of `-` is a window whose split is unknown, beside its whole CPU time.
		let (user_ns, split) = match user_ns {
			"-" => (0, false),
			user_ns => (value(user_ns)?, true),
		};
		let (system_ns, max_rss) = (value(system_ns)?, value(max_rss)?);
		let (minor_faults, major_faults) = (count(minor_faults)?, count(major_faults)?);
		let (voluntary_switches, involuntary_switches) = (count(voluntary_switches)?, count(involuntary_switches)?);
		Ok(Self {
			user_ns,
			system_ns,
			split,
			max_rss,
			windows: None,
			minor_faults,
			major_faults,
			voluntary_switches,
			involuntary_switches,
		})
	}

	/// Adds what `other` used, keeping the larger peak.
	pub fn add(&mut self, other: &Self) {
		if let Some((faults, cycles)) = other.windows {
			let total = self.windows.get_or_insert((0, 0));
			total.0 += faults;
			total.1 += cycles;
		}
		self.user_ns += other.user_ns;
		self.system_ns += other.system_ns;
		self.split &= other.split;
		self.max_rss = self.max_rss.max(other.max_rss);
		let add = |total: &mut Option<u64>, other: Option<u64>| *total = total.zip(other).map(|(a, b)| a + b);
		add(&mut self.minor_faults, other.minor_faults);
		add(&mut self.major_faults, other.major_faults);
		add(&mut self.voluntary_switches, other.voluntary_switches);
		add(&mut self.involuntary_switches, other.involuntary_switches);
	}

	/// Each measure over `calls` calls, a call's share of each but the peak, which is the process's,
	/// leaving out each count that fell, and user and system time where their split is unknown.
	pub fn measures(&self, calls: u64) -> Vec<crate::Measure> {
		let per = |value: u64| value as f64 / calls as f64;
		if let Some((faults, cycles)) = self.windows {
			return vec![
				crate::Measure::new("user time", per(self.user_ns), "ns"),
				crate::Measure::new("system time", per(self.system_ns), "ns"),
				crate::Measure::new("peak working set", self.max_rss as f64, "bytes"),
				crate::Measure::new("page faults", per(faults), "faults"),
				crate::Measure::new("process cycles", per(cycles), "cycles"),
			];
		}
		let mut measures = Vec::new();
		if self.split {
			measures.push(crate::Measure::new("user time", per(self.user_ns), "ns"));
			measures.push(crate::Measure::new("system time", per(self.system_ns), "ns"));
		}
		measures.push(crate::Measure::new("max RSS", self.max_rss as f64, "bytes"));
		for (name, count, unit) in self.counts() {
			if let Some(count) = count {
				measures.push(crate::Measure::new(name, per(count), unit));
			}
		}
		measures
	}

	/// The Unix counts by name, with their unit.
	fn counts(&self) -> [(&'static str, Option<u64>, &'static str); 4] {
		[
			("minor faults", self.minor_faults, "faults"),
			("major faults", self.major_faults, "faults"),
			("voluntary switches", self.voluntary_switches, "switches"),
			("involuntary switches", self.involuntary_switches, "switches"),
		]
	}

	/// What `measures`, which [`Usage::measures`] gave for a Unix harness, leave out for a count or
	/// CPU-time split that fell.
	pub fn left_out(measures: &[crate::Measure]) -> Vec<&'static str> {
		let has = |name: &str| measures.iter().any(|measure| measure.name == name);
		if !has("max RSS") {
			return Vec::new();
		}
		let counts = Self::default().counts().map(|(name, ..)| name);
		["user time", "system time"]
			.into_iter()
			.chain(counts)
			.filter(|name| !has(name))
			.collect()
	}
}

/// Each counter's share of a call, its `values` read over `calls` calls, then the instructions a
/// cycle, which the one group's counters divide over the same window.
pub fn measures(events: &[Event], values: &[u64], calls: u64) -> Vec<crate::Measure> {
	let per: Vec<(&str, f64)> = events
		.iter()
		.zip(values)
		.map(|(event, &value)| (event.name.as_str(), value as f64 / calls as f64))
		.collect();
	// Each counts events, as Kixel Quest names the unit.
	let mut out: Vec<crate::Measure> = per
		.iter()
		.map(|&(name, value)| crate::Measure::new(name, value, "events"))
		.collect();
	let find = |name: &str| per.iter().find(|&&(event, _)| event == name).map(|&(_, value)| value);
	if let (Some(instructions), Some(cycles)) = (find("instructions:u"), find("cycles:u"))
		&& cycles > 0.0
	{
		out.push(crate::Measure::new(IPC, instructions / cycles, "instructions/cycle"));
	}
	out
}

/// What `measures` names the instructions a cycle.
const IPC: &str = "IPC:u";

/// Whether `name` is a ratio `measures` derives, which a count leaves out where its denominator
/// counted nothing, unlike a counter, which every count reads.
pub fn derived(name: &str) -> bool {
	name == IPC
}

/// Clears the capabilities swole would hand every program it runs: a wrapper such as NixOS's
/// raises the ones it grants into the ambient set, which survives `exec` into an ordinary
/// program, and a benchmark target must get none.
pub fn drop_ambient() -> Result<(), String> {
	#[cfg(target_os = "linux")]
	{
		// SAFETY: these options take integers alone.
		if unsafe { prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) } != 0 {
			let err = std::io::Error::last_os_error();
			// A kernel before 4.3 has no ambient set to clear.
			if err.raw_os_error() != Some(EINVAL) {
				return Err(format!("cannot clear the ambient capabilities: {err}"));
			}
		}
	}
	Ok(())
}

/// The executable swole runs its own helpers through, SwoleSim's worker among them: itself, or,
/// when it holds file capabilities, the `cargo-swole` beside it, since glibc strips a launch's
/// `LD_LIBRARY_PATH` before such a runner can record it, and no guest should inherit them.
pub fn helper() -> Result<std::path::PathBuf, String> {
	let exe = std::env::current_exe().map_err(|e| format!("cannot locate swole itself: {e}"))?;
	#[cfg(target_os = "linux")]
	if secure(&exe) {
		let companion = exe.with_file_name("cargo-swole");
		if !companion.is_file() {
			return Err(format!(
				"{} holds capabilities, so swole runs its helpers through {}, which is missing: install both of swole's binaries side by side",
				exe.display(),
				companion.display()
			));
		}
		return Ok(companion);
	}
	Ok(exe)
}

/// Whether glibc would strip what a runner `exe` records: it ran in secure
/// mode, or carries file capabilities the kernel ignored, as on a `nosuid` mount.
#[cfg(target_os = "linux")]
fn secure(exe: &std::path::Path) -> bool {
	// SAFETY: getauxval reads the auxiliary vector alone.
	if unsafe { getauxval(AT_SECURE) } != 0 {
		return true;
	}
	capable(exe)
}

/// Whether the file `exe` carries file capabilities, as `setcap` grants them.
#[cfg(target_os = "linux")]
pub fn capable(exe: &std::path::Path) -> bool {
	use std::os::unix::ffi::OsStrExt;
	let Ok(path) = std::ffi::CString::new(exe.as_os_str().as_bytes()) else {
		return false;
	};
	// SAFETY: both names are C strings, and a null buffer of no size only asks the length.
	unsafe { getxattr(path.as_ptr(), c"security.capability".as_ptr(), std::ptr::null_mut(), 0) >= 0 }
}

/// Whether this process holds `CAP_PERFMON` or `CAP_SYS_ADMIN`, by its effective set.
fn perfmon() -> Result<bool, String> {
	let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
		return Ok(false);
	};
	let caps = status
		.lines()
		.find_map(|line| line.strip_prefix("CapEff:"))
		.ok_or("/proc/self/status names no effective capabilities")?;
	let caps = u64::from_str_radix(caps.trim(), 16).map_err(|_| format!("CapEff is {caps:?}"))?;
	Ok(caps & (1 << CAP_PERFMON | 1 << CAP_SYS_ADMIN) != 0)
}

const CAP_SYS_ADMIN: u32 = 21;
const CAP_PERFMON: u32 = 38;

/// A CPU list as the kernel writes one, such as `0-7,16`.
pub fn list(cpus: &[usize]) -> String {
	let mut out = Vec::new();
	let mut i = 0;
	while i < cpus.len() {
		let mut j = i;
		while j + 1 < cpus.len() && cpus[j + 1] == cpus[j] + 1 {
			j += 1;
		}
		out.push(if i == j {
			cpus[i].to_string()
		} else {
			format!("{}-{}", cpus[i], cpus[j])
		});
		i = j + 1;
	}
	out.join(",")
}

fn read(path: &Path) -> Result<String, String> {
	std::fs::read_to_string(path)
		.map(|text| text.trim().to_owned())
		.map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The CPUs a list such as `0-7,16` names.
pub fn cpus(list: &str) -> Result<Vec<usize>, String> {
	let mut cpus = Vec::new();
	for range in list.trim().split(',').filter(|range| !range.is_empty()) {
		let number = |n: &str| n.parse::<usize>().map_err(|_| format!("{list:?} is no CPU list"));
		match range.split_once('-') {
			Some((first, last)) => cpus.extend(number(first)?..=number(last)?),
			None => cpus.push(number(range)?),
		}
	}
	Ok(cpus)
}

/// `perf_event_attr`'s first 96 bytes, `PERF_ATTR_SIZE_VER3`, all a count, a profile, or a trace
/// needs.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Attr {
	pub kind: u32,
	pub size: u32,
	pub config: u64,
	pub sample_period: u64,
	pub sample_type: u64,
	pub read_format: u64,
	pub flags: u64,
	pub wakeup_events: u32,
	pub bp_type: u32,
	pub config1: u64,
	pub config2: u64,
	pub branch_sample_type: u64,
	pub sample_regs_user: u64,
	/// How many bytes of the user stack each sample copies, from its stack pointer.
	pub sample_stack_user: u32,
	pub clockid: i32,
}

const PERF_TYPE_HARDWARE: u32 = 0;
#[cfg(all(test, target_os = "linux"))]
pub(crate) const PERF_TYPE_SOFTWARE: u32 = 1;
/// Where a hardware event's config names the PMU on a host with several.
const PERF_PMU_TYPE_SHIFT: u32 = 32;
const PERF_FORMAT_TOTAL_TIME_ENABLED: u64 = 1;
const PERF_FORMAT_TOTAL_TIME_RUNNING: u64 = 2;
pub(crate) const DISABLED: u64 = 1 << 0;
#[cfg(target_os = "linux")]
const PINNED: u64 = 1 << 2;
/// Wakes a reader by the bytes its ring holds, `wakeup_events` being their count.
pub(crate) const WATERMARK: u64 = 1 << 14;
/// The bytes a ring holds before it wakes its reader: a quarter of a profile's ring, which a
/// reader polling it empties well before the rest fills.
pub(crate) const WAKE_AT: u32 = 64 << 10;
/// `inherit`: every thread and child the task starts from then on counts a copy of the event.
pub(crate) const INHERIT_THREADS: u64 = 1 << 1;
pub(crate) const EXCLUDE_KERNEL: u64 = 1 << 5;
pub(crate) const EXCLUDE_HV: u64 = 1 << 6;
/// `precise_ip` 2, the `:pp` of `cycles:pp`: each sample's instruction pointer is the instruction's
/// own, as AMD's IBS and Intel's PEBS take it, not one some cycles past it.
const PRECISE: u64 = 2 << 15;
/// The instruction pointer of each sample, its process and thread, and the period it stands for.
pub(crate) const PERF_SAMPLE_IP: u64 = 1 << 0;
pub(crate) const PERF_SAMPLE_TID: u64 = 1 << 1;
pub(crate) const PERF_SAMPLE_PERIOD: u64 = 1 << 8;
/// The PMU's raw data for each sample, such as IBS op's registers.
#[cfg(target_os = "linux")]
pub(crate) const PERF_SAMPLE_RAW: u64 = 1 << 10;

#[cfg(target_os = "linux")]
mod sys {
	pub const PERF_FLAG_FD_CLOEXEC: u64 = 1 << 3;
	pub const PERF_EVENT_IOC_ENABLE: u64 = 0x2400;
	pub const PERF_EVENT_IOC_DISABLE: u64 = 0x2401;
	pub const PERF_IOC_FLAG_GROUP: u64 = 1;
	pub const AT_SECURE: u64 = 23;
	pub const PR_CAP_AMBIENT: i32 = 47;
	pub const PR_CAP_AMBIENT_CLEAR_ALL: u64 = 4;
	pub const ENOENT: i32 = 2;
	pub const EPERM: i32 = 1;
	pub const EACCES: i32 = 13;
	pub const EINVAL: i32 = 22;
	pub const EOPNOTSUPP: i32 = 95;
	#[cfg(target_arch = "x86_64")]
	pub const SYS_PERF_EVENT_OPEN: i64 = 298;
	#[cfg(target_arch = "aarch64")]
	pub const SYS_PERF_EVENT_OPEN: i64 = 241;

	unsafe extern "C" {
		pub fn syscall(number: i64, ...) -> i64;
		pub fn ioctl(fd: i32, request: u64, ...) -> i32;
		pub fn prctl(option: i32, ...) -> i32;
		pub fn getauxval(kind: u64) -> u64;
		pub fn getxattr(
			path: *const std::ffi::c_char,
			name: *const std::ffi::c_char,
			value: *mut std::ffi::c_void,
			size: usize,
		) -> isize;
		pub fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
		pub fn sched_getaffinity(pid: i32, size: usize, mask: *mut u64) -> i32;
	}
}

#[cfg(target_os = "linux")]
use sys::*;

/// Opens the counter `attr` of the calling thread, in the group `group` leads, or leading its own
/// at -1.
#[cfg(target_os = "linux")]
fn open(attr: &Attr, group: i32, flags: u64) -> std::io::Result<i32> {
	perf_event_open(attr, 0, -1, group, flags)
}

/// Opens `attr` on `cpu` whole, owned by the calling thread, which starts and stops it with the rest
/// of its events, closed on exec. It makes system calls alone, as between fork and exec.
#[cfg(target_os = "linux")]
pub(crate) fn traced(attr: &Attr, cpu: i32) -> std::io::Result<i32> {
	perf_event_open(attr, -1, cpu, -1, PERF_FLAG_FD_CLOEXEC)
}

/// `perf_event_open(2)`, making the system call alone, as between fork and exec.
#[cfg(target_os = "linux")]
pub(crate) fn perf_event_open(attr: &Attr, pid: i32, cpu: i32, group: i32, flags: u64) -> std::io::Result<i32> {
	#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
	{
		// SAFETY: `attr` is a `perf_event_attr` of the size it states, read during the call.
		let fd = unsafe { syscall(SYS_PERF_EVENT_OPEN, attr as *const Attr, pid, cpu, group, flags) };
		if fd < 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok(fd as i32)
	}
	#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
	{
		let _ = (attr, pid, cpu, group, flags);
		Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			"swole opens perf events on x86_64 and aarch64",
		))
	}
}

/// Checks whether the PMU can schedule a group on the calling thread.
#[cfg(target_os = "linux")]
fn trial(events: &[Event]) -> std::io::Result<bool> {
	use std::fs::File;
	use std::io::Read;
	use std::os::fd::{AsRawFd, FromRawFd};
	let mut fds: Vec<File> = Vec::new();
	for event in events {
		let group = fds.first().map_or(-1, AsRawFd::as_raw_fd);
		let mut attr = event.attr(false);
		// A pinned task group takes precedence over flexible CPU-wide events, which can
		// otherwise make a group that fits the PMU look too large.
		if fds.is_empty() {
			attr.flags |= PINNED;
		}
		let fd = open(&attr, group, PERF_FLAG_FD_CLOEXEC)?;
		// SAFETY: the kernel returned a new descriptor, which nothing else owns.
		fds.push(unsafe { File::from_raw_fd(fd) });
	}
	let leader = fds[0].as_raw_fd();
	// SAFETY: the leader is a perf event descriptor; the flag is an integer.
	if unsafe { ioctl(leader, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: as above.
	if unsafe { ioctl(leader, PERF_EVENT_IOC_DISABLE, PERF_IOC_FLAG_GROUP) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	for (i, mut fd) in fds.iter().enumerate() {
		let mut bytes = [0u8; 24];
		match fd.read(&mut bytes)? {
			// perf_event_open(2) defines EOF on a pinned leader that could not schedule.
			0 if i == 0 => return Ok(false),
			n if n == bytes.len() => {}
			_ => return Err(std::io::ErrorKind::UnexpectedEof.into()),
		}
		let [_, enabled, running] =
			std::array::from_fn(|i| u64::from_ne_bytes(bytes[i * 8..i * 8 + 8].try_into().expect("8 bytes")));
		if running == 0 || running != enabled {
			return Ok(false);
		}
	}
	Ok(true)
}

/// Pins the calling thread to `cpus`.
#[cfg(target_os = "linux")]
pub(crate) fn pin(cpus: &[usize]) -> std::io::Result<()> {
	set_affinity(&mask(cpus))
}

/// Runs `f` on `cpus`, restoring the caller's affinity before returning.
#[cfg(target_os = "linux")]
pub(crate) fn with_affinity<T>(cpus: &[usize], f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
	let original = allowed()?;
	pin(cpus).map_err(|e| format!("cannot pin to CPUs {}: {e}", list(cpus)))?;
	let result = f();
	// Restore even when the probe itself failed, so a diagnostic cannot leave this process narrowed.
	pin(&original).map_err(|e| format!("cannot restore CPU affinity: {e}"))?;
	result
}

/// Pins the calling thread to the CPUs of `mask`, making the system call alone, as between fork
/// and exec.
#[cfg(target_os = "linux")]
fn set_affinity(mask: &[u64]) -> std::io::Result<()> {
	// SAFETY: the mask is as large as it says.
	if unsafe { sched_setaffinity(0, mask.len() * 8, mask.as_ptr()) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	Ok(())
}

/// The affinity mask of `cpus`.
fn mask(cpus: &[usize]) -> Vec<u64> {
	let mut mask = vec![0u64; cpus.iter().max().map_or(1, |max| max / 64 + 1)];
	for cpu in cpus {
		mask[cpu / 64] |= 1 << (cpu % 64);
	}
	mask
}

/// The CPUs swole may run on.
#[cfg(target_os = "linux")]
pub fn allowed() -> Result<Vec<usize>, String> {
	let mut mask = [0u64; 64];
	// SAFETY: the mask is as large as it says.
	if unsafe { sched_getaffinity(0, size_of_val(&mask), mask.as_mut_ptr()) } != 0 {
		return Err(format!(
			"cannot read the CPUs swole may run on: {}",
			std::io::Error::last_os_error()
		));
	}
	Ok((0..mask.len() * 64)
		.filter(|cpu| mask[cpu / 64] & 1 << (cpu % 64) != 0)
		.collect())
}

#[cfg(test)]
mod test;
