//! Share the host lock only between tests that don't compare wall times. Each runner still
//! takes its normal exclusive lock, on a fresh tmpfs visible only to that child.

use std::fs::{File, Permissions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock};

const LOCK: &str = "/dev/shm/swole-bench.lock";

pub(super) fn output(mut command: Command) -> Output {
	let cpus = timing_cpus();
	// No parent lock on either fallback: the ordinary child takes LOCK_EX on the host file.
	if cpus.is_empty() {
		fallback("only one eligible CPU");
		return command.output().unwrap();
	}
	if !available() {
		return command.output().unwrap();
	}

	let lock = host_lock();
	lock.lock_shared().unwrap();
	let cpu = Cpu::take(&cpus);
	private_shm(&mut command);
	// The host scheduler must not size its shared pool from this child's CPU mask.
	command.env("MBX_SCHED_DISABLE", "1");
	let mut mask = [0u64; 64];
	for id in cpus.into_iter().take_while(|id| *id <= cpu.0) {
		mask[id / 64] |= 1 << (id % 64);
	}
	// Pass the host lock through exec so even a runner orphaned by a killed test harness
	// excludes real benchmarks. Only closing the last copy releases the shared lock.
	// SAFETY: only system calls on a live descriptor and mask between fork and exec.
	unsafe {
		command.pre_exec(move || {
			if libc::fcntl(lock.as_raw_fd(), libc::F_SETFD, 0) == -1
				|| libc::sched_setaffinity(0, size_of_val(&mask), mask.as_ptr().cast()) != 0
			{
				return Err(io::Error::last_os_error());
			}
			Ok(())
		});
	}
	command.output().unwrap()
}

fn timing_cpus() -> Vec<usize> {
	let cores = std::fs::read_to_string("/sys/bus/event_source/devices/cpu_core/cpus").ok();
	candidates(super::allowed(), cores.as_deref())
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
fn host_lock() -> File {
	match File::create_new(LOCK) {
		Ok(file) => {
			file.set_permissions(Permissions::from_mode(0o644)).unwrap();
			file
		}
		Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::open(LOCK).unwrap(),
		Err(e) => panic!("cannot create {LOCK}: {e}"),
	}
}

// Reserve a distinct last CPU for each active runner, keeping lower CPUs for its Cargo builds.
// When there are more children than CPUs, spread the overflow over the least busy CPUs.
struct Cpu(usize);
static ACTIVE: Mutex<Vec<usize>> = Mutex::new(Vec::new());

impl Cpu {
	fn take(cpus: &[usize]) -> Self {
		let mut active = ACTIVE.lock().unwrap();
		let cpu = *cpus
			.iter()
			.rev()
			.min_by_key(|cpu| active.iter().filter(|id| id == cpu).count())
			.unwrap();
		active.push(cpu);
		Self(cpu)
	}
}

impl Drop for Cpu {
	fn drop(&mut self) {
		let mut active = ACTIVE.lock().unwrap();
		let index = active.iter().position(|id| *id == self.0).unwrap();
		active.swap_remove(index);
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

#[test]
fn leaves_the_last_eligible_cpu_to_the_host() {
	let allowed = vec![1, 3, 4, 7, 9, 10];
	assert_eq!(candidates(allowed.clone(), Some("0-3,7")), [1, 3]);
	assert_eq!(candidates(allowed.clone(), Some("0,2")), [1, 3, 4, 7, 9]);
	assert_eq!(candidates(allowed, None), [1, 3, 4, 7, 9]);
	assert!(candidates(vec![3], None).is_empty());
}

#[test]
fn child_inherits_the_shared_host_lock_and_can_lock_privately() {
	if timing_cpus().is_empty() || !available() {
		return;
	}
	// Stdin is a second open of the host lock. Find the inherited descriptor after exec,
	// check reader and writer exclusion on the host, then lock the same path privately.
	let mut child = Command::new("sh");
	child.env_remove("MBX_SCHED_DISABLE");
	child.stdin(host_lock()).args([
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
	let out = output(child);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
