#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod callgrind;
// `run`'s sim cache and `test`'s cached runs.
#[cfg(all(
	target_os = "linux",
	any(target_arch = "x86_64", all(target_arch = "aarch64", target_env = "gnu"))
))]
pub mod mbx;

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::sync::OnceLock;

/// The fixture benchmarks whose measured calls run another thread.
#[cfg(unix)]
pub const THREADED: [&str; 3] = ["handed", "spawned[100000]", "spawned[10000]"];

/// An empty directory under the target's tmp dir, removed when its test passes and kept when it
/// panics, for debugging. A scratch repository left behind makes `quest worktree release` refuse
/// the checkout. Names are unique across every test, so no test removes another's.
pub struct Scratch(PathBuf);

/// Cargo supplies a build-time directory. A sandbox supplies its writable directory at launch.
pub fn tmpdir() -> PathBuf {
	std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(|| env!("CARGO_TARGET_TMPDIR").into(), PathBuf::from)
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
	let dir = tmpdir().join(name);
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	Scratch(dir)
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

/// Only for tests that make no assertions about wall-clock differences. Mixed tests still
/// run their list, sim and inspect commands as usual.
#[cfg(unix)]
pub fn non_timing(mut command: Command) -> std::process::Output {
	#[cfg(target_os = "linux")]
	if command.get_args().next().is_some_and(|arg| arg == "bench") {
		return bench_lock::output(command);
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
	// SAFETY: the mask is as large as it says.
	assert_eq!(
		unsafe { sched_getaffinity(0, size_of_val(&mask), mask.as_mut_ptr()) },
		0
	);
	(0..mask.len() * 64)
		.filter(|cpu| mask[cpu / 64] & 1 << (cpu % 64) != 0)
		.collect()
}
