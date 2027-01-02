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

/// Writes an executable script at `path` atomically from a child process, so this process never
/// holds a writable descriptor to it and parallel readers or test processes never observe a
/// truncated file or `ETXTBSY`.
#[cfg(unix)]
pub fn script(path: &Path, text: &str) {
	use std::io::Write;
	let mut child = std::process::Command::new("sh")
		.args([
			"-c",
			"set -eu; tmp=\"$1.$$\"; trap 'rm -f -- \"$tmp\"' EXIT; cat > \"$tmp\"; chmod 755 \"$tmp\"; mv -f -- \"$tmp\" \"$1\"; trap - EXIT",
			"sh",
		])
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

#[cfg(unix)]
#[test]
fn fixture_member_survives_torn_owner_and_replaces_owner_atomically() {
	use std::io::Read;
	use std::os::unix::fs::MetadataExt;

	let dir = scratch("fixture-member-atomic");
	let member = dir.join("member");
	script(&member, include_str!("fixture-member.sh"));
	let out = dir.join("out");
	std::fs::create_dir_all(&out).unwrap();
	let owner = out.join("demo-hash.owner");

	let run_member = |run: &str, test: &str| {
		Command::new(&member)
			.args(["true", "--crate-name", "demo", "--out-dir"])
			.arg(&out)
			.args(["-C", "extra-filename=-hash"])
			.env("FIXTURE_RUN", run)
			.env("FIXTURE_TEST", test)
			.env("FIXTURE_REMAP", "")
			.env("CARGO_PKG_NAME", "demo")
			.output()
			.unwrap()
	};

	// 1. A truncated 0-byte owner file (as an in-place `>` write briefly exposes) must not make
	// `read -r` abort silently under `set -efu`.
	std::fs::write(&owner, "").unwrap();
	let status = run_member("100", "test_after_empty");
	assert!(
		status.status.success(),
		"empty owner aborted: {}",
		String::from_utf8_lossy(&status.stderr)
	);
	assert_eq!(std::fs::read_to_string(&owner).unwrap(), "100 test_after_empty\n");

	// 2. A half-written owner missing the test name must not trigger a bogus conflict.
	std::fs::write(&owner, "100").unwrap();
	let status = run_member("100", "test_after_partial");
	assert!(
		status.status.success(),
		"partial owner aborted: {}",
		String::from_utf8_lossy(&status.stderr)
	);
	assert_eq!(std::fs::read_to_string(&owner).unwrap(), "100 test_after_partial\n");

	// 3. Rewriting the owner must replace via atomic rename (new inode), leaving an already-open
	// reader's inode intact rather than truncating it in place.
	let before_ino = std::fs::metadata(&owner).unwrap().ino();
	let mut open_reader = std::fs::File::open(&owner).unwrap();
	let status = run_member("200", "other_run_test");
	assert!(
		status.status.success(),
		"rewrite failed: {}",
		String::from_utf8_lossy(&status.stderr)
	);
	let after_ino = std::fs::metadata(&owner).unwrap().ino();
	assert_ne!(
		before_ino, after_ino,
		"owner was overwritten in place instead of renamed"
	);
	let mut open_contents = String::new();
	open_reader.read_to_string(&mut open_contents).unwrap();
	assert_eq!(open_contents, "100 test_after_partial\n");
	assert_eq!(std::fs::read_to_string(&owner).unwrap(), "200 other_run_test\n");
	let entries: Vec<_> = std::fs::read_dir(&out)
		.unwrap()
		.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
		.collect();
	assert_eq!(entries, ["demo-hash.owner"], "temp owner file left behind: {entries:?}");

	// 4. Real same-run conflicts are still rejected (both with and without a trailing newline).
	let conflict = run_member("200", "conflicting_test");
	assert!(!conflict.status.success(), "expected same-run conflict to fail");
	assert!(
		String::from_utf8_lossy(&conflict.stderr).contains("other_run_test and conflicting_test both build demo"),
		"{}",
		String::from_utf8_lossy(&conflict.stderr)
	);
	std::fs::write(&owner, "200 other_run_test").unwrap();
	let conflict_no_nl = run_member("200", "conflicting_test");
	assert!(
		!conflict_no_nl.status.success(),
		"expected newline-less same-run conflict to fail"
	);
	assert!(
		String::from_utf8_lossy(&conflict_no_nl.stderr).contains("other_run_test and conflicting_test both build demo"),
		"{}",
		String::from_utf8_lossy(&conflict_no_nl.stderr)
	);

	// 5. Parallel invocations from distinct test runs never observe a truncated owner or abort.
	std::thread::scope(|scope| {
		for worker in 0..2 {
			let member = &member;
			let out = &out;
			scope.spawn(move || {
				let run = format!("{}", 300 + worker);
				let test = format!("parallel_worker_{worker}");
				for i in 0..20 {
					let status = Command::new(member)
						.args(["true", "--crate-name", "demo", "--out-dir"])
						.arg(out)
						.args(["-C", "extra-filename=-hash"])
						.env("FIXTURE_RUN", &run)
						.env("FIXTURE_TEST", &test)
						.env("FIXTURE_REMAP", "")
						.env("CARGO_PKG_NAME", "demo")
						.output()
						.unwrap();
					assert!(
						status.status.success(),
						"worker {worker} iter {i} failed: {}",
						String::from_utf8_lossy(&status.stderr)
					);
				}
			});
		}
	});
}

#[cfg(unix)]
#[test]
fn script_replaces_atomically_without_truncating_open_readers_or_etxtbsy() {
	use std::io::Read;
	use std::os::unix::fs::{MetadataExt, PermissionsExt};

	let dir = scratch("script-atomic");
	let target = dir.join("tool");

	// 1. Overwriting an existing script must replace its inode atomically so an open reader
	// never observes a truncated file and no sibling temp file remains.
	let first = "#!/bin/sh\necho first\n";
	let second = "#!/bin/sh\necho second\n";
	script(&target, first);
	let before_ino = std::fs::metadata(&target).unwrap().ino();
	let mut open_reader = std::fs::File::open(&target).unwrap();
	script(&target, second);
	let after_ino = std::fs::metadata(&target).unwrap().ino();
	assert_ne!(
		before_ino, after_ino,
		"script was overwritten in place instead of renamed"
	);
	let mut open_contents = String::new();
	open_reader.read_to_string(&mut open_contents).unwrap();
	assert_eq!(open_contents, first);
	assert_eq!(std::fs::read_to_string(&target).unwrap(), second);
	assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o755);
	let entries: Vec<_> = std::fs::read_dir(&*dir)
		.unwrap()
		.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
		.collect();
	assert_eq!(entries, ["tool"], "temp script file left behind: {entries:?}");

	// 2. On Linux, overwriting a live executing binary in place fails with ETXTBSY; atomic
	// rename succeeds without disturbing the running process. Copy in a child process so this
	// multi-threaded test process never holds a writable descriptor to `live` across a sibling fork.
	#[cfg(target_os = "linux")]
	{
		use std::io::{BufRead, BufReader};
		use std::process::Stdio;

		let live = dir.join("live");
		assert!(
			Command::new("sh")
				.args(["-c", "cp \"$1\" \"$2\" && chmod 755 \"$2\"", "sh", "/bin/sh"])
				.arg(&live)
				.status()
				.unwrap()
				.success()
		);
		let mut child = Command::new(&live)
			.args(["-c", "echo ready; read dummy || true"])
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.spawn()
			.unwrap();
		let mut line = String::new();
		BufReader::new(child.stdout.take().unwrap())
			.read_line(&mut line)
			.unwrap();
		assert_eq!(line, "ready\n");
		script(&live, "#!/bin/sh\necho replaced\n");
		drop(child.stdin.take());
		assert!(child.wait().unwrap().success());
		let out = Command::new(&live).output().unwrap();
		assert!(out.status.success());
		assert_eq!(String::from_utf8_lossy(&out.stdout), "replaced\n");
	}
}

#[cfg(unix)]
#[test]
fn script_concurrent_readers_never_observe_half_written_body_or_etxtbsy() {
	use std::sync::atomic::{AtomicBool, Ordering};

	let dir = scratch("script-concurrent-read");
	let target = dir.join("tool");
	let padding = "# ".to_owned() + &"x".repeat(120) + "\n";
	let body_a = format!("#!/bin/sh\n{}echo complete-a\n", padding.repeat(2048));
	let body_b = format!("#!/bin/sh\n{}echo complete-b\n", padding.repeat(2048));
	script(&target, &body_a);
	let done = AtomicBool::new(false);
	struct SetOnDrop<'a>(&'a AtomicBool);
	impl Drop for SetOnDrop<'_> {
		fn drop(&mut self) {
			self.0.store(true, Ordering::Relaxed);
		}
	}
	std::thread::scope(|scope| {
		let target = &target;
		let done = &done;
		let body_a = &body_a;
		let body_b = &body_b;
		let reader = scope.spawn(move || {
			let mut reads = 0usize;
			while !done.load(Ordering::Relaxed) || reads < 10 {
				let content = std::fs::read_to_string(target).unwrap();
				assert!(
					content == *body_a || content == *body_b,
					"observed half-written script ({} bytes vs expected {}) after {reads} reads",
					content.len(),
					body_a.len()
				);
				reads += 1;
			}
		});
		let runner = scope.spawn(move || {
			let mut runs = 0usize;
			while !done.load(Ordering::Relaxed) || runs < 5 {
				let out = Command::new(target).output().unwrap_or_else(|e| {
					panic!("concurrent exec failed after {runs} runs: {e}");
				});
				assert!(
					out.status.success(),
					"concurrent exec exited {}: {}",
					out.status,
					String::from_utf8_lossy(&out.stderr)
				);
				let stdout = String::from_utf8_lossy(&out.stdout);
				assert!(
					stdout == "complete-a\n" || stdout == "complete-b\n",
					"observed truncated/half-written script output after {runs} runs: {stdout:?}"
				);
				runs += 1;
			}
		});
		{
			let _signal = SetOnDrop(done);
			for i in 0..20 {
				script(target, if i % 2 == 0 { body_b } else { body_a });
			}
		}
		reader.join().unwrap();
		runner.join().unwrap();
	});
}
