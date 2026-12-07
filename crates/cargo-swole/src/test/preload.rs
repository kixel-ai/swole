//! What loads the deterministic preload into a native batch, on Linux inside its sandbox and on
//! macOS alone: the loader's variable, the seeds, and the witness its constructor writes to prove
//! it loaded.

use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

/// The variable that makes the loader load a library first: dyld's on macOS, which strips it
/// from a platform binary, such as `/usr/bin/xcrun`, and from one with the hardened runtime.
const LOADER: &str = if cfg!(target_os = "macos") {
	"DYLD_INSERT_LIBRARIES"
} else {
	"LD_PRELOAD"
};

/// The preload's witness, which its constructor writes `1` to.
pub(super) const WITNESS: &str = "loaded";

/// Removes what a batch must not inherit from the runner's own environment.
pub(super) fn scrub(command: &mut Command) {
	for name in [
		"SWOLE_TEST_SEED",
		"SWOLE_TEST_WARP",
		"SWOLE_TEST_LOADED_FD",
		"SWOLE_TEST_TRACE_FD",
		"SWOLE_TEST_TRACE_ID",
	] {
		command.env_remove(name);
	}
}

/// Creates the witness of `library` in `batch`, or none when the batch loads no preload.
pub(super) fn witness(batch: &Path, library: &str) -> Result<Option<File>, String> {
	if library.is_empty() {
		return Ok(None);
	}
	File::create_new(batch.join(WITNESS))
		.map(Some)
		.map_err(|e| format!("cannot create preload witness: {e}"))
}

/// Loads `library` into `command`, which runs `executable` with `args`, passing it `marker` to
/// write to. A batch that `shares` the host's scratch and ports gets a random stream of its own,
/// distinct from other batches' and replayed by its own; `warp`, when not empty, seeds the
/// time warp.
pub(super) fn load(
	command: &mut Command,
	marker: &File,
	library: &str,
	executable: &str,
	args: &[String],
	shares: bool,
	warp: &str,
) -> Result<(), String> {
	let fd = marker.as_raw_fd();
	// SAFETY: a live writable descriptor, inherited only until the preload constructor closes it.
	if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
		return Err(format!("cannot pass preload witness: {}", io::Error::last_os_error()));
	}
	command.env(LOADER, library).env("SWOLE_TEST_LOADED_FD", fd.to_string());
	if shares {
		let mut seed = DefaultHasher::new();
		Path::new(executable).file_name().hash(&mut seed);
		args.hash(&mut seed);
		command.env("SWOLE_TEST_SEED", seed.finish().to_string());
	}
	if !warp.is_empty() {
		command.env("SWOLE_TEST_WARP", warp);
	}
	Ok(())
}

/// Runs a native batch where swole sandboxes none: on macOS, under the preload alone.
#[cfg(not(target_os = "linux"))]
pub(super) fn exec(args: &[String]) -> Result<(), String> {
	use std::os::unix::process::CommandExt;
	let [batch, workspace, library, warp, trace, executable, args @ ..] = args else {
		return Err("invalid native test batch".into());
	};
	if !workspace.is_empty() || !trace.is_empty() {
		return Err("native test isolation needs Linux".into());
	}
	let mut command = Command::new(executable);
	command.args(args);
	scrub(&mut command);
	let marker = witness(Path::new(batch), library)?;
	if let Some(marker) = &marker {
		load(&mut command, marker, library, executable, args, true, warp)?;
	}
	let error = command.exec();
	Err(format!("cannot execute test {executable}: {error}"))
}
