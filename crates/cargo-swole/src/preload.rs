//! Embedded preloads for `bench` thread and allocation counts and `swole test`'s pinned
//! clock and randomness. build.rs selects the supported targets.

use std::path::PathBuf;

use crate::fingerprint::Fnv;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const HEAP_THREADS: Option<&[u8]> = Some(include_bytes!(concat!(env!("OUT_DIR"), "/heap-threads.so")));
#[cfg(target_os = "macos")]
const HEAP_THREADS: Option<&[u8]> = Some(include_bytes!(concat!(env!("OUT_DIR"), "/heap-threads.dylib")));
#[cfg(any(windows, all(target_os = "linux", target_arch = "aarch64")))]
const HEAP_THREADS: Option<&[u8]> = None;

fn digest(library: &[u8]) -> String {
	let mut hash = Fnv::default();
	hash.bytes(library);
	format!("{:012x}", hash.0 >> 16)
}

/// Installs the deterministic test preload for this host.
#[cfg(unix)]
pub fn test() -> Result<PathBuf, String> {
	#[cfg(target_os = "macos")]
	let (name, library) = (
		"test-interpose",
		include_bytes!(concat!(env!("OUT_DIR"), "/test-interpose.dylib")),
	);
	#[cfg(target_os = "linux")]
	let (name, library) = (
		"test-preload",
		include_bytes!(concat!(env!("OUT_DIR"), "/test-preload.so")),
	);
	write(name, library)
}

/// Writes the library that counts threads alone into swole's cache.
pub fn threads() -> Result<PathBuf, String> {
	#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
	return write("threads", include_bytes!(concat!(env!("OUT_DIR"), "/threads.so")));
	#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
	Err("swole's preload is built for x86_64 Linux alone, where it counts".to_owned())
}

/// Installs the allocation interposer where `bench` has one.
pub fn heap() -> Result<Option<PathBuf>, String> {
	HEAP_THREADS.map(|library| write("heap-threads", library)).transpose()
}

/// The hash of the library [`heap`] writes, which `bench`'s allocation series' names hold.
pub fn heap_hash() -> String {
	digest(HEAP_THREADS.unwrap_or_default())
}

fn write(name: &str, library: &[u8]) -> Result<PathBuf, String> {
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
