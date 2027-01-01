//! A zygote's children report exactly what fresh workers do, or the zygote falls back before it
//! forks one. This test binary is the guest, which changes its process before the barrier, and the
//! worker runs directly, so each report compares whole: its dumps, and the inputs it observed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use super::callgrind::{DUMP_STATS_AT, START_INSTRUMENTATION, STOP_INSTRUMENTATION, ZERO_STATS, request};
use super::{FIXTURE, allowed, scratch};
use crate::common::Scratch;

/// Where SwoleSim loads the guest's first environment string, which the launch makes SWOLE_BENCH.
const SELECTOR: usize = 0x3800_0000_0000;
const CASES: [&str; 4] = ["900", "1000", "1100", "1200"];

static CAUGHT: AtomicU64 = AtomicU64::new(0);

extern "C" fn caught(_: i32) {
	CAUGHT.fetch_add(1, Ordering::Relaxed);
}

/// The guest: what `mode` does before the barrier, then one count, whose length its benchmark's
/// name and every signal delivered to it decide.
pub fn fixture(mode: &str) {
	let action = |signal: i32, handler: usize, flags: i32| {
		// SAFETY: an all-zero sigaction is valid, and the handler only adds to an atomic.
		unsafe {
			let mut action: libc::sigaction = std::mem::zeroed();
			action.sa_sigaction = handler;
			action.sa_flags = flags;
			assert_eq!(libc::sigaction(signal, &action, std::ptr::null_mut()), 0);
		}
	};
	let handler = caught as extern "C" fn(i32) as usize;
	let open = |path: &str| {
		use std::os::fd::IntoRawFd as _;
		std::fs::File::open(path).unwrap().into_raw_fd()
	};
	let own = std::env::current_exe().unwrap();
	let own = own.to_str().unwrap();
	let map = |len: usize, prot: i32, flags: i32, fd: i32| {
		// SAFETY: a fresh mapping at an address the kernel picks.
		let at = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, flags, fd, 0) };
		assert_ne!(at, libc::MAP_FAILED);
		at
	};
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	let anonymous = libc::MAP_ANONYMOUS;
	let selector = std::ptr::with_exposed_provenance_mut::<u8>(SELECTOR);
	// SAFETY: each call takes a descriptor, mapping, or signal that this process owns, and the
	// selector is the page SwoleSim loaded this process's SWOLE_BENCH string at.
	unsafe {
		match mode {
			"plain" => {}
			"handler" => action(libc::SIGCHLD, handler, 0),
			"restarting-handler" => action(libc::SIGCHLD, handler, libc::SA_RESTART),
			"nocldwait" => action(libc::SIGCHLD, handler, libc::SA_NOCLDWAIT),
			"ignored" => action(libc::SIGCHLD, libc::SIG_IGN, 0),
			"pending" => {
				action(libc::SIGUSR1, handler, 0);
				let mut set: libc::sigset_t = std::mem::zeroed();
				libc::sigaddset(&mut set, libc::SIGUSR1);
				assert_eq!(libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()), 0);
				assert_eq!(libc::raise(libc::SIGUSR1), 0);
			}
			"closed-stdin" => assert_eq!(libc::close(0), 0),
			"closed-stdout" => assert_eq!(libc::close(1), 0),
			"closed-stderr" => assert_eq!(libc::close(2), 0),
			"file-stdin" | "file-stdout" | "file-stderr" => {
				let fd = open(own);
				let to = ["file-stdin", "file-stdout", "file-stderr"]
					.iter()
					.position(|name| *name == mode);
				assert!(libc::dup2(fd, to.unwrap() as i32) >= 0);
				assert_eq!(libc::close(fd), 0);
			}
			"broken-stderr" => {
				let mut pipe = [-1; 2];
				assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
				assert_eq!(libc::dup2(pipe[1], 2), 2);
				assert_eq!(libc::close(pipe[0]) | libc::close(pipe[1]), 0);
			}
			"joined-output" => assert_eq!(libc::dup2(1, 2), 2),
			"cloexec-output" => assert_eq!(libc::fcntl(1, libc::F_SETFD, libc::FD_CLOEXEC), 0),
			"open-file" => assert!(open(own) > 2),
			"shared" => drop(map(4096, rw, libc::MAP_SHARED | anonymous, -1)),
			"shared-sealed" => drop(map(4096, libc::PROT_NONE, libc::MAP_SHARED | anonymous, -1)),
			"shared-file" => {
				let fd = open(own);
				map(4096, libc::PROT_READ, libc::MAP_SHARED, fd);
				assert_eq!(libc::close(fd), 0);
			}
			"dontfork" => {
				let at = map(4096, rw, libc::MAP_PRIVATE | anonymous, -1);
				assert_eq!(libc::madvise(at, 4096, libc::MADV_DONTFORK), 0);
			}
			"selector-changed" => selector.add(c"SWOLE_BENCH=".count_bytes()).write(b'7'),
			"selector-read-only" => assert_eq!(libc::mprotect(selector.cast(), 4096, libc::PROT_READ), 0),
			"selector-unmapped" => assert_eq!(libc::munmap(selector.cast(), 4096), 0),
			_ => panic!("unknown zygote fixture {mode}"),
		}
	}
	let name = std::env::var("SWOLE_BENCH").unwrap();
	let spins = name.parse::<u64>().unwrap() + 100 * CAUGHT.load(Ordering::Relaxed);
	let dump = std::ffi::CString::new(name.as_str()).unwrap();
	request(ZERO_STATS, 0);
	request(START_INSTRUMENTATION, 0);
	for spin in 0..std::hint::black_box(spins) {
		std::hint::black_box(spin);
	}
	drop(std::hint::black_box(vec![1u8; spins as usize]));
	request(STOP_INSTRUMENTATION, 0);
	request(DUMP_STATS_AT, dump.as_ptr() as u64);
	// A closed stream takes nothing.
	use std::io::Write as _;
	let _ = writeln!(std::io::stdout(), "counted {name}");
}

/// Runs the worker on the fixture in `mode`, its launch naming the benchmark `case`.
fn worker(mode: &str, case: &str, reports: Option<PathBuf>, change: impl FnOnce(&mut Command)) -> Output {
	let program = std::env::current_exe().unwrap().to_str().unwrap().to_owned();
	let env = [
		format!("SWOLE_BENCH={case}"),
		format!("{FIXTURE}=zygote-{mode}"),
		"LD_BIND_NOW=1".to_owned(),
	];
	let request = swolesim::Request {
		program: program.clone().into(),
		args: vec![program.into()],
		env: env.map(String::into_bytes).to_vec(),
		launch: swolesim::Launch::new(reports, None, swolesim::cpu(), false),
	};
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.arg(swolesim::WORKER)
		.env_clear()
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	change(&mut command);
	let mut child = command.spawn().unwrap();
	serde_json::to_writer(child.stdin.take().unwrap(), &request).unwrap();
	child.wait_with_output().unwrap()
}

/// The one report a worker left in `dir`.
fn report(dir: &Path) -> serde_json::Value {
	let paths: Vec<_> = std::fs::read_dir(dir)
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.collect();
	let [path] = &paths[..] else { panic!("{paths:?}") };
	serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// A whole batch's outcome.
struct Batch {
	dir: Scratch,
	output: Output,
	stderr: String,
}

impl Batch {
	/// Runs every case under one zygote, on `cpus`.
	fn run(mode: &str, tag: &str, cpus: &[usize], change: impl FnOnce(&mut Command)) -> Self {
		let dir = scratch(&format!("zygote-{mode}-{tag}"));
		for index in 0..CASES.len() {
			std::fs::create_dir_all(dir.join(index.to_string()).join("swolesim")).unwrap();
		}
		let spec = serde_json::json!({
			"root": &*dir,
			"cutoff": dir.join("cutoff"),
			"ready": dir.join("ready"),
			"cases": CASES.iter().enumerate().collect::<Vec<_>>(),
			"cpus": cpus,
		});
		std::fs::write(dir.join("spec"), spec.to_string()).unwrap();
		let output = worker(mode, CASES[0], None, |command| {
			command.env("SWOLE_ZYGOTE_FILE", dir.join("spec"));
			change(command);
		});
		let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
		Self { dir, output, stderr }
	}

	/// The cases it left for fresh workers.
	fn remaining(&self) -> Vec<usize> {
		std::fs::read_to_string(self.dir.join("cutoff"))
			.unwrap_or_default()
			.lines()
			.map(|line| line.parse().unwrap())
			.collect()
	}

	/// Checks every case it did not leave against a fresh worker's.
	fn matches_fresh(&self, mode: &str) {
		assert!(self.output.status.success(), "{mode}: {}", self.stderr);
		let remaining = self.remaining();
		for (index, case) in CASES.iter().enumerate() {
			let dir = self.dir.join(index.to_string());
			if remaining.contains(&index) {
				assert!(
					!dir.join("zygote-status").exists(),
					"{mode}: {case} ran and was returned"
				);
				continue;
			}
			assert_eq!(std::fs::read_to_string(dir.join("zygote-status")).unwrap(), "0");
			let fresh = self.dir.join(format!("fresh-{index}"));
			std::fs::create_dir(&fresh).unwrap();
			let output = worker(mode, case, Some(fresh.clone()), |_| {});
			assert!(
				output.status.success(),
				"{mode}: {}",
				String::from_utf8_lossy(&output.stderr)
			);
			assert_eq!(
				std::fs::read(dir.join("stdout")).unwrap(),
				output.stdout,
				"{mode}: {case}"
			);
			assert_eq!(
				std::fs::read(dir.join("stderr")).unwrap(),
				output.stderr,
				"{mode}: {case}"
			);
			let (zygote, fresh) = (report(&dir.join("swolesim")), report(&fresh));
			assert_eq!(zygote["dumps"][0]["name"], *case);
			assert_eq!(zygote, fresh, "{mode}: {case}");
		}
	}

	/// Checks it forked nothing, for `reason`, and told the runner so.
	fn fell_back(&self, mode: &str, reason: &str) {
		assert_eq!(self.output.status.code(), Some(124), "{mode}: {}", self.stderr);
		// The worker shares the guest's stderr, so it gives no reason once the guest closed or
		// replaced a stream, and the runner must not need one.
		let replaced = ["closed-std", "file-std"].iter().any(|prefix| mode.starts_with(prefix));
		if replaced || matches!(mode, "broken-stderr" | "joined-output") {
			assert_eq!(self.stderr, "", "{mode}: wrote to a stream the guest replaced");
		} else {
			assert!(self.stderr.contains(reason), "{mode}: {}", self.stderr);
		}
		assert!(!self.dir.join("ready").exists(), "{mode}: reached the forks");
		for index in 0..CASES.len() {
			assert!(
				!self.dir.join(index.to_string()).join("zygote-status").exists(),
				"{mode}"
			);
		}
	}
}

/// Runs `test` on a thread pinned to one CPU, which its workers inherit, so the CPUID the launch
/// describes is the one they read.
fn pinned(test: impl FnOnce(usize) + Send) {
	std::thread::scope(|scope| {
		scope.spawn(|| {
			let cpu = allowed()[0];
			// SAFETY: an all-zero CPU set is empty, and the call reads exactly its size.
			unsafe {
				let mut set: libc::cpu_set_t = std::mem::zeroed();
				libc::CPU_SET(cpu, &mut set);
				assert_eq!(libc::sched_setaffinity(0, size_of_val(&set), &set), 0);
			}
			test(cpu);
		});
	});
}

/// One CPU runs the children in turn, so each is forked after an earlier one's SIGCHLD. Two run
/// them together, so that signal interrupts the wait for the next.
#[test]
fn zygote_children_report_what_fresh_workers_do() {
	pinned(|cpu| {
		for mode in ["plain", "handler", "restarting-handler", "shared-file"] {
			for (tag, cpus) in [("one", &[cpu][..]), ("two", &[cpu, cpu])] {
				let batch = Batch::run(mode, tag, cpus, |_| {});
				batch.matches_fresh(mode);
				assert_eq!(batch.remaining(), [0usize; 0], "{mode}");
			}
		}
	});
}

#[test]
fn a_zygote_falls_back_rather_than_fork_an_unsafe_guest() {
	pinned(|cpu| {
		for (mode, reason) in [
			("nocldwait", "discards its children's exit statuses"),
			("ignored", "discards its children's exit statuses"),
			("pending", "a signal is pending"),
			("closed-stdin", "changed its descriptors"),
			("closed-stdout", "changed its descriptors"),
			("closed-stderr", "changed its descriptors"),
			("file-stdin", "changed its descriptors"),
			("file-stdout", "changed its descriptors"),
			("file-stderr", "changed its descriptors"),
			("broken-stderr", "changed its descriptors"),
			("joined-output", "changed its descriptors"),
			("cloexec-output", "changed its descriptors"),
			("open-file", "changed its descriptors"),
			("shared", "a fork shares or drops"),
			("shared-sealed", "a fork shares or drops"),
			("dontfork", "a fork shares or drops"),
			("selector-changed", "changed its SWOLE_BENCH string"),
			("selector-read-only", "changed its SWOLE_BENCH string"),
			("selector-unmapped", "changed its SWOLE_BENCH string"),
		] {
			Batch::run(mode, "refused", &[cpu], |_| {}).fell_back(mode, reason);
		}
	});
}

/// A fork the host refuses, the first or a later one, leaves its case and the rest to fresh
/// workers, and the children already running still count.
#[test]
fn a_failed_fork_returns_the_cases_it_never_started() {
	let dir = scratch("zygote-fork-shim");
	let source = dir.join("shim.rs");
	std::fs::write(
		&source,
		r#"
use std::sync::atomic::{AtomicU32, Ordering};
unsafe extern "C" {
	fn dlsym(handle: *mut u8, name: *const i8) -> *mut u8;
	fn __errno_location() -> *mut i32;
}
static FORKS: AtomicU32 = AtomicU32::new(0);
#[unsafe(no_mangle)]
pub extern "C" fn fork() -> i32 {
	let fails: u32 = std::env::var("FORK_FAILS_AT").unwrap().parse().unwrap();
	// SAFETY: EAGAIN is what fork reports past a process limit, and RTLD_NEXT finds glibc's own.
	unsafe {
		if FORKS.fetch_add(1, Ordering::Relaxed) + 1 >= fails {
			*__errno_location() = 11;
			return -1;
		}
		let next = dlsym(usize::MAX as *mut u8, c"fork".as_ptr());
		std::mem::transmute::<*mut u8, extern "C" fn() -> i32>(next)()
	}
}
"#,
	)
	.unwrap();
	let shim = dir.join("libshim.so");
	let built = Command::new("rustc")
		.args(["--edition=2024", "--crate-type=cdylib", "-Cpanic=abort", "-o"])
		.args([&shim, &source])
		.output()
		.unwrap();
	assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
	pinned(|cpu| {
		let all: Vec<usize> = (0..CASES.len()).collect();
		for fails in 1..=CASES.len() {
			for (tag, cpus) in [("one", &[cpu][..]), ("two", &[cpu, cpu])] {
				let batch = Batch::run("handler", &format!("fork-{fails}-{tag}"), cpus, |command| {
					command.env("LD_PRELOAD", &shim).env("FORK_FAILS_AT", fails.to_string());
				});
				assert_eq!(batch.remaining(), all[fails - 1..], "{}", batch.stderr);
				assert!(batch.stderr.contains("cannot fork zygote child"), "{}", batch.stderr);
				batch.matches_fresh("handler");
			}
		}
	});
}
