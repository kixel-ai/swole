use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// An empty directory under the target's tmp dir, removed when its test passes and kept when it
/// panics, for debugging. A scratch repository left behind makes `quest worktree release` refuse
/// the checkout. Names are unique across every test binary, so no test removes another's.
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
