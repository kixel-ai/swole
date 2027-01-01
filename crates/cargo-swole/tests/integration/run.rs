//! swole end to end, under SwoleSim: this test binary is also the program it counts, before
//! libtest starts, which brackets each benchmark with Callgrind's client requests.

// SwoleSim runs on x86_64 and aarch64 Linux with glibc alone.
#![cfg(swole_sim)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use crate::common::{self, callgrind};
use callgrind::{DUMP_STATS_AT, START_INSTRUMENTATION, STOP_INSTRUMENTATION, ZERO_STATS, request};
use common::{THREADED, allowed, scratch};

/// A path whose cleanup is unconditional, including while the test is unwinding.
struct TempPath(PathBuf);

impl TempPath {
	fn new(path: impl Into<PathBuf>) -> Self {
		Self(path.into())
	}
}

impl Drop for TempPath {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// The benchmarks the fixture runs, `name=iterations` comma-separated, when it is the program.
const FIXTURE: &str = "SWOLE_FIXTURE";
const COUNTER_OVERFLOW: &str = "SWOLE_TEST_COUNTER_OVERFLOW";

/// A timer setting, as `timerfd_settime` takes it.
#[repr(C)]
struct Itimerspec {
	interval: [i64; 2],
	value: [i64; 2],
}

unsafe extern "C" {
	fn timerfd_create(clock: i32, flags: i32) -> i32;
	fn timerfd_settime(fd: i32, flags: i32, new: *const Itimerspec, old: *mut Itimerspec) -> i32;
}

/// The fixture: runs each benchmark `FIXTURE` names as a loop of its iterations, between
/// Callgrind's client requests. One whose name starts with `noisy` runs up to 2,000
/// more, as many as std's random `HashMap` seed and the clock choose. One whose name starts
/// with `abstimer` first arms a timer at an absolute time, repeating every 2^64 ns and more,
/// which the kernel takes though the span overflows a count of nanoseconds. One whose name
/// starts with `cwd` runs as many more as its working directory's path has bytes. One whose name
/// starts with `seq` or `stride` instead reads that many words of a 1 MiB buffer, one after
/// another or a cache line apart, and one whose name starts with `sorted` or `shuffled` branches
/// on that many bits, about half of them set, all set first or in a fixed pseudorandom order, so each
/// pair runs the same instructions but for its caches' or branch predictor's hits.
fn fixture() {
	let Ok(list) = std::env::var(FIXTURE) else { return };
	if list == "series=1000" {
		assert!(std::env::var_os("INVOCATION_ID").is_none());
		std::hint::black_box(std::env::var("SIM_SETUP_INPUT").unwrap());
	}
	// A program counts as swole says, never as a caller's harness variable would have it time.
	assert!(
		std::env::var_os("SWOLE_TIME").is_none(),
		"the program inherited SWOLE_TIME"
	);
	if let Some(mode) = list.strip_prefix("zygote-") {
		return zygote::fixture(mode);
	}
	match list.as_str() {
		"measured-kernel" => {
			use std::io::Read as _;
			let mut file = std::fs::File::open("/proc/cpuinfo").unwrap();
			request(START_INSTRUMENTATION, 0);
			file.read_exact(&mut [0]).unwrap();
			panic!("measured kernel read succeeded");
		}
		"zero-instructions" => {
			request(ZERO_STATS, 0);
			request(DUMP_STATS_AT, c"zero".as_ptr() as u64);
			return;
		}
		"old-harness" => {
			// Protocol 2 sent SWOLE_SETUP and counted the harness around the call.
			request(0x5357_0001, 0);
			request(ZERO_STATS, 0);
			request(START_INSTRUMENTATION, 0);
			std::hint::black_box(42);
			request(STOP_INSTRUMENTATION, 0);
			request(DUMP_STATS_AT, c"old".as_ptr() as u64);
			return;
		}
		"missing-call" | "nested-request" | "overlap" => {
			let arm = || request(0x5357_0005, fixture as *const () as u64);
			arm();
			match list.as_str() {
				"nested-request" => arm(),
				"overlap" => request(START_INSTRUMENTATION, 0),
				_ => request(DUMP_STATS_AT, c"missing".as_ptr() as u64),
			}
			return;
		}
		"exec-args" | "exec-stack" => {
			// Each string fits Linux's per-string limit. With the pointers, the
			// arguments either exceed 1 MiB or leave no space for the auxiliary vector.
			let bytes = (1 << 20) / 16 - if list == "exec-stack" { size_of::<usize>() } else { 0 };
			let arg = std::ffi::CString::new(vec![b'x'; bytes - 1]).unwrap();
			let mut args = [arg.as_ptr(); 17];
			args[16] = std::ptr::null();
			// SAFETY: both arrays and all their strings are NUL-terminated and live.
			unsafe { libc::execve(c"/bin/sh".as_ptr(), args.as_ptr(), [std::ptr::null()].as_ptr()) };
			panic!("execve returned {}", std::io::Error::last_os_error());
		}
		"chdir-parent" | "fchdir-parent" => {
			use std::os::fd::AsRawFd;
			use std::os::unix::process::CommandExt;
			let missing = std::env::set_current_dir("missing").unwrap_err();
			assert_eq!(missing.raw_os_error(), Some(libc::ENOENT));
			if list == "chdir-parent" {
				std::env::set_current_dir("..").unwrap();
			} else {
				let parent = std::fs::File::open("..").unwrap();
				// SAFETY: the directory remains open through the call.
				assert_eq!(unsafe { libc::fchdir(parent.as_raw_fd()) }, 0);
			}
			assert_eq!(std::fs::read("input").unwrap(), b"parent");
			panic!("{}", Command::new("./payload").env(FIXTURE, "cwd=10").exec());
		}
		"chdir-measured" | "fchdir-measured" | "chdir-pinned" | "fchdir-pinned" | "fchdir-virtual" => {
			use std::os::fd::AsRawFd;
			let pinned = "/tmp/swole-0000000000000000";
			let path = match list.as_str() {
				"fchdir-virtual" => "/proc/self/maps",
				"chdir-pinned" | "fchdir-pinned" => pinned,
				_ => ".",
			};
			let file = list.starts_with('f').then(|| std::fs::File::open(path).unwrap());
			if list.ends_with("-measured") {
				request(START_INSTRUMENTATION, 0);
			}
			if let Some(file) = file {
				// SAFETY: the descriptor is live.
				unsafe { libc::fchdir(file.as_raw_fd()) };
			} else {
				std::env::set_current_dir(path).unwrap();
			}
			panic!("unexpected directory change");
		}
		"exit-main" => {
			std::thread::spawn(|| {
				request(START_INSTRUMENTATION, 0);
				std::hint::black_box(42);
				request(STOP_INSTRUMENTATION, 0);
				request(DUMP_STATS_AT, c"worker".as_ptr() as u64);
			});
			// SAFETY: end only this thread, as pthread_exit does after cleanup.
			unsafe { libc::syscall(libc::SYS_exit, 0) };
			unreachable!();
		}
		"poll-host" | "poll-measured" | "poll-mixed" => {
			// SAFETY: the arrays and byte buffers cover each call and stay live through the joins.
			unsafe {
				let mut pipe = [-1; 2];
				assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
				let read = libc::dup(pipe[0]);
				assert!(read >= 0);
				libc::close(pipe[0]);
				let mut pair = [-1; 2];
				assert_eq!(
					libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()),
					0
				);
				let entry = |fd| libc::pollfd {
					fd,
					events: libc::POLLIN,
					revents: -1,
				};
				let mut fds = [entry(read), entry(-2), entry(libc::dup(pair[0]))];
				if list == "poll-host" {
					fds[0] = entry(0);
				} else if list == "poll-measured" {
					request(START_INSTRUMENTATION, 0);
				}
				assert_eq!(libc::poll(fds.as_mut_ptr(), 3, 0), 0);
				assert!(fds.iter().all(|p| p.revents == 0));
				// A timeout ends a wait on the guest clock alone, and one with a pipe on the host's.
				assert_eq!(libc::poll(&raw mut fds[2], 1, 10), 0);
				assert_eq!(libc::poll(fds.as_mut_ptr(), 3, 1), 0);
				for (index, writer) in [(2, pair[1]), (0, pipe[1])] {
					let worker =
						std::thread::spawn(move || assert_eq!(libc::write(writer, b"x".as_ptr().cast(), 1), 1));
					assert_eq!(libc::ppoll(fds.as_mut_ptr(), 3, std::ptr::null(), std::ptr::null()), 1);
					assert_eq!(fds[index].revents, libc::POLLIN);
					let mut byte = 0u8;
					assert_eq!(libc::read(fds[index].fd, (&raw mut byte).cast(), 1), 1);
					worker.join().unwrap();
				}
				// A socket reports the normal-data bits Linux's do.
				let mut out = libc::pollfd {
					fd: pair[0],
					events: libc::POLLOUT | libc::POLLWRNORM,
					revents: 0,
				};
				assert_eq!(libc::poll(&raw mut out, 1, 0), 1);
				assert_eq!(out.revents, libc::POLLOUT | libc::POLLWRNORM);
				// A number closed before or during the wait reads as invalid.
				let mut wake = [-1; 2];
				assert_eq!(libc::pipe(wake.as_mut_ptr()), 0);
				let copy = libc::dup(pair[0]);
				let mut closing = [entry(wake[0]), entry(copy)];
				let worker = std::thread::spawn(move || {
					libc::close(copy);
					assert_eq!(libc::write(wake[1], b"x".as_ptr().cast(), 1), 1);
				});
				assert!(libc::ppoll(closing.as_mut_ptr(), 2, std::ptr::null(), std::ptr::null()) >= 1);
				assert_eq!(closing[1].revents, libc::POLLNVAL);
				worker.join().unwrap();
				// GStreamer's plugin loader flushes its pipe with fsync, which Linux refuses.
				for sync in [libc::fsync, libc::fdatasync] {
					assert_eq!(sync(pipe[1]), -1);
					assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINVAL));
				}
				let file = std::fs::File::create("synced").unwrap();
				assert_eq!(libc::fsync(std::os::fd::AsRawFd::as_raw_fd(&file)), 0);
				libc::close(pair[1]);
				libc::close(pipe[1]);
				fds[2].events = 0;
				assert_eq!(libc::poll(fds.as_mut_ptr(), 3, 0), 2);
				assert_eq!(fds[2].revents, libc::POLLHUP);
				assert_eq!(fds[0].revents, libc::POLLHUP);
				request(START_INSTRUMENTATION, 0);
				std::hint::black_box(42);
				request(STOP_INSTRUMENTATION, 0);
				request(DUMP_STATS_AT, c"mixed".as_ptr() as u64);
			}
			return;
		}
		"sync-measured" => {
			let mut pipe = [-1; 2];
			// SAFETY: the array holds both descriptors.
			assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
			request(START_INSTRUMENTATION, 0);
			// SAFETY: fsync takes any descriptor.
			unsafe { libc::fsync(pipe[1]) };
			panic!("unexpected sync");
		}
		"spawn-command" => {
			assert!(Command::new("true").status().unwrap().success());
			return;
		}
		"epoll-join" => {
			std::thread::spawn(|| {
				// SAFETY: one writable event for the wait.
				unsafe {
					let ep = libc::epoll_create1(0);
					let mut event = std::mem::zeroed();
					libc::epoll_wait(ep, &mut event, 1, -1);
				}
			})
			.join()
			.unwrap();
			return;
		}
		"epoll-host" | "epoll-deadlock" => {
			// SAFETY: one event for either registration or the wait.
			unsafe {
				let ep = libc::epoll_create1(0);
				let mut event = libc::epoll_event {
					events: libc::EPOLLIN as u32,
					u64: 0,
				};
				if list == "epoll-host" {
					libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, 0, &mut event);
				} else {
					libc::epoll_wait(ep, &mut event, 1, -1);
				}
			}
			return;
		}
		"unread" => {
			let mut unread = 0;
			// SAFETY: FIONREAD writes one int.
			unsafe { libc::ioctl(1, libc::FIONREAD, &mut unread) };
			return;
		}
		"uring" | "uring-parked" => {
			if list == "uring-parked" {
				// std reads RUST_MIN_STACK on its first spawn, which a measured call must not.
				std::thread::spawn(|| {}).join().unwrap();
			}
			request(ZERO_STATS, 0);
			request(START_INSTRUMENTATION, 0);
			if list == "uring" {
				uring::descriptors();
				uring::exchange();
			} else {
				uring::parked();
			}
			request(STOP_INSTRUMENTATION, 0);
			let name = std::ffi::CString::new(list).expect("no NUL");
			request(DUMP_STATS_AT, name.as_ptr() as u64);
			return;
		}
		"command=1" => runtime::spawn(),
		"memory=1" => memory::faults(),
		case if case.starts_with("kernel-") => return kernel::fixture(case),
		case if case.starts_with("uring-") => return uring::refuse(case),
		case if case.starts_with("order-") => return case["order-".len()..].bytes().for_each(ordered),
		case if case.starts_with("fork-reactor") => return fork_reactor(case),
		_ => {}
	}
	for bench in list.split(',').filter(|bench| !bench.is_empty()) {
		let (name, iterations) = bench.split_once('=').expect("name=iterations");
		let mut iterations: u64 = iterations.parse().expect("a count");
		if name.starts_with("noisy") {
			use std::hash::BuildHasher;
			let seeded = std::collections::hash_map::RandomState::new().hash_one(name) % 1000;
			let clock = std::time::SystemTime::now()
				.duration_since(std::time::UNIX_EPOCH)
				.unwrap()
				.subsec_nanos() as u64
				% 1000;
			iterations += seeded + clock;
		}
		if name.starts_with("cwd") {
			iterations += std::env::current_dir().unwrap().as_os_str().len() as u64;
		}
		if name.starts_with("abstimer") {
			const CLOCK_MONOTONIC: i32 = 1;
			const TFD_TIMER_ABSTIME: i32 = 1;
			let setting = Itimerspec {
				interval: [18_446_744_074, 0],
				value: [86_400, 50_000_000],
			};
			// SAFETY: a timerfd armed with a setting to read; nothing reads the timer.
			let armed = unsafe {
				timerfd_settime(
					timerfd_create(CLOCK_MONOTONIC, 0),
					TFD_TIMER_ABSTIME,
					&setting,
					std::ptr::null_mut(),
				)
			};
			assert_eq!(armed, 0, "the kernel takes the setting");
		}
		let words = vec![1u64; 1 << 17];
		let step = std::hint::black_box(if name.starts_with("stride") { 8 } else { 1 });
		// xorshift64's top bit, from a fixed seed.
		let mut state = 0x9e37_79b9_7f4a_7c15u64;
		let mut bits: Vec<u8> = (0..iterations)
			.map(|_| {
				state ^= state << 13;
				state ^= state >> 7;
				state ^= state << 17;
				(state >> 63) as u8
			})
			.collect();
		if name.starts_with("sorted") {
			bits.sort_unstable_by(|a, b| b.cmp(a));
		}
		// Read before counting starts: comparing names counts as their addresses fall.
		let reads = name.starts_with("seq") || name.starts_with("stride");
		let branches = name.starts_with("sorted") || name.starts_with("shuffled");
		request(ZERO_STATS, 0);
		request(START_INSTRUMENTATION, 0);
		let mut sum = 0u64;
		if reads {
			for i in 0..iterations as usize {
				sum = sum.wrapping_add(words[(i * step) & (words.len() - 1)]);
			}
		} else if branches {
			for &bit in &bits {
				if std::hint::black_box(bit) != 0 {
					sum = std::hint::black_box(sum + 1);
				}
			}
		} else {
			for i in 0..iterations {
				sum = std::hint::black_box(sum.wrapping_add(i));
			}
		}
		std::hint::black_box(sum);
		request(STOP_INSTRUMENTATION, 0);
		let name = std::ffi::CString::new(name).expect("no NUL");
		request(DUMP_STATS_AT, name.as_ptr() as u64);
	}
}

/// Counts one benchmark of the process's sequence, each of which would hit the cache lines and
/// predict the branches another left behind. None allocates while the process runs, so each finds
/// its data at the same addresses in any order. `w` alone warms up what it counts.
fn ordered(case: u8) {
	fn odd(n: u64) -> u64 {
		n | 1
	}
	fn even(n: u64) -> u64 {
		n & !1
	}
	#[inline(never)]
	fn work(reverse: bool) {
		static DATA: [[u64; 8]; 256] = [[1; 8]; 256];
		let data = std::hint::black_box(&DATA);
		let mut state = 0x9e37_79b9_7f4a_7c15u64;
		let mut sum = 0u64;
		for i in 0..data.len() {
			sum += data[if reverse { data.len() - 1 - i } else { i }][0];
			state ^= state << 13;
			state ^= state >> 7;
			state ^= state << 17;
			if state >> 63 != 0 {
				sum = std::hint::black_box(sum + 1);
			}
			let call: fn(u64) -> u64 = if i % 128 == 64 { odd } else { even };
			sum = std::hint::black_box(call)(sum);
		}
		std::hint::black_box(sum);
	}
	let name = [case, 0];
	request(ZERO_STATS, 0);
	request(START_INSTRUMENTATION, 0);
	if case == b'w' {
		work(false);
		request(ZERO_STATS, 0);
	}
	work(case == b'b');
	request(STOP_INSTRUMENTATION, 0);
	request(DUMP_STATS_AT, name.as_ptr() as u64);
}

/// Spawns processes while holding reactor descriptors, as GStreamer holds its `GstPoll`'s
/// `socketpair` when it spawns its plugin scanner: a forked child may close them, one by one or
/// by `close_range`, replace them, mark them close-on-exec, and exec, and its parent keeps using
/// them. `fork-reactor-use` writes to one in
/// the child, and `fork-reactor-exec` execs with one open, each of which SwoleSim refuses.
fn fork_reactor(case: &str) {
	/// Forks a child that runs `before`, then execs `true`, and waits for it to succeed.
	///
	/// SAFETY: `before` makes only system calls on descriptors it names.
	unsafe fn spawn(before: impl FnOnce()) {
		// SAFETY: the child makes only system calls until it execs or exits.
		unsafe {
			let pid = libc::fork();
			if pid == 0 {
				before();
				libc::execvp(c"true".as_ptr(), [c"true".as_ptr(), std::ptr::null()].as_ptr());
				libc::_exit(127);
			}
			let mut status = 0;
			assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
			assert_eq!(status, 0, "the child failed");
		}
	}
	// SAFETY: fresh descriptors this function owns, and buffers as large as each call says.
	unsafe {
		let event = libc::eventfd(0, libc::EFD_CLOEXEC);
		let poll = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		let kept = libc::eventfd(0, 0);
		let mut pair = [0; 2];
		assert_eq!(
			libc::socketpair(
				libc::AF_UNIX,
				libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
				0,
				pair.as_mut_ptr()
			),
			0
		);
		assert!(event >= 0 && poll >= 0 && kept >= 0);
		let mut watch = libc::epoll_event {
			events: libc::EPOLLIN as u32,
			u64: 7,
		};
		assert_eq!(libc::epoll_ctl(poll, libc::EPOLL_CTL_ADD, event, &mut watch), 0);
		match case {
			"fork-reactor-use" => {
				eprintln!("fixture eventfd {event}");
				spawn(|| {
					libc::write(event, [1u64].as_ptr().cast(), 8);
				});
			}
			"fork-reactor-exec" => eprintln!("fixture eventfd {kept}"),
			_ => {
				spawn(|| {
					// What the child does to its copies leaves its parent's alone.
					libc::close(pair[1]);
					libc::dup2(2, poll);
					if libc::fcntl(kept, libc::F_GETFD) == 0 {
						libc::fcntl(kept, libc::F_SETFD, libc::FD_CLOEXEC);
					}
				});
				// As GLib's spawn does, closing or marking every descriptor past those it passes.
				for flags in [0, libc::CLOSE_RANGE_CLOEXEC] {
					spawn(|| {
						libc::syscall(libc::SYS_close_range, 3, u32::MAX, flags);
					});
				}
			}
		}
		assert_eq!(libc::fcntl(kept, libc::F_GETFD), 0);
		// A Command takes posix_spawn's vfork, once every reactor descriptor is close-on-exec.
		if case != "fork-reactor-exec" {
			libc::fcntl(kept, libc::F_SETFD, libc::FD_CLOEXEC);
		}
		assert!(Command::new("true").status().unwrap().success());
		assert_eq!(libc::write(event, [1u64].as_ptr().cast(), 8), 8);
		assert_eq!(libc::epoll_wait(poll, &mut watch, 1, 0), 1);
		assert_eq!({ watch.u64 }, 7);
		assert_eq!(libc::write(pair[0], b"x".as_ptr().cast(), 1), 1);
		let mut byte = 0u8;
		assert_eq!(libc::read(pair[1], (&raw mut byte).cast(), 1), 1);
		for fd in [event, poll, kept, pair[0], pair[1]] {
			assert_eq!(libc::close(fd), 0);
		}
	}
}

/// Runs the fixture, then exits, before libtest's `main` when `FIXTURE` is set, so its benchmarks
/// run alone: libtest runs even one test on a thread of its own, beside a main thread that may
/// still be on its way to waiting for it when a benchmark starts, and Callgrind counts both.
#[used]
#[unsafe(link_section = ".init_array")]
static FIXTURE_FIRST: extern "C" fn() = {
	extern "C" fn first() {
		if std::env::var_os(FIXTURE).is_some() {
			fixture();
			std::process::exit(0);
		}
	}
	first
};

/// The shell command that runs the fixture as a program counting `benches`, launched through
/// the command `wrap`, if any.
fn program(benches: &str, wrap: &str) -> String {
	let me = std::env::current_exe().unwrap();
	// Quoted for the shell, which may otherwise split the path.
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	format!("{FIXTURE}={benches} {wrap} '{me}'")
}

/// swole, run in `dir` with `args`, counting the fixture as its one program, launched
/// through the command `wrap`, if any.
fn bench(dir: &Path, benches: &str, wrap: &str, args: &[&str]) -> Output {
	command(dir, benches, wrap, args).output().unwrap()
}

/// The command [`bench`] runs.
fn command(dir: &Path, benches: &str, wrap: &str, args: &[&str]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	command
		.arg("sim")
		.args(["--program", &program(benches, wrap)])
		.args(args)
		.current_dir(dir)
		.env_remove("GITHUB_STEP_SUMMARY");
	command
}

#[test]
fn swolesim_chdir_before_exec() {
	let dir = scratch("chdir");
	let child = dir.join("child");
	std::fs::create_dir(&child).unwrap();
	std::fs::write(dir.join("input"), "parent").unwrap();
	std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.join("payload")).unwrap();
	let count = |cwd: &Path, case| {
		let out = bench(cwd, case, "", &["--report", "report.json"]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		counted(&cwd.join("report.json"))[0].1
	};
	let direct = count(&dir, "cwd=10");
	assert_eq!(count(&child, "chdir-parent"), direct);
	assert_eq!(count(&child, "fchdir-parent"), direct);
	assert_ne!(count(&child, "cwd=10"), direct);
}

#[test]
fn swolesim_chdir_refusals() {
	let dir = scratch("chdir-refusals");
	for (case, reason) in [
		("chdir-measured", "its measured call called chdir"),
		("fchdir-measured", "its measured call called fchdir"),
		("chdir-pinned", "under SwoleSim's pinned directory"),
		("fchdir-pinned", "under SwoleSim's pinned directory"),
		("fchdir-virtual", "unsupported fchdir on guest descriptor"),
	] {
		let out = bench(&dir, case, "", &[]);
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && stderr.contains(reason), "{case}: {stderr}");
	}
}

#[test]
fn swolesim_program_series_ignore_the_launch_id() {
	let dir = scratch("program-series");
	let run = |id: &str, value: &str| {
		let out = command(
			&dir,
			"series=1000",
			"",
			&["--report", "report.json", "--out", "metrics.json"],
		)
		.env("INVOCATION_ID", id)
		.env("SIM_SETUP_INPUT", value)
		.output()
		.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let read =
			|file: &str| serde_json::from_slice::<serde_json::Value>(&std::fs::read(dir.join(file)).unwrap()).unwrap();
		let report = read("report.json");
		let row = &report["benchmarks"]["series"];
		let env = row["env"].as_str().unwrap().to_owned();
		let units = read("metrics.json")["units"].clone();
		assert!(units.as_object().unwrap().keys().any(|key| key.contains(&env)));
		(row["head"]["instructions"]["value"].as_u64().unwrap(), env, units)
	};
	let first = run("11111111111111111111111111111111", "one");
	assert_eq!(first, run("22222222222222222222222222222222", "one"));
	let changed = run("11111111111111111111111111111111", "two");
	assert_eq!(first.0, changed.0);
	assert_ne!(first.1, changed.1);
	assert_ne!(first.2, changed.2);
}

#[test]
fn sim_json_matches_the_report_and_keeps_build_output_on_stderr() {
	let dir = scratch("sim-json");
	let out = bench(
		&dir,
		"a=1000,b=2000",
		"",
		&[
			"--build",
			"echo building-fixture",
			"--json",
			"--report",
			"reports/sim.json",
			"--out",
			"metrics.json",
		],
	);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success() && err.contains("building-fixture"), "{err}");
	assert_eq!(out.stdout, std::fs::read(dir.join("reports/sim.json")).unwrap());
	let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(report["schema_version"], 4);
	assert_eq!(report["mode"], "sim");
	let metrics: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("metrics.json")).unwrap()).unwrap();
	let fingerprint = report["fingerprint"].as_str().unwrap();
	for name in ["a", "b"] {
		let env = report["benchmarks"][name]["env"]
			.as_str()
			.map_or(String::new(), |hash| format!(" env {hash}"));
		let key = format!("instructions ({fingerprint}{env})");
		let instructions = &report["benchmarks"][name]["head"]["instructions"]["value"];
		assert!(instructions.as_u64().unwrap() > 0);
		assert_eq!(instructions, &metrics["samples"][0]["metrics"][name][&key]["value"]);
	}
	// A requested file that cannot be written fails the run before publishing the report.
	let failed = bench(&dir, "a=1000", "", &["--json", "--report", "reports"]);
	assert!(!failed.status.success());
	assert!(String::from_utf8_lossy(&failed.stderr).contains("cannot write reports"));
	assert!(failed.stdout.is_empty());
}

#[test]
fn counts_each_benchmark_a_program_brackets() {
	let dir = scratch("counts");
	let out = bench(&dir, "a=1000,b=2000", "", &["--out", "metrics.json"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let units = metrics["units"].as_object().unwrap();
	assert_eq!(units.len(), 2);
	let (measure, unit) = units.iter().find(|(name, _)| name.starts_with("instructions")).unwrap();
	assert_eq!(unit, "instructions");
	assert!(
		measure.starts_with(&format!("instructions ({}-", std::env::consts::ARCH)),
		"{measure}"
	);
	let (cycles, unit) = units.iter().find(|(name, _)| name.starts_with("estimated")).unwrap();
	assert_eq!(unit, "cycles");
	assert_eq!(cycles, &measure.replace("instructions", "estimated cycles"));
	let count = |name: &str| {
		metrics["samples"][0]["metrics"][name][measure]["value"]
			.as_u64()
			.unwrap()
	};
	let (a, b) = (count("a"), count("b"));
	// The loop dominates each count, so twice the iterations is near twice the count.
	assert!(a > 1000 && b > 1000, "{a} {b}");
	let ratio = b as f64 / a as f64;
	assert!((1.9..2.1).contains(&ratio), "{a} {b}");
	// The same program counts the same again.
	let again = bench(&dir, "a=1000,b=2000", "", &["--out", "again.json"]);
	assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
	assert_eq!(
		std::fs::read(dir.join("metrics.json")).unwrap(),
		std::fs::read(dir.join("again.json")).unwrap()
	);
}

#[test]
fn fingerprints_the_loader_of_a_measured_process() {
	let dir = scratch("sim-loader");
	let out = command(&dir, "a=1000", "", &["--report", "report.json"])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
	assert!(
		String::from_utf8_lossy(&out.stdout)
			.starts_with(&format!("fingerprint: {}\n\n", report["fingerprint"].as_str().unwrap())),
		"{}",
		String::from_utf8_lossy(&out.stdout)
	);
	let libc = report["host"]
		.as_array()
		.unwrap()
		.iter()
		.find_map(|line| line.as_str().unwrap().strip_prefix("libc: "))
		.unwrap();
	// SwoleSim names the libc it mapped by its build ID.
	assert!(libc.starts_with("build-id "), "{libc}");
}

/// SwoleSim's cache and branch simulation tells apart what its instructions alone cannot: a pair
/// of benchmarks that run the same instructions, but miss the cache or mispredict a branch on
/// every iteration in one and seldom in the other, and estimates the cycles each takes, the same
/// in every sample and every run.
#[test]
fn simulates_caches_and_branches_exactly() {
	let dir = scratch("simulated");
	const N: f64 = 10_000.0;
	let benches = "seq=10000,stride=10000,sorted=10000,shuffled=10000";
	let report = |name: &str| {
		let out = bench(&dir, benches, "", &["--report", name]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		std::fs::read_to_string(dir.join(name)).unwrap()
	};
	let text = report("one.json");
	exact(&text);
	let again = report("two.json");
	exact(&again);
	assert_eq!(text, again, "a second run counts otherwise");
	let report: serde_json::Value = serde_json::from_str(&text).unwrap();
	assert!(
		report["host"]
			.as_array()
			.unwrap()
			.iter()
			.any(|line| line.as_str().unwrap().starts_with("simulation: ")),
		"{}",
		report["host"]
	);
	let value = |bench: &str, measure: &str| {
		report["benchmarks"][bench]["head"][measure]["value"]
			.as_f64()
			.unwrap_or_else(|| panic!("{bench} has no {measure}: {report}"))
	};
	let near = |a: f64, b: f64| (a - b).abs() / b < 0.01;
	for (fast, slow, event) in [
		("seq", "stride", "D1 read misses"),
		("sorted", "shuffled", "conditional mispredicts"),
	] {
		let ir = (value(fast, "instructions"), value(slow, "instructions"));
		assert!(near(ir.0, ir.1), "{fast} {slow}: {ir:?} instructions");
		let missed = (value(fast, event), value(slow, event));
		assert!(
			missed.0 < N / 7.0 && missed.1 > N / 3.0,
			"{fast} {slow}: {missed:?} {event}"
		);
		let cycles = (value(fast, "estimated cycles"), value(slow, "estimated cycles"));
		// A debug build's dozens of instructions an iteration dilute what a miss adds.
		assert!(cycles.1 > 1.1 * cycles.0, "{fast} {slow}: {cycles:?} estimated cycles");
	}
}

/// Fails unless every benchmark in the sim report `text` counted exactly: SwoleSim watches each
/// guest thread, so a benchmark no other thread ran beside counts once, with no spread to report.
fn exact(text: &str) {
	let report: serde_json::Value = serde_json::from_str(text).unwrap();
	assert_eq!(report["mode"], "sim", "{text}");
	let benchmarks = report["benchmarks"].as_object().unwrap();
	assert!(!benchmarks.is_empty(), "{text}");
	for (bench, entry) in benchmarks {
		let head = entry["head"].as_object().unwrap_or_else(|| panic!("{bench}: {entry}"));
		for (measure, measured) in head {
			assert!(measured["value"].is_number(), "{bench} {measure}: {measured}");
			assert!(measured.get("lower").is_none(), "{bench} {measure}: {measured}");
			assert!(measured.get("upper").is_none(), "{bench} {measure}: {measured}");
		}
	}
}

#[test]
fn counts_only_the_benchmarks_a_list_names() {
	let dir = scratch("listed");
	std::fs::write(dir.join("list"), "b\n").unwrap();
	let out = bench(
		&dir,
		"a=10,b=20",
		"",
		&["--benchmarks", "list", "--out", "metrics.json"],
	);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let names: Vec<&String> = metrics["samples"][0]["metrics"].as_object().unwrap().keys().collect();
	assert_eq!(names, ["b"]);
}

#[test]
fn filters_program_results_and_reports_each_unmatched_pattern() {
	let dir = scratch("filter-programs");
	let args = ["--filter=foo", "--filter", "gone", "--filter=absent"];
	let out = bench(&dir, "foo=10,foobar=20,bar=30", "", &args);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("no benchmark matches --filter absent, gone"), "{err}");
	let out = command(&dir, "foo=10,foobar=20,bar=30", "", &args)
		.args(["--allow-missing", "--report", "report.json"])
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success() && err.contains("absent, gone"), "{err}");
	let names: Vec<_> = counted(&dir.join("report.json")).into_iter().map(|row| row.0).collect();
	assert_eq!(names, ["foo", "foobar"]);
}

#[test]
fn fails_on_a_listed_benchmark_no_program_has() {
	let dir = scratch("missing");
	std::fs::write(dir.join("list"), "a\nsuspect\n").unwrap();
	let out = bench(&dir, "a=10", "", &["--benchmarks", "list"]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("no benchmark is named suspect"), "{err}");
}

#[test]
fn allowed_counts_the_listed_benchmarks_a_program_has_and_reports_the_rest() {
	let dir = scratch("allowed");
	std::fs::write(dir.join("list"), "a\nsuspect\n").unwrap();
	let summary = dir.join("summary.md");
	let out = command(
		&dir,
		"a=10,b=20",
		"",
		&["--benchmarks", "list", "--allow-missing", "--out", "metrics.json"],
	)
	.env("GITHUB_STEP_SUMMARY", &summary)
	.output()
	.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("no benchmark is named suspect; counted the rest"), "{err}");
	assert!(std::fs::read_to_string(&summary).unwrap().contains("- `suspect`"));
	let metrics: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(dir.join("metrics.json")).unwrap()).unwrap();
	let names: Vec<&String> = metrics["samples"][0]["metrics"].as_object().unwrap().keys().collect();
	assert_eq!(names, ["a"]);

	// None of them there still fails.
	std::fs::write(dir.join("list"), "suspect\n").unwrap();
	let out = bench(&dir, "a=10", "", &["--benchmarks", "list", "--allow-missing"]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("no benchmark is named suspect"), "{err}");
}

#[test]
fn fails_on_two_benchmarks_of_one_name() {
	let dir = scratch("twice");
	let out = bench(&dir, "a=10,a=20", "", &[]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("two benchmarks are named a"), "{err}");
}

#[test]
fn refuses_missing_incomplete_or_overlapping_function_counts() {
	let dir = scratch("bad-function-count");
	for (case, reason) in [
		("zero-instructions", "SwoleSim measured nothing for \"zero\""),
		("old-harness", "harness did not request SWOLE_BENCH_FN for \"old\""),
		("missing-call", "SWOLE_BENCH_FN for \"missing\" did not complete a call"),
		("nested-request", "overlapping SWOLE_BENCH_FN request"),
		("overlap", "Callgrind request would change a SWOLE_BENCH_FN count"),
	] {
		let out = bench(&dir, case, "", &[]);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(reason), "{case}: {err}");
	}
}

#[test]
fn refuses_a_kernel_read_in_the_measured_call() {
	let dir = scratch("measured-kernel");
	let out = bench(&dir, "measured-kernel", "", &[]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("its measured call read /proc/cpuinfo"),
		"{err}"
	);
}

#[test]
fn bench_refuses_a_static_executable_in_the_heap_pass() {
	let repo = scratch("static-heap");
	checkout(&repo, repo.name());
	let mut flags = "-Ctarget-feature=+crt-static".to_owned();
	if let Ok(path) = std::env::var("SWOLE_TEST_STATIC_LIBC")
		&& !path.is_empty()
	{
		flags.push_str(&format!(" -Lnative={path}"));
	}
	// Run the public command end to end. On a PMU host the preceding counter pass can already
	// reject a static executable for ignoring the thread preload.
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	let out = command
		.current_dir(&*repo)
		.env("RUSTFLAGS", flags)
		.args([
			"bench",
			"--report",
			"report.json",
			"--",
			"--offline",
			"--bench",
			"x",
			"--target",
			common::TARGET,
		])
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success() && out.stdout.is_empty(), "{err}");
	assert!(
		err.contains("SWOLE_HEAP counts allocations only under swole's allocation interposer")
			|| (err.contains("LD_PRELOAD names") && err.contains("a static executable")),
		"{err}"
	);
}

#[test]
fn fails_on_a_program_that_measures_nothing() {
	let dir = scratch("nothing");
	let out = bench(&dir, "", "", &[]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("measured no benchmark"), "{err}");
	let logs = err.split_once("its output is in ").unwrap().1.lines().next().unwrap();
	assert!(Path::new(logs).join("stderr").is_file(), "{err}");
}

/// swole, run in this workspace with `args` on the harness's fixture benchmark target,
/// built in a target directory of its own, since this test's build holds the workspace's.
fn harness(args: &[&str]) -> Output {
	target("fixture", args).output().unwrap()
}

#[test]
fn sim_wraps_swolesim_workers_with_mbx_reserve() {
	let online = std::fs::read_to_string("/sys/devices/system/cpu/online").unwrap();
	let online: usize = online
		.trim()
		.split(',')
		.filter(|range| !range.is_empty())
		.map(|range| {
			range.split_once('-').map_or(1, |(first, last)| {
				last.parse::<usize>().unwrap() - first.parse::<usize>().unwrap() + 1
			})
		})
		.sum();
	if allowed().len() < online {
		return;
	}
	let dir = scratch("sim-mbx-stub");
	let bin = dir.join("bin");
	std::fs::create_dir_all(&bin).unwrap();
	let mbx = bin.join("mbx");
	let log = dir.join("mbx.log");
	common::script(
		&mbx,
		r#"#!/bin/sh
printf '%s\n' "$*" >> "$SWOLE_MBX_LOG"
if [ "$1" = settings ]; then
  case "$3" in scheduler.enabled) echo true;; scheduler.tests) echo false;; esac
  exit 0
fi
[ "$1" = reserve ] || exit 91
shift 4
export MBX_SCHED_DISABLE=1
exec "$@"
"#,
	);
	let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
	let paced_report = dir.join("paced.json");
	let out = target(
		"fixture",
		&[
			"sim",
			"--jobs",
			"2",
			"--filter",
			"alone",
			"--filter",
			"borrowed",
			"--report",
			paced_report.to_str().unwrap(),
		],
	)
	.env("PATH", &path)
	.env("SWOLE_MBX_LOG", &log)
	.env_remove("MBX_SCHED_DISABLE")
	.env_remove("RUSTC_WRAPPER")
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(!String::from_utf8_lossy(&out.stderr).contains("swole: zygote"));
	let log = std::fs::read_to_string(log).unwrap();
	assert!(
		log.lines()
			.filter(|line| line.starts_with("reserve --cpus 1 -- "))
			.count() >= 2,
		"each case reserves its own CPU: {log}"
	);
	let bypass_report = dir.join("bypass.json");
	let out = target(
		"fixture",
		&["sim", "--filter", "alone", "--report", bypass_report.to_str().unwrap()],
	)
	.env("MBX_SCHED_DISABLE", "1")
	.env_remove("RUSTC_WRAPPER")
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let paced: serde_json::Value = serde_json::from_slice(&std::fs::read(paced_report).unwrap()).unwrap();
	let bypass: serde_json::Value = serde_json::from_slice(&std::fs::read(bypass_report).unwrap()).unwrap();
	assert_eq!(paced["fingerprint"], bypass["fingerprint"]);
	assert_eq!(
		paced["benchmarks"]["crates/swole/benches/fixture.rs::alone"]["head"]["instructions"],
		bypass["benchmarks"]["crates/swole/benches/fixture.rs::alone"]["head"]["instructions"]
	);
}

#[test]
fn sim_skips_mbx_reserve_under_narrow_affinity() {
	let cpus = allowed();
	if cpus.len() < 2 {
		return;
	}
	use std::os::unix::process::CommandExt;
	unsafe extern "C" {
		fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
	}
	let dir = scratch("sim-mbx-affinity");
	let bin = dir.join("bin");
	std::fs::create_dir_all(&bin).unwrap();
	let mbx = bin.join("mbx");
	let log = dir.join("mbx.log");
	common::script(
		&mbx,
		r#"#!/bin/sh
printf '%s\n' "$*" >> "$SWOLE_MBX_LOG"
if [ "$1" = settings ]; then
  case "$3" in scheduler.enabled) echo true;; scheduler.tests) echo false;; esac
  exit 0
fi
exit 91
"#,
	);
	let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
	let mut command = target("fixture", &["sim", "--filter", "alone"]);
	command
		.env("PATH", &path)
		.env("SWOLE_MBX_LOG", &log)
		.env_remove("MBX_SCHED_DISABLE")
		.env_remove("RUSTC_WRAPPER");
	let mut mask = [0u64; 64];
	mask[cpus[0] / 64] |= 1 << (cpus[0] % 64);
	// SAFETY: between fork and exec this makes one affinity system call with a complete mask.
	unsafe {
		command.pre_exec(move || {
			if sched_setaffinity(0, size_of_val(&mask), mask.as_ptr()) != 0 {
				return Err(std::io::Error::last_os_error());
			}
			Ok(())
		});
	}
	let out = command.output().unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let log = std::fs::read_to_string(log).unwrap_or_default();
	assert!(!log.lines().any(|line| line.starts_with("reserve ")), "{log}");
}

/// swole, run in this workspace with `args` on the harness's benchmark target `bench`.
fn target(bench: &str, args: &[&str]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	command
		.args(args)
		.args(["--", "-p", "swole", "--bench", bench])
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		// Never a scratch directory's name: scratch empties its directory, which would delete
		// the binaries a concurrent test is running.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"))
		.env_remove(COUNTER_OVERFLOW)
		.env_remove("GITHUB_STEP_SUMMARY");
	command
}

/// Each of a benchmark's allocation measures in a report's side: its value, and whether it is
/// sampled, its least and most beside it.
fn allocs(side: &serde_json::Value) -> ([i64; 5], bool) {
	let mut values = [0; 5];
	let mut sampled = None;
	for (i, name) in [
		"alloc_count",
		"alloc_bytes",
		"peak_live_bytes",
		"retained_bytes",
		"setup_bytes",
	]
	.into_iter()
	.enumerate()
	{
		let measure = &side[name];
		assert_eq!(measure["pass"], "allocation", "{name}: {side}");
		values[i] = measure["value"].as_i64().unwrap_or_else(|| panic!("{name}: {side}"));
		let this = measure["sampled"].as_bool().unwrap();
		assert_eq!(this, measure.get("lower").is_some(), "{name}: {side}");
		assert_eq!(*sampled.get_or_insert(this), this, "{side}");
	}
	(values, sampled.unwrap())
}

/// The interposer counts what a counting `#[global_allocator]` does on every single-threaded
/// workload, exactly, its heap kept across blocks from before the call too; a call beside another
/// thread, even one that never allocates, is sampled; and an allocator that never reaches malloc
/// has no counts rather than none.
#[test]
fn counts_allocations_as_a_global_allocator_does() {
	let dir = scratch("allocs");
	let report = dir.join("report.json");
	let metrics = dir.join("metrics.json");
	let out = target(
		"allocs",
		&[
			"sim",
			// More benchmarks than the table details by default.
			"--all-details",
			"--report",
			report.to_str().unwrap(),
			"--out",
			metrics.to_str().unwrap(),
		],
	)
	.env("SWOLE_TEST_ALLOCS", &dir)
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let file = "crates/swole/benches/allocs.rs::";
	let row = |name: &str| &report["benchmarks"][format!("{file}{name}")];
	let side = |name: &str| row(name)["head"].clone();
	for name in ["vec", "boxes", "string", "aligned", "grown", "dropped", "warmed"] {
		let counted: Vec<i64> = std::fs::read_to_string(dir.join(name))
			.unwrap()
			.split(' ')
			.map(|n| n.parse().unwrap())
			.collect();
		let (values, sampled) = allocs(&side(name));
		assert!(!sampled, "{name}");
		assert_eq!(
			&values[..4],
			&counted[..4],
			"{name}: the interposer against the global allocator"
		);
	}
	// A standalone run flags where to look: the string's 200 small formatted pieces, and nothing of
	// a call's net change to the heap, which a returned or a dropped value makes.
	let kinds = |name: &str| -> Vec<String> {
		row(name)["findings"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {}", row(name)))
			.iter()
			.map(|finding| finding["kind"].as_str().unwrap().to_owned())
			.collect()
	};
	assert!(
		kinds("string").iter().any(|kind| kind == "alloc-count"),
		"{}",
		row("string")
	);
	let count = row("string")["findings"]
		.as_array()
		.unwrap()
		.iter()
		.find(|finding| finding["kind"] == "alloc-count")
		.unwrap()
		.clone();
	assert_eq!(count["evidence"][0]["direction"], "above", "{count}");
	assert!(count["impact"].as_f64().unwrap() > 1.0, "{count}");
	for name in ["warmed", "dropped", "grown"] {
		assert!(
			kinds(name)
				.iter()
				.all(|kind| !matches!(kind.as_str(), "alloc-churn" | "alloc-count")),
			"{name}: {:?}",
			kinds(name)
		);
	}
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(table.contains("\nFindings to investigate"), "{table}");
	assert!(table.contains("allocs.rs::string | "), "{table}");
	// The setup's vector the call regrows keeps only its growth, 64 u64s to 128, and the input
	// the call drops leaves it holding less than before.
	assert_eq!(allocs(&side("grown")).0[3], (128 - 64) * 8);
	assert_eq!(allocs(&side("dropped")).0[3], 100 - 4096);
	// The kept vector the first, uncounted call grew has room by the counted one.
	assert_eq!(allocs(&side("warmed")).0[..4], [0; 4]);
	// The heap held as the counted call starts: its own input, 64 u64s or 4096 bytes, built just
	// before it; the kept vector as the uncounted call grew it, to 128 u64s; and nothing for a
	// benchmark without setup, whose uncounted call kept nothing.
	assert_eq!(allocs(&side("grown")).0[4], 64 * 8);
	assert_eq!(allocs(&side("dropped")).0[4], 4096);
	assert_eq!(allocs(&side("warmed")).0[4], 128 * 8);
	for name in ["vec", "boxes", "string", "aligned", "arged[8]"] {
		assert_eq!(allocs(&side(name)).0[4], 0, "{name}");
	}
	// Build inputs can give a clean benchmark an environment hash of its own.
	let clean = &report["benchmarks"][format!("{file}arged[8]")];
	assert!(clean["variables"].is_null() && clean["files"].is_null(), "{clean}");
	for name in ["vec", "boxes", "string", "aligned", "grown", "dropped"] {
		let count = allocs(&side(name)).0[0];
		assert!(count > 0, "{name}");
		// Sim names where they came from: the benchmark itself, past the global allocator that
		// counts them, and the sites add up to the count.
		let sites = report["benchmarks"][format!("{file}{name}")]["alloc_sites"]["head"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {report}"))
			.clone();
		let sited: i64 = sites.iter().map(|site| site["allocations"].as_i64().unwrap()).sum();
		assert_eq!(sited, count, "{name}: {sites:?}");
		assert!(
			sites.iter().all(|site| site["function"] == format!("allocs::{name}")),
			"{name}: {sites:?}"
		);
	}
	let string = &report["benchmarks"][format!("{file}string")]["alloc_sites"]["head"][0];
	assert_eq!(string["calling"], "alloc::fmt::format::format_inner", "{string}");
	assert_eq!(string["allocations"], 200, "{string}");
	let matched = |name: &str| {
		let sites = row(name)["alloc_sites"]["head"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {}", row(name)));
		sites
			.iter()
			.map(|site| site["allocations"].as_u64().unwrap())
			.sum::<u64>()
	};
	assert_eq!(
		matched("dispatched"),
		side("dispatched")["alloc_count"]["value"].as_u64().unwrap()
	);
	assert_eq!(matched("zero_resize"), 2);
	let zero = side("zero_resize");
	assert_eq!(zero["retained_bytes"]["value"], 0);
	// A resize that fails allocates nothing, so its call's one site is the block it first allocated.
	assert_eq!(matched("failed_resize"), 1);
	assert_eq!(
		row("failed_resize")["alloc_sites"]["head"][0]["function"],
		"allocs::failed_resize"
	);
	// A sampled call's sites are its first run's, unchecked against a count that can move.
	for name in ["spawned", "beside", "after"] {
		assert!(allocs(&side(name)).1, "{name}");
		assert!(row(name)["alloc_sites"]["head"].is_array(), "{name}: {}", row(name));
	}
	// The CLI marks a sampled measure, and metrics.json holds each, with its spread when sampled.
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains(&format!("| {file}beside | alloc_count | ~1 allocations (")),
		"{table}"
	);
	let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
	// Named by the run's fingerprint and the interposer's hash.
	let (series, unit) = metrics["units"]
		.as_object()
		.unwrap()
		.iter()
		.find(|(series, _)| series.starts_with("alloc_count ("))
		.unwrap();
	assert_eq!(unit, "allocations");
	let fingerprint = series.strip_prefix("alloc_count (").unwrap().split(' ').next().unwrap();
	assert!(
		fingerprint.starts_with(&format!("{}+", report["fingerprint"].as_str().unwrap())),
		"{fingerprint}"
	);
	// Each benchmark's series also carry the hash of the variables it read, which one that starts
	// a thread does where its setup reads none.
	let point = |name: &str| {
		let measures = metrics["samples"][0]["metrics"][format!("{file}{name}")]
			.as_object()
			.unwrap();
		let (series, point) = measures
			.iter()
			.find(|(series, _)| series.starts_with("peak_live_bytes ("))
			.unwrap();
		assert!(
			series.starts_with(&format!("peak_live_bytes ({fingerprint}")),
			"{series}"
		);
		point.clone()
	};
	assert!(point("vec").get("lower_value").is_none(), "{}", point("vec"));
	assert!(point("spawned").get("lower_value").is_some(), "{}", point("spawned"));

	let report = dir.join("bypass.json");
	let out = target("bypass", &["sim", "--report", report.to_str().unwrap()])
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("never reaches SwoleSim's libc hooks"), "{err}");
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(
		head["instructions"].is_object() && head.get("alloc_count").is_none(),
		"{head}"
	);
	// The code of the executable the benchmark ran in, read after the run.
	let text = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["text_bytes"];
	assert!(
		text["head"].as_u64().unwrap() > 10_000 && text.get("base").is_none(),
		"{text}"
	);
}

/// A caller's `SWOLE_HEAP=1` belongs to the allocation pass alone: reaching a listing or a count, it
/// would fail the run before anything is counted.
#[test]
fn counts_despite_a_stray_harness_variable() {
	let dir = scratch("stray-harness");
	let path = dir.join("report.json");
	let out = target("bypass", &["sim", "--report", path.to_str().unwrap()])
		.env("SWOLE_HEAP", "1")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(head["instructions"].is_object(), "{head}");
}

/// A caller's `SWOLE_TIME`, which the fixture refuses, never reaches a `--program`.
#[test]
fn a_program_inherits_no_harness_variable() {
	let dir = scratch("stray-program");
	let out = command(&dir, "a=1000", "", &["--out", "metrics.json"])
		.env("SWOLE_TIME", "1")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A benchmark's recorded counts, through each of a count's outputs: the table, `--report`, and
/// `--out`, exact for a call alone and sampled for one another thread adds to, under sim.
#[test]
fn carries_recorded_counts_through_sim() {
	let dir = scratch("recorded");
	let file = "crates/swole/benches/recorded.rs::";
	{
		let mode = "sim";
		let metrics = dir.join(format!("{mode}.json"));
		let report = dir.join(format!("{mode}-report.json"));
		let out = target(
			"recorded",
			&[
				mode,
				"--out",
				metrics.to_str().unwrap(),
				"--report",
				report.to_str().unwrap(),
				"--all-details",
			],
		)
		.output()
		.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(out.status.success(), "{mode}: {err}");
		let table = String::from_utf8(out.stdout).unwrap();
		assert!(
			table.contains(&format!("| {file}steady | turns | 3 |\n")),
			"{mode}: {table}"
		);
		assert!(
			table.contains(&format!("| {file}steady | turns/item | 0.750 count/item |\n")),
			"{mode}: {table}"
		);
		let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
		let head = |name: &str| report["benchmarks"][format!("{file}{name}")]["head"].clone();
		assert_eq!(
			head("steady")["turns"],
			serde_json::json!({ "value": 3, "unit": "count" }),
			"{mode}"
		);
		assert_eq!(head("steady")["passes"]["value"], 2, "{mode}");
		for (name, value, unit) in [
			("delay", 17, "ns"),
			("payload", 48, "bytes"),
			("payload/item", 12, "bytes/item"),
		] {
			assert!(
				table.contains(&format!("| {file}steady | {name} | {value} {unit} |")),
				"{table}"
			);
			assert_eq!(
				head("steady")[name],
				serde_json::json!({ "value": value, "unit": unit })
			);
		}
		assert!(head("steady").get("delay/item").is_none());
		assert_eq!(
			head("threaded")["queue"],
			serde_json::json!({ "value": 7, "unit": "count", "lower": 7, "upper": 7 })
		);
		assert_eq!(
			head("steady")["zero"],
			serde_json::json!({ "value": 0, "unit": "count" }),
			"{mode}"
		);
		assert_eq!(head("steady")["turns/item"]["value"], 0.75, "{mode}");
		// Another thread ran, so the count is the median of several, each the same.
		assert_eq!(
			head("threaded")["worker_adds"],
			serde_json::json!({ "value": 5, "unit": "count", "lower": 5, "upper": 5 }),
			"{mode}"
		);
		assert!(head("steady").get("worker_adds").is_none(), "{mode}");
		let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
		let units = metrics["units"].as_object().unwrap();
		let turns = units.keys().find(|name| name.starts_with("turns (")).unwrap();
		assert_eq!(units[turns], "count");
		let values = &metrics["samples"][0]["metrics"];
		for (name, value, unit) in [("delay", 17, "ns"), ("payload", 48, "bytes")] {
			let series = turns.replacen("turns", name, 1);
			assert_eq!(units[&series], unit);
			assert_eq!(
				values[format!("{file}steady")][&series],
				serde_json::json!({ "value": value })
			);
		}
		let zero = units.keys().find(|name| name.starts_with("zero (")).unwrap();
		assert_eq!(
			values[format!("{file}steady")][zero],
			serde_json::json!({ "value": 0 }),
			"{mode}"
		);
		assert_eq!(
			values[format!("{file}steady")][turns],
			serde_json::json!({ "value": 3 }),
			"{mode}"
		);
		let adds = units.keys().find(|name| name.starts_with("worker_adds (")).unwrap();
		assert_eq!(
			values[format!("{file}threaded")][adds],
			serde_json::json!({ "value": 5, "lower_value": 5, "upper_value": 5 }),
			"{mode}"
		);
	}
}

#[test]
fn rejects_recorded_counter_overflow() {
	let dir = scratch("recorded-overflow");
	let list = dir.join("list");
	let name = "crates/swole/benches/recorded.rs::overflowing[enabled]";
	std::fs::write(&list, format!("{name}\n")).unwrap();
	for mode in ["sim", "bench"] {
		let metrics = dir.join(format!("{mode}.json"));
		let out = target(
			"recorded",
			&[
				mode,
				"--benchmarks",
				list.to_str().unwrap(),
				"--out",
				metrics.to_str().unwrap(),
			],
		)
		.env(COUNTER_OVERFLOW, "1")
		.output()
		.unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{mode} reported a wrapped count: {err}");
		assert!(
			err.contains(&format!("{name}: the swole::Counter audit_total overflowed")),
			"{mode}: {err}"
		);
		assert!(!metrics.exists(), "{mode} wrote a measurement after overflow");
	}
}

/// The fingerprint and host description a `sim` of the harness's fixture reports, built with
/// `RUSTFLAGS` and `--config`s as given. Its target and Cargo home are scratch directories so a
/// persistent test cache cannot retain a fixture linked against another mapped libc.
struct SimFingerprint {
	fingerprint: String,
	host: Vec<String>,
}

fn fingerprint_of(rustflags: Option<&str>, config: &[&str]) -> SimFingerprint {
	let target_dir = common::scratch("rustflags-target");
	let report = target_dir.join("report.json");
	let mut command = target("fixture", &["sim", "--report", report.to_str().unwrap()]);
	// No flags from this host's own environment or Cargo home, so only the ones given count: a
	// home of links to the real one's crates, without its configuration.
	let real = std::env::var_os("CARGO_HOME")
		.map(PathBuf::from)
		.unwrap_or_else(|| Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"));
	let home = common::scratch("rustflags-cargo-home");
	std::fs::create_dir_all(&home).unwrap();
	for entry in std::fs::read_dir(&real).into_iter().flatten().flatten() {
		let name = entry.file_name();
		if name != "config" && name != "config.toml" && !home.join(&name).exists() {
			std::os::unix::fs::symlink(entry.path(), home.join(&name)).unwrap();
		}
	}
	common::clean_cargo_env(&mut command);
	command.env("CARGO_TARGET_DIR", &*target_dir).env("CARGO_HOME", &*home);
	if let Some(rustflags) = rustflags {
		command.env("RUSTFLAGS", rustflags);
	}
	for config in config {
		command.args(["--config", config]);
	}
	let out = command.output().unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
	let fingerprint = String::from_utf8_lossy(&out.stdout)
		.lines()
		.find_map(|line| line.strip_prefix("fingerprint: "))
		.unwrap()
		.to_owned();
	assert_eq!(report["fingerprint"].as_str(), Some(fingerprint.as_str()), "{report}");
	let host = report["host"]
		.as_array()
		.unwrap()
		.iter()
		.map(|line| line.as_str().unwrap().to_owned())
		.collect();
	SimFingerprint { fingerprint, host }
}

#[test]
fn counts_the_rustflags_a_build_was_given_in_another_series() {
	let mut host_command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut host_command);
	let host = host_command.args(["fingerprint", "sim"]).output().unwrap();
	assert!(host.status.success(), "{}", String::from_utf8_lossy(&host.stderr));
	let host_fingerprint = String::from_utf8(host.stdout).unwrap().trim().to_owned();
	let mut host_description: Vec<String> = String::from_utf8(host.stderr)
		.unwrap()
		.lines()
		.map(str::to_owned)
		.collect();
	assert!(
		host_description.pop().is_some_and(|line| line.starts_with("note: ")),
		"fingerprint sim stderr has no trailing note: {host_description:?}"
	);
	let without_libc = |lines: &[String]| {
		lines
			.iter()
			.filter(|line| !line.starts_with("libc: "))
			.cloned()
			.collect::<Vec<_>>()
	};
	// A build with none has the host's inputs except that its mapped libc can legitimately be
	// different from swole's own probe libc.
	let none = fingerprint_of(None, &[]);
	assert!(
		none.host
			.iter()
			.all(|line| !line.starts_with("rustflags: ") && !line.starts_with("resolved: ")),
		"none host unexpectedly has rustflags:\n{}",
		none.host.join("\n")
	);
	assert_eq!(
		without_libc(&none.host),
		without_libc(&host_description),
		"none host differs"
	);
	let none_libc = none.host.iter().find(|line| line.starts_with("libc: ")).unwrap();
	let host_libc = host_description.iter().find(|line| line.starts_with("libc: ")).unwrap();
	if none_libc == host_libc {
		assert_eq!(none.fingerprint, host_fingerprint);
	}
	// Flags from the environment, and the same flags from Cargo's configuration, are one series
	// that is not the host's; other flags are another.
	let env = fingerprint_of(Some("--cfg=swole_a"), &[]);
	let config = fingerprint_of(None, &["build.rustflags=['--cfg=swole_a']"]);
	let other = fingerprint_of(None, &["build.rustflags=['--cfg=swole_b']"]);
	assert_ne!(env.fingerprint, none.fingerprint);
	assert_eq!(env.fingerprint, config.fingerprint);
	assert_ne!(other.fingerprint, env.fingerprint);
	assert!(
		env.host.iter().any(|line| line == "rustflags: \"--cfg=swole_a\""),
		"env host missing rustflags:\n{}",
		env.host.join("\n")
	);
}

#[test]
fn counts_each_harness_benchmark_alone_without_its_setup() {
	let dir = scratch("harness");
	let metrics = dir.join("metrics.json");
	let report = dir.join("report.json");
	let out = harness(&[
		"sim",
		"--out",
		metrics.to_str().unwrap(),
		"--report",
		report.to_str().unwrap(),
		"--all-details",
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// A benchmark that declares what each call processes reports its instructions per byte or item,
	// but no rate, since sim measures no native time; one that declares none, neither.
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 4);
	// A benchmark that times itself is labeled so, since its count spans what its clock leaves out.
	let entry = |name: &str| report["benchmarks"][format!("crates/swole/benches/fixture.rs::{name}")].clone();
	assert_eq!(entry("timed")["self_timed"], true, "{report:#}");
	assert!(entry("alone").get("self_timed").is_none(), "{report:#}");
	let stdout = String::from_utf8_lossy(&out.stdout);
	assert!(
		stdout.lines().any(|line| line.contains("fixture.rs::timed")
			&& line.contains("time themselves, so each count spans the whole call")),
		"{stdout}"
	);
	let head = |name: &str| report["benchmarks"][format!("crates/swole/benches/fixture.rs::{name}")]["head"].clone();
	for (name, per, amount) in [("sized[2000]", "byte", 2000.0), ("alone", "item", 1000.0)] {
		let head = head(name);
		let instructions = head["instructions"]["value"].as_f64().unwrap();
		let derived = &head[format!("instructions/{per}")];
		assert_eq!(derived["unit"], format!("instructions/{per}"), "{name}: {head}");
		let ratio = derived["value"].as_f64().unwrap() * amount / instructions;
		assert!((ratio - 1.0).abs() < 1e-3, "{name}: {head}");
		assert!(head.get("throughput").is_none(), "{name}: {head}");
		// So does every other count and the call's allocations, but not the most it held at once.
		assert_eq!(
			head[format!("estimated cycles/{per}")]["unit"],
			format!("cycles/{per}"),
			"{name}: {head}"
		);
		assert_eq!(
			head[format!("data reads/{per}")]["unit"],
			format!("events/{per}"),
			"{name}: {head}"
		);
		if head.get("alloc_count").is_some() {
			assert_eq!(
				head[format!("alloc_count/{per}")]["unit"],
				format!("allocations/{per}"),
				"{name}: {head}"
			);
			assert!(head.get(format!("peak_live_bytes/{per}")).is_none(), "{name}: {head}");
		}
	}
	let borrowed = head("borrowed");
	assert!(
		borrowed
			.as_object()
			.unwrap()
			.keys()
			.all(|key| !key.ends_with("/byte") && !key.ends_with("/item")),
		"{borrowed}"
	);
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains("| crates/swole/benches/fixture.rs::sized[2000] | instructions/byte | "),
		"{table}"
	);
	let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
	let metrics = metrics["samples"][0]["metrics"].as_object().unwrap();
	let file = "crates/swole/benches/fixture.rs::";
	let names: Vec<&str> = metrics.keys().map(|name| name.strip_prefix(file).unwrap()).collect();
	assert_eq!(
		names,
		[
			"alone",
			"borrowed",
			"dropped",
			"fields[64]",
			"generic[4000]",
			"handed",
			"inner::nested[a]",
			"inner::nested[bc]",
			"logged",
			"parsed",
			"prepared[1000]",
			"seeded[1]",
			"sized[1000]",
			"sized[2000]",
			"sized[4000]",
			"slept",
			"spawned[100000]",
			"spawned[10000]",
			"stepped",
			"timed",
			"unstable[1000]",
			"unstable[8000]",
			"word[word]"
		]
	);
	let count = |name: &str| {
		let measures = metrics[&format!("{file}{name}")].as_object().unwrap();
		let (_, instructions) = measures
			.iter()
			.find(|(measure, _)| measure.starts_with("instructions ("))
			.unwrap();
		instructions["value"].as_u64().unwrap()
	};
	let alone = count("alone");
	assert!(alone > 1000, "{alone}");
	let near = |name: &str, expected: u64| {
		let ratio = count(name) as f64 / expected as f64;
		assert!(
			(0.9..1.1).contains(&ratio),
			"{name}: {} against {expected}",
			count(name)
		);
	};
	// Every one spins a thousand times but the larger sized ones; a setup's or a step's million
	// spins and its input's free would count a thousand times as much, were they counted.
	near("sized[1000]", alone);
	near("sized[2000]", 2 * alone);
	near("sized[4000]", 4 * alone);
	near("unstable[1000]", alone);
	near("unstable[8000]", 8 * alone);
	near("borrowed", alone);
	near("dropped", alone);
	// An output that borrows drops uncounted too, and an inline step goes uncounted as a named one.
	near("parsed", alone);
	near("fields[64]", alone);
	near("logged", alone);
	near("seeded[1]", alone);
	near("generic[4000]", alone);
	near("word[word]", alone);
	near("stepped", alone);
	near("prepared[1000]", alone);
	near("timed", alone);
	near("inner::nested[a]", alone);
	near("inner::nested[bc]", alone);

	// A list counts only what it names, and fails, before counting any, on a name none has.
	std::fs::write(dir.join("list"), format!("{file}sized[2000]\n")).unwrap();
	let only = dir.join("only.json");
	let out = harness(&[
		"sim",
		"--benchmarks",
		dir.join("list").to_str().unwrap(),
		"--out",
		only.to_str().unwrap(),
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let only: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(only).unwrap()).unwrap();
	let only = only["samples"][0]["metrics"].as_object().unwrap();
	assert_eq!(only.keys().collect::<Vec<_>>(), [&format!("{file}sized[2000]")]);
	std::fs::write(dir.join("list"), format!("{file}sized[3000]\n")).unwrap();
	let out = harness(&["sim", "--benchmarks", dir.join("list").to_str().unwrap()]);
	assert!(!out.status.success());
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		err.contains(&format!("no benchmark is named {file}sized[3000]")),
		"{err}"
	);
	// Allowed, it counts the one there.
	std::fs::write(dir.join("list"), format!("{file}sized[2000]\n{file}sized[3000]\n")).unwrap();
	let some = dir.join("some.json");
	let out = harness(&[
		"sim",
		"--benchmarks",
		dir.join("list").to_str().unwrap(),
		"--allow-missing",
		"--out",
		some.to_str().unwrap(),
	]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let some: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(some).unwrap()).unwrap();
	let some = some["samples"][0]["metrics"].as_object().unwrap();
	assert_eq!(some.keys().collect::<Vec<_>>(), [&format!("{file}sized[2000]")]);
}

/// Each name of a standalone `sim`'s headline table whose instructions and estimated cycles are
/// sampled (`~`), which mark together.
fn sampled(stdout: &[u8]) -> Vec<String> {
	let results = results(stdout);
	let rows = results
		.strip_prefix("| benchmark | instructions | estimated cycles |\n|---|---:|---:|\n")
		.unwrap_or_else(|| panic!("{results}"));
	rows.lines()
		.take_while(|line| !line.is_empty())
		.filter_map(|row| {
			let cells: Vec<&str> = row.trim_matches('|').split(" | ").map(str::trim).collect();
			let [name, instructions, cycles] = cells[..] else {
				panic!("{row}");
			};
			let sampled = instructions.starts_with('~');
			assert_eq!(cycles.starts_with('~'), sampled, "{row}");
			for cell in [instructions, cycles] {
				let count = cell.trim_start_matches('~').split(' ').next().unwrap();
				assert!(count.parse::<u64>().is_ok(), "{row}");
				assert_eq!(cell.contains(" to "), sampled, "{row}");
			}
			sampled.then(|| name.to_owned())
		})
		.collect()
}

/// What a run prints on stdout after the fingerprint that leads it.
fn results(stdout: &[u8]) -> String {
	let stdout = String::from_utf8_lossy(stdout);
	let (fingerprint, results) = stdout.split_once("\n\n").unwrap_or_else(|| panic!("{stdout}"));
	assert!(fingerprint.starts_with("fingerprint: "), "{stdout}");
	results.to_owned()
}

#[test]
fn repeats_a_count_that_reads_randomness_and_the_clock() {
	let dir = scratch("noisy");
	let count = |out: &str| {
		let run = bench(&dir, "noisy=1000", "", &["--out", out]);
		assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
		std::fs::read(dir.join(out)).unwrap()
	};
	// Each run would otherwise draw one of a million counts.
	assert_eq!(count("one.json"), count("two.json"));
}

#[test]
fn fails_on_a_timer_armed_at_an_absolute_time() {
	let dir = scratch("abstimer");
	let out = bench(&dir, "abstimer=10", "", &[]);
	assert!(
		!out.status.success(),
		"a timer the kernel reads on the host's clock was counted"
	);
}

/// Each benchmark's instructions and estimated cycles in a `--report`.
fn counted(report: &Path) -> Vec<(String, f64, f64)> {
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(report).unwrap()).unwrap();
	let benchmarks = report["benchmarks"].as_object().unwrap();
	benchmarks
		.iter()
		.map(|(name, side)| {
			let head = &side["head"];
			let value = |measure: &str| {
				head[measure]["value"]
					.as_f64()
					.unwrap_or_else(|| panic!("{name}: {head}"))
			};
			(name.clone(), value("instructions"), value("estimated cycles"))
		})
		.collect()
}

/// The harness's `hardware` target spins as many times as its setup's clock and randomness
/// instructions say, and fails unless its own `SIGILL` handler gets the undefined instruction it
/// runs, so its counts repeat only when SwoleSim pins those instructions and delivers the process's own `SIGILL`,
/// whatever the jobs run beside them.
#[test]
fn repeats_counts_whose_setup_reads_the_cpus_clock_and_randomness() {
	let dir = scratch("hardware");
	let run = |jobs: &str| {
		let report = dir.join(format!("jobs-{jobs}.json"));
		let out = target(
			"hardware",
			&["sim", "--jobs", jobs, "--report", report.to_str().unwrap()],
		)
		.output()
		.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		counted(&report)
	};
	let first = run("1");
	assert_eq!(first.len(), 4, "{first:?}");
	assert_eq!(first, run("4"));
}

/// SwoleSim pins the clock and randomness instructions a measured call runs, so their counts
/// repeat. A scratch package of its own, which reads them in the call itself.
#[test]
fn repeats_a_cpu_clock_or_randomness_read_inside_a_measured_call() {
	use std::io::Write;

	let dir = scratch("hardware-measured");
	package(&dir, "measured", "x", &[]);
	let repo = dir.join("measured");
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("Cargo.toml"))
		.unwrap()
		.write_all(b"\n[workspace]\n")
		.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/x.rs"),
		r#"
#[swole::bench]
fn clock() -> u64 {
	let (lo, hi): (u32, u32);
	#[cfg(target_arch = "x86_64")]
	// SAFETY: rdtsc only writes edx:eax.
	unsafe { std::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
	#[cfg(target_arch = "aarch64")]
	{
		let ticks: u64;
		// SAFETY: the read only writes its register.
		unsafe { std::arch::asm!("mrs {t}, cntvct_el0", t = out(reg) ticks, options(nomem, nostack)) };
		(lo, hi) = (ticks as u32, (ticks >> 32) as u32);
	}
	// Spins as many times as the clock's low bits say, so a host value moves the count.
	(0..u64::from(lo) % 1000 + u64::from(hi) % 2).map(std::hint::black_box).sum()
}

#[swole::bench]
fn random() -> u64 {
	let value: u64;
	#[cfg(target_arch = "aarch64")]
	// SAFETY: RNDR writes its register and the flags alone; a failed read returns zero.
	unsafe { std::arch::asm!("mrs {v}, s3_3_c2_c4_0", v = out(reg) value, options(nomem, nostack)) };
	#[cfg(target_arch = "x86_64")]
	// SAFETY: rdrand writes its register and the flags alone; a failed read returns zero.
	unsafe { std::arch::asm!("rdrand {v}", v = out(reg) value, options(nomem, nostack)) };
	(0..value % 1000).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let report = dir.join("report.json");
	let run = || {
		let out = common::fixture()
			.args(["sim", "--jobs", "1", "--report", report.to_str().unwrap()])
			.current_dir(&repo)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		counted(&report)
	};
	let first = run();
	assert_eq!(first.len(), 2, "{first:?}");
	assert_eq!(first, run());
}

/// Runs git in `dir` under a fixed identity, returning its stdout.
fn git(dir: &Path, args: &[&str]) -> String {
	let out = Command::new("git")
		.args([
			"-c",
			"user.name=test",
			"-c",
			"user.email=test@localhost",
			"-c",
			"commit.gpgsign=false",
		])
		.args(args)
		.current_dir(dir)
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"git {args:?}: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	String::from_utf8(out.stdout).unwrap()
}

#[test]
fn compares_a_base_with_every_change_in_the_working_tree_from_one_directory() {
	let repo = scratch("compare");
	let cache = scratch("compare-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::write(repo.join("a.list"), "cwd=1000,a=1000,").unwrap();
	// Each side's list takes as many bytes, since the shell exports it past swole's padding: a
	// longer one moves the fixture's stack, and with it the cache lines its counts miss on.
	std::fs::write(repo.join("d.list"), "d=10000,").unwrap();
	std::fs::write(repo.join(".gitignore"), "Cargo.lock\n").unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Changed but unstaged, staged only, untracked, and deleted.
	std::fs::write(repo.join("a.list"), "cwd=1000,a=2000,").unwrap();
	std::fs::write(repo.join("c.list"), "c=3,").unwrap();
	git(&repo, &["add", "c.list"]);
	std::fs::write(repo.join("b.list"), "b=5,").unwrap();
	std::fs::remove_file(repo.join("d.list")).unwrap();
	let status = git(&repo, &["status", "--porcelain"]);
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "HEAD", "--program", &program("$(cat *.list)", "")])
		.arg("--report")
		.arg(cache.join("compare.json"))
		// Each side's build resolves its own ignored lockfile, never the side's before.
		.args(["--build", "! test -e Cargo.lock && touch Cargo.lock"])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let table = String::from_utf8(out.stdout).unwrap();
	let change = |name: &str| {
		let row = table
			.lines()
			.find(|row| row.starts_with(&format!("| {name} |")))
			.unwrap_or_else(|| panic!("no {name} in {table}"));
		// The change, before any likely cause.
		row.split('|').nth(4).unwrap().trim().to_owned()
	};
	// Both sides count from one working directory, whose path is in the count, so it counts the
	// same, exactly.
	assert_eq!(change("cwd"), "+0.00%");
	let a = change("a");
	assert!(a.starts_with('+') && !a.contains("spread"), "{table}");
	assert_eq!(change("b"), "added");
	assert_eq!(change("c"), "added");
	assert_eq!(change("d"), "removed");
	let report: serde_json::Value =
		serde_json::from_slice(&std::fs::read(cache.join("compare.json")).unwrap()).unwrap();
	for name in ["b", "c", "d"] {
		let row = &report["benchmarks"][name];
		assert!(row.is_object());
		for field in ["change", "cause", "moved_functions", "moved_sites", "first_run"] {
			assert!(row.get(field).is_none(), "{row}");
		}
	}
	// The caller's index, working tree, and stash are as they were.
	assert_eq!(git(&repo, &["status", "--porcelain"]), status);
	assert_eq!(git(&repo, &["stash", "list"]), "");
}

/// Writes a workspace package `name` under `repo` with one harness benchmark target, `bench`,
/// which needs the package's features `needs`.
fn package(repo: &Path, name: &str, bench: &str, needs: &[&str]) {
	member(&repo.join(name), name, bench, needs);
}

/// Keep the directory (part of the benchmark identity) independent of the package name.
fn member(dir: &Path, name: &str, bench: &str, needs: &[&str]) {
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	let features: String = needs.iter().map(|f| format!("{f} = []\n")).collect();
	std::fs::write(
		dir.join("Cargo.toml"),
		format!(
			"[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[features]\n{features}\n\
			 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n\
			 [[bench]]\nname = \"{bench}\"\nharness = false\nrequired-features = {needs:?}\n"
		),
	)
	.unwrap();
	std::fs::create_dir_all(dir.join("src")).unwrap();
	std::fs::write(dir.join("src/lib.rs"), "").unwrap();
	std::fs::write(
		dir.join("benches").join(format!("{bench}.rs")),
		"#[swole::bench]\nfn spin() -> u64 {\n\t(0..1000u64).map(std::hint::black_box).sum()\n}\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
}

/// A workspace with same-named targets makes selecting only the benchmark name
/// insufficient. The two compile errors require both package and target pruning.
#[test]
fn filters_cargo_targets_per_checkout() {
	let dir = scratch("filter-targets");
	let repo = dir.join("repo");
	std::fs::create_dir(&repo).unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "filter-a", "x", &[]);
	member(&repo.join("b"), "filter-b", "x", &[]);
	let a = "a/benches/x.rs::spin";
	let b = "b/benches/x.rs::spin";
	let bad = "compile_error!(\"built an unrelated benchmark\");\n";
	std::fs::write(repo.join("a/benches/other.rs"), bad).unwrap();
	std::fs::write(repo.join("b/benches/x.rs"), bad).unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	let run = |args: &[&str]| {
		let mut command = common::fixture();
		command
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.env_remove("GITHUB_STEP_SUMMARY")
			.stdin(std::fs::File::open(dir.join("names")).unwrap());
		common::non_timing(command)
	};
	let ok = |args: &[&str]| {
		let out = run(args);
		assert!(
			out.status.success(),
			"{args:?}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
		String::from_utf8(out.stdout).unwrap()
	};
	std::fs::write(dir.join("names"), format!("\n{a}\n{a}\n")).unwrap();
	assert_eq!(ok(&["list", "--benchmarks", "-"]), format!("{a}\n"));
	assert!(ok(&["sim", "--filter", a]).contains(a));
	// The same source now has a different Cargo target name. Each side must
	// infer its own --bench, and stdin must be read only once.
	let manifest = repo.join("a/Cargo.toml");
	let contents = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(
		&manifest,
		contents.replace("name = \"x\"", "name = \"renamed\"\npath = \"benches/x.rs\""),
	)
	.unwrap();
	assert!(ok(&["sim", "HEAD", "--benchmarks", "-"]).contains(a));
	std::fs::copy(repo.join("a/benches/x.rs"), repo.join("b/benches/x.rs")).unwrap();
	assert_eq!(ok(&["list", "--filter=benches/x.rs::"]), format!("{a}\n{b}\n"));
	let table = ok(&["bench", "--filter", a, "--filter=b/benches/x.rs::"]);
	assert!(table.contains(a) && table.contains(b), "{table}");
	// Explicit target selection wins. A partial file match in an exact list
	// must never turn into a successful substring match.
	let out = run(&["list", "--filter", a, "--", "--bench=x"]);
	assert!(!out.status.success());
	assert!(String::from_utf8_lossy(&out.stderr).contains("no benchmark matches --filter"));
	std::fs::remove_file(repo.join("a/benches/other.rs")).unwrap();
	std::fs::write(dir.join("names"), "benches/x.rs::spin\n").unwrap();
	let out = run(&["list", "--benchmarks", "-"]);
	assert!(!out.status.success());
	assert!(String::from_utf8_lossy(&out.stderr).contains("no benchmark is named benches/x.rs::spin"));
	let out = run(&["list", "--filter=spin", "--filter", "absent"]);
	assert!(!out.status.success() && out.stdout.is_empty());
	assert!(String::from_utf8_lossy(&out.stderr).contains("no benchmark matches --filter absent"));
	// The same suffix can have a disabled target too. --bench would force
	// Cargo to reject that target instead of discovering only the enabled one.
	member(&repo.join("b"), "filter-b", "x", &["opt-in"]);
	assert_eq!(ok(&["list", "--filter=benches/x.rs::"]), format!("{a}\n"));
	assert_eq!(
		ok(&["list", "--filter=benches/x.rs::", "--", "--features=filter-b/opt-in"]),
		format!("{a}\n{b}\n")
	);
	// A suffix also matches a module of an otherwise unrelated target.
	member(&repo.join("b"), "filter-b", "all", &[]);
	std::fs::remove_file(repo.join("b/benches/x.rs")).unwrap();
	std::fs::create_dir(repo.join("b/benches/all")).unwrap();
	std::fs::remove_file(repo.join("b/benches/all.rs")).unwrap();
	std::fs::write(
		repo.join("b/benches/all/main.rs"),
		"mod x; fn main() { swole::main(); }",
	)
	.unwrap();
	std::fs::write(repo.join("b/benches/all/x.rs"), "#[swole::bench] fn other() {}").unwrap();
	assert_eq!(
		ok(&["list", "--filter=x.rs::"]),
		format!("{a}\nb/benches/all/x.rs::x::other\n")
	);
}

#[test]
fn filters_preserve_features_unified_by_other_default_members() {
	let dir = scratch("filter-features");
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		dir.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		dir.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"b\", \"shared\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&dir.join("a"), "features-a", "x", &[]);
	member(&dir.join("b"), "features-b", "y", &[]);
	std::fs::create_dir_all(dir.join("shared/src")).unwrap();
	std::fs::write(
		dir.join("shared/Cargo.toml"),
		"[package]\nname = \"shared\"\nedition = \"2024\"\n[features]\nextra = []\n",
	)
	.unwrap();
	std::fs::write(
		dir.join("shared/src/lib.rs"),
		"pub const WORK: u64 = if cfg!(feature = \"extra\") { 2000 } else { 1000 };",
	)
	.unwrap();
	for (package, features) in [("a", vec![]), ("b", vec!["extra"])] {
		let manifest = dir.join(package).join("Cargo.toml");
		let mut text = std::fs::read_to_string(&manifest).unwrap();
		text.push_str(&format!(
			"\n[dev-dependencies.shared]\npath = \"../shared\"\nfeatures = {features:?}\n"
		));
		std::fs::write(manifest, text).unwrap();
	}
	let source = dir.join("a/benches/x.rs");
	let code = std::fs::read_to_string(&source).unwrap();
	std::fs::write(&source, code.replace("1000u64", "shared::WORK")).unwrap();
	let measure = |cargo: &[&str]| {
		let out = common::fixture()
			.args(["sim", "--filter", "a/benches/x.rs::", "--report", "report.json", "--"])
			.args(cargo)
			.current_dir(&dir)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let path = dir.join("report.json");
		exact(&std::fs::read_to_string(&path).unwrap());
		counted(&path)
	};
	let full = measure(&["--workspace"]);
	assert_ne!(
		full,
		measure(&["-p", "features-a"]),
		"narrowing by package must change the measured work"
	);
	assert_eq!(full, measure(&[]));

	// A variable read only by a different bench still enters each series.
	// A bisect's exact list must keep the same series as the unfiltered gate.
	let other = dir.join("b/benches/y.rs");
	std::fs::write(
		&other,
		format!("const _: Option<&str> = option_env!(\"OTHER_BENCH_INPUT\");\n{code}"),
	)
	.unwrap();
	let name = "a/benches/x.rs::spin";
	std::fs::write(dir.join("selected"), name).unwrap();
	let series = |args: &[&str]| {
		let out = common::fixture()
			.args(["sim", "--out", "metrics.json", "--report", "report.json"])
			.args(args)
			.current_dir(&dir)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let read =
			|file: &str| serde_json::from_slice::<serde_json::Value>(&std::fs::read(dir.join(file)).unwrap()).unwrap();
		assert!(
			read("report.json")["benchmarks"][name]["build_variables"]
				.as_array()
				.unwrap()
				.iter()
				.any(|v| v == "OTHER_BENCH_INPUT")
		);
		read("metrics.json")["samples"][0]["metrics"][name].clone()
	};
	let gate = series(&[]);
	assert!(gate.is_object());
	assert_eq!(gate, series(&["--benchmarks", "selected", "--allow-missing"]));
}

#[test]
fn sim_rejects_counts_for_another_benchmark() {
	use std::io::Write;

	let dir = scratch("sim-mismatched-names");
	member(&dir.join("fixture"), "sim-mismatched-names", "x", &[]);
	let repo = dir.join("fixture");
	// Cargo's default target/tmp places this scratch package inside swole's workspace.
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("Cargo.toml"))
		.unwrap()
		.write_all(b"\n[workspace]\n")
		.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::create_dir_all(repo.join("benches/support")).unwrap();
	std::fs::write(
		repo.join("benches/support/callgrind.rs"),
		include_str!("common/callgrind.rs"),
	)
	.unwrap();
	let source = repo.join("benches/x.rs");
	std::fs::write(
		&source,
		r#"
#[path = "support/callgrind.rs"]
mod callgrind;

#[swole::bench]
fn spin() -> u64 {
	(0..std::hint::black_box(42u64)).sum()
}

fn main() {
	if let Ok(listed) = std::env::var("SWOLE_TEST_LIST_OTHER") {
		// Impersonates the harness with a Callgrind window under `spin`'s name.
		if std::env::var_os("SWOLE_LIST").is_some() {
			println!("swole protocol {}\nswole ran {listed}", std::env::var("SWOLE_PROTOCOL").unwrap());
		} else {
			use callgrind::*;
			request(ZERO_STATS, 0);
			request(START_INSTRUMENTATION, 0);
			// Crosses a basic block once Callgrind instruments.
			for i in 0..std::hint::black_box(100) {
				std::hint::black_box(i);
			}
			request(STOP_INSTRUMENTATION, 0);
			request(DUMP_STATS_AT, c"benches/x.rs::spin".as_ptr() as u64);
		}
		return;
	}
	swole::main();
	println!("swole recorded sum count 1 turns unmeasured");
}
"#,
	)
	.unwrap();
	for (listed, reason) in [
		(
			Some("other"),
			"SwoleSim should measure other alone, but measured [benches/x.rs::spin]",
		),
		(Some("benches/x.rs::spin"), "harness did not request SWOLE_BENCH_FN"),
		(None, "recorded counts for unmeasured"),
	] {
		let mut command = common::fixture();
		if let Some(listed) = listed {
			command.env("SWOLE_TEST_LIST_OTHER", listed);
		} else {
			command.env_remove("SWOLE_TEST_LIST_OTHER");
		}
		let out = command.arg("sim").current_dir(&repo).output().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(reason), "{err}");
	}
}

/// The library of a package whose benchmark calls `encode` and `decode`, the second spending
/// `rounds` on each call, neither inlined.
fn codec(rounds: u64) -> String {
	format!(
		"pub const ROUNDS: u64 = {rounds};\n\n\
		 #[inline(never)]\npub fn encode(n: u64) -> u64 {{\n\t(0..n).fold(0, |a, b| std::hint::black_box(a ^ b))\n}}\n\n\
		 #[inline(never)]\npub fn decode(n: u64) -> u64 {{\n\t(0..n * ROUNDS).fold(0, |a, b| std::hint::black_box(a + b))\n}}\n\n\
		 #[inline(never)]\npub fn keep(n: u64) -> Vec<Box<u64>> {{\n\t(0..n * ROUNDS).map(Box::new).collect()\n}}\n"
	)
}

#[test]
fn names_the_function_whose_work_changed_beside_each_changed_benchmark() {
	let repo = scratch("compare-functions");
	let cache = scratch("compare-functions-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "functions", "x", &[]);
	let manifest = repo.join("a/Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, text + "\n[lib]\nname = \"a\"\n").unwrap();
	std::fs::write(repo.join("a/src/lib.rs"), codec(1)).unwrap();
	std::fs::write(
		repo.join("a/benches/x.rs"),
		r#"
use std::hint::black_box;
static ROUNDS: swole::Counter = swole::Counter::new("rounds");
static CALLS: swole::Counter = swole::Counter::new("calls");

#[swole::bench]
fn codec() -> u64 {
	ROUNDS.add(a::ROUNDS);
	a::encode(black_box(1000)) + a::decode(black_box(1000))
}

#[swole::bench]
fn steady() -> u64 { a::encode(black_box(1000)) }

// The base rereads one word. The head scans a buffer larger than the simulated L1.
#[inline(never)]
fn work(threaded: bool) -> Vec<Box<u64>> {
	if threaded {
		std::thread::spawn(|| ()).join().unwrap();
	}
	ROUNDS.add(a::ROUNDS);
	CALLS.add(1);
	static DATA: [u64; 16384] = [42; 16384];
	let data = black_box(&DATA);
	let mask = black_box(if a::ROUNDS == 1 { 0 } else { data.len() - 1 });
	for i in 0..data.len() * a::ROUNDS as usize {
		black_box(data[i & mask]);
	}
	a::keep(black_box(2))
}

#[swole::bench]
fn kept() -> Vec<Box<u64>> { work(false) }

#[swole::bench]
fn sampled() -> Vec<Box<u64>> { work(true) }

#[swole::bench]
fn mixed() -> Vec<Box<u64>> { work(a::ROUNDS > 1) }

#[swole::bench(bytes = if a::ROUNDS == 1 { 64 } else { 256 })]
fn resized() -> Vec<Box<u64>> { work(false) }

#[swole::bench]
fn scoped() -> Vec<Box<u64>> { work(false) }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// Change the work in a file of the same size, edited as soon as it was committed.
	std::fs::write(repo.join("a/src/lib.rs"), codec(3)).unwrap();
	let path = repo.join("a/benches/x.rs");
	let head = std::fs::read_to_string(&path).unwrap().replace(
		"#[swole::bench]\nfn scoped() -> Vec<Box<u64>> { work(false) }",
		"#[swole::bench(self_timed)]\nfn scoped(runs: swole::Iterations) -> std::time::Duration {
			for _ in runs { black_box(work(false)); }
			std::time::Duration::from_nanos(1)
		}",
	);
	std::fs::write(path, head).unwrap();
	let report = repo.join("report.json");
	let out = common::fixture()
		.args(["sim", "HEAD", "--report", report.to_str().unwrap()])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let stdout = String::from_utf8(out.stdout).unwrap();
	let (_, shifted) = stdout
		.split_once("Functions behind each change")
		.unwrap_or_else(|| panic!("{stdout}"));
	let rows = |measure: &str| -> Vec<&str> {
		shifted
			.lines()
			.filter(|row| row.starts_with("| a/benches/x.rs::codec |") && row.contains(&format!("| {measure} |")))
			.collect()
	};
	// Only `decode` ran more instructions, and the unchanged benchmark has none to attribute. A
	// cache measure may name more: moving `decode`'s code can move where `encode`'s lands.
	for measure in ["instructions", "estimated cycles", "data reads"] {
		let rows = rows(measure);
		assert!(
			rows.first().is_some_and(|row| row.contains("`a::decode`")),
			"{measure}: {shifted}"
		);
	}
	assert_eq!(rows("instructions").len(), 1, "{shifted}");
	// What the benchmark recorded compares as any other measure does.
	assert!(
		stdout.contains("| a/benches/x.rs::codec | rounds | 1 | 3 | +200.00% |\n"),
		"{stdout}"
	);
	assert!(
		!shifted.contains("| a/benches/x.rs::steady | instructions |"),
		"{shifted}"
	);
	// `keep` allocates four boxes more, beside the one `Vec` it collects them into, all through
	// Rust's allocation shim, and the sites name it.
	let (_, sites) = stdout
		.split_once("Sites behind each allocation change")
		.unwrap_or_else(|| panic!("{stdout}"));
	let rows: Vec<&str> = sites
		.lines()
		.filter(|row| row.starts_with("| a/") && !row.contains(" (first run)"))
		.collect();
	assert_eq!(rows.len(), 1, "{sites}");
	assert!(
		rows[0].starts_with("| a/benches/x.rs::kept | `a::keep` → `") && rows[0].ends_with("| 3 | 7 | +4 (+133.33%) |"),
		"{sites}"
	);

	let compared: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
	assert_eq!(compared["schema_version"], 4);
	let row = |name: &str| &compared["benchmarks"][format!("a/benches/x.rs::{name}")];
	for (name, reason) in [("resized", "throughput_changed"), ("scoped", "scope_changed")] {
		let entry = row(name);
		let label = format!("a/benches/x.rs::{name}");
		assert!(!shifted.contains(&label), "{shifted}");
		let mut rows = stdout.lines().filter(|line| line.starts_with(&format!("| {label} |")));
		assert!(
			rows.next()
				.unwrap()
				.contains(&format!(", {}", reason.replace('_', " ")))
		);
		assert!(rows.any(|line| line.contains("| instructions |") && line.ends_with("| unresolved |")));
		assert!(entry["alloc_sites"]["head"].is_array());
		for field in ["cause", "moved_functions", "moved_sites", "self_timed"] {
			assert!(entry.get(field).is_none(), "{name} {field}");
		}
		for measure in [
			"instructions",
			"estimated cycles",
			"rounds",
			"alloc_count",
			"alloc_churn",
		] {
			assert_eq!(entry["change"][measure]["verdict"], "unresolved", "{name} {measure}");
			assert_eq!(entry["change"][measure]["reason"], reason);
		}
	}
	assert!(stdout.contains("scoped (head is self-timed)"));
	assert!(!stdout.contains("each count spans the whole call"));
	assert_eq!(
		row("scoped")["scope_changed"],
		serde_json::json!({"base_self_timed":false,"head_self_timed":true})
	);
	assert!(row("resized").get("scope_changed").is_none());
	assert_eq!(row("resized")["change"]["rounds/byte"]["ratio"], 0.75);
	assert!(row("resized")["change"]["instructions/byte"].get("verdict").is_none());
	assert!(
		stdout
			.lines()
			.any(|line| line.contains("::resized | instructions/byte |") && line.ends_with("% |"))
	);
	let codec = row("codec");
	let decode = &codec["moved_functions"][0];
	assert_eq!(decode["measure"], "instructions");
	assert_eq!(decode["name"], "a::decode");
	assert_eq!(decode["object"], "x");
	assert_eq!(decode["delta"], codec["change"]["instructions"]["delta"]);
	assert_eq!(
		decode["delta"].as_i64().unwrap(),
		decode["head"].as_i64().unwrap() - decode["base"].as_i64().unwrap()
	);
	assert_eq!(
		codec["change"]["rounds"],
		serde_json::json!({"delta": 2, "ratio": 3.0, "unit": "count"})
	);
	assert!(codec.get("functions").is_none() && codec.get("findings").is_none());
	for name in ["kept", "sampled", "mixed"] {
		let row = row(name);
		let sampled = name != "kept";
		assert_eq!(row["threaded"], sampled);
		assert_eq!(row.get("first_run").and_then(|v| v.as_bool()), sampled.then_some(true));
		assert_eq!(row["change"]["rounds"]["delta"], 2);
		assert_eq!(row["change"]["rounds"]["ratio"], 3.0);
		for (measure, verdict) in [("rounds", "beyond_spread"), ("calls", "within_spread")] {
			let change = &row["change"][measure];
			assert_eq!(change.get("sampled").and_then(|v| v.as_bool()), sampled.then_some(true));
			assert_eq!(
				change.get("verdict").and_then(|v| v.as_str()),
				sampled.then_some(verdict)
			);
		}
		if sampled {
			let churn = &row["change"]["alloc_churn"];
			assert_eq!(churn["verdict"], "unresolved");
			assert_eq!(churn["reason"], "no_spread");
		}
		assert_eq!(row["cause"]["kind"], "memory-bound", "{}", row["cause"]);
		let summary = row["cause"]["summary"].as_str().unwrap();
		assert!(
			stdout
				.lines()
				.any(|line| line.starts_with(&format!("| a/benches/x.rs::{name} |")) && line.contains(summary))
		);
		let function = &row["moved_functions"][0];
		assert_eq!(function["measure"], "instructions");
		assert_eq!(function["name"], "x::work");
		let site = row["moved_sites"]
			.as_array()
			.unwrap()
			.iter()
			.find(|site| site["function"] == "a::keep")
			.unwrap();
		assert_eq!(site["base"], 3);
		assert_eq!(site["head"], 7);
		assert_eq!(site["delta"], 4);
		let label = if sampled { " (first run)" } else { "" };
		assert!(sites.contains(&format!(
			"| a/benches/x.rs::{name}{label} | `a::keep` → `{}` | 3 | 7 | +4",
			site["calling"].as_str().unwrap()
		)));
	}

	// Alone, the working tree's run names each benchmark's hottest functions and their callers,
	// from the records the comparison kept.
	let out = common::fixture()
		.args(["sim", "--report", report.to_str().unwrap()])
		.current_dir(&repo)
		.env("XDG_CACHE_HOME", &cache)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let stdout = String::from_utf8(out.stdout).unwrap();
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 4);
	for row in report["benchmarks"].as_object().unwrap().values() {
		assert!(row["functions"].is_array() && row["findings"].is_array());
		for field in ["change", "cause", "moved_functions", "moved_sites", "first_run"] {
			assert!(row.get(field).is_none(), "{field} in {row}");
		}
	}
	let hot = report["benchmarks"]["a/benches/x.rs::codec"]["functions"]
		.as_array()
		.unwrap_or_else(|| panic!("{report}"))
		.clone();
	// `decode` does three times `encode`'s work, each called once by the benchmark, and the shares,
	// hottest first, are of the benchmark's estimated cycles.
	let named: Vec<&str> = hot.iter().map(|hot| hot["function"].as_str().unwrap()).collect();
	assert_eq!(named[..2], ["a::decode", "a::encode"], "{hot:#?}");
	let decode = &hot[0];
	assert_eq!(decode["object"], "x", "{decode}");
	let caller = &decode["callers"][0];
	assert_eq!(
		(&caller["function"], &caller["calls"]),
		(&"x::codec".into(), &1.into()),
		"{decode}"
	);
	assert!(
		caller["inclusive"]["estimated cycles"].as_u64() >= decode["self"]["estimated cycles"].as_u64(),
		"{decode}"
	);
	let shares: Vec<f64> = hot.iter().map(|hot| hot["share"].as_f64().unwrap()).collect();
	assert!(
		shares.is_sorted_by(|a, b| a >= b) && shares.iter().sum::<f64>() <= 1.0,
		"{shares:?}"
	);
	assert!(shares[0] > 0.5, "{shares:?}");
	assert!(
		stdout
			.lines()
			.any(|row| row.starts_with("| a/benches/x.rs::codec | a::decode | x | ")
				&& row.ends_with("| x::codec (1 call) |")),
		"{stdout}"
	);
}

/// Checkouts of one package, whose artifacts Cargo names alike in the shared fixture target, each
/// run their own sources, even written before the other's build, and another test's are refused.
#[test]
fn a_shared_fixture_target_runs_each_checkouts_own_sources() {
	let dir = scratch("shared-target");
	let checkouts = ["one", "two"].map(|tag| {
		let repo = dir.join(tag);
		std::fs::create_dir(&repo).unwrap();
		checkout(&repo, dir.name());
		let bench = std::fs::read_to_string(repo.join("a/benches/x.rs")).unwrap();
		std::fs::write(repo.join("a/benches/x.rs"), bench.replace("spin", tag)).unwrap();
		(repo, format!("a/benches/x.rs::{tag}"))
	});
	let list = |repo: &Path, test: Option<&str>| {
		let mut command = common::fixture();
		if let Some(test) = test {
			command.env("FIXTURE_TEST", test);
		}
		command.arg("list").current_dir(repo).output().unwrap()
	};
	for _ in 0..2 {
		for (repo, name) in &checkouts {
			let out = list(repo, None);
			let err = String::from_utf8_lossy(&out.stderr);
			assert!(out.status.success(), "{err}");
			assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), name, "{err}");
		}
	}
	let out = list(&checkouts[0].0, Some("another_test"));
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("name each test's packages apart"),
		"{err}"
	);
}

#[test]
fn compares_a_selection_only_one_side_has() {
	let repo = scratch("compare-select");
	let cache = scratch("compare-select-cache");
	git(&repo, &["init", "--quiet"]);
	// The runner's own lockfile, so the workspace resolves the harness's dependencies as the
	// runner's build already has, offline.
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "compare-select-a", "x", &[]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// The head adds a package whose benchmark target needs a feature.
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("b"), "compare-select-b", "y", &["f"]);
	// Compare from `dir` with the `cargo` args.
	let sim = |dir: &Path, args: &[&str]| {
		common::fixture()
			.arg("sim")
			.args(args)
			.current_dir(dir)
			.env("XDG_CACHE_HOME", &cache)
			.output()
			.unwrap()
	};
	let run = |dir: &Path, cargo: &[&str]| sim(dir, &[&["HEAD", "--"], cargo].concat());
	let compare = |cargo: &[&str]| run(&repo, cargo);
	// Selectors before `--`, around the base, beside one after it. The base's side reads the
	// manifest of its own worktree, or it would have package b too.
	let manifest = repo.join("Cargo.toml");
	let manifest = format!("--manifest-path={}", manifest.to_str().unwrap());
	let out = sim(
		&repo,
		&[
			"-p",
			"compare-select-a",
			"--package=compare-select-b",
			&manifest,
			"HEAD",
			"--bench",
			"x",
			"--bench=y",
			"--",
			"-F",
			"compare-select-b/f",
		],
	);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no -p compare-select-b"), "{err}");
	assert!(err.contains("HEAD has no --bench y"), "{err}");
	assert!(err.contains("feature compare-select-b/f"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = |table: &str, name: &str| {
		table
			.lines()
			.find(|row| row.starts_with(&format!("| {name}/benches/")))
			.unwrap_or_else(|| panic!("no {name} in {table}"))
			.to_owned()
	};
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// The head's package alone: the base selects nothing, rather than every benchmark.
	let out = compare(&["-p", "compare-select-b", "--features", "compare-select-b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has nothing the cargo args select"), "{err}");
	let table = results(&out.stdout);
	assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// So does a manifest only the head has.
	let out = compare(&["--manifest-path", "b/Cargo.toml", "--features", "f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no --manifest-path b/Cargo.toml"), "{err}");
	let table = results(&out.stdout);
	assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// So does the directory of a package only the head has, even once a run left the head's
	// build output in it.
	for _ in 0..2 {
		let out = run(&repo.join("b"), &["--features", "f"]);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(out.status.success(), "{err}");
		let table = results(&out.stdout);
		assert_eq!(table.lines().take_while(|line| !line.is_empty()).count(), 3, "{table}");
		assert!(row(&table, "b").ends_with("| added |"), "{table}");
	}

	// Without `-p`, the base leaves out the feature of a package it lacks.
	let out = compare(&["--workspace", "--features", "compare-select-b/f"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("HEAD has no feature compare-select-b/f"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// Beside `--benches`, a target the base lacks leaves it every other target.
	let out = compare(&[
		"-p",
		"compare-select-a",
		"-p",
		"compare-select-b",
		"--bench",
		"y",
		"--benches",
		"-F",
		"compare-select-b/f",
	]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	assert!(!row(&table, "a").contains(" - "), "{table}");
	assert!(row(&table, "b").ends_with("| added |"), "{table}");

	// A selector neither side has still fails.
	let out = compare(&["-p", "compare-select-a", "-p", "c"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(err.contains("neither HEAD nor the working tree has -p c"), "{err}");
	// Even beside a manifest only one side has.
	let out = compare(&["--manifest-path", "b/Cargo.toml", "-p", "compare-select-b", "-p", "c"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(err.contains("neither HEAD nor the working tree has -p c"), "{err}");
}

/// A target that lists no benchmark, its `#[bench]`es all compiled out or of empty args, or a plain `main` as
/// Criterion's before a rewrite, adds none and is named, on either side of a compare; a run
/// left with no benchmark still fails.
#[test]
fn counts_a_target_that_lists_no_benchmark_as_none() {
	let repo = scratch("empty-targets");
	let cache = scratch("empty-targets-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "empty-targets", "x", &[]);
	let real = std::fs::read_to_string(repo.join("a/benches/x.rs")).unwrap();
	let manifest = repo.join("a/Cargo.toml");
	let mut toml = std::fs::read_to_string(&manifest).unwrap();
	toml.push_str("\n[[bench]]\nname = \"none\"\nharness = false\n");
	std::fs::write(&manifest, toml).unwrap();
	std::fs::write(
		repo.join("a/benches/none.rs"),
		"#[cfg(any())]\n#[swole::bench]\nfn gone() {}\n\n#[swole::bench(args = Vec::<u32>::new())]\nfn absent(_: u32) {}\n\nfn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	// The base's `x` is a plain `main`, as a Criterion target's that prints nothing swole reads.
	std::fs::write(repo.join("a/benches/x.rs"), "fn main() {}\n").unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	std::fs::write(repo.join("a/benches/x.rs"), real).unwrap();
	let run = |args: &[&str]| {
		common::fixture()
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap()
	};
	let named = |err: &str, target: &str| err.contains(&format!("benchmark target {target} lists no benchmark"));

	let out = run(&["sim"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(named(&err, "none"), "{err}");
	assert!(String::from_utf8_lossy(&out.stdout).contains("| a/benches/x.rs::spin |"));

	// Both of the base's targets list none, so its benchmark is the head's alone.
	let out = run(&["sim", "HEAD"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(named(&err, "x") && named(&err, "none"), "{err}");
	let table = String::from_utf8(out.stdout).unwrap();
	let row = table.lines().find(|row| row.starts_with("| a/benches/x.rs::spin |"));
	assert!(row.is_some_and(|row| row.ends_with("| added |")), "{table}");

	// A run of only targets that list none, alone or compared, measured nothing.
	for args in [
		&["sim", "--", "--bench", "none"][..],
		&["sim", "HEAD", "--", "--bench", "none"],
	] {
		let out = run(args);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{args:?}");
		assert!(err.contains("no benchmark ran"), "{args:?}: {err}");
	}

	// A missing [[bench]] silently hands the target to libtest. Even alongside
	// a working harness target this must fail and identify the owning manifest.
	std::fs::copy(repo.join("a/benches/x.rs"), repo.join("a/benches/forgot.rs")).unwrap();
	let out = run(&["list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success() && out.stdout.is_empty(), "{err}");
	assert!(
		err.contains("benchmark target forgot in empty-targets has harness = true"),
		"{err}"
	);
	assert!(err.contains("harness = false") && err.contains("a/Cargo.toml"), "{err}");
	// A crate without a swole dependency can still bring its own benchmark targets.
	std::fs::remove_file(repo.join("a/benches/forgot.rs")).unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\", \"other\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	std::fs::create_dir_all(repo.join("other/benches")).unwrap();
	std::fs::create_dir_all(repo.join("other/src")).unwrap();
	std::fs::write(repo.join("other/src/lib.rs"), "").unwrap();
	std::fs::write(
		repo.join("other/Cargo.toml"),
		"[package]\nname = \"other\"\nedition = \"2024\"\n",
	)
	.unwrap();
	std::fs::write(repo.join("other/benches/external.rs"), "fn main() {}").unwrap();
	let out = run(&["list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success() && named(&err, "external"), "{err}");

	// With only such targets, a run says which they are and how to write one with swole, even when a
	// filter would match none. The base lacks the package, so a compare has the working tree's alone.
	for args in [
		&["list", "-p", "other"][..],
		&["list", "-p", "other", "--filter=external"],
		&["sim", "-p", "other"],
		&["sim", "-p", "other", "--filter=external"],
		&["sim", "HEAD", "-p", "other"],
		&["bench", "-p", "other"],
		&["bench", "HEAD", "-p", "other", "--filter=external"],
		&["inspect", "external", "-p", "other"],
	] {
		let out = run(args);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && out.stdout.is_empty(), "{args:?}: {err}");
		let last = err.lines().last().unwrap();
		assert!(
			last.contains("no benchmark")
				&& last.contains("skipped benchmark target external,")
				&& last.contains("harness = false")
				&& last.contains("swole::main()"),
			"{args:?}: {err}"
		);
	}

	// A benchmark's name where <base> goes.
	for args in [&["sim", "spin"][..], &["bench", "spin"], &["inspect", "spin", "spin"]] {
		let out = run(args);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{args:?}: {err}");
		assert!(
			err.contains("spin was read as <base>, which must be a git commit")
				&& err.contains("--filter <pattern> (or --benchmarks <file|->)"),
			"{args:?}: {err}"
		);
	}
}

#[test]
fn refuses_only_a_runner_for_the_target_it_builds() {
	let repo = scratch("target-runners");
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "target-runners", "x", &[]);
	let config = repo.join(".cargo/config.toml");
	std::fs::create_dir_all(config.parent().unwrap()).unwrap();
	let run = |args: &[&str], runner: Option<&str>| {
		let mut command = common::fixture();
		command.args(args).current_dir(&repo).env_remove("GITHUB_STEP_SUMMARY");
		if let Some(variable) = runner {
			command.env(variable, "/nonexistent/runner");
		}
		let out = command.output().unwrap();
		let text = |bytes| String::from_utf8(bytes).unwrap();
		(out.status.success(), text(out.stdout), text(out.stderr))
	};

	// Runners for targets the build is not for, in a config file and the environment.
	std::fs::write(
		&config,
		"[target.wasm32-unknown-unknown]\nrunner = \"wasm-bindgen-test-runner\"\n\n\
		 [target.'cfg(target_arch = \"arm\")']\nrunner = \"probe-rs run\"\n",
	)
	.unwrap();
	for args in [&["list"][..], &["sim"]] {
		let (ok, stdout, err) = run(args, Some("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER"));
		assert!(ok, "{args:?}: {err}");
		assert!(stdout.contains("a/benches/x.rs::spin"), "{args:?}: {stdout}");
	}

	// One for the target it is for, refused before anything builds.
	let refused = |args: &[&str], runner: Option<&str>, set: &str| {
		let (ok, _, err) = run(args, runner);
		assert!(!ok, "{args:?}: {err}");
		assert!(
			err.contains(set) && err.contains("while running swole"),
			"{args:?}: {err}"
		);
		assert!(!err.contains("building benchmarks"), "{args:?}: {err}");
	};
	let host = format!(
		"CARGO_TARGET_{}_RUNNER",
		common::TARGET.replace('-', "_").to_uppercase()
	);
	refused(&["list"], Some(&host), &host);
	refused(&["sim", "--", "--target", "host-tuple"], Some(&host), &host);
	for name in [common::TARGET, "'cfg(target_os = \"linux\")'"] {
		std::fs::write(&config, format!("[target.{name}]\nrunner = \"/nonexistent/runner\"\n")).unwrap();
		refused(
			&["list"],
			None,
			&format!("{} sets target.{name}.runner", config.canonicalize().unwrap().display()),
		);
	}
	std::fs::remove_file(&config).unwrap();
	let set = &format!("target.{}.runner='/nonexistent/runner'", common::TARGET);
	refused(
		&["list", "--", "--config", set],
		None,
		&format!("--config {set} sets target.{}.runner", common::TARGET),
	);
}

/// A benchmark whose args check for a CPU feature SwoleSim hides lists natively and not under
/// SwoleSim: `sim` counts the rest, saying which it skipped and why, and fails where `--benchmarks`
/// names it, unless `--allow-missing`.
#[test]
fn skips_a_benchmark_only_the_host_lists_and_fails_on_naming_it() {
	// SwoleSim hides these on every host, which every server CPU of the last decade has, or on
	// ARM64 of the last several years.
	#[cfg(target_arch = "x86_64")]
	let (has, hidden, feature) = (
		std::arch::is_x86_feature_detected!("rdrand"),
		"!std::is_x86_feature_detected!(\"rdrand\")",
		"rdrand",
	);
	#[cfg(target_arch = "aarch64")]
	let (has, hidden, feature) = (
		std::arch::is_aarch64_feature_detected!("lse"),
		"!std::arch::is_aarch64_feature_detected!(\"lse\")",
		"atomics",
	);
	assert!(has, "this test gates a benchmark on {feature}, which this host lacks");
	let repo = scratch("sim-hides");
	let cache = scratch("sim-hides-cache");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "sim-hides", "x", &[]);
	// The base's `gated` lists everywhere.
	let source = |gate: &str| {
		format!(
			"fn native() -> Vec<u32> {{\n\t{gate}\n}}\n\n\
			 #[swole::bench(args = native())]\nfn gated(n: u32) -> u32 {{\n\tstd::hint::black_box(n)\n}}\n\n\
			 #[swole::bench]\nfn spin() -> u64 {{\n\t(0..1000u64).map(std::hint::black_box).sum()\n}}\n\n\
			 fn main() {{\n\tswole::main();\n}}\n"
		)
	};
	std::fs::write(repo.join("a/benches/x.rs"), source("vec![1]")).unwrap();
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	// `y` lists only its fallback, and only under SwoleSim.
	let manifest = repo.join("a/Cargo.toml");
	let toml = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, toml + "\n[[bench]]\nname = \"y\"\nharness = false\n").unwrap();
	std::fs::write(
		repo.join("a/benches/y.rs"),
		format!(
			"fn fallback() -> Vec<u32> {{\n\tif {hidden} {{ vec![2] }} else {{ Vec::new() }}\n}}\n\n\
			 #[swole::bench(args = fallback())]\nfn slow(n: u32) -> u32 {{\n\tstd::hint::black_box(n)\n}}\n\n\
			 fn main() {{\n\tswole::main();\n}}\n"
		),
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/x.rs"),
		source(&format!("if {hidden} {{ Vec::new() }} else {{ vec![1] }}")),
	)
	.unwrap();
	let run = |args: &[&str]| {
		common::fixture()
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", &cache)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap()
	};
	let gated = "a/benches/x.rs::gated[1]";
	let skipped = format!("skipped {gated} listed natively, absent under SwoleSim; ");

	let out = run(&["list"]);
	assert!(String::from_utf8_lossy(&out.stdout).contains(gated));

	let out = run(&["sim", "--filter", "benches/x.rs::"]);
	assert!(!out.status.success());
	assert!(String::from_utf8_lossy(&out.stderr).contains(&format!("{gated} listed natively, absent under SwoleSim")));

	let out = run(&["sim", "--report", "report.json"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains(&skipped), "{err}");
	let table = String::from_utf8_lossy(&out.stdout);
	assert!(
		table.contains("| a/benches/x.rs::spin |")
			&& table.contains("| a/benches/y.rs::slow[2] |")
			&& !table.contains(gated),
		"{table}"
	);
	let report: serde_json::Value =
		serde_json::from_str(&std::fs::read_to_string(repo.join("report.json")).unwrap()).unwrap();
	assert_eq!(report["schema_version"], 4);
	assert_eq!(report["skipped_by_sim"], serde_json::json!([gated]));
	assert!(
		report["hidden_cpu_features"]
			.as_array()
			.unwrap()
			.contains(&feature.into()),
		"{report}"
	);
	// The run's capabilities name the features SwoleSim hides, as swole doctor does: degraded by an
	// ISA feature, not by the random sources it hides on every host.
	let isa = report["hidden_cpu_features"]
		.as_array()
		.unwrap()
		.iter()
		.any(|feature| !["rdrand", "rdseed", "rng"].contains(&feature.as_str().unwrap()));
	let capabilities = &report["capabilities"];
	assert_eq!(capabilities["schema_version"], 4, "{capabilities}");
	assert_eq!(capabilities["checks"][0]["name"], "sim_cpu_features", "{capabilities}");
	let (state, degraded) = if isa {
		("unsupported", serde_json::json!(["sim_cpu_features"]))
	} else {
		("available", serde_json::json!([]))
	};
	assert_eq!(capabilities["checks"][0]["state"], state, "{capabilities}");
	assert_eq!(capabilities["degraded"], degraded, "{capabilities}");
	assert!(
		capabilities["checks"][0]["detail"].as_str().unwrap().contains(feature),
		"{capabilities}"
	);
	// SwoleSim counts allocations in the same pass, so it counts the fallback only it lists.
	let slow = &report["benchmarks"]["a/benches/y.rs::slow[2]"]["head"];
	assert_eq!(slow["alloc_count"]["value"], 0, "{slow}");

	std::fs::write(repo.join("list"), format!("{gated}\na/benches/x.rs::spin\n")).unwrap();
	let out = run(&["sim", "--benchmarks", "list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under SwoleSim")) && !err.contains("skipped"),
		"{err}"
	);

	let out = run(&["sim", "--benchmarks", "list", "--allow-missing"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(
		err.contains(&skipped) && !err.contains("no benchmark is named"),
		"{err}"
	);
	assert!(String::from_utf8_lossy(&out.stdout).contains("| a/benches/x.rs::spin |"));

	// The base lists it natively, and SwoleSim does not: still not a removal.
	let out = run(&["sim", "HEAD", "--benchmarks", "list"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under SwoleSim")) && !err.contains("skipped"),
		"{err}"
	);

	// `inspect` profiles what `sim` lists.
	let out = run(&["inspect", "y.rs::slow"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let out = run(&["inspect", gated]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success());
	assert!(
		err.contains(&format!("{gated} listed natively, absent under SwoleSim")),
		"{err}"
	);
}

/// The path outside every checkout, the build, the Nix store, and the temporary directories that
/// `reader`'s `host` benchmark stats, one for each test process, in the home directory.
fn host_path() -> PathBuf {
	let home = std::env::var_os("HOME").expect("the test toggles a path in HOME");
	Path::new(&home).join(format!(".swole-envfp-host-{}", std::process::id()))
}

/// A workspace whose benchmarks read the environment and a file: `branch` runs as many
/// iterations as a variable read in its setup and one compiled in with `option_env!` have bytes,
/// `file` reads a fixture in its setup, and `plain` reads nothing of its own but a path its build
/// script made; its build script reruns on `ENVFP_BUILD`. Its `inside` target reads a variable and
/// stats a path inside each call, and reads a variable inside its first call alone. Its `host`
/// target stats [`host_path`] in its setup.
fn reader(repo: &Path) {
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::create_dir_all(repo.join("a/benches")).unwrap();
	std::fs::create_dir_all(repo.join("a/src")).unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("a/Cargo.toml"),
		format!(
			"[package]\nname = \"a\"\nedition = \"2024\"\n\n[dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n\
			 [[bench]]\nname = \"e\"\nharness = false\n\n[[bench]]\nname = \"inside\"\nharness = false\n\n\
			 [[bench]]\nname = \"host\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::write(repo.join("a/src/lib.rs"), "").unwrap();
	std::fs::write(repo.join("a/fixture.bin"), [7u8; 64]).unwrap();
	std::fs::write(repo.join("root.txt"), "root").unwrap();
	std::fs::write(repo.join("a/host-path.txt"), host_path().to_str().unwrap()).unwrap();
	std::fs::write(
		repo.join("a/benches/host.rs"),
		r#"use std::hint::black_box;

/// Whether the host has the path the checkout names, which no checkout holds. The workspace's
/// own file, above the package, is the checkout's too, wherever swole runs.
fn probe() -> bool {
	let package = std::env::current_dir().unwrap();
	std::fs::read(package.parent().unwrap().join("root.txt")).unwrap();
	let path = std::fs::read_to_string("host-path.txt").unwrap();
	let path = std::path::Path::new(path.trim());
	match std::fs::read_to_string("operation").unwrap_or_default().as_str() {
		"read" => {
			use std::io::Write;
			let mut output = std::fs::File::create(path.with_extension("output")).unwrap();
			output.write_all(b"write-only").unwrap();
			std::fs::read(path).is_ok()
		}
		"proc" => std::fs::read("/proc/cpuinfo").is_ok(),
		"pair" => {
			std::fs::read("baseline").unwrap();
			std::fs::read(path).is_ok()
		}
		"delete" => {
			std::fs::write(path, "delete me").unwrap();
			std::fs::read(path).unwrap();
			std::fs::remove_file(path).unwrap();
			true
		}
		"target-tmp" => {
			// Cargo's scratch directory for benchmarks, which a later run may have emptied.
			let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("setup-scratch");
			std::fs::write(&scratch, "scratch").unwrap();
			std::fs::read(&scratch).unwrap();
			std::fs::remove_file(&scratch).unwrap();
			true
		}
		"tmpfile" => {
			use std::io::{Read, Seek, Write};
			use std::os::unix::fs::OpenOptionsExt;
			// O_TMPFILE: an unnamed file, which no other run could read or change.
			let mut file = std::fs::OpenOptions::new()
				.read(true)
				.write(true)
				// __O_TMPFILE | O_DIRECTORY, whose value is each architecture's own.
				.custom_flags(0o20000000 | if cfg!(target_arch = "aarch64") { 0o40000 } else { 0o200000 })
				.open(path.parent().unwrap())
				.unwrap();
			file.write_all(b"scratch").unwrap();
			file.rewind().unwrap();
			file.read_to_end(&mut Vec::new()).unwrap();
			// Reopened by its descriptor link, it is still setup's own unnamed file.
			use std::os::fd::AsRawFd;
			std::fs::read(format!("/dev/fd/{}", file.as_raw_fd())).unwrap();
			true
		}
		_ => path.exists(),
	}
}

#[swole::bench(setup = probe)]
fn host(_: &bool) -> u64 {
	(0..1000u64).map(black_box).sum()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("a/build.rs"),
		"fn main() {\n\tprintln!(\"cargo::rerun-if-env-changed=ENVFP_BUILD\");\n\t\
		 let out = std::env::var(\"OUT_DIR\").unwrap();\n\tprintln!(\"cargo::rustc-env=ENVFP_GEN={out}/gen\");\n}\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/e.rs"),
		r#"use std::hint::black_box;

fn iterations() -> u64 {
	let read = std::env::var("ENVFP_RUN").map_or(0, |value| value.len() as u64);
	1000 + read + option_env!("ENVFP_MACRO").map_or(0, |value| value.len() as u64)
}

#[swole::bench(setup = iterations)]
fn branch(n: &u64) -> u64 {
	(0..*n).map(black_box).sum()
}

fn fixture_args() -> Vec<&'static str> {
	if std::env::var_os("ENVFP_ARGS").is_some_and(|value| value == "duplicate") {
		vec!["fixture.bin", "fixture.bin"]
	} else {
		vec!["fixture.bin"]
	}
}

fn fixture(path: &str) -> Vec<u8> {
	// Relative to the package, where Cargo runs a benchmark, so no build names the checkout.
	std::fs::read(path).unwrap()
}

#[swole::bench(args = fixture_args(), setup = fixture)]
fn file(data: &Vec<u8>) -> u64 {
	data.iter().map(|&b| black_box(u64::from(b))).sum()
}

/// A path its build script made, which names where the checkout is.
const GENERATED: &str = env!("ENVFP_GEN");

#[swole::bench]
fn plain() -> u64 {
	(0..1000u64).map(black_box).sum::<u64>() + black_box(GENERATED.len() as u64 & 0)
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	std::fs::write(
		repo.join("a/benches/inside.rs"),
		r#"#[swole::bench]
fn variable() -> bool {
	std::env::var_os("ENVFP_INSIDE").is_some()
}

static ONCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Reads the variable on its first call alone, as a library's lazy setup does, which the
/// uncounted call before the count absorbs.
#[swole::bench]
fn once() -> bool {
	*ONCE.get_or_init(|| std::env::var_os("ENVFP_INSIDE").is_some())
}

#[swole::bench]
fn path() -> bool {
	std::path::Path::new("/envfp-inside").exists()
}

#[swole::bench]
fn working_directory() -> std::path::PathBuf {
	std::env::current_dir().unwrap()
}

/// Marks each process that sets it up, so a test can count how many ran.
fn mark() {
	if let Some(path) = std::env::var_os("ENVFP_MARKS") {
		use std::io::Write;
		let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
		file.write_all(b"ran\n").unwrap();
	}
}

/// Reads the variable in its measured call, as `variable` does, but beside another thread, whose
/// sampled count fails all the same.
#[swole::bench(setup = mark)]
fn threaded(_: &()) -> bool {
	let read = std::env::var_os("ENVFP_INSIDE").is_some();
	std::thread::spawn(move || read).join().unwrap()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
}

#[test]
fn hashes_the_variables_each_benchmark_reads_and_refuses_reads_inside_a_count() {
	let repo = scratch("env");
	// The same workspace at a longer path, which must hash the same.
	let moved = scratch("env-moved-somewhere-longer");
	let cache = scratch("env-cache");
	reader(&repo);
	reader(&moved);
	let run = |mode: &str, dir: &Path, vars: &[(&str, &str)], args: &[&str]| {
		let report = dir.join("report.json");
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		command
			.args([mode, "--report"])
			.arg(&report)
			.args(args)
			.current_dir(dir)
			.env("XDG_CACHE_HOME", &cache)
			// The shared fixture target would tell the two checkouts apart by a variable of its own.
			.env("CARGO_TARGET_DIR", cache.join("target"))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY");
		for name in [
			"ENVFP_RUN",
			"ENVFP_ARGS",
			"ENVFP_MACRO",
			"ENVFP_BUILD",
			"ENVFP_INSIDE",
			"ENVFP_MARKS",
		] {
			command.env_remove(name);
		}
		command.envs(vars.iter().copied());
		let out = command.output().unwrap();
		let report = out
			.status
			.success()
			.then(|| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&report).unwrap()).unwrap());
		(out, report)
	};
	let hashes = |dir: &Path, vars: &[(&str, &str)]| {
		let (out, report) = run("sim", dir, vars, &["--", "--bench", "e"]);
		let report = report.unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&out.stderr)));
		let hash = |name: &str| report["benchmarks"][format!("a/benches/e.rs::{name}")]["env"].clone();
		(hash("branch"), hash("file[fixture.bin]"), hash("plain"), report)
	};
	let (branch, file, plain, base) = hashes(&repo, &[]);
	let report = &base;
	// Every benchmark of the build reads what its build read, unset.
	assert!(plain.is_string(), "{report:#}");
	let entry = &report["benchmarks"]["a/benches/e.rs::branch"];
	assert_eq!(entry["variables"], serde_json::json!(["ENVFP_RUN"]), "{report:#}");
	let built = entry["build_variables"].as_array().unwrap();
	for name in ["ENVFP_BUILD", "ENVFP_MACRO"] {
		assert!(built.contains(&name.into()), "{report:#}");
	}
	// Only the fixture's case sees its args generator and file read.
	let entry = &report["benchmarks"]["a/benches/e.rs::file[fixture.bin]"];
	assert_eq!(entry["variables"], serde_json::json!(["ENVFP_ARGS"]), "{report:#}");
	let files = &entry["files"];
	assert!(
		files
			.as_array()
			.is_some_and(|files| files.contains(&"openat 0 a/fixture.bin flags=0x80000".into())),
		"{report:#}"
	);
	// The loader's library search is no benchmark's input, so `plain` lists no file.
	assert!(
		report["benchmarks"]["a/benches/e.rs::plain"]["files"].is_null(),
		"{report:#}"
	);
	assert!(
		report["benchmarks"]["a/benches/e.rs::plain"]["variables"].is_null(),
		"{report:#}"
	);
	// Discovery still expands every generator, so a sibling's duplicate case fails listing.
	let (out, _) = run("sim", &repo, &[("ENVFP_ARGS", "duplicate")], &["--", "--bench", "e"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{err}");
	assert!(err.contains("failed listing its benchmarks"), "{err}");
	assert!(
		err.contains("two benchmarks are named a/benches/e.rs::file[fixture.bin]"),
		"{err}"
	);

	// A value the setup reads moves only its benchmark's hash; a value none reads moves none. The
	// names stay the same, since the names a launch passes lay out its stack and enter every hash.
	let named = |run: &str, user: &str, unread: &str| {
		hashes(&repo, &[("ENVFP_RUN", run), ("USER", user), ("ENVFP_UNREAD", unread)])
	};
	let (b0, f0, p0, _) = named("xyz", "swole", "0");
	let (b, f, p, report) = named("abc", "envfp", "1");
	assert_ne!(b, b0, "{report:#}");
	assert_eq!((&f, &p), (&f0, &p0), "{report:#}");
	// What the build reads moves every benchmark it built.
	for vars in [[("ENVFP_BUILD", "1")], [("ENVFP_MACRO", "1")]] {
		let (b, f, p, report) = hashes(&repo, &vars);
		assert!(b != branch && f != file && p != plain, "{vars:?}: {report:#}");
	}
	// Where the checkout is moves nothing, the counts included, though the inputs directory the
	// launch names sits under it.
	let (b, f, p, report) = hashes(&moved, &[]);
	assert_eq!((b, f, p), (branch.clone(), file.clone(), plain.clone()), "{report:#}");
	for name in ["branch", "file[fixture.bin]", "plain"] {
		let head = |report: &serde_json::Value| report["benchmarks"][format!("a/benches/e.rs::{name}")]["head"].clone();
		assert_eq!(head(&report), head(&base), "{name}");
	}

	// A path the host owns moves the hash of the benchmark that stats it, by whether it exists and
	// its size and not by what it holds, wherever the checkout is.
	let probe = host_path();
	let _probe_guard = TempPath::new(probe.clone());
	let _baseline_guard = TempPath::new(probe.with_extension("baseline"));
	let _output_guard = TempPath::new(probe.with_extension("output"));
	let _target_guard = TempPath::new(probe.with_extension("target"));
	let _ = std::fs::remove_file(&probe);
	let host = |dir: &Path| {
		let (out, report) = run(
			"sim",
			dir,
			&[],
			&["--out", "host-metrics.json", "--", "--bench", "host"],
		);
		let report = report.unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&out.stderr)));
		let entry = report["benchmarks"]["a/benches/host.rs::host"].clone();
		let metrics: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("host-metrics.json")).unwrap()).unwrap();
		let series = metrics["units"]
			.as_object()
			.unwrap()
			.keys()
			.find(|name| name.starts_with("instructions ("))
			.unwrap();
		assert!(series.contains(entry["env"].as_str().unwrap()), "{series}: {entry}");
		(entry["env"].clone(), entry["files"].clone())
	};
	let (missing, files) = host(&repo);
	assert!(missing.is_string(), "{files:#}");
	assert_eq!(host(&moved).0, missing);
	// Run from the package, the workspace's root is still the checkout's.
	assert_eq!(host(&repo.join("a")).0, missing);
	std::fs::write(&probe, "a").unwrap();
	let (present, files) = host(&repo);
	assert_ne!(present, missing, "{files:#}");
	assert_eq!(host(&moved).0, present);
	std::fs::write(&probe, "b").unwrap();
	assert_eq!(host(&repo).0, present);
	std::fs::write(repo.join("a/operation"), "read").unwrap();
	let direct = host(&repo).0;
	std::fs::write(&probe, "anotHer").unwrap();
	assert_ne!(host(&repo).0, direct);
	std::os::unix::fs::symlink(&probe, repo.join("a/linked")).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), "linked").unwrap();
	let linked = host(&repo).0;
	assert_eq!(host(&repo).0, linked);
	std::fs::write(&probe, "another").unwrap();
	assert_ne!(host(&repo).0, linked);
	// Two links trading targets moves the hash, since each digest names the link it was opened as.
	let other = probe.with_extension("baseline");
	std::fs::write(&other, "baseline").unwrap();
	let baseline = repo.join("a/baseline");
	let candidate = repo.join("a/linked");
	std::os::unix::fs::symlink(&other, &baseline).unwrap();
	std::fs::write(repo.join("a/operation"), "pair").unwrap();
	let before = host(&repo).0;
	std::fs::remove_file(&baseline).unwrap();
	std::fs::remove_file(&candidate).unwrap();
	std::os::unix::fs::symlink(&other, &candidate).unwrap();
	std::os::unix::fs::symlink(&probe, &baseline).unwrap();
	assert_ne!(host(&repo).0, before);
	std::fs::remove_file(&baseline).unwrap();
	std::fs::remove_file(&other).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), probe.to_str().unwrap()).unwrap();
	std::fs::write(repo.join("a/operation"), "delete").unwrap();
	let (out, _) = run("sim", &repo, &[], &["--", "--bench", "host"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains(&format!("cannot verify external setup file {}", probe.display())),
		"{err}"
	);
	// A kernel file's contents, such as `/proc/cpuinfo`'s clock speeds, are no pinned input.
	std::fs::write(repo.join("a/operation"), "proc").unwrap();
	let (out, _) = run("sim", &repo, &[], &["--", "--bench", "host"]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("unpinned guest read from /proc/cpuinfo"),
		"{err}"
	);
	// A setup's own unnamed file is no external fixture to verify.
	std::fs::write(repo.join("a/operation"), "tmpfile").unwrap();
	let (out, _) = run("sim", &repo, &[], &["--", "--bench", "host"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// So is a scratch file under `CARGO_TARGET_TMPDIR`, even with the target directory outside the checkout.
	std::fs::write(repo.join("a/operation"), "target-tmp").unwrap();
	let target = probe.with_extension("target");
	let (out, _) = run(
		"sim",
		&repo,
		&[("CARGO_TARGET_DIR", target.to_str().unwrap())],
		&["--", "--bench", "host"],
	);
	std::fs::remove_dir_all(&target).unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	std::fs::remove_file(repo.join("a/linked")).unwrap();
	std::fs::remove_file(probe.with_extension("output")).unwrap();
	std::fs::remove_file(repo.join("a/operation")).unwrap();
	std::fs::write(repo.join("a/host-path.txt"), probe.to_str().unwrap()).unwrap();
	assert_eq!(host(&repo).0, missing);

	// A read inside a count fails it, naming each, beside another thread too. Each counts alone, since
	// a run stops starting jobs once one fails.
	let marks = cache.join("marks");
	let count = |name: &str| {
		let list = cache.join("inside.list");
		std::fs::write(&list, format!("a/benches/inside.rs::{name}\n")).unwrap();
		let (out, _) = run(
			"sim",
			&repo,
			&[("ENVFP_INSIDE", "1"), ("ENVFP_MARKS", marks.to_str().unwrap())],
			&["--benchmarks", list.to_str().unwrap(), "--", "--bench", "inside"],
		);
		out
	};
	for (name, read) in [
		(
			"variable",
			"its measured call read the environment variable ENVFP_INSIDE",
		),
		("path", "its measured call called statx on /envfp-inside"),
		("working_directory", "its measured call called getcwd"),
		(
			"threaded",
			"its measured call read the environment variable ENVFP_INSIDE",
		),
	] {
		let out = count(name);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{name}: {err}");
		assert!(
			err.contains(&format!("a/benches/inside.rs::{name}: ")) && err.contains(read),
			"{name}: {err}"
		);
	}
	let out = count("once");
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	// Every such failure is found from the first round, so no benchmark counts again.
	assert_eq!(std::fs::read_to_string(&marks).unwrap().lines().count(), 1);
}

#[test]
fn discovers_benchmarks_and_dependency_build_inputs_in_both_cargo_layouts() {
	use std::io::Write;

	let dir = scratch("cargo-layout");
	let repo = dir.join("repo");
	package(&repo, "app", "fixture", &[]);
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::OpenOptions::new()
		.append(true)
		.open(repo.join("app/Cargo.toml"))
		.unwrap()
		.write_all(b"\n[dependencies]\nlayout-dep = { path = \"../dep\" }\n")
		.unwrap();
	std::fs::create_dir_all(repo.join("dep/src")).unwrap();
	std::fs::write(
		repo.join("dep/Cargo.toml"),
		"[package]\nname = \"layout-dep\"\nedition = \"2024\"\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("dep/build.rs"),
		"fn main() { println!(\"cargo::rerun-if-env-changed=LAYOUT_SCRIPT\"); }\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("dep/src/lib.rs"),
		"pub const BUILT: &str = env!(\"LAYOUT_RUSTC\");\n",
	)
	.unwrap();
	std::fs::write(
		repo.join("app/benches/fixture.rs"),
		"#[swole::bench]\nfn spin() -> usize { std::hint::black_box(layout_dep::BUILT).len() }\n\
		 fn main() { swole::main(); }\n",
	)
	.unwrap();
	let rustc = Command::new("rustc").arg("-vV").output().unwrap();
	let version = String::from_utf8(rustc.stdout).unwrap();
	let host = version.lines().find_map(|line| line.strip_prefix("host: ")).unwrap();
	let report = dir.join("report.json");
	for layout in ["false", "true"] {
		let target = dir.join(layout);
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--report"])
			.arg(&report)
			.args(["--", "--package", "app", "--bench", "fixture", "--target", host])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", &target)
			.env("CARGO_NET_OFFLINE", "true")
			// Enable Cargo 1.98's unstable layout switch in this build alone.
			.env("__CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS", "nightly")
			.env("CARGO_UNSTABLE_BUILD_DIR_NEW_LAYOUT", layout)
			.env("LAYOUT_SCRIPT", "script")
			.env("LAYOUT_RUSTC", "rustc")
			.output()
			.unwrap();
		assert!(
			out.status.success(),
			"{layout}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
		assert_eq!(
			target.join(host).join("release/build/layout-dep").is_dir(),
			layout == "true"
		);
		let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		let vars = &data["benchmarks"]["app/benches/fixture.rs::spin"]["build_variables"];
		for name in ["LAYOUT_RUSTC", "LAYOUT_SCRIPT"] {
			assert!(
				vars.as_array().is_some_and(|vars| vars.contains(&name.into())),
				"{layout}: {vars}"
			);
		}
	}
}

#[test]
fn lists_benchmarks_without_running_a_setup_or_a_call() {
	let repo = scratch("list");
	git(&repo, &["init", "--quiet"]);
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
	)
	.unwrap();
	member(&repo.join("a"), "listing", "x", &[]);
	// Neither the setup nor the call can run, so a listing that ran either would fail.
	std::fs::write(
		repo.join("a/benches/x.rs"),
		"fn boom(_: u64) -> u64 { panic!(\"set up\") }\n\n\
		 #[swole::bench(args = [1, 2], setup = boom)]\nfn sized(_: u64) {}\n\n\
		 #[swole::bench]\nfn plain() { panic!(\"called\") }\n\n\
		 fn main() {\n\tswole::main();\n}\n",
	)
	.unwrap();
	// Cargo's selectors read the same before `--` and after it.
	for args in [
		&["list", "--", "-p", "listing"][..],
		&["list", "-p", "listing", "--bench=x", "--manifest-path", "Cargo.toml"],
		&[
			"list",
			"--package",
			"listing",
			"--no-default-features",
			"--",
			"--bench",
			"x",
		],
	] {
		let out = common::fixture().args(args).current_dir(&repo).output().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(out.status.success(), "{args:?}: {err}");
		assert_eq!(
			String::from_utf8(out.stdout).unwrap(),
			"a/benches/x.rs::plain\na/benches/x.rs::sized[1]\na/benches/x.rs::sized[2]\n",
			"{args:?}"
		);
	}
	// Distinguish a harness with no names from a target that did not speak the protocol.
	let path = repo.join("a/Cargo.toml");
	let manifest = std::fs::read_to_string(&path).unwrap();
	std::fs::write(
		&path,
		format!(
			"{manifest}\n[[bench]]\nname = \"empty\"\nharness = false\n\n[[bench]]\nname = \"other\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::write(repo.join("a/benches/empty.rs"), "fn main() { swole::main(); }").unwrap();
	std::fs::write(
		repo.join("a/benches/other.rs"),
		"fn main() { println!(\"other output\"); }",
	)
	.unwrap();
	let list = |target: &str| {
		common::fixture()
			.args(["list", "-p", "listing", "--json", "--", target])
			.current_dir(&repo)
			.output()
			.unwrap()
	};
	let out = list("--benches");
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	let names = [
		"a/benches/x.rs::plain",
		"a/benches/x.rs::sized[1]",
		"a/benches/x.rs::sized[2]",
	];
	assert_eq!(
		doc,
		serde_json::json!({
			"schema_version": 1, "protocol": 3, "benchmarks": names,
			"targets": [{"name": "empty", "benchmarks": []}, {"name": "x", "benchmarks": names}],
			"skipped_targets": ["other"],
		})
	);
	let empty = list("--bench=empty");
	assert!(!empty.status.success() && empty.stdout.is_empty());
	assert!(String::from_utf8_lossy(&empty.stderr).contains("no benchmark to list"));
	// A job lists the same way, so its failure is the measured run's, not the listing's.
	let out = common::fixture()
		.args(["sim", "--", "-p", "listing"])
		.current_dir(&repo)
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{err}");
	assert!(
		err.contains("SwoleSim failed") && !err.contains("failed listing"),
		"{err}"
	);
}

#[cfg(target_env = "gnu")]
#[test]
fn detects_c11_threads_and_uncounted_or_late_workers() {
	let dir = scratch("thread-watch");
	let repo = dir.join("repo");
	std::fs::create_dir_all(repo.join("benches")).unwrap();
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		repo.join("Cargo.toml"),
		format!(
			"[package]\nname = \"threads\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n\
			 [dev-dependencies]\nswole = {{ path = {harness:?} }}\n\n[[bench]]\nname = \"workers\"\nharness = false\n"
		),
	)
	.unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/workers.rs"),
		r#"use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use swole::bench;

unsafe extern "C" {
	fn thrd_create(thr: *mut u64, func: extern "C" fn(*mut c_void) -> c_int, arg: *mut c_void) -> c_int;
	fn thrd_join(thr: u64, res: *mut c_int) -> c_int;
}

extern "C" fn noop(_: *mut c_void) -> c_int { 0 }

#[bench]
fn c11_worker() {
	let mut thr = 0u64;
	let mut res = 0;
	unsafe {
		assert_eq!(thrd_create(&mut thr, noop, std::ptr::null_mut()), 0);
		assert_eq!(thrd_join(thr, &mut res), 0);
	}
}

/// Spawns and immediately joins a short-lived worker only on the 11th call. Each call sleeps 2ms
/// so bench calibration settles on 1 iteration (meaning the counter process runs only 3 calls and
/// never reaches call 11, while timed samples run at least 12 calls and must catch the worker via
/// the thread-start counter even though it exits before the sample ends).
#[bench]
fn late_worker() -> u64 {
	static CALLS: AtomicU64 = AtomicU64::new(0);
	if CALLS.fetch_add(1, Ordering::Relaxed) == 10 {
		// The wide rerun must leave the worker with the CPUs the runner advertises.
		let worker = std::thread::spawn(|| std::fs::read_to_string("/proc/thread-self/status").unwrap());
		let status = worker.join().unwrap();
		let cpus = status.lines().find_map(|line| line.strip_prefix("Cpus_allowed_list:")).unwrap();
		std::fs::write("worker-cpus", cpus.trim()).unwrap();
	}
	std::thread::sleep(std::time::Duration::from_millis(2));
	std::hint::black_box(1)
}

fn main() { swole::main(); }
"#,
	)
	.unwrap();

	let run_swole = |args: &[&str]| {
		common::fixture()
			.args(args)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"))
			.output()
			.unwrap()
	};

	let list = dir.join("c11");
	std::fs::write(&list, "benches/workers.rs::c11_worker\n").unwrap();
	let out = run_swole(&["sim", "--benchmarks", list.to_str().unwrap()]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	// A C11 thread is seen too, so the count is every thread's, sampled.
	assert_eq!(sampled(&out.stdout), ["benches/workers.rs::c11_worker"]);

	let late = dir.join("late");
	std::fs::write(&late, "benches/workers.rs::late_worker\n").unwrap();
	let report_path = dir.join("report.json");
	let out = run_swole(&[
		"bench",
		"--benchmarks",
		late.to_str().unwrap(),
		"--report",
		report_path.to_str().unwrap(),
	]);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	let report: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
	let host = report["host"].as_array().unwrap();
	assert!(
		host.iter().any(|line| line
			.as_str()
			.is_some_and(|line| line.starts_with("libc: ") && line.contains("build-id "))),
		"{host:?}"
	);
	// Only the timed samples reach that call. The thread preload must catch the joined worker
	// and widen the next launch even when the host exposes no perf counters.
	let entry = &report["benchmarks"]["benches/workers.rs::late_worker"];
	assert_eq!(entry["threaded"], true, "{entry}");
	let cpus = std::fs::read_to_string(repo.join("worker-cpus")).unwrap();
	assert!(
		err.contains(&format!(
			"late_worker runs other threads, so it times on CPUs {cpus} rather than CPU "
		)),
		"{err}"
	);
	if host.iter().any(|line| {
		line.as_str()
			.is_some_and(|line| line.starts_with("perf: instructions:u"))
	}) {
		let instructions = &entry["head"]["instructions:u"];
		assert!(
			instructions["lower"].is_number() && instructions["upper"].is_number(),
			"{entry}"
		);
	}
}

/// A single package under `a` whose bench profile requests no debuginfo for `x`.
fn checkout(dir: &Path, name: &str) {
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		dir.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		dir.join("Cargo.toml"),
		"[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n\n[profile.bench]\ndebug = false\nstrip = true\n",
	)
	.unwrap();
	member(&dir.join("a"), name, "x", &[]);
}

/// swole in the checkout `dir` with `args`, offline.
fn swole(dir: &Path, args: &[&str]) -> Output {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	common::clean_cargo_env(&mut command);
	command
		.args(args)
		.current_dir(dir)
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap()
}

#[test]
fn self_timed_checks_every_call_and_compares_exactly() {
	let dir = scratch("self-timed");
	let repo = dir.join("repo");
	std::fs::create_dir(&repo).unwrap();
	checkout(&repo, "self-timed");
	let source = repo.join("a/benches/x.rs");
	let base = include_str!("run/self_timed.rs.in");
	std::fs::write(&source, base).unwrap();
	git(&repo, &["init", "--quiet"]);
	git(&repo, &["add", "."]);
	git(&repo, &["commit", "--quiet", "-m", "base"]);
	std::fs::write(&source, base.replace("0..1000", "0..2000")).unwrap();
	let report = dir.join("report.json");
	let list = dir.join("names");
	let run = |name: &str, args: &[&str]| {
		std::fs::write(&list, format!("a/benches/x.rs::{name}\n")).unwrap();
		let mut command = common::fixture();
		command
			.args(args)
			.arg("--benchmarks")
			.arg(&list)
			.arg("--report")
			.arg(&report)
			.current_dir(&repo)
			.env("XDG_CACHE_HOME", dir.join("cache"));
		common::non_timing(command)
	};
	for mode in ["sim", "bench"] {
		let zero = if mode == "sim" {
			"returned Duration::ZERO"
		} else {
			"iterations took no time"
		};
		for (name, error) in [
			("ignored", "expected 1 iterations, ran 0"),
			("short", "expected 1 iterations, ran 0"),
			("zero", zero),
		] {
			let out = run(name, &[mode]);
			let err = String::from_utf8_lossy(&out.stderr);
			assert!(!out.status.success() && err.contains(error), "{mode} {name}: {err}");
			assert!(!report.exists(), "{mode} reported an invalid time");
		}
	}
	let out = run("coarse", &["bench"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let out = run("single[1]", &["sim", "HEAD"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let table = String::from_utf8(out.stdout).unwrap();
	let name = "a/benches/x.rs::single[1]";
	let row = table
		.lines()
		.find(|line| line.starts_with(&format!("| {name} |")))
		.unwrap();
	assert!(
		row.contains(" | +") && !row.contains('~') && !row.contains("spread"),
		"{row}"
	);
	assert!(table.contains("each count spans the whole call"), "{table}");
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	let entry = &report["benchmarks"][name];
	assert_eq!(entry["self_timed"], true);
	for side in ["base", "head"] {
		let instructions = &entry[side]["instructions"];
		assert!(
			instructions["value"].is_number() && instructions.get("lower").is_none(),
			"{entry}"
		);
		assert_eq!(entry[side]["setup_bytes"]["value"], 0, "{entry}");
	}
	assert!(entry["head"]["instructions"]["value"].as_u64() > entry["base"]["instructions"]["value"].as_u64());
}

/// The benchmark target `x`'s executable in the checkout `dir`.
fn executable(dir: &Path) -> PathBuf {
	let found: Vec<_> = std::fs::read_dir(dir.join("target/release/deps"))
		.unwrap()
		.map(|entry| entry.unwrap().path())
		.filter(|path| {
			path.extension().is_none()
				&& path
					.file_name()
					.is_some_and(|name| name.to_string_lossy().starts_with("x-"))
		})
		.collect();
	assert_eq!(found.len(), 1, "{found:?}");
	found.into_iter().next().unwrap()
}

/// Two target directories at paths of different lengths count a benchmark the same, though
/// Cargo's `LD_LIBRARY_PATH` names a build script's `OUT_DIR` and `deps` under them, and the
/// loader copies each entry to its heap, moving this thread's TLS block and the heap after it,
/// whose addresses `x` spins by, through its startup and a `dlopen` that searches every entry. `y`
/// still finds the libraries in the `OUT_DIR` through the loader's search path: one it links, one
/// it opens by name.
#[test]
fn sim_counts_the_same_whatever_the_target_directory_path() {
	let dir = scratch("sim-target-dirs");
	checkout(&dir, "a");
	let manifest = dir.join("a/Cargo.toml");
	let source = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, source + "\n[[bench]]\nname = \"y\"\nharness = false\n").unwrap();
	std::fs::write(
		dir.join("a/build.rs"),
		r#"fn main() {
	let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
	for (name, source) in [
		("needed", "unsigned long needed(void) { return 7; }\n"),
		("plugin", "unsigned long plugin(void) { return 11; }\n"),
	] {
		let c = out.join(format!("{name}.c"));
		std::fs::write(&c, source).unwrap();
		let status = std::process::Command::new(std::env::var("CC").unwrap_or("cc".to_owned()))
			.args(["-shared", "-fPIC", "-o"])
			.arg(out.join(format!("lib{name}.so")))
			.arg(&c)
			.status()
			.unwrap();
		assert!(status.success());
	}
	println!("cargo::rustc-link-search=native={}", out.display());
	println!("cargo::rerun-if-changed=build.rs");
}
"#,
	)
	.unwrap();
	let dl = r#"use std::ffi::{c_char, c_void};

unsafe extern "C" {
	fn dlopen(name: *const c_char, flags: i32) -> *mut c_void;
	fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// The library `name` as the loader finds it, `RTLD_NOW`.
fn open(name: &std::ffi::CStr) -> *mut c_void {
	// SAFETY: a NUL-terminated name.
	unsafe { dlopen(name.as_ptr(), 2) }
}
"#;
	std::fs::write(
		dir.join("a/benches/x.rs"),
		format!(
			"{dl}{}",
			r#"
thread_local! {
	static SLOT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// This thread's TLS, which the loader placed after its own allocations, and the heap after a
/// `dlopen` that searched every entry for a library no entry has. It reads the loader's search
/// path too, which labels its series.
fn placed() -> (usize, usize) {
	assert!(std::env::var_os("LD_LIBRARY_PATH").is_some());
	let tls = SLOT.with(|slot| slot.as_ptr() as usize);
	assert!(open(c"libswole-absent.so").is_null());
	(tls, Box::into_raw(Box::new(0u64)) as usize)
}

#[swole::bench(setup = placed)]
fn addresses(placed: &(usize, usize)) -> u64 {
	let spins = ((placed.0 ^ placed.1) >> 4) & 255;
	(0..spins as u64).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
"#
		),
	)
	.unwrap();
	std::fs::write(
		dir.join("a/benches/y.rs"),
		format!(
			"{dl}{}",
			r#"
#[link(name = "needed")]
unsafe extern "C" {
	fn needed() -> u64;
}

/// What the library `dlopen` found returns.
fn plugin() -> u64 {
	let handle = open(c"libplugin.so");
	assert!(!handle.is_null(), "libplugin.so is not on the loader's search path");
	// SAFETY: a NUL-terminated name in a handle `dlopen` returned.
	let plugin = unsafe { dlsym(handle, c"plugin".as_ptr()) };
	assert!(!plugin.is_null());
	// SAFETY: `plugin` takes nothing and returns an unsigned long.
	let plugin: extern "C" fn() -> u64 = unsafe { std::mem::transmute(plugin) };
	plugin()
}

#[swole::bench(setup = plugin)]
fn libraries(plugin: &u64) -> u64 {
	// SAFETY: `needed` takes nothing and returns an unsigned long.
	std::hint::black_box(*plugin + unsafe { needed() })
}

fn main() {
	swole::main();
}
"#
		),
	)
	.unwrap();
	// Each entry hundreds of bytes longer, which moves the loader's allocations past an alignment.
	let long = vec!["x".repeat(200); 4].join("/");
	let mut counts = Vec::new();
	// The third run adds an entry of the caller's own, which the benchmark's read of the search
	// path labels a series of its own, wherever the build is.
	for (target, caller) in [("t", None), (long.as_str(), None), ("t", Some("/opt/swole-sdk/lib"))] {
		let metrics = dir.join("metrics.json");
		let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
		match caller {
			Some(caller) => command.env("LD_LIBRARY_PATH", caller),
			None => command.env_remove("LD_LIBRARY_PATH"),
		};
		let out = command
			.args(["sim", "--out", metrics.to_str().unwrap()])
			.current_dir(&dir)
			.env("CARGO_TARGET_DIR", dir.join(target))
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let metrics: serde_json::Value = serde_json::from_slice(&std::fs::read(metrics).unwrap()).unwrap();
		let metrics = &metrics["samples"][0]["metrics"];
		assert!(metrics["a/benches/y.rs::libraries"].is_object(), "{metrics}");
		let metrics = metrics["a/benches/x.rs::addresses"].clone();
		for measure in ["instructions", "estimated cycles"] {
			assert!(
				metrics.as_object().unwrap().keys().any(|key| key.starts_with(measure)),
				"{metrics}"
			);
		}
		counts.push(metrics);
	}
	assert_eq!(counts[0], counts[1]);
	let labels = |metrics: &serde_json::Value| metrics.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
	assert!(
		labels(&counts[0]).iter().all(|label| label.contains(" env ")),
		"{}",
		counts[0]
	);
	assert_ne!(labels(&counts[0]), labels(&counts[2]));
}

/// A dependency's panic location lives in the binary and controls how much work this call does.
/// Changing Cargo homes must move neither the binary nor the count.
#[test]
fn sim_remaps_the_registry_across_cargo_homes() {
	let dir = scratch("sim-registry");
	let registry = std::env::var_os("CARGO_HOME")
		.filter(|home| !home.is_empty())
		.map(PathBuf::from)
		.unwrap_or_else(|| std::env::home_dir().unwrap().join(".cargo"))
		.join("registry")
		.canonicalize()
		.unwrap();
	// Build twice with Cargo itself. A cache shim can serve the first home's binary in both.
	let cargo = PathBuf::from(std::env::var_os("CARGO").unwrap());
	let path = std::env::var_os("PATH").unwrap();
	let path = std::env::join_paths(
		cargo
			.parent()
			.map(Path::to_owned)
			.into_iter()
			.chain(std::env::split_paths(&path)),
	)
	.unwrap();
	let mut builds = Vec::new();
	for name in ["a", "a-much-longer-cargo-home"] {
		let base = dir.canonicalize().unwrap().join(name);
		let home = base.join("cargo");
		let dep = home.join("registry/src/local/location-1.0.0");
		std::fs::create_dir_all(dep.join("src")).unwrap();
		// Unpack the harness's locked dependencies into each home from the offline cache.
		for entry in ["cache", "index"] {
			std::os::unix::fs::symlink(registry.join(entry), home.join("registry").join(entry)).unwrap();
		}
		// A vendored registry keeps the package ID fixed. Cargo hashes the absolute path of
		// an out-of-workspace path dependency into the crate name before rustc sees it.
		std::fs::write(
			home.join("config.toml"),
			r#"[registries.fixture]
index = "sparse+https://fixture.invalid/index/"
[source.fixture]
registry = "sparse+https://fixture.invalid/index/"
replace-with = "vendor"
[source.vendor]
directory = "cargo/registry/src/local"
"#,
		)
		.unwrap();
		std::fs::write(dep.join(".cargo-checksum.json"), r#"{"files":{},"package":null}"#).unwrap();
		std::fs::write(
			dep.join("Cargo.toml"),
			"[package]\nname = 'location'\nversion = '1.0.0'\nedition = '2024'\n",
		)
		.unwrap();
		std::fs::write(
			dep.join("src/lib.rs"),
			r#"#[inline(never)]
pub fn spin() -> usize {
	let file = std::panic::Location::caller().file();
	let mut total = 0;
	for _ in 0..8 {
		for byte in file.bytes() {
			total += std::hint::black_box(byte as usize);
		}
	}
	total
}
"#,
		)
		.unwrap();
		let repo = base.join("repo");
		std::fs::create_dir(&repo).unwrap();
		checkout(&repo, "a");
		let manifest = repo.join("a/Cargo.toml");
		let package = std::fs::read_to_string(&manifest).unwrap();
		std::fs::write(
			manifest,
			package + "\n[dependencies.location]\nversion = '1'\nregistry = 'fixture'\n",
		)
		.unwrap();
		std::fs::write(
			repo.join("a/benches/x.rs"),
			"#[swole::bench]\nfn spin() -> usize { location::spin() }\nfn main() { swole::main(); }\n",
		)
		.unwrap();
		let run = |args: &[&str], flags: Option<&str>| {
			let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
			common::clean_cargo_env(&mut command);
			command
				.current_dir(&repo)
				.env("PATH", &path)
				.env_remove("RUSTC_WRAPPER")
				.env("CARGO_NET_OFFLINE", "true")
				.env("CARGO_TARGET_DIR", repo.join("target"));
			command.env("CARGO_HOME", &home);
			if let Some(flags) = flags {
				command
					.env("RUSTFLAGS", flags)
					.env("CARGO_TARGET_DIR", base.join("target"));
			}
			let out = command.args(args).output().unwrap();
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			String::from_utf8(out.stdout).unwrap()
		};
		run(&["sim", "--report", "report.json"], None);
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
		let head = &report["benchmarks"]["a/benches/x.rs::spin"]["head"];
		assert!(report["fingerprint"].is_string() && head["instructions"]["value"].is_number());
		let bytes = std::fs::read(executable(&repo)).unwrap();
		let path = b"${cargo_registry}/src/local/location-1.0.0/src/lib.rs";
		assert!(memchr::memmem::find(&bytes, path).is_some());
		builds.push((report["fingerprint"].clone(), head.clone(), bytes));

		if name == "a" {
			let inspect = run(&["inspect", "spin"], None);
			assert!(inspect.contains("location-1.0.0/src/lib.rs:7 | `total +="), "{inspect}");
			let flags = format!("--remap-path-prefix={}=/cargo", home.display());
			run(&["list"], Some(&flags));
			let bytes = std::fs::read(executable(&base)).unwrap();
			let path = b"/cargo/registry/src/local/location-1.0.0/src/lib.rs";
			assert!(memchr::memmem::find(&bytes, path).is_some());
		}
	}
	assert_eq!(builds[0].0, builds[1].0);
	assert_eq!(builds[0].1, builds[1].1);
	assert!(builds[0].2 == builds[1].2, "the two executables differ");
}

/// Every mode builds the benchmarks the same way, and the build records the workspace as
/// `${workspace}`: switching modes recompiles nothing, and two checkouts at paths of different
/// lengths build the same binary and count the same, whatever the profile asks for debuginfo,
/// though its executable's path, `argv[0]`, is longer in one, and a setup copies it to the heap,
/// where it moves every address after it.
#[test]
fn builds_one_binary_for_every_mode_whatever_the_checkout_path() {
	let (first, second) = (
		scratch("unified-a"),
		scratch("unified-with-a-much-longer-checkout-path"),
	);
	let mut counts = Vec::new();
	let mut reports = Vec::new();
	for dir in [&first, &second] {
		checkout(dir, "a");
		std::fs::write(
			dir.join("a/benches/x.rs"),
			r#"
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, DefaultHasher};

#[swole::bench]
fn spin() -> u64 {
	(0..1000u64).map(std::hint::black_box).sum()
}

fn program() -> String {
	std::env::args().next().unwrap()
}

#[swole::bench(setup = program)]
fn argv(program: &String) -> String {
	program.clone()
}

fn boxes() -> (String, Vec<Box<u64>>) {
	(program(), (0..64).map(Box::new).collect())
}

/// Probes a map keyed by its boxes' addresses, which lie after `argv[0]`'s copy.
#[swole::bench(setup = boxes)]
fn addresses(input: &(String, Vec<Box<u64>>)) -> u64 {
	let mut map: HashMap<usize, u64, BuildHasherDefault<DefaultHasher>> = HashMap::default();
	for value in &input.1 {
		map.insert(&raw const **value as usize, **value);
	}
	map.iter().fold(0, |sum, (key, value)| sum.wrapping_mul(31) ^ (*key as u64 >> 4) ^ value)
}

fn main() {
	swole::main();
}
"#,
		)
		.unwrap();
		let metrics = dir.join("metrics.json");
		let out = swole(dir, &["sim", "--json", "--out", metrics.to_str().unwrap()]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		assert!(String::from_utf8_lossy(&out.stderr).contains("Compiling a "));
		let metrics: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(metrics).unwrap()).unwrap();
		counts.push(metrics["samples"][0]["metrics"].clone());
		let report = String::from_utf8(out.stdout).unwrap();
		repeatability::check_argv(&report, dir);
		reports.push(report);
	}
	assert_eq!(reports[0], reports[1]);
	assert_eq!(counts[0], counts[1]);
	repeatability::perturb(&first);
	assert_eq!(
		std::fs::read(executable(&first)).unwrap(),
		std::fs::read(executable(&second)).unwrap()
	);
	let bytes = std::fs::read(executable(&first)).unwrap();
	let has = |needle: &str| bytes.windows(needle.len()).any(|window| window == needle.as_bytes());
	assert!(has("${workspace}"));
	assert!(!has(first.to_str().unwrap()));
	// The line tables and the symbols stay where the profile asks for neither.
	use object::Object;
	let file = object::File::parse(&*bytes).unwrap();
	assert!(file.section_by_name(".debug_line").is_some());
	assert!(file.symbols().next().is_some());

	// A runner of another protocol, or one that predates them, fails a listing or a run before
	// it lists or runs anything.
	for (only, protocol) in [
		("SWOLE_BENCH", Some("4")),
		("SWOLE_LIST", Some("2")),
		("SWOLE_LIST", None),
	] {
		let mut command = Command::new(executable(&first));
		command.env(
			only,
			if only == "SWOLE_LIST" {
				"1"
			} else {
				"a/benches/x.rs::spin"
			},
		);
		if let Some(protocol) = protocol {
			command.env("SWOLE_PROTOCOL", protocol);
		}
		let out = command.output().unwrap();
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{stderr}");
		assert!(stderr.contains("protocol 3"), "{stderr}");
		assert!(!String::from_utf8_lossy(&out.stdout).contains("swole "), "{stderr}");
	}

	// Timing builds the same flags, and so does counting natively where the host can.
	let out = swole(&first, &["bench"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(
		!String::from_utf8_lossy(&out.stderr).contains("Compiling "),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	let out = swole(&first, &["sim"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(!String::from_utf8_lossy(&out.stderr).contains("Compiling "));
	// So does listing.
	let out = swole(&first, &["list"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	assert!(!String::from_utf8_lossy(&out.stderr).contains("Compiling "));
}

/// Run all CPU masks, including the unpinned baseline, outside the host scheduler.
/// An mbx reservation would inherit the mask and shrink its view of the shared pool.
fn pinned(dir: &Path, cpus: Option<&[usize]>, args: &[&str]) -> Command {
	use std::os::unix::process::CommandExt;
	unsafe extern "C" {
		fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
	}
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.args(args)
		.current_dir(dir)
		.env("MBX_SCHED_DISABLE", "1")
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY");
	if let Some(cpus) = cpus {
		let mut mask = [0u64; 64];
		for cpu in cpus {
			mask[cpu / 64] |= 1 << (cpu % 64);
		}
		// SAFETY: between fork and exec it makes one system call, with a mask as large as it says.
		unsafe {
			command.pre_exec(move || {
				if sched_setaffinity(0, size_of_val(&mask), mask.as_ptr()) != 0 {
					return Err(std::io::Error::last_os_error());
				}
				Ok(())
			});
		}
	}
	command
}

#[test]
fn pinned_sim_disables_the_host_scheduler() {
	// Check the explicit override even when the test suite itself runs under mbx.
	let command = pinned(Path::new("."), Some(&[0]), &["sim"]);
	assert!(
		command
			.get_envs()
			.any(|(key, value)| key == "MBX_SCHED_DISABLE" && value == Some("1".as_ref()))
	);
}

/// `sim` pins each count to one CPU, so a benchmark that sizes its work and its setup's heap by
/// the CPUs it may use, and reads its cgroup membership, the kernel's CPU files, and, inside its
/// measured call, the overcommit policy glibc's allocator reads, the memory it may size a pool
/// by, and its own command line, counts the same whatever CPUs the run itself may use. So does one
/// that branches on its own path's bytes, which sim shows the same on every run, though each runs
/// from a launch directory of its own.
#[test]
fn counts_a_benchmark_sized_by_its_cpus_the_same_on_any_of_them() {
	let dir = scratch("one-cpu");
	checkout(&dir, "a");
	std::fs::write(
		dir.join("a/benches/x.rs"),
		r#"
fn sized() -> (Vec<Box<u64>>, Vec<u8>) {
	let exe = std::env::current_exe().unwrap();
	assert_eq!(exe.parent().unwrap(), std::path::Path::new("/tmp/swole-0000000000000000"));
	assert_eq!(std::env::args_os().next().unwrap(), exe.as_os_str(), "argv[0] is the shown path");
	unsafe extern "C" { fn getauxval(kind: u64) -> u64; }
	// SAFETY: AT_EXECFN (31) points to a NUL-terminated string on the initial stack.
	let execfn = unsafe { std::ffi::CStr::from_ptr(getauxval(31) as *const std::ffi::c_char) };
	assert_eq!(execfn.to_bytes(), exe.as_os_str().as_encoded_bytes(), "AT_EXECFN is the shown path");
	// Reads and runs of the shown path reach the image itself, and resolving it keeps it.
	assert_eq!(std::fs::canonicalize(&exe).unwrap(), exe);
	assert!(std::fs::read(&exe).unwrap().starts_with(b"\x7fELF"));
	let status = std::process::Command::new(&exe).env("SWOLE_PINNED_CHILD", "1").status().unwrap();
	assert!(status.success());
	let cpus = std::thread::available_parallelism().unwrap().get();
	assert_eq!(cpus, 1, "sim counts on one CPU");
	let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
	assert_eq!(cgroup, "", "sim serves an empty cgroup membership");
	for file in ["online", "possible"] {
		let cpus = std::fs::read_to_string(format!("/sys/devices/system/cpu/{file}")).unwrap();
		assert_eq!(cpus, "0\n", "sim's {file} CPUs are its one");
	}
	let stat = std::fs::read_to_string("/proc/stat").unwrap();
	let named: Vec<_> = stat.lines().filter(|line| line.starts_with("cpu")).collect();
	assert_eq!(named, ["cpu  0 0 0 0 0 0 0 0 0 0", "cpu0 0 0 0 0 0 0 0 0 0 0"]);
	((0..64 * cpus as u64).map(Box::new).collect(), exe.into_os_string().into_encoded_bytes())
}

/// Folds its boxes' addresses, which move with whatever the setup allocated before them, and the
/// overcommit policy, memory size, and command line, which a measured call may read since sim
/// serves them.
#[swole::bench(setup = sized)]
fn sized_by_cpus((boxes, exe): &(Vec<Box<u64>>, Vec<u8>)) -> u64 {
	// Work that moves with the path's digits.
	let digits: u64 = exe.iter().filter(|&&b| b == b'0').map(|&b| (0..u64::from(b)).map(std::hint::black_box).sum::<u64>()).sum();
	let overcommit = std::fs::read_to_string("/proc/sys/vm/overcommit_memory").unwrap();
	assert_eq!(overcommit, "0\n", "sim serves Linux's default overcommit policy");
	let filesystems = std::fs::read_to_string("/proc/filesystems").unwrap();
	assert!(filesystems.lines().any(|line| line == "\text4"));
	assert!(filesystems.ends_with("\txfs\n\tbtrfs\n\tvfat\n"));
	let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap();
	let kib = |key: &str| -> u64 {
		let line = meminfo.lines().find_map(|line| line.strip_prefix(key)).unwrap();
		line.trim_start_matches(':').trim().strip_suffix(" kB").unwrap().parse().unwrap()
	};
	assert_eq!([kib("MemTotal"), kib("MemAvailable"), kib("SwapTotal")], [16 << 20, 16 << 20, 0]);
	let args: Vec<u8> = std::env::args_os().flat_map(|arg| [arg.as_encoded_bytes(), b"\0"].concat()).collect();
	for own in ["self".to_owned(), "thread-self".to_owned(), std::process::id().to_string()] {
		assert_eq!(std::fs::read(format!("/proc/{own}/cmdline")).unwrap(), args, "sim serves {own}'s argv");
	}
	boxes.iter().fold(kib("MemTotal") ^ digits, |sum, value| sum.wrapping_mul(31) ^ (&raw const **value as u64 >> 4) ^ **value)
}

fn main() {
	// The setup's run of its own executable.
	if std::env::var_os("SWOLE_PINNED_CHILD").is_some() {
		return;
	}
	swole::main();
}
"#,
	)
	.unwrap();
	let cpus = allowed();
	assert!(
		cpus.len() > 1,
		"this test needs two CPUs to pin swole to, but may use {cpus:?}"
	);
	let cache = scratch("one-cpu-cache");
	let report = dir.join("report.json");
	let report_arg = report.to_str().unwrap();
	let run = |cpus: Option<&[usize]>| {
		let out = pinned(&dir, cpus, &["sim", "--report", report_arg])
			.env("XDG_CACHE_HOME", &cache)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		let head = report["benchmarks"]["a/benches/x.rs::sized_by_cpus"]["head"].clone();
		assert!(
			head["setup_bytes"]["value"].as_i64().is_some_and(|bytes| bytes > 0),
			"{head}"
		);
		(report["fingerprint"].clone(), head)
	};
	let every = run(None);
	assert_eq!(run(Some(&cpus[..1])), every);
	assert_eq!(run(Some(&cpus[cpus.len() - 2..])), every);
}

/// `swole sim` in `repo`, with its own cache, measuring `names` and writing a report.
fn selected_command(repo: &Path, cache: &Path, names: &[&str]) -> Command {
	let list = repo.join("names");
	std::fs::write(&list, names.join("\n")).unwrap();
	let report = repo.join("report.json");
	let _ = std::fs::remove_file(&report);
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.args(["sim", "--benchmarks"])
		.arg(&list)
		.arg("--report")
		.arg(&report)
		.args(["--", "--bench", "e", "--bench", "more"])
		.current_dir(repo)
		.env("XDG_CACHE_HOME", cache)
		// Other fixtures build the same package and target names while this one measures.
		.env("CARGO_TARGET_DIR", repo.join("target"))
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.env_remove("GLIBC_TUNABLES");
	for name in [
		"ENVFP_RUN",
		"ENVFP_ARGS",
		"ENVFP_MACRO",
		"ENVFP_BUILD",
		"ENVFP_INSIDE",
		"SWOLE_TEST_HEAP_EXIT",
	] {
		command.env_remove(name);
	}
	command
}

/// A successful [`selected_command`] run's stdout, stderr, and report.
fn selected(repo: &Path, cache: &Path, names: &[&str]) -> (String, String, String) {
	let out = selected_command(repo, cache, names).output().unwrap();
	let err = String::from_utf8_lossy(&out.stderr).into_owned();
	assert!(out.status.success(), "{err}");
	(
		String::from_utf8(out.stdout).unwrap(),
		err,
		std::fs::read_to_string(repo.join("report.json")).unwrap(),
	)
}

/// SwoleSim counts what setup allocates from a file it reads in the same pass as the count; a
/// socket a measured call makes reads nothing in, so its benchmark counts.
#[test]
fn counts_setup_allocations_from_a_file_setup_reads() {
	let repo = scratch("heap-pass");
	let cache = scratch("heap-pass-cache");
	reader(&repo);
	let manifest = repo.join("a/Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(&manifest, text + "\n[[bench]]\nname = \"more\"\nharness = false\n").unwrap();
	std::fs::write(
		repo.join("a/benches/more.rs"),
		r#"fn heap_fixture() -> Vec<u8> {
	vec![0; std::fs::read_to_string("heap-size.txt").unwrap().parse().unwrap()]
}

#[swole::bench(setup = heap_fixture)]
fn heap_only(input: &[u8]) -> usize {
	std::hint::black_box(input).len()
}

#[swole::bench]
fn socketed() -> bool {
	std::os::unix::net::UnixDatagram::unbound().is_ok()
}

fn main() {
	swole::main();
}
"#,
	)
	.unwrap();
	let size = repo.join("a/heap-size.txt");
	std::fs::write(&size, "128").unwrap();
	let heap_name = "a/benches/more.rs::heap_only";
	let setup_bytes = |name: &str| {
		let (_, _, report) = selected(&repo, &cache, &[name]);
		let report: serde_json::Value = serde_json::from_str(&report).unwrap();
		report["benchmarks"][name]["head"]["setup_bytes"].clone()
	};
	assert_eq!(setup_bytes(heap_name)["value"], 128);
	std::fs::write(&size, "512").unwrap();
	assert_eq!(setup_bytes(heap_name)["value"], 512);
	selected(&repo, &cache, &["a/benches/more.rs::socketed"]);
}

#[test]
fn doctor_reports_each_check_and_changes_nothing() {
	let dir = scratch("doctor");
	// Its cache is the scratch checkout, which the probes leave as empty as they found it.
	let run = |args: &[&str]| {
		Command::new(env!("CARGO_BIN_EXE_swole"))
			.arg("doctor")
			.args(args)
			.current_dir(&*dir)
			.env("XDG_CACHE_HOME", &*dir)
			.output()
			.unwrap()
	};
	let out = run(&["--json"]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let doctor: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(doctor["schema_version"], 4, "{doctor}");
	assert!(doctor["executable"]["path"].is_string(), "{doctor}");
	let checks = doctor["checks"].as_array().unwrap();
	let names: Vec<&str> = checks.iter().map(|check| check["name"].as_str().unwrap()).collect();
	for name in [
		"bench_counters",
		"sampling",
		"sim_cpu_features",
		"stack_limit",
		"tmp_exec",
		"test_sandbox",
		"test_io_uring",
	] {
		assert!(names.contains(&name), "{name}: {doctor}");
	}
	assert!(!names.contains(&"objdump"), "{doctor}");
	let mut degraded = Vec::new();
	for check in checks {
		let state = check["state"].as_str().unwrap();
		assert!(
			["available", "denied", "unsupported", "indeterminate"].contains(&state),
			"{check}"
		);
		assert!(!check["unlocks"].as_str().unwrap().is_empty(), "{check}");
		// A denied check is one the host can grant, so it says how.
		if state == "denied" {
			assert!(!check["fix"].as_array().unwrap().is_empty(), "{check}");
		}
		if state != "available" {
			degraded.push(check["name"].clone());
		}
	}
	assert_eq!(doctor["degraded"], serde_json::Value::from(degraded), "{doctor}");
	// SwoleSim's guest CPUID needs nothing of the host's beyond its own.
	let features = checks.iter().find(|check| check["name"] == "sim_cpu_features").unwrap();
	assert_ne!(features["state"], "indeterminate", "{features}");
	assert!(!features["affects"].as_array().unwrap().is_empty(), "{features}");
	// The text form names every check too.
	let text = run(&[]);
	assert!(text.status.success(), "{}", String::from_utf8_lossy(&text.stderr));
	let text = String::from_utf8(text.stdout).unwrap();
	assert!(names.iter().all(|name| text.contains(name)), "{text}");
	assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
	assert!(!run(&["--yaml"]).status.success());
}

#[test]
fn swolesim_rejects_constant_returns_but_keeps_tiny_work() {
	let repo = scratch("constant-return");
	checkout(&repo, repo.name());
	std::fs::write(
		repo.join("a/benches/x.rs"),
		r#"
use std::sync::atomic::{AtomicU64, Ordering};

#[swole::bench]
fn folded_sum() -> u64 { (0..1000u64).sum() }

#[swole::bench]
fn folded_trim() -> &'static str { " a ".trim() }

#[swole::bench]
fn folded_sqrt() -> f64 { (1.0f64 + 2.0).sqrt() }

fn input() -> u64 { 42 }

#[swole::bench(setup = input)]
fn folded_zero(_: &u64) -> usize { 0 }

#[swole::bench]
fn opaque_sum() -> u64 { (0..swole::black_box(1000u64)).sum() }

#[swole::bench(setup = input)]
fn encode(n: u64) -> [u8; 8] { n.to_be_bytes() }

#[swole::bench(setup = input)]
fn clear(out: &mut u64) { *out = 0; }

static VALUE: AtomicU64 = AtomicU64::new(0);

#[swole::bench]
fn atomic_read() -> u64 { VALUE.load(Ordering::Relaxed) }

fn main() {
	// Keep a real writer so LLVM cannot replace the load with an immediate.
	VALUE.store(swole::black_box(42), Ordering::Relaxed);
	swole::main();
}
"#,
	)
	.unwrap();
	for name in [
		"folded_sum",
		"folded_trim",
		"folded_sqrt",
		"folded_zero",
		"opaque_sum",
		"encode",
		"clear",
		"atomic_read",
	] {
		let label = format!("a/benches/x.rs::{name}");
		for args in [&["sim", "--filter", &label][..], &["inspect", &label][..]] {
			let output = common::fixture()
				.current_dir(&*repo)
				.args(args)
				.args(["--bench", "x"])
				.output()
				.unwrap();
			let err = String::from_utf8_lossy(&output.stderr);
			if name.starts_with("folded_") {
				assert!(!output.status.success(), "{args:?}: unexpectedly succeeded");
				assert!(
					err.contains(&format!("{label:?}: body folded to returning a constant"))
						&& err.contains("swole::black_box"),
					"{args:?}: {err}"
				);
			} else {
				assert!(output.status.success(), "{args:?}: {err}");
			}
		}
	}
}

#[test]
fn swolesim_repeats_and_measures_heap_in_one_pass() {
	let repo = scratch("swolesim");
	reader(&repo);
	// A function returning 43, which a benchmark reads over its own translated code.
	#[cfg(target_arch = "x86_64")]
	let code: &[u8] = &[0xb8, 43, 0, 0, 0, 0xc3]; // mov eax, 43; ret
	#[cfg(target_arch = "aarch64")]
	let code: &[u8] = &[0x60, 5, 0x80, 0x52, 0xc0, 3, 0x5f, 0xd6]; // mov w0, #43; ret
	std::fs::write(repo.join("a/code.bin"), code).unwrap();
	std::fs::write(
		repo.join("a/benches/e.rs"),
		r#"use std::hint::black_box;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;

#[swole::bench]
fn empty() {}

#[swole::bench]
#[unsafe(naked)]
extern "C" fn framed() {
	#[cfg(target_arch = "aarch64")]
	// SAFETY: the empty frame restores x29, x30 and sp.
	std::arch::naked_asm!("bti c", "stp x29, x30, [sp, #-16]!", "mov x29, sp", "ldp x29, x30, [sp], #16", "ret");
	#[cfg(target_arch = "x86_64")]
	// SAFETY: the empty frame restores rbp and the return slot.
	std::arch::naked_asm!("endbr64", "push rbp", "mov rbp, rsp", "pop rbp", "ret");
}

#[swole::bench(args = [7])]
fn discarded(n: u64) {
	let _ = (0..n).fold(0u64, u64::wrapping_add);
}

// Count independently of rustc's optimizer, including a repeated recursive return site.
#[swole::bench(args = [4])]
#[unsafe(naked)]
extern "C" fn recursive(_: u64) -> u64 {
	#[cfg(target_arch = "aarch64")]
	// SAFETY: AAPCS64 passes the depth in x0. Each call saves it beside its return address.
	std::arch::naked_asm!(
		"cbz x0, 2f", "stp x0, x30, [sp, #-16]!", "sub x0, x0, #1", "bl {this}",
		"ldp x1, x30, [sp], #16", "add x0, x0, x1", "ret",
		"2:", "mov x0, xzr", "ret",
		this = sym recursive,
	);
	#[cfg(target_arch = "x86_64")]
	// SAFETY: SysV passes the depth in rdi. Each call saves it, keeping the stack aligned.
	std::arch::naked_asm!(
		"test rdi, rdi", "jz 2f", "push rdi", "dec rdi", "call {this}",
		"pop rdi", "add rax, rdi", "ret",
		"2:", "xor eax, eax", "ret",
		this = sym recursive,
	);
}

#[swole::bench(args = [42])]
#[unsafe(naked)]
extern "C" fn leaf(_: u32) -> u32 {
	#[cfg(target_arch = "aarch64")]
	// SAFETY: AAPCS64 passes the input in w0 and returns it there.
	std::arch::naked_asm!("mov w0, w0", "ret");
	#[cfg(target_arch = "x86_64")]
	// SAFETY: SysV passes the input in edi and returns it in eax.
	std::arch::naked_asm!("mov eax, edi", "ret");
}

#[swole::bench(args = [42])]
#[unsafe(naked)]
extern "C" fn tail(_: u32) -> u32 {
	#[cfg(target_arch = "aarch64")]
	// SAFETY: leaf has the same ABI and returns to our caller.
	std::arch::naked_asm!("b {leaf}", leaf = sym leaf);
	#[cfg(target_arch = "x86_64")]
	// SAFETY: leaf has the same ABI and returns to our caller.
	std::arch::naked_asm!("jmp {leaf}", leaf = sym leaf);
}

type Input = (Option<Vec<u8>>, Option<Vec<u8>>);

fn setup() -> Input {
	let extra = std::env::var("SIM_FIXTURE_EXTRA").map_or(0, |s| s.len());
	let mut size = [0];
	std::fs::File::open("fixture.bin").unwrap().read_exact(&mut size).unwrap();
	let len = usize::from(size[0]) + extra;
	(Some(vec![0; len]), Some(vec![1; len]))
}

#[swole::bench(setup = setup)]
fn dropped(input: &mut Input) -> usize {
	assert_eq!(black_box(2.0_f64) / black_box(3.0), 2.0 / 3.0);
	let data = black_box(input.0.take().or_else(|| input.1.take()).unwrap());
	let len = data.len();
	drop(data);
	let made = black_box(vec![2; 31]);
	black_box(made).len() + len
}

#[swole::bench]
#[inline(never)]
fn getenv() -> Option<String> {
	std::env::var("SIM_UNPINNED").ok()
}

#[swole::bench]
#[inline(never)]
fn direct() -> u8 {
	black_box(read_array())
}

#[inline(never)]
fn read_array() -> u8 {
	use std::ffi::{CStr, c_char};
	unsafe extern "C" { static environ: *const *const c_char; }
	// SAFETY: the launch gives the guest at least one NUL-terminated variable.
	unsafe { CStr::from_ptr(*environ).to_bytes()[0] }
}

#[inline(never)]
fn priority() -> i64 {
	let result;
	#[cfg(target_arch = "aarch64")]
	// SAFETY: Linux ARM64 getpriority(PRIO_PROCESS, 0) takes no pointers.
	unsafe {
		std::arch::asm!("svc #0", in("x8") 141_i64, inlateout("x0") 0_i64 => result, in("x1") 0, options(nostack));
	}
	#[cfg(target_arch = "x86_64")]
	// SAFETY: Linux x86-64 getpriority(PRIO_PROCESS, 0) takes no pointers.
	unsafe {
		std::arch::asm!("syscall", inlateout("rax") 140_i64 => result,
			in("rdi") 0, in("rsi") 0, out("rcx") _, out("r11") _, options(nostack));
	}
	result
}

#[swole::bench]
fn unsupported() -> i64 {
	priority()
}

#[cfg(target_arch = "x86_64")]
#[inline(never)]
fn masked_load(data: &[u8; 64]) {
	// SAFETY: the whole load is in bounds. This fixture exercises the AVX-512
	// masked-load path on hosts that expose AVX-512 to SwoleSim.
	unsafe {
		std::arch::asm!("kmovq k1, rax", "vmovdqu32 zmm0 {{k1}}, [rdi]", in("rax") -1_i64, in("rdi") data,
			out("zmm0") _, options(nostack, readonly));
	}
}

#[cfg(target_arch = "x86_64")]
#[swole::bench]
fn avx512() {
	masked_load(&[0; 64]);
}

#[cfg(target_arch = "x86_64")]
#[inline(never)]
fn evex_non_elementwise(data: &[u8; 16]) {
	// SAFETY: the source and destination registers are scratch, and the memory operand is in bounds.
	unsafe {
		std::arch::asm!(
			"vinserti32x4 zmm0 {{k1}}, zmm1, [rdi], 2",
			in("rdi") data,
			out("zmm0") _,
			out("zmm1") _,
			options(nostack, readonly),
		);
	}
}

#[cfg(target_arch = "x86_64")]
#[swole::bench]
fn evex_refusal() {
	evex_non_elementwise(&[0; 16]);
}

#[swole::bench]
fn spawn() -> u64 {
	std::thread::spawn(|| 1).join().unwrap()
}

#[swole::bench]
fn exec() {
	panic!("cannot exec true: {}", std::process::Command::new("true").exec());
}

#[swole::bench]
fn fork_exec() -> i32 {
	// PATH finds true where /bin/true does not exist, such as on NixOS.
	let file = c"true";
	let args = [file.as_ptr(), std::ptr::null()];
	// SAFETY: the child either replaces itself with true or exits, and the parent waits for it.
	let pid = unsafe { fork() };
	assert!(pid >= 0);
	if pid == 0 {
		// SAFETY: all pointers remain live through the call and the child exits on failure.
		unsafe {
			execvp(file.as_ptr(), args.as_ptr());
			_exit(127);
		}
	}
	let mut status = 0;
	// SAFETY: status points to writable storage and pid is the child returned above.
	assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
	assert_eq!(status, 0);
	status
}

static HANDLED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static GUARD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C" {
	fn fork() -> i32;
	fn execvp(file: *const std::ffi::c_char, args: *const *const std::ffi::c_char) -> i32;
	fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
	fn _exit(status: i32) -> !;
	fn signal(signal: i32, handler: usize) -> usize;
	fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
	fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
	fn munmap(addr: *mut u8, len: usize) -> i32;
	fn gettid() -> i32;
}

/// Counts each signal, and opens the guard page a store faulted on.
extern "C" fn on_signal(signal: i32, info: *const u64, _: *mut u8) {
	HANDLED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
	if signal == 11 {
		// SAFETY: a SIGSEGV's siginfo holds the faulting address in its third word.
		let addr = unsafe { *info.add(2) } as usize;
		assert_eq!(addr, GUARD.load(std::sync::atomic::Ordering::Relaxed));
		// SAFETY: the guard page is this benchmark's own mapping.
		assert_eq!(unsafe { mprotect(addr as *mut u8, 4096, 3) }, 0);
	}
}

#[swole::bench]
fn signals() {
	use std::sync::atomic::Ordering::Relaxed;
	let (mut sent, mut stored) = ([0u64; 2], [0u64; 2]);
	// SAFETY: the handlers touch only the statics and the guard page, which the call maps and
	// unmaps; each asm block declares what it clobbers.
	unsafe {
		signal(10, on_signal as *const () as usize);
		signal(11, on_signal as *const () as usize);
		let guard = mmap(std::ptr::null_mut(), 4096, 0, 0x22, -1, 0);
		GUARD.store(guard as usize, Relaxed);
		// A raw tkill's SIGUSR1 runs its handler before the next instruction, which finds the
		// registers the handler's frame and its call overwrite as they were.
		#[cfg(target_arch = "aarch64")]
		std::arch::asm!(
			"mov x9, #0x5157", "fmov d1, x9", "svc #0", "mov {kept}, x9", "fmov {vector}, d1",
			kept = out(reg) sent[0], vector = out(reg) sent[1],
			in("x8") 130u64, inlateout("x0") u64::from(gettid() as u32) => _, in("x1") 10u64,
			out("x9") _, out("v1") _,
		);
		#[cfg(target_arch = "x86_64")]
		std::arch::asm!(
			"mov rdx, 0x5157", "movq xmm1, rdx", "syscall", "mov {kept}, rdx", "movq {vector}, xmm1",
			kept = out(reg) sent[0], vector = out(reg) sent[1],
			inlateout("rax") 200u64 => _, in("rdi") gettid(), in("rsi") 10,
			out("rdx") _, out("rcx") _, out("r11") _, out("xmm1") _,
		);
		// The store faults on the guard page, and runs again once the handler opens it.
		#[cfg(target_arch = "aarch64")]
		std::arch::asm!(
			"mov x9, #0x1234", "fmov d2, x9", "strb {seven:w}, [{guard}]", "mov {kept}, x9", "fmov {vector}, d2",
			guard = in(reg) guard, seven = in(reg) 7u64,
			kept = lateout(reg) stored[0], vector = lateout(reg) stored[1],
			out("x9") _, out("v2") _,
		);
		#[cfg(target_arch = "x86_64")]
		std::arch::asm!(
			"mov rdi, 0x1234", "movq xmm2, rdi", "mov byte ptr [rsi], 7", "mov {kept}, rdi", "movq {vector}, xmm2",
			in("rsi") guard, kept = out(reg) stored[0], vector = out(reg) stored[1],
			out("rdi") _, out("xmm2") _,
		);
		assert_eq!(guard.read_volatile(), 7);
		assert_eq!(mprotect(guard, 4096, 0), 0);
		// A faulting pair writes back its base only once, when it runs again.
		#[cfg(target_arch = "aarch64")]
		{
			let mut end = guard;
			std::arch::asm!("stp {a}, {b}, [{at}], #16", a = in(reg) sent[0], b = in(reg) sent[1], at = inout(reg) end);
			assert_eq!(end, guard.add(16));
		}
		// A faulting REP hasn't emitted its operand trace yet. Roll back only the words
		// already written, then count the copy once the handler opens the page.
		#[cfg(target_arch = "x86_64")]
		std::arch::asm!(
			"rep movsb",
			inout("rdi") guard => _, inout("rsi") sent.as_ptr() => _, inout("rcx") 8usize => _,
		);
		assert_eq!(guard.cast::<u64>().read_volatile(), 0x5157);
		assert_eq!(munmap(guard, 4096), 0);
		signal(10, 0);
		signal(11, 0);
	}
	assert_eq!((sent, stored), ([0x5157; 2], [0x1234; 2]));
	assert_eq!(HANDLED.swap(0, Relaxed), 3);
}

#[expect(unconditional_recursion)]
fn recurse(depth: u64) -> u64 {
	let frame = black_box([depth; 64]);
	frame[0] + recurse(depth + 1)
}

/// Overflows a small thread stack onto its guard page, which std's handler reports on its
/// alternate stack before it aborts.
#[swole::bench]
fn overflow() -> u64 {
	std::thread::Builder::new().stack_size(64 << 10).spawn(|| recurse(0)).unwrap().join().unwrap()
}

struct Worker {
	send: std::sync::mpsc::Sender<u64>,
	recv: std::sync::mpsc::Receiver<u64>,
}

fn worker() -> Worker {
	let (send, work) = std::sync::mpsc::channel::<u64>();
	let (done, recv) = std::sync::mpsc::channel();
	std::thread::spawn(move || {
		for n in work {
			done.send((0..n).map(black_box).sum()).unwrap();
		}
	});
	Worker { send, recv }
}

#[swole::bench(setup = worker)]
fn handed(worker: &Worker) -> u64 {
	worker.send.send(10_000).unwrap();
	worker.recv.recv().unwrap()
}

#[swole::bench]
#[inline(never)]
fn file() -> bool {
	std::path::Path::new("fixture.bin").exists()
}

fn reader() -> std::fs::File {
	std::fs::File::open("fixture.bin").unwrap()
}

#[swole::bench(setup = reader)]
#[inline(never)]
fn measured_read(file: &mut std::fs::File) -> u8 {
	let mut buf = [0];
	file.read_exact(&mut buf).unwrap();
	buf[0]
}

#[swole::bench]
fn executable_path() -> std::path::PathBuf {
	std::env::current_exe().unwrap()
}

/// Writes, renames, truncates, reads back and removes a fixture of its own, and binds and connects
/// a socket, leaving nothing behind.
fn wrote() -> [u8; 2] {
	use std::io::{Seek as _, Write as _};
	use std::os::unix::net::UnixDatagram;
	std::fs::create_dir("written").unwrap();
	std::fs::write("written/a", b"abc").unwrap();
	std::fs::rename("written/a", "written/b").unwrap();
	let mut file = std::fs::OpenOptions::new().read(true).write(true).open("written/b").unwrap();
	file.set_len(2).unwrap();
	file.write_all(b"x").unwrap();
	file.rewind().unwrap();
	let mut back = [0; 2];
	file.read_exact(&mut back).unwrap();
	let bound = UnixDatagram::bind("written/socket").unwrap();
	UnixDatagram::unbound().unwrap().connect("written/socket").unwrap();
	drop(bound);
	std::fs::remove_file("written/socket").unwrap();
	std::fs::remove_file("written/b").unwrap();
	std::fs::remove_dir("written").unwrap();
	back
}

#[swole::bench(setup = wrote)]
fn setup_writes(back: &[u8; 2]) -> u8 {
	black_box(back[0])
}

unsafe extern "C" {
	fn fstat(fd: i32, output: *mut u8) -> i32;
}

/// The kernel's `struct stat` length, where its mode is, and its `struct statfs` length.
#[cfg(target_arch = "x86_64")]
const STAT: (usize, usize, usize) = (144, 24, 120);
#[cfg(target_arch = "aarch64")]
const STAT: (usize, usize, usize) = (128, 16, 120);

fn stdio_stat_setup() -> u64 {
	let mut output = [0u8; STAT.0];
	// SAFETY: the output holds the guest's stat, and fd 1 is inherited.
	unsafe { assert_eq!(fstat(1, output.as_mut_ptr()), 0) };
	u64::from_ne_bytes(output[STAT.1..STAT.1 + 8].try_into().unwrap())
}

#[swole::bench(setup = stdio_stat_setup)]
fn stdio_stat(input: &u64) -> u64 {
	black_box(*input)
}

fn stdio_metadata_setup() -> u64 {
	use std::os::fd::FromRawFd as _;
	// SAFETY: SwoleSim's guest owns fd 1 for the launch lifetime. ManuallyDrop prevents closing it.
	let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
	file.metadata().unwrap().len()
}

/// Everything a duplicate of stdout shows: its whole stat, and its filesystem's type.
fn stdio_dup_setup() -> Vec<u8> {
	use std::os::fd::{AsRawFd as _, BorrowedFd};
	unsafe extern "C" {
		fn fstatfs(fd: i32, output: *mut u8) -> i32;
	}
	// SAFETY: fd 1 is inherited and stays open.
	let copy = unsafe { BorrowedFd::borrow_raw(1) }.try_clone_to_owned().unwrap();
	let mut output = vec![0u8; STAT.0 + STAT.2];
	// SAFETY: the output holds a stat and then a statfs.
	unsafe {
		assert_eq!(fstat(copy.as_raw_fd(), output.as_mut_ptr()), 0);
		assert_eq!(fstatfs(copy.as_raw_fd(), output[STAT.0..].as_mut_ptr()), 0);
	}
	// The mode, links, size, and block size of an empty pipe, whoever captures the stream.
	assert_eq!(output[STAT.1..STAT.1 + 4], 0o010600u32.to_ne_bytes());
	assert_eq!(output[48..64], [0u64.to_ne_bytes(), 4096u64.to_ne_bytes()].concat());
	assert_eq!(output[STAT.0..STAT.0 + 8], 0x5049_5045u64.to_ne_bytes());
	output
}

#[swole::bench(setup = stdio_dup_setup)]
fn stdio_dup(input: &Vec<u8>) -> u64 {
	black_box(input).iter().map(|&byte| u64::from(byte)).sum()
}

#[swole::bench(setup = stdio_metadata_setup)]
fn stdio_metadata(input: &u64) -> u64 {
	black_box(*input)
}

#[swole::bench]
fn socketed() -> bool {
	std::os::unix::net::UnixDatagram::unbound().is_ok()
}

unsafe extern "C" {
	fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
}

#[swole::bench(args = [1, 2, 3])]
fn pinned(mask: u64) -> i32 {
	// SAFETY: a one-word mask.
	unsafe { sched_setaffinity(0, 8, &mask) }
}

fn opened() -> std::fs::File {
	std::fs::File::create("written.txt").unwrap()
}

#[swole::bench(setup = opened)]
fn measured_write(file: &mut std::fs::File) {
	std::io::Write::write_all(file, b"x").unwrap();
}

#[swole::bench]
fn measured_create() {
	std::fs::write("written.txt", b"x").unwrap();
}

#[swole::bench]
fn measured_mkdir() {
	std::fs::create_dir("written").unwrap();
}

#[swole::bench]
fn measured_bind() -> bool {
	std::os::unix::net::UnixDatagram::bind("written.socket").is_ok()
}

#[swole::bench]
fn inet() -> bool {
	std::net::UdpSocket::bind("0.0.0.0:0").is_ok()
}

#[swole::bench]
fn outside() -> bool {
	std::net::UdpSocket::bind("[::1]:0").unwrap().send_to(b"x", "[2001:db8::1]:80").is_ok()
}

unsafe extern "C" {
	fn pipe(fds: *mut i32) -> i32;
	fn fcntl(fd: i32, op: i32, ...) -> i32;
}

/// A pipe setup makes non-blocking, whose reads would return what the host's timing left in it.
fn nonblocking_pipe() -> i32 {
	let mut fds = [0; 2];
	// SAFETY: room for both descriptors; F_SETFL (4) takes O_NONBLOCK (0o4000).
	unsafe {
		assert_eq!(pipe(fds.as_mut_ptr()), 0);
		fcntl(fds[0], 4, 0o4000)
	}
}

#[swole::bench(setup = nonblocking_pipe)]
fn nonblocking(set: &i32) -> i32 {
	*set
}

/// A private anonymous page, readable, writable and executable, holding `code`.
fn writable_code(code: &[u8]) -> *mut u8 {
	// SAFETY: maps a fresh page, then writes the code within it.
	unsafe {
		let page = mmap(std::ptr::null_mut(), 4096, 7, 0x22, -1, 0);
		assert_ne!(page as isize, -1);
		page.copy_from_nonoverlapping(code.as_ptr(), code.len());
		page
	}
}

/// A function returning `value`, whose code is the same bytes but for it.
fn returning(value: u8) -> Vec<u8> {
	#[cfg(target_arch = "x86_64")]
	return vec![0xb8, value, 0, 0, 0, 0xc3]; // mov eax, imm32; ret
	#[cfg(target_arch = "aarch64")] // movz w0, #imm16; ret
	return [0x5280_0000 | u32::from(value) << 5, 0xd65f_03c0].map(u32::to_le_bytes).concat();
}

// Writable code patched as it runs, by itself and from outside: each call runs the latest bytes.
#[swole::bench]
fn patched_code() -> i32 {
	// The store rewrites the next instruction's immediate before it runs. `patch` is the store's
	// own immediate, and its byte to return 44.
	// mov byte ptr [rip + 1], 43; mov eax, 42; ret
	#[cfg(target_arch = "x86_64")]
	let (code, patch) = ([[0xc6, 0x05, 1, 0, 0, 0, 43].as_slice(), &returning(42)].concat(), (6, 44));
	// movz w2, #0x60; adr x1, .+8; strb w2, [x1]; movz w0, #42; ret, whose immediate starts at bit 5.
	#[cfg(target_arch = "aarch64")]
	let (code, patch) = (
		[[0x5280_0c02u32, 0x1000_0041, 0x3900_0022].map(u32::to_le_bytes).concat(), returning(42)].concat(),
		(1, 0x10),
	);
	let page = writable_code(&code);
	// SAFETY: the page holds a function returning its patched immediate.
	unsafe {
		let f: extern "C" fn() -> i32 = std::mem::transmute(page);
		assert_eq!(f(), 43);
		// What the first instruction stores, rewritten once both were translated.
		*page.add(patch.0) = patch.1;
		assert_eq!(f(), 44);
		let sum = f() + black_box(f());
		assert_eq!(munmap(page, 4096), 0);
		sum
	}
}

// The kernel's read over translated writable code, which the next call runs.
fn read_code_setup() -> usize {
	let page = writable_code(&returning(42));
	// SAFETY: the page holds `returning`'s function, before and after the read.
	unsafe {
		let f: extern "C" fn() -> i32 = std::mem::transmute(page);
		assert_eq!(f(), 42);
		let code = std::slice::from_raw_parts_mut(page, returning(42).len());
		std::fs::File::open("code.bin").unwrap().read_exact(code).unwrap();
		assert_eq!(f(), 43);
	}
	page as usize
}

#[swole::bench(setup = read_code_setup)]
fn read_code(page: &mut usize) -> i32 {
	// SAFETY: the setup's page holds a function returning 43.
	let f: extern "C" fn() -> i32 = unsafe { std::mem::transmute(*page) };
	f()
}

// Write-then-protect JIT code: each rewrite must run, never a stale translation of the last.
#[swole::bench]
fn jit_code() -> i32 {
	// SAFETY: the page holds `returning`'s function whenever it is executable.
	unsafe {
		let page = mmap(std::ptr::null_mut(), 4096, 3, 0x22, -1, 0);
		assert_ne!(page as isize, -1);
		let mut sum = 0;
		for value in [42u8, 43] {
			assert_eq!(mprotect(page, 4096, 3), 0);
			let code = returning(value);
			page.copy_from_nonoverlapping(code.as_ptr(), code.len());
			assert_eq!(mprotect(page, 4096, 5), 0);
			let f: extern "C" fn() -> i32 = std::mem::transmute(page);
			assert_eq!(f(), i32::from(value));
			sum += f();
		}
		assert_eq!(munmap(page, 4096), 0);
		sum
	}
}

// What glibc reads from the guest's CPU: the simulated caches, on every host.
#[swole::bench]
fn cache_geometry() -> [i64; 10] {
	unsafe extern "C" {
		fn sysconf(name: i32) -> i64;
	}
	// SAFETY: _SC_LEVEL1_ICACHE_SIZE through _SC_LEVEL3_CACHE_SIZE.
	let got = std::array::from_fn(|i| unsafe { sysconf(185 + i as i32) });
	// ARM64's CTR_EL0 holds the L1 line sizes alone.
	#[cfg(target_arch = "aarch64")]
	assert_eq!(got, [0, 0, 64, 0, 0, 64, 0, 0, 0, 0]);
	#[cfg(target_arch = "x86_64")]
	{
		// glibc leaves the L1 instruction cache's ways unread on Intel, and reads no L3 as 0 or -1.
		let [i_size, _, i_line, d_size, d_ways, d_line, l2_size, l2_ways, l2_line, l3_size] = got;
		assert_eq!(
			[i_size, i_line, d_size, d_ways, d_line, l2_size, l2_ways, l2_line],
			[32768, 64, 32768, 8, 64, 8 << 20, 16, 64],
			"{got:?}"
		);
		assert!(l3_size <= 0, "{got:?}");
	}
	got
}

// The same instructions around one REP string instruction each, so their counts differ by its
// iterations alone. DST starts as SRC, which a copy keeps: a 1 at index 100 for `repne scasb`.
#[cfg(target_arch = "x86_64")]
static SRC: [u8; 4096] = {
	let mut a = [0; 4096];
	a[100] = 1;
	a
};
#[cfg(target_arch = "x86_64")]
static mut DST: [u8; 4096] = SRC;

#[cfg(target_arch = "x86_64")]
macro_rules! rep {
	($name:ident, $dir:literal, $op:literal, $count:literal, $off:literal) => {
		#[swole::bench]
		fn $name() -> u64 {
			let left: u64;
			let (src, dst) = (black_box(SRC.as_ptr()), black_box(&raw mut DST).cast::<u8>());
			// SAFETY: the operation stays within SRC and DST, and leaves DF clear.
			unsafe {
				std::arch::asm!(
					$dir,
					"lea rsi, [rsi + {off}]",
					"lea rdi, [rdi + {off}]",
					"mov eax, 1",
					"mov ecx, {count}",
					$op,
					"cld",
					off = const $off,
					count = const $count,
					inout("rsi") src => _,
					inout("rdi") dst => _,
					out("rax") _,
					out("rcx") left,
				);
			}
			left
		}
	};
}
#[cfg(target_arch = "x86_64")]
rep!(rep_forward, "cld", "rep movsb", 4096, 0);
#[cfg(target_arch = "x86_64")]
rep!(rep_backward, "std", "rep movsb", 4096, 4095);
#[cfg(target_arch = "x86_64")]
rep!(rep_empty, "cld", "rep movsb", 0, 0);
#[cfg(target_arch = "x86_64")]
rep!(rep_scan, "cld", "repne scasb", 4096, 0);

#[cfg(target_arch = "x86_64")]
static TABLE: [u32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
#[cfg(target_arch = "x86_64")]
static INDICES: [u32; 8] = [0, 2, 4, 6, 8, 10, 12, 14];

#[cfg(target_arch = "x86_64")]
macro_rules! gather {
	($name:ident, $mask:ident, $expected:ident) => {
		#[swole::bench]
		fn $name() -> [u32; 8] {
			let mut out = [0u32; 8];
			if std::is_x86_feature_detected!("avx2") {
				let mask = black_box(&$mask);
				// SAFETY: AVX2 is present, and every index is within TABLE.
				unsafe {
					std::arch::asm!(
						"vmovdqu ymm1, [{indices}]",
						"vmovdqu ymm2, [{mask}]",
						"vpxor ymm0, ymm0, ymm0",
						"vpgatherdd ymm0, [{table} + ymm1 * 4], ymm2",
						"vpmaskmovd ymm3, ymm2, [{table}]",
						"vmovdqu [{out}], ymm0",
						"vzeroupper",
						indices = in(reg) INDICES.as_ptr(),
						mask = in(reg) mask.as_ptr(),
						table = in(reg) TABLE.as_ptr(),
						out = in(reg) out.as_mut_ptr(),
						out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _,
					);
				}
				assert_eq!(out, *black_box(&$expected));
			}
			out
		}
	};
}
#[cfg(target_arch = "x86_64")]
const ON: u32 = 1 << 31;
#[cfg(target_arch = "x86_64")]
static THREE: [u32; 8] = [ON, 0, ON, 0, 0, 0, 0, ON];
#[cfg(target_arch = "x86_64")]
static NONE: [u32; 8] = [0; 8];
#[cfg(target_arch = "x86_64")]
static GATHERED: [u32; 8] = [0, 0, 4, 0, 0, 0, 0, 14];
#[cfg(target_arch = "x86_64")]
gather!(gather_three, THREE, GATHERED);
#[cfg(target_arch = "x86_64")]
gather!(gather_none, NONE, NONE);

#[swole::bench]
fn low_mappings() -> u8 {
	unsafe extern "C" {
		fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
		fn munmap(addr: *mut u8, len: usize) -> i32;
	}
	let old_scratch = 0x6000_0000 as *mut u8;
	// SAFETY: both pages are private anonymous mappings; use them only after checking mmap.
	unsafe {
		let fixed = mmap(old_scratch, 4096, 3, 0x32, -1, 0);
		// x86-64's MAP_32BIT, which no other architecture has, promises a low address.
		let flags = if cfg!(target_arch = "x86_64") { 0x62 } else { 0x22 };
		let low = mmap(std::ptr::null_mut(), 4096, 3, flags, -1, 0);
		assert_eq!(fixed, old_scratch);
		assert!(low.addr() != usize::MAX && low != fixed);
		assert!(cfg!(not(target_arch = "x86_64")) || low.addr() < 1 << 31);
		fixed.write_volatile(7);
		low.write_volatile(11);
		let result = fixed.read_volatile() + low.read_volatile();
		assert_eq!(munmap(low, 4096), 0);
		assert_eq!(munmap(fixed, 4096), 0);
		result
	}
}

#[swole::bench]
fn short_loop_branches() {
	let mut result: u32;
	// SAFETY: the loop only changes its declared outputs and flags.
	unsafe {
		#[cfg(target_arch = "aarch64")]
		std::arch::asm!(
			"mov {n:w}, wzr", "mov {left:w}, #3", "2:", "add {n:w}, {n:w}, #1", "sub {left:w}, {left:w}, #1",
			"cbnz {left:w}, 2b", "mov {left:w}, #4", "3:", "add {n:w}, {n:w}, #1", "subs {left:w}, {left:w}, #1",
			"b.ne 3b",
			n = out(reg) result, left = out(reg) _, options(nomem, nostack),
		);
		#[cfg(target_arch = "x86_64")]
		std::arch::asm!(
			"xor eax, eax", "mov ecx, 3", "2:", "lea eax, [eax + 1]", "loope 2b",
			"mov ecx, 4", "test ecx, ecx", "3:", "lea eax, [eax + 1]", "loopne 3b",
			out("eax") result, out("ecx") _, options(nomem, nostack),
		);
	}
	assert_eq!(result, 7);
}

#[swole::bench]
fn absolute_sleep() {
	use std::time::{Duration, SystemTime, UNIX_EPOCH};
	unsafe extern "C" {
		fn clock_nanosleep(clock: i32, flags: i32, deadline: *const [i64; 2], remain: *mut [i64; 2]) -> i32;
	}
	let clock = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
	let now = clock();
	let deadline = now + Duration::from_secs(2);
	let sleep = |deadline: Duration| {
		let ts = [deadline.as_secs() as i64, deadline.subsec_nanos() as i64];
		// SAFETY: ts is an initialized 64-bit Linux timespec. Absolute sleep ignores remain.
		let result = unsafe { clock_nanosleep(0, 1, &ts, std::ptr::null_mut()) };
		assert_eq!(result, 0);
	};
	sleep(deadline);
	let later = clock();
	assert_eq!(later - deadline, Duration::from_micros(1));
	sleep(now);
	assert_eq!(clock() - later, Duration::from_micros(1));
}

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let exe = env!("CARGO_BIN_EXE_swole");
	let label = |name: &str| format!("a/benches/e.rs::{name}");
	let run_many = |names: &[&str], aslr: bool, value: &str, static_reloc: bool, tag: &str| {
		let selected = format!("selected-{tag}");
		let report_file = format!("report-{tag}.json");
		let jobs = if matches!(tag, "zygote-edge" | "static-zygote") {
			["--jobs", "2"].as_slice()
		} else {
			&[]
		};
		let list = names
			.iter()
			.map(|name| format!("{}\n", label(name)))
			.collect::<String>();
		std::fs::write(repo.join(&selected), &list).unwrap();
		let mut command = if aslr {
			Command::new(exe)
		} else {
			let mut command = Command::new("setarch");
			command.args([std::env::consts::ARCH, "--addr-no-randomize", exe]);
			command
		};
		if static_reloc || tag == "static-zygote" {
			common::clean_cargo_env(&mut command);
			let mut flags = if static_reloc {
				"-C relocation-model=static".to_owned()
			} else {
				"-Ctarget-feature=+crt-static".to_owned()
			};
			if tag == "static-zygote"
				&& let Ok(path) = std::env::var("SWOLE_TEST_STATIC_LIBC")
				&& !path.is_empty()
			{
				flags.push_str(&format!(" -Lnative={path}"));
			}
			command.env("RUSTFLAGS", flags);
		}
		command.env("MBX_SCHED_DISABLE", "1");
		command
			.args(["sim", "--report", &report_file, "--benchmarks", &selected])
			.args(jobs)
			.args(["--", "--bench", "e"])
			.env("SIM_FIXTURE_EXTRA", value)
			.env("SIM_UNPINNED", "yes")
			.env("CARGO_NET_OFFLINE", "true")
			.env_remove("GITHUB_STEP_SUMMARY")
			.current_dir(&*repo);
		if static_reloc || tag == "static-zygote" {
			// Scope the relocation model to the guest, leaving host proc macros position independent.
			command.args(["--target", common::TARGET]);
		}
		let output = command.output().unwrap();
		let benchmarks = if output.status.success() {
			let report: serde_json::Value =
				serde_json::from_slice(&std::fs::read(repo.join(&report_file)).unwrap()).unwrap();
			Some(report["benchmarks"].clone())
		} else {
			None
		};
		(String::from_utf8_lossy(&output.stderr).into_owned(), benchmarks)
	};
	let ok = |names: &[&str], aslr: bool, value: &str, static_reloc: bool, tag: &str| {
		let (err, benchmarks) = run_many(names, aslr, value, static_reloc, tag);
		benchmarks.unwrap_or_else(|| panic!("{err}"))
	};
	fn row<'a>(benchmarks: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
		&benchmarks[format!("a/benches/e.rs::{name}")]
	}

	// Batch independent passing benchmarks into one `swole sim` run, then repeat the
	// exactness checks in one second run, instead of spawning Cargo and probe once per benchmark.
	let passing = vec![
		"leaf[42]",
		"recursive[4]",
		"tail[42]",
		"dropped",
		"short_loop_branches",
		"absolute_sleep",
		"jit_code",
		"patched_code",
		"fork_exec",
		"read_code",
		"cache_geometry",
		"signals",
		"setup_writes",
		"stdio_stat",
		"stdio_metadata",
		"stdio_dup",
		"socketed",
		"inet",
		"pinned[1]",
		"pinned[2]",
		"spawn",
		"handed",
	];
	#[cfg(target_arch = "x86_64")]
	let passing = {
		let mut passing = passing;
		passing.extend([
			"rep_forward",
			"rep_backward",
			"rep_empty",
			"rep_scan",
			"gather_three",
			"gather_none",
		]);
		if std::is_x86_feature_detected!("avx512f") && std::is_x86_feature_detected!("avx512bw") {
			passing.push("avx512");
		}
		passing
	};
	let first = ok(&passing, true, "abc", false, "first");
	#[cfg(target_arch = "x86_64")]
	if std::is_x86_feature_detected!("avx512f") && std::is_x86_feature_detected!("avx512bw") {
		let (err, benchmarks) = run_many(&["evex_refusal"], true, "abc", false, "evex-refusal");
		assert!(benchmarks.is_none(), "unexpectedly accepted EVEX refusal: {err}");
		assert!(err.contains("EVEX masked non-elementwise memory form"), "{err}");
	}
	let (static_stderr, static_rows) = run_many(&["leaf[42]", "recursive[4]"], true, "abc", false, "static-zygote");
	assert!(static_rows.is_some(), "{static_stderr}");
	assert!(!static_stderr.contains("swole: zygote served"), "{static_stderr}");
	let (edge_stderr, edge_rows) = run_many(
		&["jit_code", "patched_code", "fork_exec"],
		true,
		"abc",
		false,
		"zygote-edge",
	);
	assert!(edge_stderr.contains("swole: zygote served 3 cases"), "{edge_stderr}");
	let edge_rows = edge_rows.unwrap_or_else(|| panic!("{edge_stderr}"));
	let repeat = ok(
		&[
			"leaf[42]",
			"recursive[4]",
			"tail[42]",
			"dropped",
			"setup_writes",
			"stdio_stat",
			"patched_code",
		],
		true,
		"abc",
		false,
		"repeat",
	);
	for name in ["jit_code", "patched_code", "fork_exec"] {
		let fresh = ok(&[name], true, "abc", false, &format!("fresh-{name}"));
		assert_eq!(row(&first, name), row(&fresh, name), "{name}: zygote versus fresh");
		assert_eq!(
			row(&edge_rows, name),
			row(&fresh, name),
			"{name}: edge zygote versus fresh"
		);
	}
	let fresh_stdio = ok(&["stdio_stat"], true, "abc", false, "fresh-stdio_stat");
	assert_eq!(
		row(&first, "stdio_stat"),
		row(&fresh_stdio, "stdio_stat"),
		"stdio fstat: zygote versus fresh"
	);
	let fresh_metadata = ok(&["stdio_metadata"], true, "abc", false, "fresh-stdio_metadata");
	assert_eq!(
		row(&first, "stdio_metadata"),
		row(&fresh_metadata, "stdio_metadata"),
		"stdio statx: zygote versus fresh"
	);
	let fresh_dup = ok(&["stdio_dup"], true, "abc", false, "fresh-stdio_dup");
	assert_eq!(
		row(&first, "stdio_dup"),
		row(&fresh_dup, "stdio_dup"),
		"duplicated stdio: zygote versus fresh"
	);

	// The entry call, its indirect branch, and the harness on both sides contribute nothing.
	// The recursive body's base case executes four instructions and each outer frame eight, or on
	// ARM64 three and seven.
	let recursive = if cfg!(target_arch = "aarch64") {
		3 + 4 * 7
	} else {
		4 + 4 * 8
	};
	for (name, instructions) in [("leaf[42]", 2), ("recursive[4]", recursive), ("tail[42]", 3)] {
		let entry = row(&first, name);
		assert_eq!(entry["head"], row(&repeat, name)["head"]);
		assert_eq!(entry["functions"], row(&repeat, name)["functions"]);
		assert_eq!(entry["head"]["instructions"]["value"], instructions, "{entry}");
		assert_eq!(entry["head"]["indirect branches"]["value"], 0, "{entry}");
		let functions = entry["functions"].as_array().unwrap();
		if name == "tail[42]" {
			assert_eq!(functions.len(), 2);
			let leaf = functions.iter().find(|f| f["function"] == "e::leaf").unwrap();
			assert_eq!(leaf["callers"][0]["function"], "e::tail");
			assert_eq!(leaf["callers"][0]["inclusive"]["instructions"], 2);
		} else {
			assert_eq!(functions.len(), 1, "{entry}");
			assert_eq!(functions[0]["self"]["instructions"], instructions);
			assert_eq!(functions[0]["callers"], serde_json::json!([]));
		}
	}
	let leaf = &row(&first, "leaf[42]")["head"];
	// x86-64's ret reads its address from the stack.
	let reads = u64::from(cfg!(target_arch = "x86_64"));
	assert_eq!(leaf["data reads"]["value"], reads);
	assert_eq!(leaf["data writes"]["value"], 0);
	assert_eq!(leaf["D1 read misses"]["value"], reads);
	assert_eq!(leaf["D1 write misses"]["value"], 0);

	let first_dropped = row(&first, "dropped");
	let repeat_dropped = row(&repeat, "dropped");
	assert_eq!(first_dropped["head"], repeat_dropped["head"]);
	assert_eq!(first_dropped["functions"], repeat_dropped["functions"]);
	if Command::new("setarch")
		.args([std::env::consts::ARCH, "--addr-no-randomize", "true"])
		.status()
		.unwrap()
		.success()
	{
		let fixed = ok(&["dropped"], false, "abc", false, "no-aslr");
		let fixed_dropped = row(&fixed, "dropped");
		assert_eq!(first_dropped["head"], fixed_dropped["head"]);
		assert_eq!(first_dropped["functions"], fixed_dropped["functions"]);
	}
	assert_eq!(first_dropped["variables"], serde_json::json!(["SIM_FIXTURE_EXTRA"]));
	assert!(
		first_dropped["files"]
			.as_array()
			.unwrap()
			.iter()
			.any(|file| file.as_str().unwrap().contains("a/fixture.bin"))
	);
	assert_eq!(first_dropped["head"]["retained_bytes"]["value"], -10);
	let longer = ok(&["dropped"], true, "longer", false, "longer");
	assert_ne!(first_dropped["env"], row(&longer, "dropped")["env"]);

	let low = ok(&["low_mappings"], true, "abc", true, "low");
	assert_eq!(row(&low, "low_mappings")["threaded"], false, "{low}");
	for name in [
		"short_loop_branches",
		"absolute_sleep",
		"jit_code",
		"patched_code",
		"read_code",
		"cache_geometry",
		"signals",
		"setup_writes",
		"socketed",
		"inet",
		"pinned[1]",
		"pinned[2]",
	] {
		let entry = row(&first, name);
		assert_eq!(entry["threaded"], false, "{entry}");
	}
	// What setup wrote, and the socket it bound, are its own, so its count repeats, and the paths
	// it wrote are its inputs.
	let wrote = row(&first, "setup_writes");
	assert_eq!(wrote["head"], row(&repeat, "setup_writes")["head"]);
	let files = wrote["files"].to_string();
	// ARM64 has the directory-relative calls alone.
	let (mkdir, rmdir, unlink, readlink) = if cfg!(target_arch = "aarch64") {
		("mkdirat", "unlinkat", "unlinkat", "readlinkat")
	} else {
		("mkdir", "rmdir", "unlink", "readlink")
	};
	for call in [mkdir, "rename", "rename-to", rmdir, unlink, "bind", "connect"] {
		assert!(files.contains(&format!("{call} 0 ")), "{call}: {files}");
	}
	// Another thread's work counts, and labels the count threaded.
	for name in ["spawn", "handed"] {
		let entry = row(&first, name);
		assert_eq!(entry["threaded"], true, "{entry}");
	}
	assert!(
		row(&first, "handed")["head"]["instructions"]["value"].as_f64().unwrap() > 10_000.0,
		"the worker's loop counts"
	);
	// Writable code's traps and retranslations repeat exactly, as each call is attributed.
	let patched = row(&first, "patched_code");
	let patched_again = row(&repeat, "patched_code");
	assert_eq!(patched["head"], patched_again["head"]);
	assert_eq!(patched["functions"], patched_again["functions"]);
	#[cfg(target_arch = "x86_64")]
	{
		// A REP instruction counts an instruction and its accesses per iteration it ran (an empty one
		// counts its instruction alone), backward as forward, and an early exit stops the count.
		let counts = |name: &str| {
			let head = &row(&first, name)["head"];
			["instructions", "data reads", "data writes"].map(|measure| head[measure]["value"].as_f64().unwrap() as i64)
		};
		let [forward, backward, empty, scan] = ["rep_forward", "rep_backward", "rep_empty", "rep_scan"].map(counts);
		let less = |a: [i64; 3], b: [i64; 3]| std::array::from_fn::<i64, 3, _>(|i| a[i] - b[i]);
		assert_eq!(less(forward, empty), [4095, 4096, 4096]);
		assert_eq!(backward, forward);
		assert_eq!(less(scan, empty), [100, 101, 0]);
		if std::is_x86_feature_detected!("avx2") {
			// A gather reads each active lane. Checking the lanes it gathered can branch apart.
			assert_eq!(less(counts("gather_three"), counts("gather_none"))[1..], [3, 0]);
		}
	}

	// Each refusal names the syscall the guest made, by its architecture's own number.
	let statx = format!("{} (statx)", libc::SYS_statx);
	let getpriority = format!(
		"unsupported syscall {} (getpriority) in e::priority",
		libc::SYS_getpriority
	);
	let read = format!("fixture.bin [syscall {} (read)]", libc::SYS_read);
	let sched_setaffinity = format!("{} (sched_setaffinity)", libc::SYS_sched_setaffinity);
	let sendto = format!("{} (sendto)", libc::SYS_sendto);
	let failures: &[(&str, &[&str])] = &[
		(
			"framed",
			&["SwoleSim measured no work for \"a/benches/e.rs::framed\": body is empty or optimized away"],
		),
		(
			"empty",
			&["SwoleSim measured no work for \"a/benches/e.rs::empty\": body is empty or optimized away"],
		),
		(
			"discarded[7]",
			&["SwoleSim measured no work for \"a/benches/e.rs::discarded[7]\": body is empty or optimized away"],
		),
		(
			"getenv",
			&[
				"its measured call read the environment variable SIM_UNPINNED",
				" in getenv (called from e::getenv",
			],
		),
		(
			"direct",
			&[
				"its measured call read the environment array",
				" in e::read_array (called from e::direct",
			],
		),
		(
			"file",
			&["its measured call called", &statx, "(called from ", "e::file"],
		),
		("unsupported", &[&getpriority]),
		(
			"measured_read",
			&["its measured call read ", &read, "(called from e::measured_read"],
		),
		(
			"executable_path",
			&[&format!("its measured call called {readlink} on /proc/self/exe")],
		),
		("measured_write", &["its measured call wrote "]),
		("measured_create", &["its measured call called openat on "]),
		(
			"pinned[3]",
			&[
				"asks for more than the one CPU sim pins every count to",
				&sched_setaffinity,
				"pin to a single CPU",
			],
		),
		("measured_mkdir", &[&format!("its measured call called {mkdir} on ")]),
		("measured_bind", &["its measured call called bind on "]),
		(
			"outside",
			&[
				"non-loopback socket address",
				&sendto,
				" in sendto",
				"bind/connect on loopback",
			],
		),
		("nonblocking", &["unsupported F_SETFL on guest descriptor"]),
		(
			"overflow",
			&["has overflowed its stack", "SwoleSim's guest died of signal 6"],
		),
		// Its first, unmeasured call replaces the harness with true.
		(
			"exec",
			&["SwoleSim should measure a/benches/e.rs::exec alone, but measured []"],
		),
	];
	let next = std::sync::atomic::AtomicUsize::new(0);
	std::thread::scope(|scope| {
		for _ in 0..4 {
			scope.spawn(|| {
				loop {
					let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
					let Some(&(name, expected)) = failures.get(i) else {
						break;
					};
					let (err, benchmarks) = run_many(&[name], true, "abc", false, &format!("fail-{i}"));
					assert!(benchmarks.is_none(), "{name}: unexpectedly succeeded");
					if !matches!(name, "overflow" | "exec" | "empty" | "framed" | "discarded[7]") {
						assert!(
							!err.contains("panicked at") && !err.contains("SwoleSim running /"),
							"{err}"
						);
						assert!(err.contains("SwoleSim running e-") && err.contains("hint: "), "{err}");
						assert!(err.contains("`swole bench`"), "{err}");
						if err.contains("its measured call") {
							assert!(err.contains("#[bench(setup = ...)]"), "{err}");
						}
						if matches!(name, "unsupported" | "outside" | "pinned[3]") {
							assert!(!err.contains("called from"), "unmeasured warm-up: {err}");
						}
					}
					for needle in expected {
						assert!(err.contains(needle), "{name}: missing {needle:?} in {err}");
					}
				}
			});
		}
	});
}

/// SwoleSim counts what every guest thread runs while a benchmark counts, and labels such a count
/// threaded.
#[test]
fn swolesim_counts_other_threads_and_labels_them() {
	let dir = scratch("swolesim-threads");
	let file = "crates/swole/benches/fixture.rs::";
	let list = dir.join("threaded");
	std::fs::write(&list, THREADED.map(|name| format!("{file}{name}\n")).concat()).unwrap();
	let report = dir.join("report.json");
	let out = target(
		"fixture",
		&[
			"sim",
			"--benchmarks",
			list.to_str().unwrap(),
			"--report",
			report.to_str().unwrap(),
		],
	)
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	for name in THREADED {
		let row = &report["benchmarks"][format!("{file}{name}")];
		assert_eq!(row["threaded"], true, "{name}: {row}");
		let count = row["head"]["instructions"]["value"].as_f64().unwrap();
		// Each spins 100,000 times or 10,000 on its other thread, about four instructions a spin.
		let spins = if name == "spawned[10000]" { 10_000.0 } else { 100_000.0 };
		assert!(count > 4.0 * spins, "{name}: {count}");
	}
}

/// Multi-case zygote rows retain the complete report payload produced by fresh workers. This
/// covers the profile, heap, input hash, and fingerprint fields together, rather than checking
/// only the headline instruction count.
#[test]
fn swolesim_zygote_preserves_full_rows_for_selected_fixture_cases() {
	let run = |args: &[&str]| {
		let out = target("fixture", args).env("MBX_SCHED_DISABLE", "1").output().unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		(
			serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
			String::from_utf8_lossy(&out.stderr).into_owned(),
		)
	};
	let (zygote, zygote_stderr) = run(&[
		"sim", "--json", "--jobs", "2", "--filter", "alone", "--filter", "borrowed", "--filter", "timed",
	]);
	assert!(zygote_stderr.contains("swole: zygote served"), "{zygote_stderr}");
	for (name, pattern) in [("alone", "alone"), ("borrowed", "borrowed"), ("timed", "timed")] {
		let (fresh, _) = run(&["sim", "--json", "--jobs", "1", "--filter", pattern]);
		for field in [
			"capabilities",
			"fingerprint",
			"hidden_cpu_features",
			"host",
			"mode",
			"schema_version",
			"skipped_by_sim",
		] {
			assert_eq!(zygote[field], fresh[field], "{name}: {field}");
		}
		let key = format!("crates/swole/benches/fixture.rs::{name}");
		assert_eq!(zygote["benchmarks"][&key], fresh["benchmarks"][&key], "{name}");
	}
}

/// More multi-case targets than jobs still each get a zygote, one after another.
#[test]
fn swolesim_zygote_serves_every_target_past_the_job_count() {
	let out = target(
		"fixture",
		&[
			"sim",
			"--json",
			"--jobs",
			"1",
			"--filter",
			"alone",
			"--filter",
			"borrowed",
			"--filter",
			"borrows_str",
			"--filter",
			"borrows_slices",
		],
	)
	.args(["--bench", "shapes"])
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert_eq!(stderr.matches("swole: zygote served").count(), 2, "{stderr}");
}

#[test]
fn swolesim_zygote_keeps_refusal_diagnostics_for_a_failed_case() {
	let out = target(
		"fixture",
		&[
			"sim", "--json", "--jobs", "1", "--filter", "alone", "--filter", "borrowed",
		],
	)
	.env("SWOLE_TEST_REFUSE", "1")
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success(), "{stderr}");
	assert!(stderr.contains("alone"), "{stderr}");
	assert!(stderr.contains("guest read from /proc/cpuinfo"), "{stderr}");
	assert!(stderr.contains("hint:"), "{stderr}");
}

#[test]
fn swolesim_zygote_returns_a_prebarrier_thread_target_to_fresh_workers() {
	let out = target(
		"zygote_fallback",
		&[
			"sim", "--json", "--jobs", "1", "--filter", "first", "--filter", "second",
		],
	)
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert!(!stderr.contains("swole: zygote served"), "{stderr}");
	assert!(stderr.contains("[1/2]") && stderr.contains("[2/2]"), "{stderr}");
}

#[test]
fn swolesim_zygote_returns_a_prebarrier_reactor_target_to_fresh_workers() {
	let out = target(
		"zygote_fallback",
		&[
			"sim", "--json", "--jobs", "1", "--filter", "first", "--filter", "second",
		],
	)
	.env("SWOLE_ZYGOTE_REACTOR", "1")
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert!(!stderr.contains("swole: zygote served"), "{stderr}");
	assert!(stderr.contains("[1/2]") && stderr.contains("[2/2]"), "{stderr}");
}

#[test]
fn swolesim_zygote_returns_a_prebarrier_fork_target_to_fresh_workers() {
	let out = target(
		"zygote_fallback",
		&[
			"sim", "--json", "--jobs", "1", "--filter", "first", "--filter", "second",
		],
	)
	.env("SWOLE_ZYGOTE_FORK", "1")
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert!(!stderr.contains("swole: zygote served"), "{stderr}");
	assert!(stderr.contains("[1/2]") && stderr.contains("[2/2]"), "{stderr}");
}

#[test]
fn swolesim_zygote_returns_a_target_that_closed_its_stderr_to_fresh_workers() {
	let out = target(
		"zygote_fallback",
		&[
			"sim", "--json", "--jobs", "1", "--filter", "first", "--filter", "second",
		],
	)
	.env("SWOLE_ZYGOTE_STDERR", "1")
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert!(!stderr.contains("swole: zygote served"), "{stderr}");
	assert!(
		stderr.contains("swole: zygote fallback: SWOLE_ZYGOTE_FALLBACK: the guest changed its descriptors"),
		"{stderr}"
	);
	assert!(stderr.contains("[1/2]") && stderr.contains("[2/2]"), "{stderr}");
}

#[test]
fn swolesim_zygote_cutoff_returns_remaining_threaded_cases_to_fresh_workers() {
	let out = target(
		"fixture",
		&[
			"sim",
			"--json",
			"--jobs",
			"1",
			"--filter",
			"handed",
			"--filter",
			"spawned[100000]",
			"--filter",
			"spawned[10000]",
		],
	)
	.env("MBX_SCHED_DISABLE", "1")
	.output()
	.unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{stderr}");
	assert!(stderr.contains("swole: zygote served 2"), "{stderr}");
	assert!(!stderr.contains("swole: zygote served 3"), "{stderr}");
	let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
	assert_eq!(json["benchmarks"].as_object().unwrap().len(), 3);
	assert!(
		json["benchmarks"]
			.as_object()
			.unwrap()
			.values()
			.all(|row| row["threaded"] == true)
	);
}

#[test]
fn swolesim_keeps_a_new_thread_alive_when_main_exits() {
	let dir = scratch("swolesim-main-exit");
	let out = command(&dir, "exit-main", "", &[]).output().unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn swolesim_follows_posix_spawn() {
	let dir = scratch("swolesim-spawn");
	let program = format!("{} && {}", program("spawn-command", ""), program("done=1", ""));
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--program", &program])
		.current_dir(&dir)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A guest spawns processes while it holds reactor descriptors, which each child may close, mark
/// close-on-exec, and exec past, as its parent keeps using them.
#[test]
fn swolesim_forks_beside_reactor_descriptors() {
	let dir = scratch("swolesim-fork-reactor");
	let program = format!("{} && {}", program("fork-reactor", ""), program("done=1", ""));
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.args(["sim", "--program", &program])
		.current_dir(&dir)
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A forked child's use of a reactor descriptor it shares with its parent, or an exec that would
/// keep one open, fails the run, naming it.
#[test]
fn swolesim_refuses_a_forked_child_using_reactor_descriptors() {
	let dir = scratch("swolesim-fork-reactor-refusals");
	for case in ["fork-reactor-use", "fork-reactor-exec"] {
		let out = bench(&dir, case, "", &[]);
		let err = String::from_utf8_lossy(&out.stderr);
		// A launcher such as Git's pre-push hook can leave low descriptors open.
		let fd: i32 = err
			.lines()
			.find_map(|line| line.strip_prefix("fixture eventfd "))
			.unwrap_or_else(|| panic!("{case}: {err}"))
			.parse()
			.unwrap();
		let expected = if case == "fork-reactor-use" {
			format!("unsupported use of eventfd descriptor {fd} in a forked child, which shares it with its parent")
		} else {
			format!("unsupported exec inheriting guest reactor eventfd descriptor {fd}")
		};
		let syscall = if case == "fork-reactor-use" {
			format!("{} (write)", libc::SYS_write)
		} else {
			format!("{} (execve)", libc::SYS_execve)
		};
		let reason = format!(": {expected} [syscall {syscall}]");
		assert!(
			!out.status.success()
				&& err
					.lines()
					.any(|line| line.starts_with("swole: SwoleSim running ") && line.contains(&reason)),
			"{case}: {err}"
		);
	}
}

mod kernel;
mod memory;
mod reactor;
mod repeatability;
mod runtime;
mod throughput;
mod uring;
mod zygote;

/// Waits as `libc::epoll_wait` does, but through interruptions: Linux never restarts a wait that a
/// signal or a thread's own io_uring work interrupts.
fn epoll_wait(ep: i32, events: &mut [libc::epoll_event], timeout: i32) -> usize {
	let deadline = u64::try_from(timeout)
		.ok()
		.map(|ms| Instant::now() + Duration::from_millis(ms));
	loop {
		let left = deadline.map_or(-1, |at| {
			let left = at.saturating_duration_since(Instant::now());
			left.as_nanos().div_ceil(1_000_000) as i32
		});
		// SAFETY: the kernel writes at most as many events as the slice holds.
		let ready = unsafe { libc::epoll_wait(ep, events.as_mut_ptr(), events.len() as i32, left) };
		if let Ok(ready) = usize::try_from(ready) {
			return ready;
		}
		let err = std::io::Error::last_os_error();
		assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "epoll_wait: {err}");
	}
}

/// A wait that signals keep interrupting still ends at its deadline.
#[test]
fn epoll_wait_outlasts_signals() {
	use std::os::unix::thread::JoinHandleExt as _;
	extern "C" fn handled(_: i32) {}
	// SAFETY: the handler has the signal ABI and does nothing.
	unsafe {
		let mut action: libc::sigaction = std::mem::zeroed();
		action.sa_sigaction = handled as *const () as usize;
		action.sa_flags = libc::SA_RESTART;
		assert_eq!(libc::sigaction(libc::SIGUSR2, &action, std::ptr::null_mut()), 0);
	}
	let waiter = std::thread::spawn(|| {
		// SAFETY: this thread's own descriptor, with room for one event.
		unsafe {
			let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
			let mut event: libc::epoll_event = std::mem::zeroed();
			assert_eq!(libc::epoll_wait(ep, &mut event, 1, -1), -1);
			assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINTR));
			let start = Instant::now();
			assert_eq!(epoll_wait(ep, std::slice::from_mut(&mut event), 50), 0);
			let waited = start.elapsed();
			assert!(waited >= Duration::from_millis(50), "{waited:?}");
			assert_eq!(libc::close(ep), 0);
		}
	});
	while !waiter.is_finished() {
		// SAFETY: the thread is not joined yet, so its handle is live.
		assert_eq!(unsafe { libc::pthread_kill(waiter.as_pthread_t(), libc::SIGUSR2) }, 0);
		std::thread::sleep(Duration::from_millis(1));
	}
	waiter.join().unwrap();
}

/// A process's benchmarks count the same in any order, caches and predictor included, and a
/// benchmark that zeroes its counts after warming them up keeps them warm.
#[test]
fn program_benchmarks_count_the_same_in_any_order() {
	let dir = scratch("program-order");
	let count = |order: &str| {
		let out = bench(&dir, &format!("order-{order}"), "", &["--report", "report.json"]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let text = std::fs::read_to_string(dir.join("report.json")).unwrap();
		exact(&text);
		let report: serde_json::Value = serde_json::from_str(&text).unwrap();
		["a", "b", "w"].map(|name| report["benchmarks"][name]["head"].clone())
	};
	let first = count("abw");
	for order in ["baw", "wba"] {
		assert_eq!(count(order), first, "{order}");
	}
	let [cold, _, warm] = first;
	for event in [
		"I1 misses",
		"D1 read misses",
		"LL instruction misses",
		"LL read misses",
		"conditional mispredicts",
		"indirect mispredicts",
	] {
		let [cold, warm] = [&cold, &warm].map(|head| head[event]["value"].as_f64().unwrap_or_else(|| panic!("{head}")));
		assert!(warm < cold, "{event}: {warm} warm, {cold} cold");
	}
}

#[test]
fn syscall_memory_faults_match_linux() {
	memory::faults();
	let dir = scratch("swolesim-memory-faults");
	let out = bench(&dir, "memory=1", "", &[]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn linux_command() {
	runtime::spawn();
}

/// SwoleSim keeps Rust's `Command` failed-exec channel host-backed and follows its child.
#[test]
fn swolesim_runs_rust_command() {
	let dir = scratch("swolesim-command");
	let run = || {
		let out = bench(&dir, "command=1", "", &["--report", "report.json"]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		report["benchmarks"]["command"].clone()
	};
	let first = run();
	assert_eq!(first["threaded"], false, "{first}");
	let second = run();
	assert_eq!((&first["head"], &first["env"]), (&second["head"], &second["env"]));
}

#[test]
fn linux_uring() {
	uring::exchange();
	uring::parked();
}

/// SwoleSim runs io_uring as Linux does, the same count each run, inside a measured call.
#[test]
fn swolesim_runs_io_uring() {
	let dir = scratch("swolesim-uring");
	let run = |name: &str| {
		let out = bench(&dir, name, "", &["--report", "report.json"]);
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		report["benchmarks"][name].clone()
	};
	let first = run("uring");
	assert_eq!(first["threaded"], false, "{first}");
	assert_eq!(first["head"], run("uring")["head"]);
	assert_eq!(run("uring-parked")["threaded"], true);
}

/// Each io_uring feature SwoleSim does not emulate fails the run, naming it.
#[test]
fn swolesim_refuses_unemulated_io_uring() {
	let dir = scratch("swolesim-uring-refusals");
	for (case, expected) in [
		("uring-setup", "unsupported io_uring setup flags 0x2"),
		("uring-opcode", "unsupported io_uring opcode 11"),
		("uring-sqe", "unsupported io_uring SQE flags 0x4"),
		("uring-host", "io_uring request on host descriptor 1"),
		("uring-enter", "unsupported io_uring_enter flags 0x2"),
		("uring-register", "unsupported io_uring_register opcode 13"),
	] {
		let out = bench(&dir, case, "", &[]);
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains(expected), "{case}: {err}");
	}
}

#[test]
fn linux_reactor() {
	reactor::readiness();
	reactor::counter();
	reactor::replacement();
	reactor::current(&reactor::current_runtime());
	reactor::loopback(&reactor::current_runtime());
	reactor::workers(&reactor::workers_runtime());
	let fds = reactor::descriptors();
	reactor::quiet(fds);
	for fd in fds {
		// SAFETY: each descriptor is open and closed once.
		assert_eq!(unsafe { libc::close(fd) }, 0);
	}
}

#[test]
fn swolesim_reactor() {
	let repo = scratch("swolesim-reactor");
	reader(&repo);
	let manifest = repo.join("a/Cargo.toml");
	let mut contents = std::fs::read_to_string(&manifest).unwrap();
	contents.push_str(
		r#"
[dev-dependencies.tokio]
version = "1"
features = ["io-util", "macros", "net", "rt", "rt-multi-thread", "sync", "time"]

[dev-dependencies.libc]
version = "0.2"
"#,
	);
	std::fs::write(manifest, contents).unwrap();
	std::fs::write(repo.join("a/benches/reactor.rs"), include_str!("run/reactor.rs")).unwrap();
	std::fs::write(
		repo.join("a/benches/e.rs"),
		r#"mod reactor;
#[swole::bench(setup = reactor::current_runtime)]
fn current(rt: &mut tokio::runtime::Runtime) { reactor::current(rt); reactor::loopback(rt); }
#[swole::bench(setup = reactor::current_runtime)]
fn wildcard(rt: &mut tokio::runtime::Runtime) { reactor::wildcard(rt); }
#[swole::bench(setup = reactor::workers_runtime)]
fn workers(rt: &mut tokio::runtime::Runtime) { reactor::workers(rt); }
#[swole::bench(setup = reactor::workers_runtime)]
fn idle(rt: &mut tokio::runtime::Runtime) { rt.block_on(std::future::ready(())); }
#[swole::bench]
fn readiness() { reactor::readiness(); reactor::counter(); reactor::replacement(); }
#[swole::bench(setup = reactor::descriptors)]
fn descriptors(fds: &mut [i32; 2]) { reactor::quiet(*fds); }
#[swole::bench]
fn masked() {
	extern "C" fn handled(_: i32) {}
	// SAFETY: the handler has the signal ABI, with one kernel mask word and
	// room for one event. Restore both the original mask and disposition.
	unsafe {
		let ep = libc::epoll_create1(0);
		let mut event: libc::epoll_event = std::mem::zeroed();
		let mut action: libc::sigaction = std::mem::zeroed();
		action.sa_sigaction = handled as *const () as usize;
		action.sa_flags = libc::SA_RESTART;
		let mut old = std::mem::zeroed();
		assert_eq!(libc::sigaction(libc::SIGUSR1, &action, &mut old), 0);
		let block = 1u64 << (libc::SIGUSR1 - 1);
		let mut original = 0u64;
		assert_eq!(libc::syscall(libc::SYS_rt_sigprocmask, libc::SIG_BLOCK, &block, &mut original, 8), 0);
		for nr in [libc::SYS_epoll_pwait, libc::SYS_epoll_pwait2] {
			assert_eq!(libc::raise(libc::SIGUSR1), 0);
			let timeout = [1u64, 0];
			let arg = if nr == libc::SYS_epoll_pwait { 1000 } else { timeout.as_ptr() as usize };
			assert_eq!(libc::syscall(nr, ep, &mut event, 1, arg, &0u64, 8usize), -1);
			assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINTR));
		}
		assert_eq!(libc::raise(libc::SIGUSR1), 0);
		assert_eq!(libc::syscall(libc::SYS_ppoll, 0usize, 0usize, 0usize, &0u64, 8usize), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINTR));
		let mut restored = 0u64;
		assert_eq!(libc::syscall(libc::SYS_rt_sigprocmask, libc::SIG_SETMASK, &original, &mut restored, 8), 0);
		assert_eq!(restored, original | block);
		assert_eq!(libc::sigaction(libc::SIGUSR1, &old, std::ptr::null_mut()), 0);
		assert_eq!(libc::close(ep), 0);
	}
}
fn main() { swole::main(); }
"#,
	)
	.unwrap();
	let run = |names: &[&str]| {
		let labels = names
			.iter()
			.map(|name| format!("a/benches/e.rs::{name}\n"))
			.collect::<String>();
		std::fs::write(repo.join("selected"), labels).unwrap();
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args([
				"sim",
				"--report",
				"report.json",
				"--benchmarks",
				"selected",
				"--",
				"--bench",
				"e",
			])
			.env("CARGO_NET_OFFLINE", "true")
			.current_dir(&*repo)
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(repo.join("report.json")).unwrap()).unwrap();
		report["benchmarks"].clone()
	};
	let first = run(&[
		"current",
		"workers",
		"idle",
		"readiness",
		"descriptors",
		"masked",
		"wildcard",
	]);
	let exact = &first["a/benches/e.rs::current"];
	assert_eq!(exact["threaded"], false);
	assert_eq!(exact["head"], run(&["current"])["a/benches/e.rs::current"]["head"]);
	for name in ["workers", "idle"] {
		let row = &first[format!("a/benches/e.rs::{name}")];
		assert_eq!(row["threaded"], true, "{name}");
		assert!(row["head"]["instructions"]["lower"].is_number(), "{name}");
		assert!(row["head"]["instructions"]["upper"].is_number(), "{name}");
	}
}

#[test]
fn swolesim_poll() {
	let dir = scratch("mixed-poll");
	let out = bench(&dir, "poll-mixed", "", &[]);
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	reject_epoll("poll-host", "unsupported poll descriptor");
	reject_epoll("poll-measured", "measured call polled a pipe");
	reject_epoll("sync-measured", "measured call synced descriptor");
}

#[test]
fn swolesim_rejects_host_epoll() {
	reject_epoll("epoll-host", "host descriptor");
}

#[test]
fn swolesim_rejects_epoll_deadlock() {
	reject_epoll("epoll-deadlock", "guest deadlock");
	reject_epoll("epoll-join", "guest deadlock");
}

fn reject_epoll(case: &str, expected: &str) {
	let dir = scratch(case);
	let out = command(&dir, case, "", &[]).output().unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success() && err.contains(expected), "{err}");
	if expected == "guest deadlock" {
		if case == "epoll-deadlock" {
			// ARM64 has no epoll_wait, so glibc calls epoll_pwait.
			let epoll = if cfg!(target_arch = "aarch64") {
				"[syscall 22 (epoll_pwait)] in epoll_pwait"
			} else {
				"[syscall 232 (epoll_wait)] in epoll_wait"
			};
			assert!(err.contains(epoll), "{err}");
		}
		assert!(
			err.contains("check channel/lock/socket waits") && !err.contains("panicked at"),
			"{err}"
		);
	}
}

#[test]
fn swolesim_refuses_nonterminal_ioctls() {
	let dir = scratch("swolesim-unread");
	let out = command(&dir, "unread", "", &[]).output().unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success()
			&& err.contains(&format!(
				"unsupported ioctl request 0x541b [syscall {} (ioctl)]",
				libc::SYS_ioctl
			)) && err.contains("hint: run this benchmark natively with `swole bench`")
			&& !err.contains("panicked at"),
		"{err}"
	);
}

/// A program's shell forks and execs `env`, which execs one process, then execs a shell in its
/// own place, which execs another: SwoleSim follows each, counting what every image measured, the same each run.
/// A child's signal to its parent reaches the parent's handler, which names the last.
#[test]
fn swolesim_follows_every_process_a_program_starts() {
	let dir = scratch("swolesim-program");
	let me = std::env::current_exe().unwrap();
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	let program = format!(
		"b=missed; trap b=trapped USR1; sh -c 'kill -USR1 $PPID'; env {FIXTURE}=a=1000 '{me}'; \
		 {FIXTURE}=$b=2000 exec sh -c 'exec \"$0\"' '{me}'"
	);
	let run = || {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--report", "report.json", "--program", &program])
			.current_dir(&dir)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value =
			serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
		["a", "trapped"].map(|name| {
			let row = &report["benchmarks"][name];
			assert_eq!(row["threaded"], false, "{row}");
			row["head"]["instructions"]["value"].as_f64().unwrap()
		})
	};
	let [a, b] = run();
	// The loop dominates each count, so twice the iterations is near twice the count.
	assert!((1.9..2.1).contains(&(b / a)), "{a} {b}");
	assert_eq!(run(), [a, b]);
}

/// A shell passes a benchmark's list through a pipe and a command substitution, and stats its
/// working directory, whose timestamps, size, and link count each run's output moves.
#[test]
fn swolesim_runs_shell_pipes_from_a_directory_each_run_writes() {
	let dir = scratch("swolesim-pipes");
	let me = std::env::current_exe().unwrap();
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	let program = format!("{FIXTURE}=$(echo a=1000 | cat) '{me}'; echo b=2000 | {FIXTURE}=$(cat) '{me}'");
	let run = |n: usize| {
		std::fs::create_dir(dir.join(format!("output-{n}"))).unwrap();
		let report = format!("report-{n}.json");
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--report", &report, "--program", &program])
			.current_dir(&dir)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let report: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(report)).unwrap()).unwrap();
		["a", "b"].map(|name| {
			let row = &report["benchmarks"][name];
			(
				row["head"]["instructions"]["value"].as_f64().unwrap(),
				row["env"].clone(),
			)
		})
	};
	let first = run(0);
	let [(a, _), (b, _)] = &first;
	assert!((1.9..2.1).contains(&(b / a)), "{a} {b}");
	assert_eq!(run(1), first);
}

/// A process SwoleSim cannot run fails the run, though the program's shell carries on past it
/// to one that measures.
#[test]
fn swolesim_fails_a_program_whose_process_it_cannot_run() {
	use std::os::unix::fs::PermissionsExt;
	let dir = scratch("swolesim-program-failed");
	let me = std::env::current_exe().unwrap();
	let me = me.to_str().unwrap().replace('\'', r"'\''");
	let elf = dir.join("truncated");
	std::fs::write(&elf, b"\x7fELF\x02").unwrap();
	std::fs::set_permissions(&elf, std::fs::Permissions::from_mode(0o700)).unwrap();
	for (helper, reason) in [
		(
			"sh -c 'kill -STOP $$'".to_owned(),
			"unsupported guest stop by signal 19",
		),
		("./truncated".to_owned(), "truncated is not a valid 64-bit ELF"),
		(
			format!("{FIXTURE}=exec-args '{me}'"),
			"execve exceeds SwoleSim's argument or environment budget",
		),
		(
			format!("{FIXTURE}=exec-stack '{me}'"),
			"execve arguments exceed SwoleSim's 1 MiB stack limit",
		),
	] {
		let program = format!("{helper} || true; {FIXTURE}=a=1000 '{me}'");
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--program", &program])
			.current_dir(&dir)
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		let stderr = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success(), "{helper}: {stderr}");
		assert!(
			stderr.contains("SwoleSim running") && stderr.contains(reason),
			"{helper}: {stderr}"
		);
	}
}

#[test]
fn swolesim_reports_a_bypassed_allocator() {
	let dir = scratch("swolesim-bypass");
	let path = dir.join("report.json");
	let out = target("bypass", &["sim", "--report", path.to_str().unwrap()])
		.output()
		.unwrap();
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(out.status.success(), "{err}");
	assert!(err.contains("never reaches SwoleSim's libc hooks"), "{err}");
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
	let head = &report["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(
		head["instructions"].is_object() && head.get("alloc_count").is_none(),
		"{head}"
	);
}

/// SwoleSim names each allocation's site from the same hooks that count it, so the sites add up to
/// the count, and names each hot function of the benchmark's own code by the callers that called it.
#[test]
fn swolesim_attributes_callers_and_allocation_sites() {
	let dir = scratch("swolesim-attribution");
	let file = "crates/swole/benches/allocs.rs::";
	let names = ["vec", "boxes", "string", "aligned", "grown", "dropped", "zero_resize"];
	let list = dir.join("benchmarks");
	std::fs::write(&list, names.map(|name| format!("{file}{name}")).join("\n")).unwrap();
	let path = dir.join("report.json");
	let out = target(
		"allocs",
		&[
			"sim",
			"--report",
			path.to_str().unwrap(),
			"--benchmarks",
			list.to_str().unwrap(),
		],
	)
	.output()
	.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
	let mut called = 0;
	for name in names {
		let row = &report["benchmarks"][format!("{file}{name}")];
		let sited: u64 = row["alloc_sites"]["head"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {report}"))
			.iter()
			.map(|site| site["allocations"].as_u64().unwrap())
			.sum();
		assert_eq!(sited, row["head"]["alloc_count"]["value"].as_u64().unwrap(), "{name}");
		called += row["functions"]
			.as_array()
			.unwrap_or_else(|| panic!("{name}: {row}"))
			.iter()
			.filter(|hot| hot["object"] == "allocs" && !hot["callers"].as_array().unwrap().is_empty())
			.count();
	}
	assert!(called >= names.len(), "{called} hot functions named their callers");
}

#[test]
fn swolesim_names_the_cpu_features_it_hides() {
	let dir = scratch("swolesim-hidden");
	package(&dir, "fixture", "main", &[]);
	let repo = dir.join("fixture");
	let manifest = repo.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, text + "\n[workspace]\n").unwrap();
	let report = dir.join("report.json");
	let out = Command::new(env!("CARGO_BIN_EXE_swole"))
		.current_dir(&repo)
		.args(["sim", "--report"])
		.arg(&report)
		.args(["--", "--bench", "main"])
		.env("CARGO_NET_OFFLINE", "true")
		.env_remove("GITHUB_STEP_SUMMARY")
		.output()
		.unwrap();
	assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
	assert!(report["benchmarks"]["benches/main.rs::spin"]["head"]["instructions"].is_object());
	assert_eq!(report["skipped_by_sim"], serde_json::json!([]));
	// SwoleSim names what its pinned CPU hides: on x86-64, the random sources, and the ISA it can't translate.
	let hidden: Vec<&str> = report["hidden_cpu_features"]
		.as_array()
		.unwrap()
		.iter()
		.map(|feature| feature.as_str().unwrap())
		.collect();
	#[cfg(target_arch = "x86_64")]
	{
		assert!(
			hidden.iter().all(|feature| {
				matches!(*feature, "rdrand" | "rdseed" | "avx10.1" | "apxf")
					|| feature.starts_with("avx512")
					|| feature.starts_with("amx-")
			}),
			"{hidden:?}"
		);
		assert_eq!(
			hidden.contains(&"rdrand"),
			std::arch::is_x86_feature_detected!("rdrand"),
			"{hidden:?}"
		);
		assert_eq!(
			hidden.contains(&"avx512f"),
			std::arch::is_x86_feature_detected!("avx512f") && !std::arch::is_x86_feature_detected!("avx512bw"),
			"{hidden:?}"
		);
	}
	#[cfg(target_arch = "aarch64")]
	for (feature, detected) in [
		("atomics", std::arch::is_aarch64_feature_detected!("lse")),
		("sve", std::arch::is_aarch64_feature_detected!("sve")),
		("fp", false),
		("asimd", false),
	] {
		assert_eq!(hidden.contains(&feature), detected, "{feature}: {hidden:?}");
	}
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert_eq!(
		stderr.contains("SwoleSim hides this host's CPU features"),
		!hidden.is_empty(),
		"{stderr}"
	);
}

/// A SwoleSim count repeats from another target directory, and its count or series follows each
/// setup input: a variable's value, the launch's variable names, a file's contents, and the file a
/// link reaches.
#[test]
fn swolesim_series_follow_setup_inputs_wherever_the_build_is() {
	let home = scratch("swolesim-shared");
	package(&home, "fixture", "main", &[]);
	let repo = home.join("fixture");
	let manifest = repo.join("Cargo.toml");
	let text = std::fs::read_to_string(&manifest).unwrap();
	std::fs::write(manifest, text + "\n[workspace]\n").unwrap();
	std::fs::copy(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"),
		repo.join("Cargo.lock"),
	)
	.unwrap();
	std::fs::write(
		repo.join("benches/main.rs"),
		r#"fn setup() -> usize {
	// `fs::read` stats the file it reads, which a checkout's inode and timestamps must not split.
	let count = std::fs::read("current/fixture.bin").unwrap();
	std::hint::black_box(std::fs::metadata(std::env::var("SWOLESIM_TEST_HOST").unwrap()).unwrap());
	usize::from(count[0]) + std::env::var("SWOLESIM_TEST_INPUT").unwrap().len()
}

#[swole::bench(setup = setup)]
fn spin(n: &usize) -> usize { (0..*n).map(std::hint::black_box).sum() }

fn main() { swole::main(); }
"#,
	)
	.unwrap();
	std::fs::create_dir(repo.join("first")).unwrap();
	std::fs::create_dir(repo.join("second")).unwrap();
	let current = repo.join("current");
	std::os::unix::fs::symlink("first", &current).unwrap();
	let data = repo.join("first/fixture.bin");
	std::fs::write(&data, [20]).unwrap();
	std::fs::write(repo.join("second/fixture.bin"), [40]).unwrap();
	let report = home.join("report.json");
	let host = std::env::var_os("HOME")
		.map(|home| Path::new(&home).join(format!(".swole-swolesim-host-{}", std::process::id())))
		.expect("the test stats a path in HOME");
	let _host_guard = TempPath::new(host.clone());
	std::fs::write(&host, "a").unwrap();
	let run = |target: &str, value: &str, extra: bool| {
		let out = Command::new(env!("CARGO_BIN_EXE_swole"))
			.args(["sim", "--report"])
			.arg(&report)
			.args(["--", "--bench", "main"])
			.current_dir(&repo)
			.env("CARGO_TARGET_DIR", repo.join(target))
			.env("CARGO_NET_OFFLINE", "true")
			.env("XDG_CACHE_HOME", home.join("cache"))
			.env("SWOLESIM_TEST_INPUT", value)
			.env("SWOLESIM_TEST_HOST", &host)
			.envs(extra.then_some(("A_SWOLESIM_EXTRA", "1")))
			.env_remove("GITHUB_STEP_SUMMARY")
			.output()
			.unwrap();
		assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
		let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
		json["benchmarks"]["benches/main.rs::spin"].clone()
	};
	let cold = run("target", "first", false);
	let moved = run("target-at-another-path", "first", false);
	assert_eq!(cold["head"], moved["head"]);
	assert_eq!(cold["functions"], moved["functions"]);
	assert_eq!(cold["env"], moved["env"]);
	// Neither a fresh copy of the checkout nor a fixture's new timestamps moves its series.
	let copy = home.join("fixture-copied");
	let status = Command::new("cp")
		.args(["-a", "--"])
		.arg(&repo)
		.arg(&copy)
		.status()
		.unwrap();
	assert!(status.success());
	std::fs::remove_dir_all(&repo).unwrap();
	std::fs::rename(&copy, &repo).unwrap();
	std::fs::File::options()
		.write(true)
		.open(&data)
		.unwrap()
		.set_modified(std::time::SystemTime::UNIX_EPOCH)
		.unwrap();
	let copied = run("target", "first", false);
	assert_eq!(cold["head"], copied["head"]);
	assert_eq!(cold["env"], copied["env"]);
	// Of a host path setup stats, its type, permissions, and size enter the series; its
	// timestamps do not.
	let touch = |at| {
		let file = std::fs::File::options().write(true).open(&host).unwrap();
		file.set_modified(at).unwrap();
	};
	touch(std::time::SystemTime::UNIX_EPOCH);
	assert_eq!(run("target", "first", false)["env"], cold["env"]);
	use std::os::unix::fs::PermissionsExt as _;
	let mode = std::fs::metadata(&host).unwrap().permissions().mode();
	std::fs::set_permissions(&host, std::fs::Permissions::from_mode(mode ^ 0o100)).unwrap();
	assert_ne!(run("target", "first", false)["env"], cold["env"]);
	std::fs::set_permissions(&host, std::fs::Permissions::from_mode(mode)).unwrap();
	std::fs::write(&host, "ab").unwrap();
	assert_ne!(run("target", "first", false)["env"], cold["env"]);
	std::fs::write(&host, "a").unwrap();
	let changed_layout = run("target", "first", true);
	assert_ne!(cold["env"], changed_layout["env"]);
	let changed_env = run("target", "longer-value", false);
	assert_ne!(cold["head"], changed_env["head"]);
	std::fs::write(&data, [31]).unwrap();
	let changed_file = run("target", "first", false);
	assert_ne!(cold["head"], changed_file["head"]);
	std::fs::remove_file(&current).unwrap();
	std::os::unix::fs::symlink("second", &current).unwrap();
	let retargeted = run("target", "first", false);
	assert_ne!(changed_file["head"], retargeted["head"]);
	std::fs::remove_file(&host).unwrap();
}
