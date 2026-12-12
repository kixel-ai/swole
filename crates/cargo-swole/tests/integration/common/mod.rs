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
