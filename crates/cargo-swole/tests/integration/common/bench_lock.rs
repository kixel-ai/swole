//! Runs `swole bench` tests beside each other, each timing on a CPU no other such test uses.
//! They share the host lock, so a real benchmark still times alone. Each runner takes its normal
//! exclusive lock on a fresh tmpfs visible only to that child.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{File, Permissions, TryLockError};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Condvar, Mutex, OnceLock};

#[path = "../../../src/cores/select.rs"]
mod select;

const LOCK: &str = "/dev/shm/swole-bench.lock";

/// A CPU one test times on, held from every other test until dropped. `swole bench` fingerprints
/// the CPUs it may use, so runs a test compares must share one.
pub(super) struct Reservation {
	mask: [u64; 64],
	cpu: usize,
	slot: File,
}

impl Reservation {
	/// None on a fallback, which takes no lock here: the ordinary child takes LOCK_EX on the host
	/// file.
	pub(super) fn take() -> Option<Self> {
		let cpus = match timing_cpus() {
			Ok(cpus) => cpus,
			Err(reason) => {
				fallback(reason);
				return None;
			}
		};
		if !available() {
			return None;
		}
		let (cpu, slot) = reserve(Path::new("/dev/shm"), &cpus.timing);
		let mut mask = [0u64; 64];
		for id in cpus.helpers.into_iter().chain([cpu]) {
			mask[id / 64] |= 1 << (id % 64);
		}
		Some(Self { mask, cpu, slot })
	}

	/// Has `command` time on this CPU, sharing the host lock until it exits. Call it just before
	/// running `command`, as it takes the lock.
	pub(super) fn isolate(&self, command: &mut Command) {
		let lock = lock_file(Path::new(LOCK));
		lock.lock_shared().unwrap();
		private_shm(command);
		// The host scheduler must not size its shared pool from this child's CPU mask.
		command.env("MBX_SCHED_DISABLE", "1");
		let (mask, slot) = (self.mask, self.slot.try_clone().unwrap());
		// Pass both locks through exec so even a runner orphaned by a killed test harness keeps its
		// CPU and excludes real benchmarks. Only closing the last copy releases them.
		// SAFETY: only system calls on live descriptors and a mask between fork and exec.
		unsafe {
			command.pre_exec(move || {
				if libc::fcntl(lock.as_raw_fd(), libc::F_SETFD, 0) == -1
					|| libc::fcntl(slot.as_raw_fd(), libc::F_SETFD, 0) == -1
					|| libc::sched_setaffinity(0, size_of_val(&mask), mask.as_ptr().cast()) != 0
				{
					return Err(io::Error::last_os_error());
				}
				Ok(())
			});
		}
	}

	pub(super) fn output(&self, mut command: Command) -> Output {
		self.isolate(&mut command);
		let out = command.output().unwrap();
		// Two runners on one CPU would skew each other's times, so check where this one timed.
		let stderr = String::from_utf8_lossy(&out.stderr);
		for timed in stderr.split("timing on CPU ").skip(1) {
			assert!(
				timed.starts_with(&format!("{},", self.cpu)),
				"reserved CPU {}: {stderr}",
				self.cpu
			);
		}
		out
	}
}

/// Every child may build, and spread a threaded benchmark, over `helpers`. It times on the one
/// CPU of `timing` it reserves, which strictly outranks every helper under `cores::preferred_cpu`
/// and shares no physical core with any helper or other timing CPU.
#[derive(Debug, PartialEq)]
struct Cpus {
	helpers: Vec<usize>,
	timing: Vec<usize>,
}

fn timing_cpus() -> Result<Cpus, &'static str> {
	let allowed = super::allowed();
	let intel = std::fs::read_to_string("/sys/bus/event_source/devices/cpu_core/cpus").ok();
	let isolated = match std::fs::read_to_string("/sys/devices/system/cpu/isolated") {
		Ok(list) => Some(select::cpus(&list).map_err(|_| "cannot parse isolated CPUs")?),
		Err(_) => None,
	};
	let pmus = read_core_pmus()?;
	let capacities: BTreeMap<usize, Option<u32>> = allowed
		.iter()
		.copied()
		.map(|cpu| {
			let cap = if cfg!(target_arch = "aarch64") && intel.is_none() {
				std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity"))
					.ok()
					.and_then(|s| s.trim().parse().ok())
			} else {
				None
			};
			(cpu, cap)
		})
		.collect();
	plan(
		allowed,
		intel.as_deref(),
		|cpu| capacities.get(&cpu).copied().flatten(),
		isolated.as_deref(),
		&pmus,
		read_core_siblings,
	)
}

fn read_core_pmus() -> Result<Vec<Vec<usize>>, &'static str> {
	let Ok(entries) = std::fs::read_dir("/sys/bus/event_source/devices") else {
		return Ok(Vec::new());
	};
	let mut pmus = Vec::new();
	for entry in entries.flatten() {
		let Ok(list) = std::fs::read_to_string(entry.path().join("cpus")) else {
			continue;
		};
		pmus.push(select::cpus(&list).map_err(|_| "cannot parse core PMU CPUs")?);
	}
	Ok(pmus)
}

fn read_core_siblings(cpu: usize) -> Option<Vec<usize>> {
	let topology = format!("/sys/devices/system/cpu/cpu{cpu}/topology");
	let list = std::fs::read_to_string(format!("{topology}/core_cpus_list"))
		.or_else(|_| std::fs::read_to_string(format!("{topology}/thread_siblings_list")))
		.ok()?;
	select::cpus(&list).ok()
}

/// Partitions `allowed` into disjoint `helpers` and `timing` CPUs matching `cores.rs`'s real
/// performance and isolation rules, leaving the host's preferred timing CPU alone.
fn plan(
	mut allowed: Vec<usize>,
	intel_performance: Option<&str>,
	capacity: impl Fn(usize) -> Option<u32>,
	isolated: Option<&[usize]>,
	core_pmus: &[Vec<usize>],
	core_siblings: impl Fn(usize) -> Option<Vec<usize>>,
) -> Result<Cpus, &'static str> {
	allowed.sort_unstable();
	allowed.dedup();
	let eligible =
		select::performance_cpus(allowed, intel_performance, &capacity).map_err(|_| "cannot parse performance CPUs")?;
	// When `intel_performance` is absent, a child's narrowed affinity mask would start triggering
	// `highest_capacity` if `allowed` mixed present and missing `cpu_capacity` entries.
	if intel_performance.is_none() {
		let first = eligible.first().copied().map(&capacity);
		if eligible.iter().any(|&cpu| Some(capacity(cpu)) != first) {
			return Err("inconsistent CPU capacities");
		}
	}
	// When counters are available, `cores::reserve` receives `Pmu::find()`'s CPUs instead of
	// `cores::performance()`. If multiple core PMUs split `eligible` (e.g. equal-capacity clusters),
	// a narrowed child mask could pick a different PMU than the timing CPU's own.
	if core_pmus.len() > 1 && !core_pmus.iter().any(|pmu| eligible.iter().all(|cpu| pmu.contains(cpu))) {
		return Err("eligible CPUs span multiple core PMUs");
	}
	let (host_cpu, _) = select::preferred_cpu(&eligible, isolated).ok_or("fewer than three eligible CPUs")?;
	let position: BTreeMap<usize, usize> = eligible.iter().copied().enumerate().map(|(i, cpu)| (cpu, i)).collect();
	if position.len() != eligible.len() {
		return Err("duplicate eligible CPUs");
	}
	let mut pool: Vec<usize> = eligible.iter().copied().filter(|&cpu| cpu != host_cpu).collect();
	if pool.len() < 2 {
		return Err("fewer than three eligible CPUs");
	}

	// Exact preference order of `cores::preferred_cpu`: isolated CPUs outrank non-isolated ones,
	// breaking ties by later position in `eligible` (ascending CPU ID on Linux).
	let rank = |cpu: usize| (isolated.is_some_and(|iso| iso.contains(&cpu)), position[&cpu]);

	let cpus = match group_by_core(&pool, core_siblings) {
		Some(mut cores) => {
			if cores.len() < 2 {
				return Err("fewer than two physical cores");
			}
			// Sort physical cores by their highest-ranked CPU. Every CPU in the lower half of cores
			// then has rank strictly below the highest-ranked CPU of every upper-half core, under
			// every SMT numbering scheme and every `isolcpus` subset.
			cores.sort_by_key(|core| core.iter().copied().map(rank).max().unwrap());
			let timing_cores = cores.split_off(cores.len() / 2);
			let mut helpers: Vec<usize> = cores.into_iter().flatten().collect();
			helpers.sort_unstable();
			let timing: Vec<usize> = timing_cores
				.into_iter()
				.map(|core| core.into_iter().max_by_key(|&cpu| rank(cpu)).unwrap())
				.collect();
			Cpus { helpers, timing }
		}
		None => {
			pool.sort_by_key(|&cpu| rank(cpu));
			let timing = pool.split_off(pool.len() / 2);
			pool.sort_unstable();
			Cpus { helpers: pool, timing }
		}
	};

	// Fail closed against `cores.rs`'s pure selection rules: every reserved slot must be the exact
	// CPU `performance_cpus` + `preferred_cpu` chooses for `helpers ∪ {cpu}`.
	for &cpu in &cpus.timing {
		let mut mask = cpus.helpers.clone();
		mask.push(cpu);
		mask.sort_unstable();
		mask.dedup();
		if mask.len() < 2 {
			return Err("fewer than two CPUs in child mask");
		}
		let selected = select::performance_cpus(mask, intel_performance, &capacity)
			.map_err(|_| "cannot verify performance CPUs")?;
		let (picked, _) = select::preferred_cpu(&selected, isolated).ok_or("cannot verify preferred timing CPU")?;
		if picked != cpu {
			return Err("timing CPU outranked in child affinity mask");
		}
	}

	Ok(cpus)
}

/// Groups `pool` into physical cores via `core_siblings`, returning `None` if topology is missing
/// or invalid for any CPU in `pool` so the caller falls back to rank-ordered `split_off`.
fn group_by_core(pool: &[usize], core_siblings: impl Fn(usize) -> Option<Vec<usize>>) -> Option<Vec<Vec<usize>>> {
	let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
	for &cpu in pool {
		let sibs = core_siblings(cpu)?;
		if !sibs.contains(&cpu) {
			return None;
		}
		let key = sibs.into_iter().min()?;
		groups.entry(key).or_default().push(cpu);
	}
	Some(groups.into_values().collect())
}

// Match cores::open even when a different user created the file or our umask is restrictive.
fn lock_file(path: &Path) -> File {
	match File::create_new(path) {
		Ok(file) => {
			file.set_permissions(Permissions::from_mode(0o644)).unwrap();
			file
		}
		Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::open(path).unwrap(),
		Err(e) => panic!("cannot create {}: {e}", path.display()),
	}
}

type LockId = (u64, u64);

#[derive(Default)]
struct SlotWaiters {
	wanted: BTreeMap<LockId, usize>,
	armed: BTreeSet<LockId>,
	ready: VecDeque<(LockId, File)>,
}

struct SlotPool {
	state: Mutex<SlotWaiters>,
	wake: Condvar,
}

impl SlotPool {
	fn get() -> &'static Self {
		static POOL: OnceLock<SlotPool> = OnceLock::new();
		POOL.get_or_init(|| Self {
			state: Mutex::new(SlotWaiters::default()),
			wake: Condvar::new(),
		})
	}

	fn spawn_waiter(&'static self, id: LockId, cpu: usize, file: File) {
		std::thread::spawn(move || {
			struct Disarm<'a>(&'a SlotPool, LockId, bool);
			impl Drop for Disarm<'_> {
				fn drop(&mut self) {
					if self.2 {
						self.0
							.state
							.lock()
							.unwrap_or_else(|e| e.into_inner())
							.armed
							.remove(&self.1);
						self.0.wake.notify_all();
					}
				}
			}
			let mut disarm = Disarm(self, id, true);
			loop {
				match file.lock() {
					Ok(()) => break,
					Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
					Err(e) => panic!("cannot lock CPU {cpu}: {e}"),
				}
			}
			let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
			state.armed.remove(&id);
			disarm.2 = false;
			if state.wanted.contains_key(&id) {
				state.ready.push_back((id, file));
				self.wake.notify_all();
			} else {
				// Explicitly unlock before closing so neither a sibling thread's in-flight `fork()`
				// nor close latency keeps the flock held after `!armed` becomes visible.
				let _ = file.unlock();
				drop(file);
			}
		});
	}
}

/// Locks one of `cpus` against every test process on the host, last first. When all of them are
/// taken, waits across every slot with blocking `flock` waiters so the first released slot wakes
/// this caller without head-of-line blocking or polling sleeps.
fn reserve(dir: &Path, cpus: &[usize]) -> (usize, File) {
	assert!(!cpus.is_empty(), "reserve needs at least one timing CPU");
	let slot = |cpu: usize| lock_file(&dir.join(format!("swole-test-cpu-{cpu}.lock")));

	// Fast path: take the highest-ranked free slot without touching the waiter pool.
	let mut pending: Vec<(usize, LockId, Option<File>)> = Vec::with_capacity(cpus.len());
	for &cpu in cpus.iter().rev() {
		let file = slot(cpu);
		match file.try_lock() {
			Ok(()) => return (cpu, file),
			Err(TryLockError::WouldBlock) => {
				let meta = file.metadata().unwrap();
				pending.push((cpu, (meta.dev(), meta.ino()), Some(file)));
			}
			Err(TryLockError::Error(e)) => panic!("cannot lock CPU {cpu}: {e}"),
		}
	}

	let pool = SlotPool::get();
	struct WantedGuard<'a> {
		pool: &'a SlotPool,
		ids: Vec<LockId>,
		active: bool,
	}
	impl WantedGuard<'_> {
		fn release(&mut self, state: &mut SlotWaiters) {
			if !self.active {
				return;
			}
			self.active = false;
			for &id in &self.ids {
				if let Some(count) = state.wanted.get_mut(&id) {
					*count -= 1;
					if *count == 0 {
						state.wanted.remove(&id);
					}
				}
			}
			// Explicitly unlock and drop any ready slot nobody wants anymore so neither this
			// process nor a sibling thread's in-flight `fork()` holds it idle.
			let mut i = 0;
			while i < state.ready.len() {
				if state.wanted.contains_key(&state.ready[i].0) {
					i += 1;
				} else {
					let (_, file) = state.ready.remove(i).unwrap();
					let _ = file.unlock();
				}
			}
		}
	}
	impl Drop for WantedGuard<'_> {
		fn drop(&mut self) {
			if self.active {
				let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
				self.release(&mut state);
			}
		}
	}

	// Declare `guard` before `state` so on unwind `state` drops and unlocks before `guard` locks.
	let mut guard = WantedGuard {
		pool,
		ids: pending.iter().map(|&(_, id, _)| id).collect(),
		active: false,
	};
	let mut state = pool.state.lock().unwrap();
	for &id in &guard.ids {
		*state.wanted.entry(id).or_insert(0) += 1;
	}
	guard.active = true;

	loop {
		for &(cpu, id, _) in &pending {
			if let Some(pos) = state.ready.iter().position(|(ready_id, _)| *ready_id == id) {
				let (_, file) = state.ready.remove(pos).unwrap();
				guard.release(&mut state);
				return (cpu, file);
			}
		}
		for (cpu, id, file_slot) in &mut pending {
			if state.armed.contains(id) {
				continue;
			}
			let file = file_slot.take().unwrap_or_else(|| slot(*cpu));
			match file.try_lock() {
				Ok(()) => {
					guard.release(&mut state);
					return (*cpu, file);
				}
				Err(TryLockError::WouldBlock) => {
					state.armed.insert(*id);
					pool.spawn_waiter(*id, *cpu, file);
				}
				Err(TryLockError::Error(e)) => panic!("cannot lock CPU {cpu}: {e}"),
			}
		}
		state = pool.wake.wait(state).unwrap();
	}
}

// Write directly so libtest shows a missing speedup even for passing tests.
fn fallback(reason: impl std::fmt::Display) {
	writeln!(
		io::stderr().lock(),
		"swole integration: {reason}, using the host bench lock"
	)
	.unwrap();
}

fn available() -> bool {
	static AVAILABLE: OnceLock<bool> = OnceLock::new();
	*AVAILABLE.get_or_init(|| {
		let mut probe = Command::new("true");
		private_shm(&mut probe);
		match probe.status() {
			Ok(status) if status.success() => true,
			Ok(status) => {
				fallback(format_args!("private /dev/shm probe failed ({status})"));
				false
			}
			Err(e) => {
				fallback(format_args!("cannot mount private /dev/shm ({e})"));
				false
			}
		}
	})
}

/// Linux needs a single-threaded caller for CLONE_NEWUSER. Prepare the maps before fork,
/// when the IDs still name the caller and the allocator is safe to use.
fn private_shm(command: &mut Command) {
	// SAFETY: these return the calling process's effective IDs.
	let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
	let uid = format!("{uid} {uid} 1");
	let gid = format!("{gid} {gid} 1");
	// SAFETY: only Linux syscall wrappers and errno access in the forked child. The strings
	// live through their calls. Only the child's private mount tree can see the new tmpfs.
	unsafe {
		command.pre_exec(move || {
			if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
				return Err(io::Error::last_os_error());
			}
			for (path, value) in [
				(c"/proc/self/uid_map", uid.as_str()),
				(c"/proc/self/setgroups", "deny"),
				(c"/proc/self/gid_map", gid.as_str()),
			] {
				let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
				if fd == -1 || libc::write(fd, value.as_ptr().cast(), value.len()) != value.len() as isize {
					return Err(io::Error::last_os_error());
				}
				libc::close(fd);
			}
			let null = std::ptr::null();
			if libc::mount(null, c"/".as_ptr(), null, libc::MS_REC | libc::MS_PRIVATE, null.cast()) != 0
				|| libc::mount(
					c"tmpfs".as_ptr(),
					c"/dev/shm".as_ptr(),
					c"tmpfs".as_ptr(),
					0,
					null.cast(),
				) != 0
			{
				return Err(io::Error::last_os_error());
			}
			Ok(())
		});
	}
}

#[cfg(test)]
fn verify_plan(
	label: &str,
	allowed: Vec<usize>,
	intel: Option<&str>,
	capacity: impl Fn(usize) -> Option<u32>,
	isolated: Option<&[usize]>,
	core_pmus: &[Vec<usize>],
	siblings: impl Fn(usize) -> Option<Vec<usize>>,
) -> Option<Cpus> {
	let mut sorted_allowed = allowed.clone();
	sorted_allowed.sort_unstable();
	sorted_allowed.dedup();
	let eligible = select::performance_cpus(sorted_allowed, intel, &capacity).unwrap();
	let host_cpu = select::preferred_cpu(&eligible, isolated).map(|(c, _)| c);
	let result = plan(allowed, intel, &capacity, isolated, core_pmus, &siblings);

	let has_mixed_capacity = intel.is_none() && {
		let first = eligible.first().copied().map(&capacity);
		eligible.iter().any(|&cpu| Some(capacity(cpu)) != first)
	};
	let spans_pmus = core_pmus.len() > 1 && !core_pmus.iter().any(|pmu| eligible.iter().all(|c| pmu.contains(c)));
	let pool: Vec<usize> = match host_cpu {
		Some(host) => eligible.iter().copied().filter(|&c| c != host).collect(),
		None => Vec::new(),
	};
	let cores = group_by_core(&pool, &siblings);

	match result {
		Ok(cpus) => {
			assert!(!has_mixed_capacity, "{label}: succeeded with mixed capacities");
			assert!(!spans_pmus, "{label}: succeeded across multiple core PMUs");
			assert!(!cpus.helpers.is_empty() && !cpus.timing.is_empty(), "{label}: {cpus:?}");
			let host = host_cpu.unwrap();
			assert!(!cpus.helpers.contains(&host), "{label}: host CPU in helpers: {cpus:?}");
			assert!(!cpus.timing.contains(&host), "{label}: host CPU in timing: {cpus:?}");
			let helper_set: BTreeSet<usize> = cpus.helpers.iter().copied().collect();
			let timing_set: BTreeSet<usize> = cpus.timing.iter().copied().collect();
			assert_eq!(helper_set.len(), cpus.helpers.len(), "{label}: duplicate helper");
			assert_eq!(timing_set.len(), cpus.timing.len(), "{label}: duplicate timing");
			assert!(helper_set.is_disjoint(&timing_set), "{label}: helper/timing overlap");
			for &cpu in helper_set.iter().chain(&timing_set) {
				assert!(eligible.contains(&cpu), "{label}: CPU {cpu} not eligible");
			}
			// Physical-core separation when topology is known: no timing CPU shares a core with
			// any helper CPU or with any other timing CPU.
			if let Some(cores) = &cores {
				let core_of = |cpu: usize| {
					cores
						.iter()
						.position(|core| core.contains(&cpu))
						.unwrap_or_else(|| panic!("{label}: CPU {cpu} missing from core map"))
				};
				let helper_cores: BTreeSet<usize> = cpus.helpers.iter().map(|&c| core_of(c)).collect();
				let mut timing_cores = BTreeSet::new();
				for &t in &cpus.timing {
					let core = core_of(t);
					assert!(
						!helper_cores.contains(&core),
						"{label}: timing CPU {t} shares core {core} with helpers {:?}",
						cpus.helpers
					);
					assert!(
						timing_cores.insert(core),
						"{label}: two timing CPUs share core {core}: {:?}",
						cpus.timing
					);
				}
			}
			// Ranking invariant checked directly against the real `cores.rs` rules.
			for &t in &cpus.timing {
				let mut mask = cpus.helpers.clone();
				mask.push(t);
				mask.sort_unstable();
				assert!(mask.len() >= 2, "{label}: mask {mask:?} needs >= 2 CPUs");
				let child_perf = select::performance_cpus(mask.clone(), intel, &capacity).unwrap();
				let (picked, _) = select::preferred_cpu(&child_perf, isolated).unwrap();
				assert_eq!(
					picked, t,
					"{label}: cores.rs picked CPU {picked} instead of reserved {t} for mask {mask:?} \
					 (helpers={:?}, timing={:?}, isolated={isolated:?})",
					cpus.helpers, cpus.timing
				);
			}
			Some(cpus)
		}
		Err(reason) => {
			let cannot_partition = pool.len() < 2
				|| has_mixed_capacity
				|| spans_pmus
				|| cores.as_ref().is_some_and(|groups| groups.len() < 2);
			assert!(
				cannot_partition,
				"{label}: unexpectedly fell back ({reason}) for eligible={eligible:?}, pool={pool:?}, cores={cores:?}"
			);
			None
		}
	}
}

#[test]
fn leaves_the_last_eligible_cpu_to_the_host() {
	let allowed = vec![1, 3, 4, 7, 9, 10];
	let no_smt = |c| Some(vec![c]);
	// Intel performance cores intersect allowed on [1, 3, 7]; host gets 7, leaving [1] / [3].
	let cpus = verify_plan("intel-hit", allowed.clone(), Some("0-3,7"), |_| None, None, &[], no_smt).unwrap();
	assert_eq!(cpus.helpers, [1]);
	assert_eq!(cpus.timing, [3]);
	// Disjoint Intel performance cores fall back to all allowed; host gets 10.
	let cpus = verify_plan("intel-miss", allowed.clone(), Some("0,2"), |_| None, None, &[], no_smt).unwrap();
	assert_eq!(cpus.helpers, [1, 3]);
	assert_eq!(cpus.timing, [4, 7, 9]);
	// Without Intel performance cores, host gets 10.
	let cpus = verify_plan("plain", allowed, None, |_| None, None, &[], no_smt).unwrap();
	assert_eq!(cpus.helpers, [1, 3]);
	assert_eq!(cpus.timing, [4, 7, 9]);
	// Single CPU falls back cleanly.
	assert_eq!(verify_plan("single", vec![3], None, |_| None, None, &[], no_smt), None);
}

#[test]
fn every_child_times_on_its_own_cpu_beside_a_helper() {
	let no_smt = |c| Some(vec![c]);
	for count in 0..3 {
		assert_eq!(
			verify_plan(
				&format!("no-smt-{count}"),
				(0..count).collect(),
				None,
				|_| None,
				None,
				&[],
				no_smt
			),
			None
		);
		assert_eq!(
			verify_plan(
				&format!("no-topo-{count}"),
				(0..count).collect(),
				None,
				|_| None,
				None,
				&[],
				|_| None
			),
			None
		);
	}
	for count in 3..=128 {
		let cpus = verify_plan(
			&format!("no-smt-{count}"),
			(0..count).collect(),
			None,
			|_| None,
			None,
			&[],
			no_smt,
		)
		.unwrap();
		assert!(cpus.helpers.last() < cpus.timing.first(), "{count}");
		assert!(cpus.helpers.into_iter().chain(cpus.timing).eq(0..count - 1), "{count}");
		let fallback = verify_plan(
			&format!("no-topo-{count}"),
			(0..count).collect(),
			None,
			|_| None,
			None,
			&[],
			|_| None,
		)
		.unwrap();
		assert!(fallback.helpers.last() < fallback.timing.first(), "{count}");
		assert!(
			fallback.helpers.into_iter().chain(fallback.timing).eq(0..count - 1),
			"{count}"
		);
	}
}

#[test]
fn respects_isolcpus_big_little_and_smt_partitioning() {
	let no_smt = |c| Some(vec![c]);
	// 1. isolcpus on low CPUs: host takes highest isolated (2), remaining isolated (1) outranks
	// non-isolated CPUs so it lands in timing rather than helpers.
	let cpus = verify_plan("isol-low", (0..8).collect(), None, |_| None, Some(&[1, 2]), &[], no_smt).unwrap();
	assert!(!cpus.helpers.contains(&1) && !cpus.helpers.contains(&2));
	assert!(cpus.timing.contains(&1) && !cpus.timing.contains(&2));

	// 2. Heterogeneous big.LITTLE AArch64: big cores low (0..4 cap 1024), little high (4..8 cap 512).
	let big_low = |c: usize| Some(if c < 4 { 1024 } else { 512 });
	let big_little_pmus = [vec![0, 1, 2, 3], vec![4, 5, 6, 7]];
	let cpus = verify_plan(
		"big-low",
		(0..8).collect(),
		None,
		big_low,
		None,
		&big_little_pmus,
		no_smt,
	)
	.unwrap();
	assert_eq!(cpus.helpers, [0]);
	assert_eq!(cpus.timing, [1, 2]);

	// 3. Multiple core PMUs with equal capacity fall back cleanly so Pmu::find() cannot switch PMUs.
	let equal_cap = |_: usize| Some(1024);
	assert_eq!(
		verify_plan(
			"multi-pmu-equal",
			(0..8).collect(),
			None,
			equal_cap,
			None,
			&big_little_pmus,
			no_smt
		),
		None
	);

	// 4. Tri-cluster with only 2 big cores falls back cleanly to host LOCK_EX.
	let tri_small = |c: usize| {
		Some(if c < 4 {
			300
		} else if c < 6 {
			700
		} else {
			1024
		})
	};
	assert_eq!(
		verify_plan("tri-small", (0..8).collect(), None, tri_small, None, &[], no_smt),
		None
	);

	// 5. Partial/mixed cpu_capacity fails closed so a narrowed child mask cannot flip capacity rules.
	let mixed_cap = |c: usize| (c < 7).then_some(if c < 4 { 1024 } else { 512 });
	assert_eq!(
		verify_plan("mixed-cap", (0..8).collect(), None, mixed_cap, None, &[], no_smt),
		None
	);

	// 6. Adjacent SMT ({2k, 2k+1}) separates physical cores and keeps one timing CPU per core.
	let adj_smt = |c: usize| Some(vec![c & !1, (c & !1) + 1]);
	let cpus = verify_plan("adj-smt-8", (0..8).collect(), None, |_| None, None, &[], adj_smt).unwrap();
	assert_eq!(cpus.helpers, [0, 1, 2, 3]);
	assert_eq!(cpus.timing, [5, 6]);

	// 7. Strided SMT ({k, k + half}) preserves ranking and core separation across every timing CPU.
	let strided_smt = |c: usize| {
		let base = c % 4;
		Some(vec![base, base + 4])
	};
	let cpus = verify_plan(
		"strided-smt-8",
		(0..8).collect(),
		None,
		|_| None,
		None,
		&[],
		strided_smt,
	)
	.unwrap();
	assert_eq!(cpus.helpers, [0, 3, 4]);
	assert_eq!(cpus.timing, [5, 6]);

	// 8. Single physical core with 4 SMT threads cannot separate helpers and timing by core.
	let one_core = |_: usize| Some(vec![0, 1, 2, 3]);
	assert_eq!(
		verify_plan("single-core-smt", (0..4).collect(), None, |_| None, None, &[], one_core),
		None
	);
}

#[test]
fn proves_ranking_and_core_isolation_across_generated_topologies() {
	// Deterministic xorshift64 so failures reproduce identically across runs and hosts.
	let mut seed: u64 = 0x5EED_C0DE_501E_0001;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed
	};

	// Exhaustive small topologies: every `isolated` subset on 4/6/8 CPUs across
	// no-SMT, adjacent SMT, strided SMT, and missing-topology fallback.
	for n in [4usize, 6, 8] {
		let half = n / 2;
		for iso_bits in 0..(1u32 << n) {
			let iso: Vec<usize> = (0..n).filter(|&c| iso_bits & (1 << c) != 0).collect();
			let isolated = (!iso.is_empty()).then_some(iso.as_slice());
			verify_plan(
				&format!("ex-nosmt-{n}-{iso_bits:#x}"),
				(0..n).collect(),
				None,
				|_| None,
				isolated,
				&[],
				|c| Some(vec![c]),
			);
			verify_plan(
				&format!("ex-adj-{n}-{iso_bits:#x}"),
				(0..n).collect(),
				None,
				|_| None,
				isolated,
				&[],
				|c| Some(vec![c & !1, (c & !1) + 1]),
			);
			verify_plan(
				&format!("ex-strided-{n}-{iso_bits:#x}"),
				(0..n).collect(),
				None,
				|_| None,
				isolated,
				&[],
				|c| {
					let base = c % half;
					Some(vec![base, base + half])
				},
			);
			verify_plan(
				&format!("ex-fallback-{n}-{iso_bits:#x}"),
				(0..n).collect(),
				None,
				|_| None,
				isolated,
				&[],
				|_| None,
			);
		}
	}

	// Generated larger and heterogeneous topologies: big.LITTLE / tri-cluster ARM capacities,
	// hybrid Intel cpu_core lists, 1/2/4-way adjacent & strided SMT, sparse affinity masks,
	// and varied isolcpus subsets.
	for case in 0..400usize {
		let total = [4, 6, 8, 12, 16, 24, 32, 64, 128][case % 9];
		let smt_mode = (next() % 6) as usize;
		let siblings_of = move |c: usize| -> Option<Vec<usize>> {
			match smt_mode {
				0 => Some(vec![c]),                    // No SMT
				1 => Some(vec![c & !1, (c & !1) + 1]), // 2-way adjacent
				2 => {
					// 2-way strided
					let half = total / 2;
					let base = c % half;
					Some(vec![base, base + half])
				}
				3 if total % 4 == 0 => {
					// 4-way adjacent
					let base = c & !3;
					Some(vec![base, base + 1, base + 2, base + 3])
				}
				4 if total % 4 == 0 => {
					// 4-way strided
					let quarter = total / 4;
					let base = c % quarter;
					Some(vec![base, base + quarter, base + 2 * quarter, base + 3 * quarter])
				}
				_ => None, // Missing topology fallback
			}
		};

		// Choose an allowed subset (either full host or sparse taskset/cgroup mask).
		let allowed: Vec<usize> = if next() % 3 == 0 {
			(0..total).collect()
		} else {
			let keep_pct = 25 + (next() % 70);
			(0..total).filter(|_| next() % 100 < keep_pct).collect()
		};

		// Choose heterogeneity: homogeneous, Intel hybrid cpu_core, big.LITTLE, tri-cluster, or mixed.
		let hetero = (next() % 6) as usize;
		let intel_owned: Option<String> = match hetero {
			1 => Some(format!("0-{}", (total / 2).saturating_sub(1))),
			2 => Some(format!("{}-{}", total / 2, total - 1)),
			_ => None,
		};
		let caps: Vec<Option<u32>> = match hetero {
			3 => {
				// big.LITTLE with big either low or high.
				let big_high = next() % 2 == 0;
				let split = total / 2;
				(0..total)
					.map(|c| Some(if (c >= split) == big_high { 1024 } else { 512 }))
					.collect()
			}
			4 => {
				// Tri-cluster (little / mid / big) in random permutation of thirds.
				let levels = [300u32, 700, 1024];
				let rot = (next() % 3) as usize;
				(0..total)
					.map(|c| {
						let band = (c * 3 / total + rot) % 3;
						Some(levels[band])
					})
					.collect()
			}
			5 => {
				// Partial/mixed capacities (some missing) to verify fail-closed behavior.
				(0..total)
					.map(|c| (next() % 5 != 0).then_some(if c < total / 2 { 1024 } else { 512 }))
					.collect()
			}
			_ => vec![None; total],
		};

		// Choose isolated set (none, empty, sparse, low, high, all).
		let iso_mode = (next() % 6) as usize;
		let iso_vec: Vec<usize> = match iso_mode {
			0 | 1 => Vec::new(),
			2 => (0..total).filter(|_| next() % 4 == 0).collect(),
			3 => (0..(total / 3).max(1)).collect(),
			4 => (total.saturating_sub((total / 3).max(1))..total).collect(),
			_ => (0..total).collect(),
		};
		let isolated = match iso_mode {
			0 => None,
			_ => Some(iso_vec.as_slice()),
		};

		verify_plan(
			&format!("gen-{case}-n{total}-smt{smt_mode}-h{hetero}-iso{iso_mode}"),
			allowed,
			intel_owned.as_deref(),
			|c| caps.get(c).copied().flatten(),
			isolated,
			&[],
			siblings_of,
		);
	}
}

#[cfg(test)]
fn release(slot: (usize, File)) {
	// Unlock explicitly so another test thread's in-flight `fork()` cannot keep this test's
	// scratch lock held until that child execs.
	let _ = slot.1.unlock();
	drop(slot);
}

#[test]
fn reserves_each_cpu_once_and_waits_when_all_are_taken() {
	let dir = super::scratch("timing-cpus");
	let cpus = [1, 2];
	let held = [reserve(&dir, &cpus), reserve(&dir, &cpus)];
	assert_eq!([held[0].0, held[1].0], [2, 1]);
	std::thread::scope(|scope| {
		let (send, recv) = std::sync::mpsc::channel();
		let dir = &*dir;
		scope.spawn(move || send.send(reserve(dir, &cpus)).unwrap());
		// Give a broken wait time to return. A correct one cannot, however slow the host.
		assert!(recv.recv_timeout(std::time::Duration::from_millis(50)).is_err());
		for slot in held {
			release(slot);
		}
		let got = recv.recv().unwrap();
		assert!(cpus.contains(&got.0));
		release(got);
	});
}

#[test]
fn reserve_does_not_head_of_line_block_on_a_held_slot() {
	let dir = super::scratch("timing-cpus-hol");
	let cpus = [1, 2];
	// Two consecutive releases of slot 2 while slot 1 stays held defeat any static or
	// round-robin waiter assignment to one fixed slot.
	for round in 0..2 {
		let held2 = reserve(&dir, &cpus);
		let held1 = reserve(&dir, &cpus);
		assert_eq!((held2.0, held1.0), (2, 1));
		std::thread::scope(|scope| {
			let (send, recv) = std::sync::mpsc::channel();
			let dir = &*dir;
			scope.spawn(move || send.send(reserve(dir, &cpus)).unwrap());
			assert!(recv.recv_timeout(std::time::Duration::from_millis(50)).is_err());
			release(held2);
			let got = recv.recv_timeout(std::time::Duration::from_secs(30));
			release(held1);
			let slot = got.unwrap_or_else(|_| panic!("round {round}: waiter blocked on held slot 1"));
			assert_eq!(slot.0, 2, "round {round}");
			release(slot);
		});
	}
	// Symmetric check: freeing slot 1 while slot 2 stays held also wakes the waiter immediately.
	let held2 = reserve(&dir, &cpus);
	let held1 = reserve(&dir, &cpus);
	std::thread::scope(|scope| {
		let (send, recv) = std::sync::mpsc::channel();
		let dir = &*dir;
		scope.spawn(move || send.send(reserve(dir, &cpus)).unwrap());
		assert!(recv.recv_timeout(std::time::Duration::from_millis(50)).is_err());
		release(held1);
		let got = recv.recv_timeout(std::time::Duration::from_secs(30));
		release(held2);
		let slot = got.expect("waiter blocked on held slot 2");
		assert_eq!(slot.0, 1);
		release(slot);
	});
}

#[test]
fn child_inherits_the_shared_host_lock_and_can_lock_privately() {
	let Some(reservation) = Reservation::take() else {
		return;
	};
	// Stdin is a second open of the host lock. Find the inherited descriptor after exec,
	// check reader and writer exclusion on the host, then lock the same path privately.
	let mut child = Command::new("sh");
	child.env_remove("MBX_SCHED_DISABLE");
	child.stdin(lock_file(Path::new(LOCK))).args([
		"-c",
		r#"
			[ "$MBX_SCHED_DISABLE" = 1 ] || exit 1
			for fd in /proc/self/fd/*; do
				if [ "$fd" != /proc/self/fd/0 ] && [ "$fd" -ef /proc/self/fd/0 ]; then
					flock -sn 0 && ! flock -xn 0 && flock -xn "$1" true
					exit $?
				fi
			done
			exit 1
		"#,
		"sh",
		LOCK,
	]);
	let out = reservation.output(child);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
