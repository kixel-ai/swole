//! The library every counted process preloads, built from `preload.rs` beside this crate: it
//! hands the process a fixed-seed stream for randomness and a clock that advances only as the
//! process reads it and waits, so a count repeats; and the same library built to count the
//! threads a process starts alone, for `bench`'s counting passes, which keep the host's clock and
//! randomness, as its timing does; and each of them also counting heap allocations, for the
//! allocation pass beside each.

use std::path::{Path, PathBuf};

use crate::fingerprint::Fnv;

/// The library, which build.rs built for this target.
const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/preload.so"));

const SIM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sim.so"));

/// The library built to count threads alone.
const THREADS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/threads.so"));

/// The whole library, also counting heap allocations, for `quick`'s and `sim`'s allocation pass.
const HEAP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/heap.so"));

/// The library built to count threads alone, also counting heap allocations, for `bench`'s.
const HEAP_THREADS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/heap-threads.so"));

/// What the library logs to Valgrind once it loads: preload.rs's `MARKER`, which a test keeps the
/// same.
const MARKER: &str = "swole preload: deterministic randomness and clock";

/// The library's hash, which the fingerprint holds, since its code runs inside what is counted.
pub fn hash() -> String {
	digest(LIBRARY)
}

/// The hash of the preload used for each Valgrind count.
pub fn sim_hash() -> String {
	digest(SIM)
}

fn digest(library: &[u8]) -> String {
	let mut hash = Fnv::default();
	hash.bytes(library);
	format!("{:012x}", hash.0 >> 16)
}

/// Writes the library where every run on this host finds it at the same path, under the user's
/// cache, and returns that path. Named by its hash, it is rewritten only when missing or altered.
pub fn install() -> Result<PathBuf, String> {
	write("preload", LIBRARY)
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

/// Writes the preload that also verifies the loader of every measured Valgrind process.
pub fn sim() -> Result<PathBuf, String> {
	write("sim", SIM)
}

/// Writes the library that counts threads alone, as [`install`] writes the whole one.
pub fn threads() -> Result<PathBuf, String> {
	write("threads", THREADS)
}

/// Writes the library that also counts heap allocations, the whole one when `shimmed`, else the
/// one that counts threads alone, as [`install`] writes the whole one: on macOS, interpose.rs, and
/// on Windows, inject.rs.
pub fn heap(shimmed: bool) -> Result<PathBuf, String> {
	if shimmed {
		write("heap", HEAP)
	} else {
		write("heap-threads", HEAP_THREADS)
	}
}

/// The hash of the library [`heap`] writes, which the allocation series' names hold.
pub fn heap_hash(shimmed: bool) -> String {
	digest(if shimmed { HEAP } else { HEAP_THREADS })
}

fn write(name: &str, library: &[u8]) -> Result<PathBuf, String> {
	if library.is_empty() {
		return Err("swole's preload is built for x86_64 Linux alone, where it counts".to_owned());
	}
	let extension = if cfg!(target_os = "macos") {
		"dylib"
	} else if cfg!(windows) {
		"dll"
	} else {
		"so"
	};
	let path = crate::cache()?.join(format!("{name}-{}.{extension}", digest(library)));
	// The loader splits LD_PRELOAD at each, and dyld DYLD_INSERT_LIBRARIES at a ':' alone;
	// Windows injects the library by its path alone.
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

#[derive(Debug, PartialEq, Eq)]
pub struct Loader {
	pub libc: String,
	pub valgrind: String,
}

impl Loader {
	/// Reads the loader identity recorded in a measured process's own Valgrind log.
	pub fn read(dir: &Path, pid: &str, label: &str) -> Result<Self, String> {
		let log = dir.join(format!("valgrind.{pid}.log"));
		let text = std::fs::read_to_string(&log).map_err(|e| format!("cannot read {}: {e}", log.display()))?;
		if !text.contains(MARKER) {
			return Err(format!(
				"{label} measured a benchmark in a process that never loaded swole's preload, so its count \
		 follows the host's randomness and clock: a static executable, one whose environment drops \
		 LD_PRELOAD, or a glibc before 2.34 bypasses it; its output is in {}",
				dir.display()
			));
		}
		Self::parse(&text).map_err(|why| format!("{label}: {why}; see {}", log.display()))
	}

	/// Reads and checks every loader record in one Valgrind log.
	pub fn parse(log: &str) -> Result<Self, String> {
		let mut found = None;
		for (pid, record) in log
			.lines()
			.filter_map(|line| line.strip_prefix("**")?.split_once("** swole loader: "))
		{
			if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
				continue;
			}
			let (libc, valgrind) = record
				.split_once('\t')
				.filter(|(_, path)| Path::new(path).is_absolute())
				.ok_or_else(|| format!("malformed loader identity {record:?}"))?;
			let loader = Self {
				libc: crate::fingerprint::validate_libc_record(libc)?,
				valgrind: valgrind.to_owned(),
			};
			if found.as_ref().is_some_and(|first| first != &loader) {
				return Err("one process reported different loader identities".to_owned());
			}
			found = Some(loader);
		}
		found.ok_or_else(|| "could not verify the mapped libc and Valgrind library directory".to_owned())
	}
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod tests {
	use super::*;

	#[test]
	fn the_library_logs_the_marker() {
		assert!(
			SIM.windows(MARKER.len()).any(|window| window == MARKER.as_bytes()),
			"preload.rs's MARKER is not {MARKER:?}"
		);
	}

	#[test]
	fn traces_environment_reads_before_the_preload_constructor() {
		use std::process::Command;

		let dir = crate::cargo::Scratch::create().unwrap();
		let source = dir.0.join("startup.c");
		let library = dir.0.join("startup.so");
		std::fs::write(
			&source,
			"#include <stdlib.h>\n\
			 static const char *volatile value;\n\
			 __attribute__((constructor)) static void read(void) { value = getenv(\"SIM_STARTUP_READ\"); }\n",
		)
		.unwrap();
		let built = Command::new("cc")
			.args(["-shared", "-fPIC", "-o"])
			.arg(&library)
			.arg(source)
			.output()
			.unwrap();
		assert!(built.status.success(), "{built:?}");
		// The loader initializes the second preload before the first, while resolving its
		// getenv through the first.
		let out = Command::new("true")
			.env(
				"LD_PRELOAD",
				format!("{}:{}", install().unwrap().display(), library.display()),
			)
			.env(crate::inputs::DIR, &dir.0)
			.env("SIM_STARTUP_READ", "from constructor")
			.output()
			.unwrap();
		assert!(out.status.success(), "{out:?}");
		let trace = crate::inputs::Trace::read(&dir.0, &[], "startup").unwrap();
		assert!(trace.env.contains_key("SIM_STARTUP_READ"), "{:?}", trace.env);
	}

	/// A sim count of a process that never loaded the preload follows the host's clock and
	/// randomness, so `Loader::read` fails the run for it, whatever else its log says.
	#[test]
	fn a_process_that_never_loaded_the_preload_fails_the_run() {
		let dir = std::env::temp_dir().join(format!("swole-preload-check-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("valgrind.1.log"), "==1== Callgrind\n").unwrap();
		let err = Loader::read(&dir, "1", "a").unwrap_err();
		assert!(err.contains("never loaded swole's preload"), "{err}");
		// A log Valgrind never wrote proves nothing either.
		assert!(Loader::read(&dir, "2", "a").unwrap_err().contains("cannot read"));
		std::fs::remove_dir_all(&dir).unwrap();
	}

	/// A process `sim` pins reads its cgroup membership as empty, and fails unless Rust's
	/// `available_parallelism` would count the one CPU it was pinned to, or if it asks for more.
	#[test]
	fn a_process_sim_pins_sees_one_cpu_and_no_cgroup() {
		let library = heap(true).unwrap();
		let cat = |cpus: &[usize], one: bool| {
			let mut command = std::process::Command::new("cat");
			command.arg("/proc/self/cgroup").env("LD_PRELOAD", &library);
			if one {
				command.env(crate::ONE_CPU, "1");
			}
			crate::perf::pin_command(&mut command, cpus);
			command.output().unwrap()
		};
		let allowed = crate::perf::allowed().unwrap();
		let host = cat(&allowed[..1], false);
		assert!(host.status.success() && !host.stdout.is_empty(), "{host:?}");
		let pinned = cat(&allowed[..1], true);
		assert!(pinned.status.success() && pinned.stdout.is_empty(), "{pinned:?}");
		// Two CPUs need a host that lets swole use two.
		assert!(
			allowed.len() > 1,
			"this test needs two CPUs to pin to, but may use {allowed:?}"
		);
		let spread = cat(&allowed[..2], true);
		assert!(!spread.status.success(), "{spread:?}");
		let err = String::from_utf8_lossy(&spread.stderr);
		assert!(err.contains("more than the one CPU sim pins"), "{err}");
		// A pinned process that later widens its own affinity fails too.
		let mut command = std::process::Command::new("taskset");
		command
			.args(["-c", &format!("{},{}", allowed[0], allowed[1]), "true"])
			.env("LD_PRELOAD", &library)
			.env(crate::ONE_CPU, "1");
		crate::perf::pin_command(&mut command, &allowed[..1]);
		let widened = command.output().unwrap();
		assert!(!widened.status.success(), "{widened:?}");
		let err = String::from_utf8_lossy(&widened.stderr);
		assert!(err.contains("the benchmark asks for more than the one CPU"), "{err}");
	}
}
