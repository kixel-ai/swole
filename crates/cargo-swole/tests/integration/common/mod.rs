#[cfg(swole_sim)]
pub mod callgrind;
// `run`'s sim cache and `test`'s cached runs.
#[cfg(all(
	target_os = "linux",
	any(target_arch = "x86_64", all(target_arch = "aarch64", target_env = "gnu"))
))]
pub mod mbx;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
#[cfg(unix)]
use std::sync::OnceLock;
use std::thread::ThreadId;

/// The target SwoleSim's hosts build for.
#[cfg(swole_sim)]
pub const TARGET: &str = if cfg!(target_arch = "aarch64") {
	"aarch64-unknown-linux-gnu"
} else {
	"x86_64-unknown-linux-gnu"
};

/// Link the Linux fixtures that must run without a preload. Rustc switches back to
/// `-Bdynamic` after the static libraries. End in static mode so mold also defines
/// glibc's `__rela_iplt_{start,end}` bounds for IFUNC resolution before main.
#[cfg(swole_sim)]
pub fn static_rustflags() -> Vec<String> {
	let mut flags = vec![
		"-Ctarget-feature=+crt-static".to_owned(),
		"-Clink-arg=-Wl,-Bstatic".to_owned(),
	];
	if let Ok(path) = std::env::var("SWOLE_TEST_STATIC_LIBC")
		&& !path.is_empty()
	{
		flags.push(format!("-Lnative={path}"));
	}
	flags
}

/// The fixture benchmarks whose measured calls run another thread.
#[cfg(unix)]
pub const THREADED: [&str; 3] = ["handed", "spawned[100000]", "spawned[10000]"];

/// An empty directory under the target's tmp dir, removed when its test passes and kept when it
/// panics, for debugging. A scratch repository left behind makes `quest worktree release` refuse
/// the checkout. Names are unique across every test, so no test removes another's, nor, by naming
/// its packages for them, builds over another's in a shared target directory.
pub struct Scratch(PathBuf);

#[cfg(all(
	target_os = "linux",
	target_env = "gnu",
	any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn user_namespaces_available() -> bool {
	// Formatted before the fork, after which the child makes system calls alone.
	// SAFETY: geteuid has no preconditions.
	let uid = unsafe { libc::geteuid() };
	let map = format!("{uid} {uid} 1");
	let path = c"/proc/self/uid_map";
	let flags = libc::CLONE_NEWUSER | libc::CLONE_NEWNET | libc::CLONE_NEWIPC | libc::CLONE_NEWNS;
	// SAFETY: the child makes only async-signal-safe calls on memory allocated before fork.
	unsafe {
		let pid = libc::fork();
		assert!(pid >= 0, "fork: {}", std::io::Error::last_os_error());
		if pid == 0 {
			if libc::unshare(flags) == -1 {
				libc::_exit(1);
			}
			let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
			let written = fd >= 0 && libc::write(fd, map.as_ptr().cast(), map.len()) == map.len() as isize;
			libc::_exit(if written { 0 } else { 1 });
		}
		let mut status = 0;
		assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
		libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
	}
}

#[cfg(all(
	target_os = "linux",
	target_env = "gnu",
	any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn sandbox_unavailable(report: &str) -> bool {
	if report.contains("cannot set up the test namespaces") {
		assert!(!user_namespaces_available(), "namespace probe succeeded: {report}");
		return true;
	}
	if report.contains("cannot restrict the test filesystem") {
		// LANDLOCK_CREATE_RULESET_VERSION queries the highest ABI without installing a policy.
		// SAFETY: the probe passes a null pointer and the documented query arguments.
		let abi = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0usize, 1u32) };
		assert!(abi < 3, "Landlock ABI {abi} can restrict the filesystem: {report}");
		return true;
	}
	false
}

/// Cargo supplies a build-time directory. A sandbox supplies its writable directory at launch.
pub fn tmpdir() -> PathBuf {
	std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(|| env!("CARGO_TARGET_TMPDIR").into(), PathBuf::from)
}

/// Cargo's target directory, which outlives the scratch directories under its `tmp`.
#[cfg(unix)]
pub fn target_root() -> PathBuf {
	tmpdir()
		.parent()
		.expect("CARGO_TARGET_TMPDIR has a target parent")
		.to_path_buf()
}

/// Swole in a generated benchmark workspace. Each fixture needs distinct package names, which the
/// compiler wrapper checks, and builds its own sources even beside another checkout of them.
/// Cargo unlocks the target after building, while swole still uses the executables. The shared
/// target lives beside `target/tmp`, so passing tests do not leave fixture artifacts in scratch.
#[cfg(unix)]
pub fn fixture() -> Command {
	static BIN: OnceLock<PathBuf> = OnceLock::new();
	let target = target_root().join("fixture-target");
	let bin = BIN.get_or_init(|| {
		let bin = target.join("bin");
		std::fs::create_dir_all(&bin).unwrap();
		// Cargo fingerprints even dependencies with the workspace's absolute path remap.
		// Apply it to workspace members alone. The dependencies all live outside the
		// fixture, so their rustc flags (including the registry remap) can stay identical.
		script(&bin.join("cargo"), include_str!("fixture-cargo.sh"));
		script(&bin.join("member"), include_str!("fixture-member.sh"));
		bin
	});
	let path = std::env::var_os("PATH").unwrap();
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	clean_cargo_env(&mut command);
	command
		.env(
			"PATH",
			std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path))).unwrap(),
		)
		.env("FIXTURE_PATH", path)
		.env("FIXTURE_RUN", std::process::id().to_string())
		.env("FIXTURE_TEST", std::thread::current().name().unwrap_or("unnamed"))
		.env("CARGO_TARGET_DIR", &target)
		.env("CARGO_NET_OFFLINE", "true");
	command
}

/// Removes Cargo rustflags supplied by the host and gives Cargo a home without host config files.
/// Scratch workspaces still provide any project-local config they are testing.
pub fn clean_cargo_env(command: &mut Command) {
	command
		.env_remove("CARGO_ENCODED_RUSTFLAGS")
		.env_remove("RUSTFLAGS")
		.env_remove("CARGO_BUILD_RUSTFLAGS");
	for (name, _) in std::env::vars_os() {
		let name = name.to_string_lossy();
		if name.starts_with("CARGO_TARGET_") && name.ends_with("_RUSTFLAGS") {
			command.env_remove(name.as_ref());
		}
	}
	#[cfg(unix)]
	command.env("CARGO_HOME", cargo_home_without_config());
}

#[cfg(unix)]
fn cargo_home_without_config() -> &'static Path {
	static HOME: OnceLock<PathBuf> = OnceLock::new();
	HOME.get_or_init(|| {
		let real = std::env::var_os("CARGO_HOME")
			.map(PathBuf::from)
			.unwrap_or_else(|| Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"));
		let home = tmpdir().join("cargo-home-without-config");
		std::fs::create_dir_all(&home).unwrap();
		if let Ok(entries) = std::fs::read_dir(real) {
			for entry in entries.flatten() {
				let name = entry.file_name();
				if name.to_string_lossy().starts_with("config") {
					continue;
				}
				let destination = home.join(&name);
				if std::fs::symlink_metadata(&destination).is_err() {
					std::os::unix::fs::symlink(entry.path(), destination).unwrap();
				}
			}
		}
		home
	})
}

pub fn scratch(name: &str) -> Scratch {
	// A test may empty its own directory, by asking for it again.
	static OWNERS: Mutex<BTreeMap<String, ThreadId>> = Mutex::new(BTreeMap::new());
	let test = std::thread::current().id();
	let owner = *OWNERS
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.entry(name.to_owned())
		.or_insert(test);
	assert_eq!(owner, test, "two tests name a scratch directory {name}");
	let dir = tmpdir().join(name);
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	Scratch(dir)
}

#[cfg(unix)]
impl Scratch {
	/// Scratch names are unique across tests, so they also make safe package names.
	pub fn name(&self) -> &str {
		self.0.file_name().unwrap().to_str().unwrap()
	}
}

impl Deref for Scratch {
	type Target = Path;

	fn deref(&self) -> &Path {
		&self.0
	}
}

impl AsRef<Path> for Scratch {
	fn as_ref(&self) -> &Path {
		&self.0
	}
}

impl AsRef<OsStr> for Scratch {
	fn as_ref(&self) -> &OsStr {
		self.0.as_os_str()
	}
}

impl Drop for Scratch {
	fn drop(&mut self) {
		if !std::thread::panicking() {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}
}

/// Writes an executable script at `path` from a child process, so this process never holds a
/// writable descriptor to it: a process another test thread forks meanwhile would keep one until
/// it execs, and running the script then fails with `ETXTBSY`.
#[cfg(unix)]
pub fn script(path: &Path, text: &str) {
	use std::io::Write;
	let mut child = std::process::Command::new("sh")
		.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
		.arg(path)
		.stdin(std::process::Stdio::piped())
		.spawn()
		.unwrap();
	child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
	assert!(child.wait().unwrap().success(), "cannot write {}", path.display());
}

#[cfg(target_os = "linux")]
mod bench_lock;

/// Runs `bench` commands beside other tests' on Linux, timing on a CPU no other test's `bench`
/// uses until this drops. Counters, clock ticks, CPU use, and changes far past any load's hold
/// there, but the host's other processes still share the CPU, so no test may assert on a small
/// wall-clock difference.
#[cfg(unix)]
pub struct Bench {
	#[cfg(target_os = "linux")]
	reservation: Option<bench_lock::Reservation>,
}

#[cfg(unix)]
impl Bench {
	pub fn reserve() -> Self {
		Self {
			#[cfg(target_os = "linux")]
			reservation: bench_lock::Reservation::take(),
		}
	}

	pub fn output(&self, mut command: Command) -> std::process::Output {
		#[cfg(target_os = "linux")]
		if let Some(reservation) = &self.reservation {
			return reservation.output(command);
		}
		command.output().unwrap()
	}

	/// Isolates a `command` the test spawns itself, just before it does.
	#[cfg(swole_sim)]
	pub fn isolate(&self, command: &mut Command) {
		if let Some(reservation) = &self.reservation {
			reservation.isolate(command);
		}
	}
}

/// Runs `command`, a `bench` on a [`Bench`] of its own. Runs whose fingerprints a test compares
/// need one between them. Mixed tests still run their list, sim and inspect commands as usual.
#[cfg(unix)]
pub fn non_timing(mut command: Command) -> std::process::Output {
	if command.get_args().next().is_some_and(|arg| arg == "bench") {
		return Bench::reserve().output(command);
	}
	command.output().unwrap()
}

#[cfg(target_os = "linux")]
/// The CPUs this process may run on.
pub fn allowed() -> Vec<usize> {
	unsafe extern "C" {
		fn sched_getaffinity(pid: i32, size: usize, mask: *mut u64) -> i32;
	}
	let mut mask = [0u64; 64];
	assert_eq!(
		// SAFETY: mask is writable for the exact byte count passed to sched_getaffinity.
		unsafe { sched_getaffinity(0, size_of_val(&mask), mask.as_mut_ptr()) },
		0
	);
	(0..mask.len() * 64)
		.filter(|cpu| mask[cpu / 64] & 1 << (cpu % 64) != 0)
		.collect()
}
