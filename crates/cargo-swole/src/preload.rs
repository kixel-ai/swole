//! The libraries swole preloads, built from `preload.rs` beside this crate: one that counts the
//! threads a process starts, for `bench`'s counting passes, which keep the host's clock and
//! randomness, as its timing does; the same also counting heap allocations, for the allocation
//! pass beside each time; and `swole test`'s, which pins a test's clock and randomness.

use std::path::PathBuf;

use crate::fingerprint::Fnv;

/// The library built to count threads alone.
const THREADS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/threads.so"));

/// The library built to count threads alone, also counting heap allocations, for `bench`'s
/// allocation pass.
const HEAP_THREADS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/heap-threads.so"));

fn digest(library: &[u8]) -> String {
	let mut hash = Fnv::default();
	hash.bytes(library);
	format!("{:012x}", hash.0 >> 16)
}

/// Installs the deterministic test preload for this host: on macOS, test_interpose.rs, which
/// `DYLD_INSERT_LIBRARIES` inserts.
#[cfg(unix)]
pub fn test() -> Result<PathBuf, String> {
	#[cfg(target_os = "macos")]
	return write(
		"test-interpose",
		include_bytes!(concat!(env!("OUT_DIR"), "/test-interpose.dylib")),
	);
	#[cfg(not(target_os = "macos"))]
	{
		let library = include_bytes!(concat!(env!("OUT_DIR"), "/test-preload.so"));
		if library.is_empty() {
			return Err("swole test needs a GNU x86_64 or aarch64 Linux preload: pass --real-time on this host".into());
		}
		write("test-preload", library)
	}
}

/// Writes the library that counts threads alone into swole's cache.
pub fn threads() -> Result<PathBuf, String> {
	write("threads", THREADS)
}

/// Writes the library that counts threads and heap allocations, as [`threads`] does its own:
/// on macOS, interpose.rs.
pub fn heap() -> Result<PathBuf, String> {
	write("heap-threads", HEAP_THREADS)
}

/// The hash of the library [`heap`] writes, which `bench`'s allocation series' names hold.
pub fn heap_hash() -> String {
	digest(HEAP_THREADS)
}

fn write(name: &str, library: &[u8]) -> Result<PathBuf, String> {
	if library.is_empty() {
		return Err("swole's preload is built for x86_64 Linux alone, where it counts".to_owned());
	}
	let extension = if cfg!(target_os = "macos") { "dylib" } else { "so" };
	let path = crate::cache()?.join(format!("{name}-{}.{extension}", digest(library)));
	// The loader splits LD_PRELOAD at each, and dyld DYLD_INSERT_LIBRARIES at a ':' alone.
	let separators: &[char] = if cfg!(target_os = "macos") { &[':'] } else { &[':', ' '] };
	if cfg!(unix) && path.to_string_lossy().contains(separators) {
		return Err(format!(
			"the preload's path {} holds a separator of the loader's library list ({separators:?}): point XDG_CACHE_HOME elsewhere",
			path.display()
		));
	}
	if std::fs::read(&path).is_ok_and(|bytes| bytes == library) {
		return Ok(path);
	}
	// Written aside, then renamed, so a run beside this one never loads a partial library.
	let partial = path.with_extension(format!("{extension}.{}", std::process::id()));
	std::fs::write(&partial, library).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
	if let Err(e) = std::fs::rename(&partial, &path) {
		let _ = std::fs::remove_file(&partial);
		// Windows refuses to replace a library a process has loaded, as a run beside this one that
		// wrote the same bytes first may have.
		if !std::fs::read(&path).is_ok_and(|bytes| bytes == library) {
			return Err(format!("cannot write {}: {e}", path.display()));
		}
	}
	Ok(path)
}
