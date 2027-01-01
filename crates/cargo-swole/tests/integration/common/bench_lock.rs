//! Runs `swole bench` tests beside each other, each timing on a CPU no other such test uses.
//! They share the host lock, so a real benchmark still times alone. Each runner takes its normal
//! exclusive lock on a fresh tmpfs visible only to that child.

use std::fs::{File, Permissions, TryLockError};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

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
		let Some(cpus) = timing_cpus() else {
			fallback("fewer than three eligible CPUs");
			return None;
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
/// CPU of `timing` it reserves, its mask's last, which no other child's mask holds.
#[derive(Debug, PartialEq)]
struct Cpus {
	helpers: Vec<usize>,
	timing: Vec<usize>,
}

fn timing_cpus() -> Option<Cpus> {
	let cores = std::fs::read_to_string("/sys/bus/event_source/devices/cpu_core/cpus").ok();
	split(candidates(super::allowed(), cores.as_deref()))
}

/// A child's mask needs two CPUs, as a threaded benchmark may refuse to run on one.
fn split(mut cpus: Vec<usize>) -> Option<Cpus> {
	if cpus.len() < 2 {
		return None;
	}
	let timing = cpus.split_off(cpus.len() / 2);
	Some(Cpus { helpers: cpus, timing })
}

// As in cores::performance, use performance CPUs if any are allowed. Otherwise two masks
// ending on different efficiency cores could both time on the same last performance core.
fn candidates(mut allowed: Vec<usize>, performance: Option<&str>) -> Vec<usize> {
	if let Some(list) = performance {
		let mut cores = Vec::new();
		for part in list.trim().split(',').filter(|part| !part.is_empty()) {
			let (first, last) = part.split_once('-').unwrap_or((part, part));
			cores.extend(first.parse::<usize>().unwrap()..=last.parse::<usize>().unwrap());
		}
		if allowed.iter().any(|cpu| cores.contains(cpu)) {
			allowed.retain(|cpu| cores.contains(cpu));
		}
	}
	allowed.pop(); // Leave the host's last timing CPU alone.
	allowed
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

/// Locks one of `cpus` against every test process on the host, last first. With all of them taken,
/// waits for one, a different one each time so waiters spread out.
fn reserve(dir: &Path, cpus: &[usize]) -> (usize, File) {
	static WAITERS: AtomicUsize = AtomicUsize::new(0);
	let slot = |cpu: usize| lock_file(&dir.join(format!("swole-test-cpu-{cpu}.lock")));
	for &cpu in cpus.iter().rev() {
		let file = slot(cpu);
		match file.try_lock() {
			Ok(()) => return (cpu, file),
			Err(TryLockError::WouldBlock) => {}
			Err(TryLockError::Error(e)) => panic!("cannot lock CPU {cpu}: {e}"),
		}
	}
	let cpu = cpus[WAITERS.fetch_add(1, Ordering::Relaxed) % cpus.len()];
	let file = slot(cpu);
	file.lock().unwrap();
	(cpu, file)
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

#[test]
fn leaves_the_last_eligible_cpu_to_the_host() {
	let allowed = vec![1, 3, 4, 7, 9, 10];
	assert_eq!(candidates(allowed.clone(), Some("0-3,7")), [1, 3]);
	assert_eq!(candidates(allowed.clone(), Some("0,2")), [1, 3, 4, 7, 9]);
	assert_eq!(candidates(allowed, None), [1, 3, 4, 7, 9]);
	assert!(candidates(vec![3], None).is_empty());
}

#[test]
fn every_child_times_on_its_own_cpu_beside_a_helper() {
	for count in 0..3 {
		assert_eq!(split(candidates((0..count).collect(), None)), None, "{count}");
	}
	for count in 3..=128 {
		let Cpus { helpers, timing } = split(candidates((0..count).collect(), None)).unwrap();
		assert!(!helpers.is_empty() && !timing.is_empty(), "{count}");
		// A runner times on the last CPU of its mask.
		assert!(helpers.last() < timing.first(), "{count}");
		// No CPU is dropped or in both, and the host's last is in neither.
		assert!(helpers.into_iter().chain(timing).eq(0..count - 1), "{count}");
	}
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
		scope.spawn(move || send.send(reserve(dir, &cpus).0).unwrap());
		// Give a broken wait time to return. A correct one cannot, however slow the host.
		assert!(recv.recv_timeout(std::time::Duration::from_millis(50)).is_err());
		drop(held);
		assert!(cpus.contains(&recv.recv().unwrap()));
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
