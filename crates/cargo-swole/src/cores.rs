//! The physical core a `bench` run times on, leased from every other swole run on the host.
//!
//! A run leases one physical core with an open file description lock on a file in [`LEASES`],
//! which the run releases itself and the kernel drops however the run ends, and times every benchmark on the core's first
//! hardware thread. No other swole run uses any of the core's threads while the lease is held, so
//! two runs never share a core or contend through its SMT sibling. The lease keeps other swole
//! runs off the core, not the host's other processes: only the kernel's isolated CPUs keep those
//! off, which the run says.
//!
//! Where swole may write the core's cpufreq policy, it switches it to the `performance` governor
//! for the run, recording what it changed first in a journal beside the lease that only the run's
//! user may write, and restores it on exit or on SIGINT, SIGTERM, or SIGHUP; the next run of that
//! user to lease the core restores what a run killed outright left behind.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::perf;

/// Where every swole run on the host leases cores: a tmpfs every user may write, which a reboot
/// empties as it resets every governor.
const LEASES: &str = "/dev/shm/swole";

/// Where the kernel describes each CPU.
const SYS: &str = "/sys/devices/system/cpu";

/// The governor a run times under, where swole may set it.
const PERFORMANCE: &str = "performance";

/// The files of a cpufreq policy swole changes, restored in this order: the governor first, since
/// a driver such as `amd-pstate-epp` refuses an energy preference under `performance`.
const TUNED: [&str; 2] = ["scaling_governor", "energy_performance_preference"];

/// The physical core a run holds, and the CPU it times on.
pub struct Reservation {
	cpu: usize,
	/// Every hardware thread of its core, which no other swole run uses meanwhile.
	core: Vec<usize>,
	/// Every core the run may time on, its own among them, each its hardware threads.
	cores: Vec<Vec<usize>>,
	/// The CPUs swole may run on, which a spread stays within though it leases whole cores.
	candidates: Vec<usize>,
	/// Where the leases of `cores` are.
	leases: PathBuf,
	/// The kernel's CPUs, as `/sys/devices/system/cpu` describes them.
	sys: PathBuf,
	/// Whether the kernel keeps the CPU out of scheduler load balancing (`isolcpus`).
	isolated: bool,
	/// Whether swole may set the core's governor, whatever the run then did.
	cpufreq: Cpufreq,
	governor: Governor,
	/// What to write back on drop, before the lease's lock is released.
	restore: Option<Box<Restore>>,
	#[expect(dead_code, reason = "held for its lock, released after the restore")]
	lease: Lease,
}

/// The CPUs a threaded benchmark runs on, and the leases of the cores it holds beyond the run's own.
pub struct Spread {
	pub cpus: Vec<usize>,
	leases: Vec<Lease>,
}

/// A core's lease, held while its lock is.
struct Lease(File);

impl Lease {
	/// Locks the lease of `core` in `dir` unless another run holds it.
	fn take(dir: &Path, core: &[usize]) -> Result<Option<Self>, String> {
		let file = open(dir, core, "")?;
		let free = setlk(&file, F_WRLCK).map_err(|e| format!("cannot lease core {}: {e}", core[0]))?;
		Ok(free.then_some(Self(file)))
	}

	/// Marks `core`, whose lease the run holds, as waiting in a spread for one of the cores whose
	/// first threads are `eligible`, until the marker drops. The list is written before the lock,
	/// so a run that sees the lock reads it whole.
	fn wait(dir: &Path, core: &[usize], eligible: &[usize]) -> Result<Self, String> {
		let wait = Self(open(dir, core, "wait")?);
		wait.publish(core, eligible)?;
		wait.relock(core)?;
		Ok(wait)
	}

	/// Replaces the cores a waiting marker lists. The write and the trim after it are two calls
	/// that tear the list between them, so the lock is dropped first and retaken after: a reader
	/// trusts a list only where the lock covers it (see `holder`).
	fn republish(&self, core: &[usize], eligible: &[usize]) -> Result<(), String> {
		setlk(&self.0, F_UNLCK).map_err(|e| format!("cannot mark core {} waiting: {e}", core[0]))?;
		self.publish(core, eligible)?;
		self.relock(core)
	}

	fn relock(&self, core: &[usize]) -> Result<(), String> {
		if setlk(&self.0, F_WRLCK).map_err(|e| format!("cannot mark core {} waiting: {e}", core[0]))? {
			return Ok(());
		}
		Err(format!(
			"another run marks core {} waiting, which only its lease's holder does",
			core[0]
		))
	}

	/// Writes the cores a marker lists, ended by `;`. One write replaces the list without a trim
	/// after it, so a reader never lands between the two calls; whatever an older, longer list
	/// leaves past the `;` is ignored.
	fn publish(&self, core: &[usize], eligible: &[usize]) -> Result<(), String> {
		use std::os::unix::fs::FileExt;
		let list: Vec<String> = eligible.iter().map(usize::to_string).collect();
		let list = list.join(" ") + ";";
		self.0
			.write_all_at(list.as_bytes(), 0)
			.map_err(|e| format!("cannot mark core {} waiting: {e}", core[0]))
	}
}

impl Drop for Lease {
	/// Unlocks before the close, since a child forked meanwhile holds a copy of the descriptor
	/// until it `exec`s, which would hold the lock past the close until then.
	fn drop(&mut self) {
		if let Err(e) = setlk(&self.0, F_UNLCK) {
			eprintln!("swole: cannot release a core's lease, which closing it releases instead: {e}");
		}
	}
}

/// The cpufreq governor a run times under.
enum Governor {
	/// The CPU has no cpufreq policy, as in many VMs.
	Absent,
	/// The host's own, and why swole left it.
	Kept { governor: String, why: String },
	/// `performance`, which swole set for the run in place of `was`.
	Set { was: String },
}

impl Reservation {
	/// The CPU every benchmark process runs on.
	pub fn cpu(&self) -> usize {
		self.cpu
	}

	/// Whether swole may set the core's governor.
	pub fn cpufreq(&self) -> &Cpufreq {
		&self.cpufreq
	}

	/// The governor active while the run times, as the fingerprint names it.
	pub fn governor(&self) -> &str {
		match &self.governor {
			Governor::Absent => "none",
			Governor::Kept { governor, .. } => governor,
			Governor::Set { .. } => PERFORMANCE,
		}
	}

	/// The CPUs a benchmark that runs other threads spreads over instead, since one CPU would
	/// serialize them: its own core's, and every other core no other swole run leases now, each
	/// leased until the spread drops.
	///
	/// A spread of fewer than two CPUs, as on a host without SMT while other runs lease every other
	/// core, would fail a benchmark that checks at setup that it may use the host's CPUs, so this
	/// waits for another core's lease instead, since a threaded benchmark must never time beside
	/// another run. A host swole may use one CPU of in all gets that one CPU, which no wait helps.
	///
	/// Runs that each hold a core and wait for another, in a cycle, would wait forever, so a run
	/// that finds itself on the last core of such a cycle on two passes in a row fails, which frees
	/// its core for the rest.
	pub fn spread(&self) -> Result<Spread, String> {
		let mut spread = Spread {
			cpus: self.core.clone(),
			leases: Vec::new(),
		};
		// The first threads of the cores that joined the spread, and of those that cannot.
		let mut joined: Vec<usize> = Vec::new();
		let mut skipped: Vec<usize> = Vec::new();
		let mut waiting: Option<Lease> = None;
		// The first threads of the cores this run may still spread over beyond its own, which its
		// marker lists.
		let mut eligible: Vec<usize> = Vec::new();
		// Whether the last pass found this run the last of a cycle of waiters.
		let mut stalled = false;
		let mut pause = Duration::from_millis(10);
		loop {
			// Whether another run leases a core not yet in the spread.
			let mut held = false;
			for core in self.cores.iter().filter(|core| **core != self.core) {
				if joined.contains(&core[0]) || skipped.contains(&core[0]) {
					continue;
				}
				let Some(lease) = Lease::take(&self.leases, core)? else {
					held = true;
					continue;
				};
				// A killed run's changed governor would otherwise outlive this run on a core it
				// never times on, since a run leases such a core last. A core whose journal this run
				// cannot replay, such as one naming a policy its sysfs view lacks, only drops out of
				// the spread, since timing never needs it; its journal stays for a later run.
				let journal = self.leases.join(format!("core{}.restore", core[0]));
				if let Err(err) = recover(&self.sys, core, &journal) {
					eprintln!("swole: leaving core {} out of the spread: {err}", core[0]);
					skipped.push(core[0]);
					continue;
				}
				joined.push(core[0]);
				spread.cpus.extend(core);
				spread.leases.push(lease);
			}
			spread.cpus.retain(|cpu| self.candidates.contains(cpu));
			spread.cpus.sort_unstable();
			spread.cpus.dedup();
			if spread.cpus.len() >= 2 || self.candidates.len() < 2 || !held {
				return Ok(spread);
			}
			let now: Vec<usize> = self
				.cores
				.iter()
				.map(|core| core[0])
				.filter(|first| *first != self.core[0] && !skipped.contains(first))
				.collect();
			if let Some(waiting) = &waiting
				&& now != eligible
			{
				waiting.republish(&self.core, &now)?;
			}
			eligible = now;
			if waiting.is_none() {
				eprintln!(
					"swole: other swole runs lease every other core swole may time on, so waiting for one to \
					 spread a threaded benchmark over more than CPU {}",
					self.cpu
				);
				waiting = Some(Lease::wait(&self.leases, &self.core, &eligible)?);
			}
			let cycle = cycle(&self.leases, self.core[0], &eligible);
			if cycle.contains(&self.core[0]) && cycle.iter().all(|first| *first <= self.core[0]) {
				if stalled {
					return Err(format!(
						"swole runs on cores {} each wait for a second one the others hold, so this run, whose \
						 core {} is the last of them, gives its core up for the others to finish; run fewer swole \
						 benchmarks at once than the host has cores",
						perf::list(&cycle),
						self.core[0]
					));
				}
				stalled = true;
			} else {
				stalled = false;
			}
			std::thread::sleep(pause);
			pause = (pause * 2).min(Duration::from_secs(1));
		}
	}

	/// What the run holds, in a line.
	pub fn describe(&self) -> String {
		let others = if self.isolated {
			"which the kernel keeps out of scheduler load balancing"
		} else {
			"which other processes may still share"
		};
		let governor = match &self.governor {
			Governor::Absent => "no cpufreq governor".to_owned(),
			Governor::Kept { governor, why } => format!("governor {governor}, {why}"),
			Governor::Set { was } => format!("governor {PERFORMANCE} until swole exits, in place of {was}"),
		};
		format!(
			"timing on CPU {}, its core (CPUs {}) leased from other swole runs, {others}; {governor}",
			self.cpu,
			perf::list(&self.core)
		)
	}
}

impl Drop for Reservation {
	fn drop(&mut self) {
		if let Some(restore) = self.restore.take() {
			signals::disarm();
			if let Err(err) = restore.apply() {
				eprintln!("swole: {err}");
			}
		}
	}
}

/// Leases a physical core of `pmu`'s CPUs, or without counters of the performance cores swole may
/// run on, waiting for one when other swole runs hold them all, and sets its governor where
/// swole may.
pub fn reserve(pmu: Option<&perf::Pmu>) -> Result<Option<Reservation>, String> {
	let candidates = match pmu {
		Some(pmu) => pmu.cpus.clone(),
		None => performance()?,
	};
	reserve_in(Path::new(SYS), Path::new(LEASES), &candidates).map(Some)
}

/// The CPUs swole may run on, only the performance cores' on a hybrid Intel host that lets it run
/// on one.
fn performance() -> Result<Vec<usize>, String> {
	let allowed = perf::allowed()?;
	let path = Path::new(perf::PMUS).join(perf::PERFORMANCE).join("cpus");
	let Ok(list) = std::fs::read_to_string(&path) else {
		return Ok(allowed);
	};
	let cores: Vec<usize> = perf::cpus(&list)
		.map_err(|err| format!("{}: {err}", path.display()))?
		.into_iter()
		.filter(|cpu| allowed.contains(cpu))
		.collect();
	Ok(if cores.is_empty() { allowed } else { cores })
}

/// [`reserve`] with the kernel's CPUs described under `sys` and leases in `leases`.
fn reserve_in(sys: &Path, leases: &Path, candidates: &[usize]) -> Result<Reservation, String> {
	let cores = cores(sys, candidates)?;
	let (core, lease) = lease(leases, &cores)?;
	let journal = leases.join(format!("core{}.restore", core[0]));
	recover(sys, &core, &journal)?;
	let cpu = *core
		.iter()
		.find(|cpu| candidates.contains(cpu))
		.expect("a core holds a candidate");
	let isolated = match std::fs::read_to_string(sys.join("isolated")) {
		Ok(list) => perf::cpus(&list)?.contains(&cpu),
		Err(_) => false,
	};
	let cpufreq = eligible(sys, &core, cpu)?;
	let (governor, restore) = tune(sys, &core, cpu, &cpufreq, &journal)?;
	Ok(Reservation {
		cpu,
		core,
		cores,
		candidates: candidates.to_owned(),
		leases: leases.to_owned(),
		sys: sys.to_owned(),
		isolated,
		cpufreq,
		governor,
		restore,
		lease,
	})
}

/// The physical cores of `candidates`, each its hardware threads, the last core first, so a run
/// leaves the first, where the kernel does most of its own work, for last.
fn cores(sys: &Path, candidates: &[usize]) -> Result<Vec<Vec<usize>>, String> {
	let mut cores: Vec<Vec<usize>> = Vec::new();
	for &cpu in candidates {
		let path = sys.join(format!("cpu{cpu}/topology/thread_siblings_list"));
		let list = std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
		let mut threads = perf::cpus(&list).map_err(|err| format!("{}: {err}", path.display()))?;
		threads.sort_unstable();
		if !threads.contains(&cpu) {
			return Err(format!("{} leaves out CPU {cpu} itself", path.display()));
		}
		if !cores.contains(&threads) {
			cores.push(threads);
		}
	}
	if cores.is_empty() {
		return Err("swole may run on no CPU to time on".to_owned());
	}
	cores.sort_by_key(|threads| std::cmp::Reverse(threads[0]));
	Ok(cores)
}

/// Leases the first of `cores` no other swole run holds, trying them all again until one is free
/// when other runs hold every one: the core, and its lease's file, locked.
fn lease(leases: &Path, cores: &[Vec<usize>]) -> Result<(Vec<usize>, Lease), String> {
	shared(leases)?;
	let mut pause = Duration::from_millis(10);
	loop {
		for core in cores {
			if let Some(lease) = Lease::take(leases, core)? {
				return Ok((core.clone(), lease));
			}
		}
		// No lock waits on any one of several, and a run may free any core, even one another
		// run's threaded benchmark holds only for a while.
		if pause == Duration::from_millis(10) {
			eprintln!("swole: other swole runs lease every core swole may time on, so waiting for one");
		}
		std::thread::sleep(pause);
		pause = (pause * 2).min(Duration::from_secs(1));
	}
}

/// `l_type`s of an open file description's lock: the write lock, and none.
const F_WRLCK: i16 = 1;
const F_UNLCK: i16 = 2;

/// Sets the lock of all of `file` for its open file description to `l_type`, which every
/// descriptor of it shares and the kernel releases with the last, unless another holds it:
/// whether it was free.
fn setlk(file: &File, l_type: i16) -> std::io::Result<bool> {
	lock(file, F_OFD_SETLK, l_type)
}

/// Whether another open file description holds a lock on `file`, which asking takes none of.
fn locked(file: &File) -> std::io::Result<bool> {
	Ok(!lock(file, F_OFD_GETLK, F_WRLCK)?)
}

const F_OFD_GETLK: i32 = 36;
const F_OFD_SETLK: i32 = 37;

/// `fcntl` of an open file description's lock over all of `file`: `F_OFD_SETLK` returns whether
/// it took `l_type`, `F_OFD_GETLK` whether it could.
fn lock(file: &File, command: i32, l_type: i16) -> std::io::Result<bool> {
	/// `struct flock`, which an open file description's lock takes with `l_pid` 0.
	#[repr(C)]
	struct Flock {
		l_type: i16,
		l_whence: i16,
		l_start: i64,
		l_len: i64,
		l_pid: i32,
	}
	const EAGAIN: i32 = 11;
	const EACCES: i32 = 13;
	const EINTR: i32 = 4;
	unsafe extern "C" {
		fn fcntl(fd: i32, command: i32, ...) -> i32;
	}
	loop {
		let mut flock = Flock {
			l_type,
			l_whence: 0,
			l_start: 0,
			l_len: 0,
			l_pid: 0,
		};
		// SAFETY: a descriptor of `file`, and a `struct flock` the call reads and may write.
		let result = unsafe { fcntl(std::os::fd::AsRawFd::as_raw_fd(file), command, &mut flock as *mut Flock) };
		if result == 0 {
			// `F_OFD_GETLK` leaves `l_type` `F_UNLCK` where no lock conflicts.
			return Ok(command == F_OFD_SETLK || flock.l_type == F_UNLCK);
		}
		let err = std::io::Error::last_os_error();
		match err.raw_os_error() {
			Some(EAGAIN | EACCES) => return Ok(false),
			Some(EINTR) => {}
			_ => return Err(err),
		}
	}
}

/// Creates `dir` for every user's leases, as `/tmp` is shared, when no run has yet.
fn shared(dir: &Path) -> Result<(), String> {
	use std::os::unix::fs::PermissionsExt;
	match std::fs::create_dir(dir) {
		Ok(()) => std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o1777))
			.map_err(|e| format!("cannot share {}: {e}", dir.display())),
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
			let meta = std::fs::symlink_metadata(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
			if !meta.is_dir() {
				return Err(format!("{} is no directory to lease cores in", dir.display()));
			}
			Ok(())
		}
		Err(e) => Err(format!("cannot create {}: {e}", dir.display())),
	}
}

/// What holds the core whose first thread is `first`, read without taking or creating anything,
/// since another user's run may be creating a file as this reads.
enum Holder {
	/// No run, as far as its lease says.
	Free,
	/// A run that waits for none, or whose marker this run cannot read.
	Running,
	/// A run that waits for one of these cores' first threads.
	Waiting(Vec<usize>),
}

fn holder(dir: &Path, first: usize) -> Holder {
	let locked_file = |name: String| {
		File::open(dir.join(name))
			.ok()
			.filter(|file| locked(file).unwrap_or(false))
	};
	if locked_file(format!("core{first}")).is_none() {
		return Holder::Free;
	}
	let Some(marker) = locked_file(format!("core{first}.wait")) else {
		return Holder::Running;
	};
	// One read call, since a rewrite between two would give a list that is neither. The list is
	// what precedes the first `;`, and a marker without one has no list yet.
	let mut buf = [0; 4096];
	let Ok(len) = std::os::unix::fs::FileExt::read_at(&marker, &mut buf, 0) else {
		return Holder::Running;
	};
	let Some(list) = String::from_utf8_lossy(&buf[..len])
		.split_once(';')
		.map(|(list, _)| list.to_owned())
	else {
		return Holder::Running;
	};
	list.split_whitespace()
		.map(str::parse)
		.collect::<Result<_, _>>()
		.map_or(Holder::Running, Holder::Waiting)
}

/// The cores of the cycle of waiters the run on the core whose first thread is `me`, waiting for
/// one of `eligible`, is in, none if it is in none. A cycle's runs each wait for a core another's
/// holds, so none ever gets one unless one gives its core up; a waiter on a free core or a running
/// one is in no cycle, and nor is one that only waits on a cycle, which resolves itself.
fn cycle(dir: &Path, me: usize, eligible: &[usize]) -> Vec<usize> {
	let mut waiters: Vec<(usize, Vec<usize>)> = vec![(me, eligible.to_vec())];
	let mut next = 0;
	while next < waiters.len() {
		for core in waiters[next].1.clone() {
			if waiters.iter().all(|(first, _)| *first != core)
				&& let Holder::Waiting(list) = holder(dir, core)
			{
				waiters.push((core, list));
			}
		}
		next += 1;
	}
	// The largest set whose waiters want only each other's cores, since any other can get one.
	loop {
		let cores: Vec<usize> = waiters.iter().map(|(first, _)| *first).collect();
		let before = waiters.len();
		waiters.retain(|(_, list)| list.iter().all(|core| cores.contains(core)));
		if waiters.len() == before {
			break;
		}
	}
	// What each waiter reaches by one or more of the cores it waits for.
	let reach = |from: usize| {
		let mut seen: Vec<usize> = Vec::new();
		let mut pending = vec![from];
		while let Some(first) = pending.pop() {
			if let Some((_, list)) = waiters.iter().find(|(core, _)| *core == first) {
				for core in list {
					if !seen.contains(core) {
						seen.push(*core);
						pending.push(*core);
					}
				}
			}
		}
		seen
	};
	if !reach(me).contains(&me) {
		return Vec::new();
	}
	let mut cycle: Vec<usize> = reach(me)
		.into_iter()
		.filter(|first| reach(*first).contains(&me))
		.collect();
	// One that waits on a core outside it gets out when that cycle breaks, which its own runs do.
	let sink = waiters
		.iter()
		.filter(|(first, _)| cycle.contains(first))
		.all(|(_, list)| list.iter().all(|core| cycle.contains(core)));
	if !sink {
		return Vec::new();
	}
	cycle.sort_unstable();
	cycle
}

/// Opens the file of `core` named by its first thread and `kind`, which every user may lock: the
/// lease's own when `kind` is empty.
fn open(dir: &Path, core: &[usize], kind: &str) -> Result<File, String> {
	use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
	let path = dir.join(if kind.is_empty() {
		format!("core{}", core[0])
	} else {
		format!("core{}.{kind}", core[0])
	});
	let failed = |e: std::io::Error| format!("cannot open {}: {e}", path.display());
	loop {
		match File::options().read(true).write(true).open(&path) {
			Ok(file) => {
				// The directory's owner may put a link in a file's place, which a write must not follow.
				use std::os::unix::fs::MetadataExt;
				let same = std::fs::symlink_metadata(&path).and_then(|link| {
					file.metadata()
						.map(|meta| link.is_file() && (link.dev(), link.ino()) == (meta.dev(), meta.ino()))
				});
				return match same {
					Ok(true) => Ok(file),
					Ok(false) => Err(format!("{} is no file swole leased", path.display())),
					Err(e) => Err(failed(e)),
				};
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
			Err(e) => return Err(failed(e)),
		}
		// Opened without creating above, since a sticky directory refuses to create over another
		// user's file; created only where none is, so a race with another run retries the open.
		match File::options()
			.read(true)
			.write(true)
			.create_new(true)
			.mode(0o666)
			.open(&path)
		{
			Ok(file) => {
				file.set_permissions(std::fs::Permissions::from_mode(0o666))
					.map_err(failed)?;
				return Ok(file);
			}
			Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
			Err(e) => return Err(failed(e)),
		}
	}
}

/// What swole changed in cpufreq policies, each file and what it held, and the journal recording
/// them, which a signal handler restores through.
struct Restore {
	entries: Vec<(std::ffi::CString, Vec<u8>)>,
	journal: std::ffi::CString,
}

impl Restore {
	/// The record a journal holds: a line a file, its path and what it held.
	fn record(&self) -> String {
		self.entries
			.iter()
			.map(|(path, value)| {
				format!(
					"{}\t{}\n",
					path.to_str().expect("a sysfs path is UTF-8"),
					std::str::from_utf8(value).expect("a governor is UTF-8")
				)
			})
			.collect()
	}

	/// Writes each file back, then removes the journal, which stays for the next run on failure.
	fn apply(&self) -> Result<(), String> {
		for (path, value) in &self.entries {
			let path = Path::new(path.to_str().expect("a sysfs path is UTF-8"));
			std::fs::write(path, value).map_err(|e| {
				format!(
					"cannot restore {} to {}: {e}; the next swole run to lease its core retries",
					path.display(),
					String::from_utf8_lossy(value)
				)
			})?;
		}
		let journal = Path::new(self.journal.to_str().expect("a journal's path is UTF-8"));
		std::fs::remove_file(journal).map_err(|e| format!("cannot remove {}: {e}", journal.display()))
	}
}

/// Restores what `journal` says a run killed outright left on `core`, before this run reads the
/// policy as the host's.
fn recover(sys: &Path, core: &[usize], journal: &Path) -> Result<(), String> {
	use std::os::unix::fs::MetadataExt;
	unsafe extern "C" {
		fn geteuid() -> u32;
	}
	let read = |e: std::io::Error| format!("cannot read {}: {e}", journal.display());
	// SAFETY: takes no arguments.
	let euid = unsafe { geteuid() };
	// Only a journal the run's own user wrote is replayed, so no other user steers what it writes,
	// and the run can remove what it replays. The owner is checked before opening, since another
	// user's journal may not be readable.
	let owner = match std::fs::symlink_metadata(journal) {
		Ok(meta) if meta.is_file() => meta.uid(),
		Ok(_) => return Err(format!("{} is no journal swole wrote", journal.display())),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
		Err(e) => return Err(read(e)),
	};
	let Some(mut file) = owned_journal(journal, core[0], owner, euid)? else {
		return Ok(());
	};
	let mut record = String::new();
	std::io::Read::read_to_string(&mut file, &mut record).map_err(read)?;
	// A policy shared with another core is one tuning never changes, as another run may time there.
	let mut policies = Vec::new();
	for policy in policies_of(sys, core)? {
		let related = words(&std::fs::read_to_string(policy.join("related_cpus")).map_err(read)?)?;
		if related.iter().all(|cpu| core.contains(cpu)) {
			policies.push(policy);
		}
	}
	let mut entries = Vec::new();
	for line in record.lines() {
		let (path, value) = line
			.split_once('\t')
			.ok_or_else(|| format!("{} records {line:?}, no file and value", journal.display()))?;
		let path = Path::new(path);
		let tuned = path
			.parent()
			.is_some_and(|policy| policies.iter().any(|own| own == policy))
			&& path
				.file_name()
				.and_then(|name| name.to_str())
				.is_some_and(|name| TUNED.contains(&name));
		let word = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
		if !tuned || !word {
			return Err(format!(
				"{} records {line:?}, which swole never changes",
				journal.display()
			));
		}
		entries.push((cstring(path), value.as_bytes().to_vec()));
	}
	let restore = Restore {
		entries,
		journal: cstring(journal),
	};
	// One swole may write a policy another may not; the run then times under what it finds.
	match restore.apply() {
		Ok(()) => eprintln!("swole: restored the cpufreq policy a killed swole run left changed"),
		Err(err) => eprintln!("swole: a killed swole run left a cpufreq policy changed, and {err}"),
	}
	Ok(())
}

/// Opens a journal only for the user who owned it at lookup and still owns the opened file.
fn owned_journal(journal: &Path, cpu: usize, owner: u32, euid: u32) -> Result<Option<File>, String> {
	use std::os::unix::fs::MetadataExt;
	let read = |e: std::io::Error| format!("cannot read {}: {e}", journal.display());
	if owner != euid {
		eprintln!(
			"swole: another user's swole run was killed with core {}'s governor changed, which its journal {} \
			 records and that user's next run restores",
			cpu,
			journal.display()
		);
		return Ok(None);
	}
	// Whoever owns the lease directory may swap the journal since, so the opened file must still be
	// the run's own.
	let file = File::open(journal).map_err(read)?;
	if file.metadata().map_err(read)?.uid() != euid {
		return Err(format!("{} changed owner while swole read it", journal.display()));
	}
	Ok(Some(file))
}

/// Sets `performance` on every cpufreq policy of `core`, recording in `journal` what each held
/// first, where every one is the core's alone and swole may write it: the governor the run times
/// under on `cpu`, and what to restore.
fn tune(
	sys: &Path,
	core: &[usize],
	cpu: usize,
	cpufreq: &Cpufreq,
	journal: &Path,
) -> Result<(Governor, Option<Box<Restore>>), String> {
	let read = |path: &Path| {
		std::fs::read_to_string(path)
			.map(|text| text.trim().to_owned())
			.map_err(|e| format!("cannot read {}: {e}", path.display()))
	};
	let why = match cpufreq {
		Cpufreq::Absent => return Ok((Governor::Absent, None)),
		Cpufreq::Writable => None,
		Cpufreq::Shared(other) => Some(format!(
			"since its cpufreq policy also sets CPU {other}, which another run may time on"
		)),
		Cpufreq::NoPerformance(_) => Some(format!("since its cpufreq driver has no {PERFORMANCE} governor")),
		Cpufreq::Denied(path) => Some(format!(
			"since swole may not write {}: grant it as swole's reference says (https://github.com/kixel-ai/swole/blob/main/docs/reference.md#cores)",
			path.display()
		)),
	};
	let governor = read(&sys.join(format!("cpu{cpu}/cpufreq")).join(TUNED[0]))?;
	let kept = |why: String| -> Result<(Governor, Option<Box<Restore>>), String> {
		Ok((
			Governor::Kept {
				governor: governor.clone(),
				why,
			},
			None,
		))
	};
	if let Some(why) = why {
		return kept(why);
	}
	let policies = policies_of(sys, core)?;
	let mut entries = Vec::new();
	for policy in &policies {
		for path in tuned(policy) {
			entries.push((cstring(&path), read(&path)?.into_bytes()));
		}
	}
	let governors: Vec<String> = policies
		.iter()
		.map(|policy| read(&policy.join(TUNED[0])))
		.collect::<Result<_, _>>()?;
	if governors.iter().all(|governor| governor == PERFORMANCE) {
		return kept("as the host set it".to_owned());
	}
	let restore = Box::new(Restore {
		entries,
		journal: cstring(journal),
	});
	// Recorded before anything changes, so a run killed at any point leaves what to restore, in a
	// file of the run's user alone, which other users of the shared directory cannot replace.
	let created = {
		use std::os::unix::fs::OpenOptionsExt;
		File::options().write(true).create_new(true).mode(0o644).open(journal)
	};
	let mut file = match created {
		Ok(file) => file,
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
			return kept(format!(
				"since another user's killed swole run left its governor changed, as {} records",
				journal.display()
			));
		}
		Err(e) => return Err(format!("cannot create {}: {e}", journal.display())),
	};
	file.write_all(restore.record().as_bytes())
		.map_err(|e| format!("cannot write {}: {e}", journal.display()))?;
	signals::arm(&restore);
	for policy in &policies {
		let path = policy.join(TUNED[0]);
		if let Err(e) = std::fs::write(&path, PERFORMANCE) {
			signals::disarm();
			let undone = restore.apply().err().map_or(String::new(), |err| format!("; {err}"));
			return Err(format!("cannot write {}: {e}{undone}", path.display()));
		}
	}
	Ok((Governor::Set { was: governor }, Some(restore)))
}

/// The cpufreq policies of `core`'s CPUs, each its directory once, none for a CPU without one.
fn policies_of(sys: &Path, core: &[usize]) -> Result<Vec<PathBuf>, String> {
	let mut policies: Vec<PathBuf> = Vec::new();
	for cpu in core {
		let dir = sys.join(format!("cpu{cpu}/cpufreq"));
		if !dir.exists() {
			continue;
		}
		let policy = dir
			.canonicalize()
			.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
		if !policies.contains(&policy) {
			policies.push(policy);
		}
	}
	Ok(policies)
}

/// Whether swole may write `path`, opened for writing and closed again without a write.
fn writable(path: &Path) -> Result<bool, String> {
	match File::options().write(true).open(path) {
		Ok(_) => Ok(true),
		Err(e)
			if matches!(
				e.kind(),
				std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
			) =>
		{
			Ok(false)
		}
		Err(e) => Err(format!("cannot open {}: {e}", path.display())),
	}
}

/// The files of `policy` a run changes, of [`TUNED`] those it has: every policy has a governor,
/// and only some drivers an energy preference.
fn tuned(policy: &Path) -> impl Iterator<Item = PathBuf> + '_ {
	TUNED
		.iter()
		.map(|name| policy.join(name))
		.enumerate()
		.filter(|(i, path)| *i == 0 || path.exists())
		.map(|(_, path)| path)
}

/// Whether a run that leases a core may switch it to the `performance` governor, read without
/// writing a policy.
#[derive(Clone, Debug, PartialEq)]
pub enum Cpufreq {
	/// The timing CPU has no cpufreq policy, as in many VMs.
	Absent,
	/// Its policy also sets this CPU outside the core, which another run may time on.
	Shared(usize),
	/// The policy's driver offers no `performance` governor.
	NoPerformance(PathBuf),
	/// swole may not write this policy file.
	Denied(PathBuf),
	/// swole may write every policy file a run changes.
	Writable,
}

/// [`Cpufreq`] of the core `core`, timed on `cpu`, as [`tune`] decides it.
fn eligible(sys: &Path, core: &[usize], cpu: usize) -> Result<Cpufreq, String> {
	let read = |path: &Path| {
		std::fs::read_to_string(path)
			.map(|text| text.trim().to_owned())
			.map_err(|e| format!("cannot read {}: {e}", path.display()))
	};
	let policies = policies_of(sys, core)?;
	// The timing CPU's own policy names the governor kept, since its siblings' may differ; without
	// one, as in a restricted sysfs view, the run leaves its siblings' alone too.
	if policies.is_empty() || !sys.join(format!("cpu{cpu}/cpufreq")).exists() {
		return Ok(Cpufreq::Absent);
	}
	for policy in &policies {
		let related = words(&read(&policy.join("related_cpus"))?)?;
		if let Some(&other) = related.iter().find(|cpu| !core.contains(cpu)) {
			return Ok(Cpufreq::Shared(other));
		}
		let available = read(&policy.join("scaling_available_governors"))?;
		if !available.split_whitespace().any(|name| name == PERFORMANCE) {
			return Ok(Cpufreq::NoPerformance(policy.clone()));
		}
		for path in tuned(policy) {
			if !writable(&path)? {
				return Ok(Cpufreq::Denied(path));
			}
		}
	}
	Ok(Cpufreq::Writable)
}

/// [`Cpufreq`] of the core a run leases first while no other run holds one, read without leasing.
pub fn cpufreq(pmu: Option<&perf::Pmu>) -> Result<Cpufreq, String> {
	let candidates = match pmu {
		Some(pmu) => pmu.cpus.clone(),
		None => performance()?,
	};
	cpufreq_in(Path::new(SYS), &candidates)
}

/// [`cpufreq`] with the kernel's CPUs described under `sys`.
fn cpufreq_in(sys: &Path, candidates: &[usize]) -> Result<Cpufreq, String> {
	let cores = cores(sys, candidates)?;
	let core = &cores[0];
	let cpu = *core
		.iter()
		.find(|cpu| candidates.contains(cpu))
		.expect("a core holds a candidate");
	eligible(sys, core, cpu)
}

/// The CPUs a cpufreq list such as `related_cpus` names, which separates them by spaces.
fn words(list: &str) -> Result<Vec<usize>, String> {
	list.split_whitespace()
		.map(|cpu| cpu.parse().map_err(|_| format!("{list:?} is no cpufreq CPU list")))
		.collect()
}

fn cstring(path: &Path) -> std::ffi::CString {
	std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).expect("a sysfs path holds no NUL")
}

/// Restores a run's governor when a signal ends it, which unwinds nothing.
mod signals {
	use std::sync::atomic::{AtomicPtr, Ordering};

	use super::Restore;

	/// What the handler restores, or null once nothing is left to.
	static ARMED: AtomicPtr<Restore> = AtomicPtr::new(std::ptr::null_mut());

	const SIGHUP: i32 = 1;
	const SIGINT: i32 = 2;
	const SIGTERM: i32 = 15;
	const SIG_DFL: usize = 0;
	const O_WRONLY: i32 = 1;
	const O_CLOEXEC: i32 = 0o2_000_000;

	unsafe extern "C" {
		fn signal(signum: i32, handler: usize) -> usize;
		fn raise(signum: i32) -> i32;
		fn open(path: *const std::ffi::c_char, flags: i32, ...) -> i32;
		fn write(fd: i32, buf: *const u8, count: usize) -> isize;
		fn close(fd: i32) -> i32;
		fn unlink(path: *const std::ffi::c_char) -> i32;
	}

	/// Has the handler restore `restore`, which outlives the handler's use by [`disarm`] first.
	pub fn arm(restore: &Restore) {
		let previous = ARMED.swap((restore as *const Restore).cast_mut(), Ordering::SeqCst);
		assert!(previous.is_null(), "a run reserves one core");
		static INSTALL: std::sync::Once = std::sync::Once::new();
		INSTALL.call_once(|| {
			for signum in [SIGHUP, SIGINT, SIGTERM] {
				// SAFETY: the handler makes only async-signal-safe calls.
				unsafe { signal(signum, handle as extern "C" fn(i32) as usize) };
			}
		});
	}

	/// Takes the restore back, once the handler can no longer run it.
	pub fn disarm() {
		ARMED.store(std::ptr::null_mut(), Ordering::SeqCst);
	}

	/// Writes back each file, removes the journal if all took, then dies of `signum` as
	/// it would have.
	extern "C" fn handle(signum: i32) {
		let restore = ARMED.swap(std::ptr::null_mut(), Ordering::SeqCst);
		// SAFETY: armed only while the restore it points to is alive; a drop disarms it first.
		if let Some(restore) = unsafe { restore.as_ref() } {
			let mut restored = true;
			for (path, value) in &restore.entries {
				// SAFETY: a NUL-terminated path, and a buffer of the length given.
				unsafe {
					let fd = open(path.as_ptr(), O_WRONLY | O_CLOEXEC);
					restored &= fd >= 0 && write(fd, value.as_ptr(), value.len()) == value.len() as isize;
					if fd >= 0 {
						close(fd);
					}
				}
			}
			if restored {
				// SAFETY: a NUL-terminated path.
				unsafe { unlink(restore.journal.as_ptr()) };
			}
		}
		// SAFETY: restores the default action, which the raised signal then takes on return.
		unsafe {
			signal(signum, SIG_DFL);
			raise(signum);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn scratch(name: &str) -> PathBuf {
		let dir = std::env::temp_dir()
			.join(format!("swole-cores-{}", std::process::id()))
			.join(name);
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	/// A sysfs of `threads` CPUs a core, `cores` cores, each CPU its own policy under `governor`.
	fn sys(dir: &Path, cores: usize, threads: usize, governor: &str) -> PathBuf {
		let sys = dir.join("cpu");
		let total = cores * threads;
		for cpu in 0..total {
			let siblings: Vec<String> = (0..threads).map(|t| (cpu % cores + t * cores).to_string()).collect();
			let topology = sys.join(format!("cpu{cpu}/topology"));
			std::fs::create_dir_all(&topology).unwrap();
			std::fs::write(topology.join("thread_siblings_list"), siblings.join(",") + "\n").unwrap();
			let policy = sys.join(format!("cpufreq/policy{cpu}"));
			std::fs::create_dir_all(&policy).unwrap();
			std::fs::write(policy.join("related_cpus"), format!("{cpu}\n")).unwrap();
			std::fs::write(policy.join("scaling_available_governors"), "performance powersave\n").unwrap();
			std::fs::write(policy.join("scaling_governor"), format!("{governor}\n")).unwrap();
			std::fs::write(policy.join("energy_performance_preference"), "balance_performance\n").unwrap();
			std::os::unix::fs::symlink(&policy, sys.join(format!("cpu{cpu}/cpufreq"))).unwrap();
		}
		sys
	}

	/// Held by a test that sets a governor, since the signal handler restores one run's alone.
	static ARMS: std::sync::Mutex<()> = std::sync::Mutex::new(());

	fn governor(sys: &Path, cpu: usize) -> String {
		std::fs::read_to_string(sys.join(format!("cpufreq/policy{cpu}/scaling_governor")))
			.unwrap()
			.trim()
			.to_owned()
	}

	#[test]
	fn probes_the_governor_without_writing_it() {
		use std::os::unix::fs::PermissionsExt;
		let dir = scratch("cpufreq");
		let sys = sys(&dir, 2, 1, "powersave");
		assert_eq!(cpufreq_in(&sys, &[0, 1]).unwrap(), Cpufreq::Writable);
		assert_eq!(governor(&sys, 0), "powersave");
		let policy = sys.join("cpufreq/policy1").canonicalize().unwrap();
		std::fs::write(policy.join("scaling_available_governors"), "powersave\n").unwrap();
		assert_eq!(cpufreq_in(&sys, &[1]).unwrap(), Cpufreq::NoPerformance(policy.clone()));
		let file = sys.join("cpufreq/policy0/scaling_governor").canonicalize().unwrap();
		std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
		// Root writes a file whatever its mode says.
		// SAFETY: geteuid only reads the process's credentials.
		if unsafe { libc::geteuid() } != 0 {
			assert_eq!(cpufreq_in(&sys, &[0]).unwrap(), Cpufreq::Denied(file));
		}
		// A driver without an energy preference has only its governor to write.
		let policy0 = sys.join("cpufreq/policy0");
		std::fs::remove_file(policy0.join("energy_performance_preference")).unwrap();
		std::fs::set_permissions(policy0.join("scaling_governor"), std::fs::Permissions::from_mode(0o644)).unwrap();
		assert_eq!(cpufreq_in(&sys, &[0]).unwrap(), Cpufreq::Writable);
		// A policy that also sets a CPU outside the core is left alone, as a lease leaves it.
		std::fs::write(policy0.join("related_cpus"), "0 1\n").unwrap();
		assert_eq!(cpufreq_in(&sys, &[0]).unwrap(), Cpufreq::Shared(1));
		std::fs::remove_file(sys.join("cpu0/cpufreq")).unwrap();
		assert_eq!(cpufreq_in(&sys, &[0]).unwrap(), Cpufreq::Absent);
	}

	#[test]
	fn groups_threads_into_cores_the_last_first() {
		let dir = scratch("topology");
		let sys = sys(&dir, 4, 2, "powersave");
		assert_eq!(
			cores(&sys, &(0..8).collect::<Vec<_>>()).unwrap(),
			[vec![3, 7], vec![2, 6], vec![1, 5], vec![0, 4]]
		);
		// A core with only its sibling allowed is still leased whole.
		assert_eq!(cores(&sys, &[5, 0]).unwrap(), [vec![1, 5], vec![0, 4]]);
		assert!(cores(&sys, &[]).is_err());
	}

	#[test]
	fn runs_lease_disjoint_cores_and_release_them() {
		let dir = scratch("lease");
		let sys = sys(&dir, 2, 2, "performance");
		let leases = dir.join("leases");
		let all: Vec<usize> = (0..4).collect();
		let first = reserve_in(&sys, &leases, &all).unwrap();
		let spread = first.spread().unwrap();
		assert_eq!(spread.cpus, all);
		// The spread holds the other core until it drops, even while a copy of its descriptor, as a
		// child forked meanwhile holds until it `exec`s, outlives it.
		assert!(Lease::take(&leases, &[0, 2]).unwrap().is_none());
		let forked = spread.leases[0].0.try_clone().unwrap();
		drop(spread);
		assert!(Lease::take(&leases, &[0, 2]).unwrap().is_some());
		drop(forked);
		let second = reserve_in(&sys, &leases, &all).unwrap();
		assert_eq!((first.cpu, &first.core), (1, &vec![1, 3]));
		assert_eq!((second.cpu, &second.core), (0, &vec![0, 2]));
		// A threaded benchmark spreads over its own run's core alone while the other is leased.
		assert_eq!(first.spread().unwrap().cpus, [1, 3]);
		assert_eq!(second.spread().unwrap().cpus, [0, 2]);
		drop(first);
		assert_eq!(second.spread().unwrap().cpus, all);
		let third = reserve_in(&sys, &leases, &all).unwrap();
		assert_eq!(third.cpu, 1);
		assert!(matches!(&third.governor, Governor::Kept { governor, .. } if governor == PERFORMANCE));
	}

	/// Spins until the run holding `core`'s lease waits in a spread.
	fn waiting(leases: &Path, first: usize) {
		while !matches!(holder(leases, first), Holder::Waiting(_)) {
			std::thread::yield_now();
		}
	}

	#[test]
	fn a_spread_waits_for_a_second_cpu_while_other_runs_lease_the_rest() {
		let dir = scratch("spread-wait");
		let sys = sys(&dir, 2, 1, "performance");
		let leases = dir.join("leases");
		let run = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert_eq!(run.cpu, 1);
		let other = Lease::take(&leases, &[0]).unwrap().unwrap();
		let cpus = std::thread::scope(|scope| {
			let spread = scope.spawn(|| run.spread().unwrap().cpus);
			waiting(&leases, 1);
			drop(other);
			spread.join().unwrap()
		});
		assert_eq!(cpus, [0, 1]);
		// What waited marks nothing once it returns.
		assert!(matches!(holder(&leases, 1), Holder::Running));
	}

	#[test]
	fn a_spread_never_waits_where_no_other_cpu_can_join() {
		let dir = scratch("spread-nowait");
		let leases = dir.join("leases");
		// The only CPU swole may use.
		let one = reserve_in(&sys(&dir, 1, 1, "performance"), &leases, &[0]).unwrap();
		assert_eq!(one.spread().unwrap().cpus, [0]);
		drop(one);
		// A host of more, which swole may use one CPU of, while another run holds the other.
		let sys = sys(&scratch("spread-nowait-two"), 2, 1, "performance");
		let other = Lease::take(&leases, &[0]).unwrap().unwrap();
		let only = reserve_in(&sys, &leases, &[1]).unwrap();
		assert_eq!(only.spread().unwrap().cpus, [1]);
		drop(other);
	}

	/// Leases `first`'s core as another run, waiting for the cores `eligible` if it does.
	fn hold(leases: &Path, first: usize, eligible: Option<&[usize]>) -> Vec<Lease> {
		let mut held = vec![Lease::take(leases, &[first]).unwrap().unwrap()];
		held.extend(eligible.map(|eligible| Lease::wait(leases, &[first], eligible).unwrap()));
		held
	}

	#[test]
	fn only_a_closed_cycle_of_waiters_is_stuck() {
		let dir = scratch("cycle");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		// Core 0 times, core 1 waits for it, and core 2 waits for core 1: nobody is stuck.
		let timing = hold(&leases, 0, None);
		let _one = hold(&leases, 1, Some(&[0]));
		let _two = hold(&leases, 2, Some(&[1]));
		assert_eq!(cycle(&leases, 2, &[1]), Vec::<usize>::new());
		// Once core 0 waits for core 1 as well, core 1 and core 0 are a cycle, which core 2 only waits on.
		drop(timing);
		let _zero = hold(&leases, 0, Some(&[1]));
		assert_eq!(cycle(&leases, 2, &[1]), Vec::<usize>::new());
		assert_eq!(cycle(&leases, 1, &[0]), [0, 1]);
		// A free core is a way out.
		assert_eq!(cycle(&leases, 1, &[0, 3]), Vec::<usize>::new());
	}

	#[test]
	fn a_cycle_that_waits_on_another_waits_for_that_to_break() {
		let dir = scratch("cycle-sink");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		// Cores 0 and 1 wait for each other, core 2 for either of 1 and 3, and core 3 for core 2.
		let _held = [
			hold(&leases, 0, Some(&[1])),
			hold(&leases, 1, Some(&[0])),
			hold(&leases, 2, Some(&[1, 3])),
			hold(&leases, 3, Some(&[2])),
		];
		assert_eq!(cycle(&leases, 1, &[0]), [0, 1]);
		assert_eq!(cycle(&leases, 3, &[2]), Vec::<usize>::new());
		assert_eq!(cycle(&leases, 2, &[1, 3]), Vec::<usize>::new());
	}

	#[test]
	fn a_spread_does_not_wait_on_a_core_it_skipped() {
		let _arms = ARMS.lock().unwrap();
		let dir = scratch("spread-skipped-cycle");
		let sys = sys(&dir, 3, 1, "powersave");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		// A run on core 1 waits for core 2, which the run on core 2 holds and waits on core 1 for.
		let _one = hold(&leases, 1, Some(&[2]));
		let two = reserve_in(&sys, &leases, &[0, 1, 2]).unwrap();
		assert_eq!(two.cpu, 2);
		// Core 0 is free, but its journal names a policy this run's sysfs view lacks.
		std::fs::write(
			leases.join("core0.restore"),
			"/sys/devices/system/cpu/cpufreq/policy9/scaling_governor\tpowersave\n",
		)
		.unwrap();
		let err = two.spread().err().unwrap();
		assert!(err.contains("core 2 is the last of them"), "{err}");
	}

	#[test]
	fn a_republished_marker_is_never_read_torn() {
		let dir = scratch("marker-torn");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		let _lease = Lease::take(&leases, &[1]).unwrap().unwrap();
		let long = [10, 11, 12, 13, 14, 15];
		let short = [7];
		let wait = Lease::wait(&leases, &[1], &long).unwrap();
		let done = std::sync::atomic::AtomicBool::new(false);
		std::thread::scope(|scope| {
			let reader = scope.spawn(|| {
				while !done.load(std::sync::atomic::Ordering::Relaxed) {
					match holder(&leases, 1) {
						Holder::Waiting(list) => assert!(list == long || list == short, "torn: {list:?}"),
						// The lock is down while the list is rewritten.
						Holder::Running => {}
						Holder::Free => panic!("the lease stayed held"),
					}
				}
			});
			for _ in 0..20_000 {
				wait.republish(&[1], &short).unwrap();
				wait.republish(&[1], &long).unwrap();
			}
			done.store(true, std::sync::atomic::Ordering::Relaxed);
			reader.join().unwrap();
		});
	}

	#[test]
	fn a_marker_that_is_a_link_is_never_written_through() {
		let dir = scratch("marker-link");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		let target = dir.join("unrelated");
		std::fs::write(&target, "keep").unwrap();
		std::os::unix::fs::symlink(&target, leases.join("core1.wait")).unwrap();
		let _lease = Lease::take(&leases, &[1]).unwrap().unwrap();
		let err = Lease::wait(&leases, &[1], &[0]).err().unwrap();
		assert!(err.contains("no file swole leased"), "{err}");
		assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
	}

	#[test]
	fn runs_that_all_wait_for_a_second_core_give_up_the_last_core_for_the_rest() {
		let dir = scratch("spread-deadlock");
		let sys = sys(&dir, 2, 1, "performance");
		let leases = dir.join("leases");
		let first = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		let second = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert_eq!((first.cpu, second.cpu), (1, 0));
		let (last, rest) = std::thread::scope(|scope| {
			let last = scope.spawn(move || first.spread().map(|spread| spread.cpus));
			let rest = scope.spawn(move || second.spread().map(|spread| spread.cpus));
			(last.join().unwrap(), rest.join().unwrap())
		});
		let err = last.unwrap_err();
		assert!(err.contains("core 1 is the last of them"), "{err}");
		assert_eq!(rest.unwrap(), [0, 1]);
	}

	#[test]
	fn keeps_to_the_cpus_swole_may_run_on() {
		let dir = scratch("eligible");
		let sys = sys(&dir, 2, 2, "performance");
		// CPU 3's sibling 1 holds another governor, under a policy shared with another core, which
		// swole keeps but CPU 3 never times under.
		std::fs::write(sys.join("cpufreq/policy1/scaling_governor"), "powersave\n").unwrap();
		std::fs::write(sys.join("cpufreq/policy1/related_cpus"), "0 1\n").unwrap();
		let only = reserve_in(&sys, &dir.join("leases"), &[3, 2]).unwrap();
		assert_eq!((only.cpu, &only.core), (3, &vec![1, 3]));
		assert_eq!(only.spread().unwrap().cpus, [2, 3]);
		assert_eq!(only.governor(), PERFORMANCE);
	}

	#[test]
	fn sets_performance_and_restores_it_on_drop() {
		let _arms = ARMS.lock().unwrap();
		let dir = scratch("governor");
		let sys = sys(&dir, 2, 2, "powersave");
		let leases = dir.join("leases");
		let reservation = reserve_in(&sys, &leases, &[0, 1, 2, 3]).unwrap();
		assert!(matches!(&reservation.governor, Governor::Set { was } if was == "powersave"));
		assert_eq!(
			(governor(&sys, 1), governor(&sys, 3)),
			(PERFORMANCE.into(), PERFORMANCE.into())
		);
		assert_eq!(governor(&sys, 0), "powersave");
		let record = std::fs::read_to_string(leases.join("core1.restore")).unwrap();
		assert_eq!(record.lines().count(), 4, "{record}");
		drop(reservation);
		assert_eq!(
			(governor(&sys, 1), governor(&sys, 3)),
			("powersave".into(), "powersave".into())
		);
		assert!(!leases.join("core1.restore").exists());
	}

	#[test]
	fn journal_ownership_is_checked_before_and_after_open() {
		use std::os::unix::fs::MetadataExt;

		let scratch = crate::cargo::Scratch::create().unwrap();
		let path = scratch.0.join("core0.restore");
		std::fs::write(&path, "").unwrap();
		let owner = std::fs::symlink_metadata(&path).unwrap().uid();
		let other = owner ^ 1;
		// Model a lookup that reported the run's UID, followed by opening our real file.
		let err = owned_journal(&path, 0, other, other).unwrap_err();
		assert!(err.contains("changed owner"), "{err}");
		// Once lookup reports another owner even an inaccessible path must be skipped.
		std::fs::remove_file(&path).unwrap();
		assert!(owned_journal(&path, 0, owner, other).unwrap().is_none());
	}

	#[test]
	fn termination_restores_the_leased_governor() {
		use std::os::unix::process::ExitStatusExt;
		const CHILD: &str = "SWOLE_TEST_SIGNAL_LEASE";
		if let Some(dir) = std::env::var_os(CHILD) {
			let dir = Path::new(&dir);
			let sys = dir.join("cpu");
			let _lease = reserve_in(&sys, &dir.join("leases"), &[0]).unwrap();
			assert_eq!(governor(&sys, 0), PERFORMANCE);
			assert!(dir.join("leases/core0.restore").is_file());
			unsafe extern "C" {
				fn raise(signal: i32) -> i32;
			}
			// SAFETY: SIGTERM is delivered to this test's subprocess.
			unsafe { raise(15) };
			panic!("SIGTERM returned");
		}
		let scratch = crate::cargo::Scratch::create().unwrap();
		let dir = &scratch.0;
		// A regular file retains trailing bytes on a short write, unlike sysfs.
		let sys = sys(dir, 1, 1, "conservative");
		let out = std::process::Command::new(std::env::current_exe().unwrap())
			.args([
				"--exact",
				"cores::tests::termination_restores_the_leased_governor",
				"--nocapture",
			])
			.env(CHILD, dir)
			.output()
			.unwrap();
		assert_eq!(
			out.status.signal(),
			Some(15),
			"{}",
			String::from_utf8_lossy(&out.stderr)
		);
		assert_eq!(governor(&sys, 0), "conservative");
		assert!(!dir.join("leases/core0.restore").exists());
	}

	#[test]
	fn the_next_run_restores_what_a_killed_one_left() {
		let _arms = ARMS.lock().unwrap();
		let dir = scratch("recover");
		let sys = sys(&dir, 1, 2, "powersave");
		let leases = dir.join("leases");
		let killed = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert_eq!(governor(&sys, 0), PERFORMANCE);
		// Killed outright: the lock goes with its file, and nothing restores.
		let mut killed = killed;
		signals::disarm();
		killed.restore.take().unwrap();
		drop(killed);
		let next = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert!(matches!(&next.governor, Governor::Set { was } if was == "powersave"));
		drop(next);
		assert_eq!(
			(governor(&sys, 0), governor(&sys, 1)),
			("powersave".into(), "powersave".into())
		);
	}

	#[test]
	fn a_spread_restores_what_a_killed_run_left() {
		let _arms = ARMS.lock().unwrap();
		let dir = scratch("spread-recover");
		let sys = sys(&dir, 2, 1, "powersave");
		let leases = dir.join("leases");
		// A run killed on core 0, which a run leases last.
		let mut killed = reserve_in(&sys, &leases, &[0]).unwrap();
		signals::disarm();
		killed.restore.take().unwrap();
		drop(killed);
		assert_eq!(governor(&sys, 0), PERFORMANCE);
		let next = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert_eq!(next.cpu, 1);
		assert_eq!(next.spread().unwrap().cpus, [0, 1]);
		assert_eq!(governor(&sys, 0), "powersave");
		assert!(!leases.join("core0.restore").exists());
	}

	#[test]
	fn a_spread_skips_a_core_it_cannot_recover() {
		let _arms = ARMS.lock().unwrap();
		let dir = scratch("spread-skip");
		let sys = sys(&dir, 2, 1, "powersave");
		let leases = dir.join("leases");
		let next = reserve_in(&sys, &leases, &[0, 1]).unwrap();
		assert_eq!(next.cpu, 1);
		// A journal naming a policy this run's sysfs view lacks.
		let journal = leases.join("core0.restore");
		std::fs::write(
			&journal,
			"/sys/devices/system/cpu/cpufreq/policy9/scaling_governor\tpowersave\n",
		)
		.unwrap();
		assert_eq!(next.spread().unwrap().cpus, [1]);
		assert!(journal.exists());
	}

	#[test]
	fn times_without_a_governor_where_the_cpu_has_no_policy() {
		let dir = scratch("no-policy");
		let sys = sys(&dir, 1, 2, "powersave");
		std::fs::remove_file(sys.join("cpu0/cpufreq")).unwrap();
		let reservation = reserve_in(&sys, &dir.join("leases"), &[0, 1]).unwrap();
		assert_eq!(reservation.cpu, 0);
		assert_eq!(reservation.governor(), "none");
		assert_eq!(governor(&sys, 1), "powersave");
	}

	#[test]
	fn recovers_only_a_tuned_file_to_a_word() {
		let dir = scratch("hostile");
		let sys = sys(&dir, 2, 1, "powersave");
		let leases = dir.join("leases");
		shared(&leases).unwrap();
		let policy = |cpu: usize| sys.join(format!("cpu{cpu}/cpufreq")).canonicalize().unwrap();
		for record in [
			"/etc/passwd\tperformance\n".to_owned(),
			format!("{}/../policy1/scaling_governor\tperformance\n", policy(0).display()),
			// Another core's policy, which another run may be timing on.
			format!("{}\tperformance\n", policy(0).join("scaling_governor").display()),
			format!("{}\tperformance\n", policy(1).join("scaling_max_freq").display()),
			format!("{}\tper formance\n", policy(1).join("scaling_governor").display()),
		] {
			// The run leases core 1 first.
			std::fs::write(leases.join("core1.restore"), &record).unwrap();
			let err = reserve_in(&sys, &leases, &[0, 1]).err().unwrap();
			assert!(err.contains("which swole never changes"), "{err}");
		}
	}

	#[test]
	fn keeps_a_policy_another_core_shares() {
		let dir = scratch("shared");
		let sys = sys(&dir, 2, 1, "powersave");
		std::fs::write(sys.join("cpufreq/policy1/related_cpus"), "0 1\n").unwrap();
		let reservation = reserve_in(&sys, &dir.join("leases"), &[0, 1]).unwrap();
		assert_eq!(reservation.cpu, 1);
		assert!(
			matches!(&reservation.governor, Governor::Kept { governor, why } if governor == "powersave" && why.contains("CPU 0"))
		);
		assert_eq!(governor(&sys, 1), "powersave");
	}
}
