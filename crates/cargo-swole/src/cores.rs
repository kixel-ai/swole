//! The CPU a `bench` run times on, while it holds the host's one bench lock.
//!
//! Every `swole bench` and `swole inspect --native` on the host takes an exclusive `flock` on
//! [`LOCK`] once its builds are done, waiting for whichever run holds it, so two runs never time
//! beside each other. The kernel drops the lock however a run ends. The lock keeps other swole
//! runs off the host's CPUs, not the host's other processes: only the kernel's isolated CPUs keep
//! those off, which the run says.

use std::fs::{File, TryLockError};
use std::path::Path;

use crate::perf;

/// The lock every swole run on the host shares: a tmpfs every user may write.
const LOCK: &str = "/dev/shm/swole-bench.lock";

/// Where the kernel describes each CPU.
const SYS: &str = "/sys/devices/system/cpu";

/// The CPU a run times on, and every CPU a threaded benchmark spreads over, held with the lock.
pub struct Reservation {
	cpu: usize,
	cpus: Vec<usize>,
	/// Whether the kernel keeps `cpu` out of scheduler load balancing (`isolcpus`).
	isolated: bool,
	/// The governor `cpu` times under, read and never changed, or `none` without cpufreq.
	governor: String,
	#[expect(dead_code, reason = "held for its lock, which closing it releases")]
	lock: crate::lifecycle::LockedFile,
}

fn preferred_cpu(cpus: &[usize], isolated: Option<&[usize]>) -> Option<(usize, bool)> {
	let cpu = isolated
		.and_then(|isolated| cpus.iter().rev().find(|cpu| isolated.contains(cpu)))
		.copied()
		.or_else(|| cpus.last().copied())?;
	Some((cpu, isolated.is_some_and(|isolated| isolated.contains(&cpu))))
}

#[cfg_attr(
	not(target_arch = "aarch64"),
	allow(
		dead_code,
		reason = "used by the Arm CPU-capacity fallback and its platform-independent test"
	)
)]
fn highest_capacity(cpus: &[usize], capacity: impl Fn(usize) -> Option<u32>) -> Option<Vec<usize>> {
	let ranked: Vec<_> = cpus
		.iter()
		.copied()
		.map(|cpu| Some((cpu, capacity(cpu)?)))
		.collect::<Option<Vec<_>>>()?;
	let max = ranked.iter().map(|(_, capacity)| *capacity).max()?;
	Some(
		ranked
			.into_iter()
			.filter_map(|(cpu, capacity)| (capacity == max).then_some(cpu))
			.collect(),
	)
}

impl Reservation {
	/// The CPU every benchmark process that runs no other thread is pinned to.
	pub fn cpu(&self) -> usize {
		self.cpu
	}

	/// Every CPU swole may time on, which a benchmark that runs other threads spreads over, since
	/// one CPU would serialize them.
	pub fn cpus(&self) -> &[usize] {
		&self.cpus
	}

	/// The cpufreq governor `cpu` times under, as the fingerprint names it.
	pub fn governor(&self) -> &str {
		&self.governor
	}

	/// What the run holds, in a line.
	pub fn describe(&self) -> String {
		let others = if self.isolated {
			"which the kernel keeps out of scheduler load balancing"
		} else {
			"which other processes may still share"
		};
		format!(
			"timing on CPU {}, holding {LOCK} against other swole runs, {others}; governor {}",
			self.cpu, self.governor
		)
	}
}

/// Waits for the host's bench lock, then picks the CPU to time on: the last of `pmu`'s CPUs, or
/// without counters of the performance cores swole may run on, so the run leaves the first, where
/// the kernel does most of its own work, alone.
pub fn reserve(pmu: Option<&perf::Pmu>) -> Result<Option<Reservation>, String> {
	let cpus = match pmu {
		Some(pmu) => pmu.cpus.clone(),
		None => performance()?,
	};
	let sys = Path::new(SYS);
	let isolated = match std::fs::read_to_string(sys.join("isolated")) {
		Ok(list) => Some(perf::cpus(&list).map_err(|err| format!("{}: {err}", sys.join("isolated").display()))?),
		Err(_) => None,
	};
	let (cpu, isolated) = preferred_cpu(&cpus, isolated.as_deref()).ok_or("swole may run on no CPU to time on")?;
	// Once the run knows it can time, so one that cannot fails without waiting for another to
	// finish, and before the governor, which may change while it waits.
	let lock = wait(Path::new(LOCK))?;
	let governor = std::fs::read_to_string(sys.join(format!("cpu{cpu}/cpufreq/scaling_governor")))
		.map_or_else(|_| "none".to_owned(), |governor| governor.trim().to_owned());
	Ok(Some(Reservation {
		cpu,
		cpus,
		isolated,
		governor,
		lock,
	}))
}

/// The CPUs swole may run on, only the performance cores' on a hybrid Intel host that lets it run
/// on one.
pub(crate) fn performance() -> Result<Vec<usize>, String> {
	let allowed = perf::allowed()?;
	let path = Path::new(perf::PMUS).join(perf::PERFORMANCE).join("cpus");
	let Ok(list) = std::fs::read_to_string(&path) else {
		#[cfg(target_arch = "aarch64")]
		{
			if let Some(cpus) = highest_capacity(&allowed, |cpu| {
				std::fs::read_to_string(format!("{SYS}/cpu{cpu}/cpu_capacity"))
					.ok()?
					.trim()
					.parse()
					.ok()
			}) {
				return Ok(cpus);
			}
		}
		return Ok(allowed);
	};
	let cores: Vec<usize> = perf::cpus(&list)
		.map_err(|err| format!("{}: {err}", path.display()))?
		.into_iter()
		.filter(|cpu| allowed.contains(cpu))
		.collect();
	Ok(if cores.is_empty() { allowed } else { cores })
}

/// Takes the lock at `path`, saying so and waiting while another run holds it.
fn wait(path: &Path) -> Result<crate::lifecycle::LockedFile, String> {
	let file = open(path)?;
	let locked = |result: std::io::Result<()>| result.map_err(|e| format!("cannot lock {}: {e}", path.display()));
	match file.try_lock() {
		Ok(()) => {}
		Err(TryLockError::WouldBlock) => {
			eprintln!("swole: another swole run holds {}, so waiting for it", path.display());
			locked(crate::lifecycle::lock(&file))?;
		}
		Err(TryLockError::Error(e)) => locked(Err(e))?,
	}
	Ok(crate::lifecycle::LockedFile::new(file))
}

/// Takes the lock at `path` unless another holds it.
#[cfg(test)]
fn try_take(path: &Path) -> Result<Option<crate::lifecycle::LockedFile>, String> {
	let file = open(path)?;
	match file.try_lock() {
		Ok(()) => Ok(Some(crate::lifecycle::LockedFile::new(file))),
		Err(TryLockError::WouldBlock) => Ok(None),
		Err(TryLockError::Error(e)) => Err(format!("cannot lock {}: {e}", path.display())),
	}
}

/// Opens `path` to lock it, creating it readable by every user where no run has yet. A lock needs
/// no write access, so a file another user created opens read-only, as `fs.protected_regular`
/// refuses creating opens of another user's file in a sticky directory such as `/dev/shm`.
fn open(path: &Path) -> Result<File, String> {
	use std::os::unix::fs::PermissionsExt;
	let failed = |e: std::io::Error| format!("cannot open {}: {e}", path.display());
	match File::open(path) {
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
		file => return file.map_err(failed),
	}
	match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
		// Set on the descriptor, as the creator's umask narrows the mode a create asks for.
		Ok(file) => {
			file.set_permissions(std::fs::Permissions::from_mode(0o644))
				.map_err(failed)?;
			Ok(file)
		}
		// Another run created it between the two opens.
		Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => File::open(path).map_err(failed),
		Err(e) => Err(failed(e)),
	}
}

#[cfg(test)]
mod test;
