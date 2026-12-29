//! Embedded preloads for `bench` thread and allocation counts and `swole test`'s pinned
//! clock and randomness. build.rs selects the supported targets.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::fingerprint::Fnv;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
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
	#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
	return write("threads", include_bytes!(concat!(env!("OUT_DIR"), "/threads.so")));
	#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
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
	write_at(&crate::cache()?, name, library)
}

const REFRESH_EVERY: Duration = Duration::from_secs(10 * 60);
// As in the test store, throttle touches to ten minutes. Allow a week between uses by
// alternating versions, since every batch or sample needs its library again at launch.
const PRELOAD_GRACE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn write_at(cache: &Path, name: &str, library: &[u8]) -> Result<PathBuf, String> {
	let extension = if cfg!(target_os = "macos") { "dylib" } else { "so" };
	let path = cache.join(format!("{name}-{}.{extension}", digest(library)));
	// The loader splits LD_PRELOAD at each, and dyld DYLD_INSERT_LIBRARIES at a ':' alone.
	let separators: &[char] = if cfg!(target_os = "macos") { &[':'] } else { &[':', ' '] };
	if cfg!(unix) && path.to_string_lossy().contains(separators) {
		return Err(format!(
			"the preload's path {} holds a separator of the loader's library list ({separators:?}): point XDG_CACHE_HOME elsewhere",
			path.display()
		));
	}
	let hit = fs::read(&path).is_ok_and(|bytes| bytes == library);
	// Serialize refresh and eviction for this library. Otherwise an installer can see an
	// expired sibling, then unlink it just after a concurrent hit refreshed it.
	let lock = File::options()
		.create(true)
		.truncate(false)
		.write(true)
		.open(cache.join(format!("{name}.lock")))
		.map_err(|e| format!("cannot open the {name} preload lock: {e}"));
	let Ok(lock) = lock else {
		if hit {
			return Ok(path);
		}
		return Err(lock.unwrap_err());
	};
	if crate::lifecycle::lock(&lock).is_err() {
		if hit {
			return Ok(path);
		}
		return Err(format!("cannot lock the {name} preload"));
	}
	let _lock = crate::lifecycle::LockedFile::new(lock);
	if fs::read(&path).is_ok_and(|bytes| bytes == library) {
		if let Ok(file) = File::options().write(true).open(&path)
			&& file
				.metadata()
				.and_then(|meta| meta.modified())
				.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= REFRESH_EVERY))
		{
			let _ = file.set_modified(SystemTime::now());
		}
		return Ok(path);
	}
	// Written aside, then renamed, so a run beside this one never loads a partial library.
	let partial = path.with_extension(format!("{extension}.{}", std::process::id()));
	fs::write(&partial, library).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
	if let Err(e) = fs::rename(&partial, &path) {
		let _ = fs::remove_file(&partial);
		// Windows refuses to replace a library a process has loaded, as a run beside this one that
		// wrote the same bytes first may have.
		if !fs::read(&path).is_ok_and(|bytes| bytes == library) {
			return Err(format!("cannot write {}: {e}", path.display()));
		}
	}
	clean_old(cache, name, extension, &path);
	Ok(path)
}

fn clean_old(cache: &Path, name: &str, extension: &str, active: &Path) {
	let Ok(entries) = fs::read_dir(cache) else { return };
	let prefix = format!("{name}-");
	for entry in entries.flatten() {
		let path = entry.path();
		if path == active || path.extension().is_none_or(|ext| ext != extension) {
			continue;
		}
		let Some(hash) = path
			.file_stem()
			.and_then(|stem| stem.to_str())
			.and_then(|stem| stem.strip_prefix(&prefix))
		else {
			continue;
		};
		if hash.len() == 12
			&& hash.bytes().all(|byte| byte.is_ascii_hexdigit())
			&& entry.metadata().is_ok_and(|meta| {
				meta.is_file()
					&& meta
						.modified()
						.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= PRELOAD_GRACE))
			}) {
			let _ = fs::remove_file(path);
		}
	}
}

#[cfg(test)]
mod test;
