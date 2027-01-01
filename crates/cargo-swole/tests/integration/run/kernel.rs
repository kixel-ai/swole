//! What a guest sees of its own descriptors, paths, signals, and processes, none of which may
//! follow the host's. Each fixture Linux itself can answer also runs natively, as the oracle.

use std::ffi::{CStr, CString};
use std::os::unix::process::CommandExt as _;
use std::sync::atomic::{AtomicI32, Ordering};

use super::*;

fn errno() -> i32 {
	std::io::Error::last_os_error().raw_os_error().unwrap()
}

/// The error a failed call left.
fn failed(ret: impl Into<i64>) -> i32 {
	assert_eq!(ret.into(), -1);
	errno()
}

/// Counts `turns` of a loop as benchmark `name`, so an id the host gave would move its count.
fn measure(name: &str, turns: u64) {
	let name = CString::new(name).unwrap();
	request(ZERO_STATS, 0);
	request(START_INSTRUMENTATION, 0);
	for turn in 0..turns {
		std::hint::black_box(turn);
	}
	request(STOP_INSTRUMENTATION, 0);
	request(DUMP_STATS_AT, name.as_ptr() as u64);
}

pub fn fixture(case: &str) {
	match case {
		"kernel-descriptors" => descriptors(),
		"kernel-limit" => limit(),
		"kernel-exhausted" => {
			let files: Vec<_> = (0..1000).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
			panic!("opened {} files", files.len());
		}
		"kernel-exhausted-child" => {
			// SAFETY: the child only opens files, and the parent ignores how it ended.
			unsafe {
				let pid = fork(|| {
					while libc::open(c"/dev/null".as_ptr(), 0) >= 0 {}
					0
				});
				assert_eq!(libc::waitpid(pid, std::ptr::null_mut(), 0), pid);
			}
			measure(case, 10);
		}
		"kernel-measured-link" => {
			request(START_INSTRUMENTATION, 0);
			// SAFETY: a NUL-terminated path.
			let fd = unsafe { libc::open(c"memory".as_ptr(), libc::O_RDONLY) };
			panic!("measured open returned {fd}");
		}
		"kernel-reuse-1" | "kernel-reuse-2" => reuse(if case == "kernel-reuse-1" { 1 } else { 2 }),
		"kernel-paths" => paths(),
		"kernel-signals" => signals(),
		"kernel-children" => children(),
		"kernel-vpids" => vpids(),
		"kernel-teardown" => teardown(),
		"kernel-child-refusal" => {
			// SAFETY: the child makes one system call, and the parent ignores how it ended.
			unsafe {
				let pid = libc::fork();
				if pid == 0 {
					libc::syscall(libc::SYS_getpriority, 0, 0);
					libc::_exit(0);
				}
				assert_eq!(libc::waitpid(pid, std::ptr::null_mut(), 0), pid);
			}
			measure(case, 10);
		}
		"kernel-spawn-missing" => {
			let spawned = Command::new("/nonexistent/program").spawn();
			panic!("the spawn returned {spawned:?}");
		}
		"kernel-list-task" => list("/proc/self/task"),
		"kernel-list-fd" => list("/proc/./self/fd"),
		"kernel-list-cpu" => list("/sys/devices/system/cpu"),
		"kernel-relative" => {
			let _ = std::fs::metadata(format!("/proc/{}/stat", std::os::unix::process::parent_id()));
			panic!("statted its parent");
		}
		"kernel-measured-thread-exe" => measured_exe(c"/proc/thread-self/exe"),
		"kernel-measured-dot-exe" => measured_exe(c"/proc/./self/exe"),
		_ => panic!("no fixture {case}"),
	}
}

fn list(path: &str) {
	let entries = std::fs::read_dir(path).unwrap().count();
	panic!("listed {entries} entries of {path}");
}

fn measured_exe(path: &CStr) {
	let mut out = [0u8; 256];
	request(START_INSTRUMENTATION, 0);
	// SAFETY: a NUL-terminated path, and a buffer as large as said.
	unsafe { libc::readlink(path.as_ptr(), out.as_mut_ptr().cast(), out.len()) };
	panic!("measured readlink succeeded");
}

/// Closes a standard output stream, whose number the next file takes, and writes to it in a
/// measured call.
fn reuse(stream: i32) {
	// SAFETY: a stream nothing else here uses, and a file this function owns.
	unsafe {
		assert_eq!(libc::close(stream), 0);
		let file = libc::open(c"reused".as_ptr(), libc::O_WRONLY | libc::O_CREAT, 0o600);
		assert_eq!(file, stream);
		request(START_INSTRUMENTATION, 0);
		libc::write(stream, b"x".as_ptr().cast(), 1);
		libc::_exit(0);
	}
}

/// Linux's numbers, flags, and errors for every call that makes or names a descriptor.
fn descriptors() {
	// SAFETY: descriptors this function owns, and buffers as large as each call says.
	unsafe {
		// Whatever the launcher leaked natively, close_range leaves the streams alone.
		assert_eq!(libc::syscall(libc::SYS_close_range, 3, u32::MAX, 0), 0);
		let flags = |fd| libc::fcntl(fd, libc::F_GETFD);
		let file = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
		assert_eq!((file, flags(file)), (3, libc::FD_CLOEXEC));
		let event = libc::eventfd(0, 0);
		assert_eq!((event, flags(event)), (4, 0));
		let mut pipe = [0; 2];
		assert_eq!(libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC), 0);
		assert_eq!((pipe, flags(pipe[1])), ([5, 6], libc::FD_CLOEXEC));
		// The lowest free number, of any kind, and a copy drops the flag unless asked.
		assert_eq!(libc::close(event), 0);
		assert_eq!((libc::dup(file), flags(4)), (4, 0));
		assert_eq!(
			(libc::fcntl(file, libc::F_DUPFD_CLOEXEC, 4), flags(7)),
			(7, libc::FD_CLOEXEC)
		);
		assert_eq!(libc::fcntl(file, libc::F_DUPFD, 20), 20);
		assert_eq!(libc::fcntl(20, libc::F_SETFD, libc::FD_CLOEXEC), 0);
		assert_eq!((flags(20), flags(4)), (libc::FD_CLOEXEC, 0));
		// A copy over an open number of another kind, which then reads as the new one.
		assert_eq!(libc::dup3(pipe[0], 20, 0), 20);
		assert_eq!(libc::write(pipe[1], b"ab".as_ptr().cast(), 2), 2);
		let mut byte = 0u8;
		assert_eq!(libc::read(20, (&raw mut byte).cast(), 1), 1);
		assert_eq!(libc::close(pipe[0]), 0);
		assert_eq!(libc::read(20, (&raw mut byte).cast(), 1), 1);
		assert_eq!(byte, b'b');
		// Each failure leaves both numbers as they were.
		assert_eq!(failed(libc::dup3(4, 4, 0)), libc::EINVAL);
		assert_eq!(failed(libc::dup3(4, 20, libc::O_APPEND)), libc::EINVAL);
		assert_eq!(failed(libc::dup2(50, 20)), libc::EBADF);
		assert_eq!(failed(libc::dup2(50, 50)), libc::EBADF);
		assert_eq!(failed(libc::dup2(4, -1)), libc::EBADF);
		assert_eq!(failed(libc::dup2(4, 1 << 30)), libc::EBADF);
		assert_eq!(libc::dup2(4, 4), 4);
		assert_eq!(failed(libc::fcntl(4, libc::F_DUPFD, -1)), libc::EINVAL);
		assert_eq!(failed(libc::fcntl(4, libc::F_DUPFD, 1 << 30)), libc::EINVAL);
		assert_eq!(flags(20), 0);
		// A number nothing holds.
		let at = (&raw mut byte) as usize;
		for (nr, args) in [
			(libc::SYS_read, [at, 1]),
			(libc::SYS_write, [at, 1]),
			(libc::SYS_lseek, [0, 0]),
			(libc::SYS_close, [0, 0]),
			(libc::SYS_dup, [0, 0]),
			(libc::SYS_fcntl, [libc::F_GETFD as usize, 0]),
			(libc::SYS_fcntl, [libc::F_GETFL as usize, 0]),
			(libc::SYS_fsync, [0, 0]),
			(libc::SYS_fchdir, [0, 0]),
			(libc::SYS_listen, [1, 0]),
			#[cfg(target_arch = "x86_64")]
			(libc::SYS_epoll_wait, [at, 1]),
			(libc::SYS_epoll_pwait, [at, 1]),
			(libc::SYS_openat, [c"name".as_ptr() as usize, 0]),
		] {
			for fd in [50, -1] {
				// openat's -1 is as unknown as 50; only AT_FDCWD names a directory.
				assert_eq!(
					failed(libc::syscall(nr, fd, args[0], args[1], 0, 0, 0)),
					libc::EBADF,
					"{nr} of {fd}"
				);
			}
		}
		assert_eq!(libc::syscall(libc::SYS_close_range, 3, 7, libc::CLOSE_RANGE_CLOEXEC), 0);
		assert_eq!((flags(4), flags(20)), (libc::FD_CLOEXEC, 0));
		assert_eq!(libc::syscall(libc::SYS_close_range, 3, u32::MAX, 0), 0);
		assert_eq!(failed(flags(20)), libc::EBADF);
		assert_eq!(libc::dup(2), 3);
	}
	measure("kernel-descriptors", 10);
}

/// Fills the descriptor table to its soft limit, where every call that makes one fails alike.
fn limit() {
	// SAFETY: descriptors this function owns, and buffers as large as each call says.
	unsafe {
		assert_eq!(libc::syscall(libc::SYS_close_range, 3, u32::MAX, 0), 0);
		let mut soft: libc::rlimit = std::mem::zeroed();
		assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut soft), 0);
		soft.rlim_cur = 1024;
		assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &soft), 0);
		let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
		let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
		// close_range closes both below.
		std::mem::forget(client);
		let listener = std::os::fd::IntoRawFd::into_raw_fd(listener);
		let mut last = -1;
		loop {
			match libc::dup(2) {
				-1 => break,
				fd => last = fd,
			}
		}
		assert_eq!((errno(), last), (libc::EMFILE, 1023));
		let mut pair = [7; 2];
		let full = |call: &str, ret: i32| assert_eq!(failed(ret), libc::EMFILE, "{call}");
		let accept = || libc::accept4(listener, std::ptr::null_mut(), std::ptr::null_mut(), 0);
		let stream = libc::SOCK_STREAM;
		let mut pairs = |call: &str| {
			full(
				call,
				match call {
					"pipe2" => libc::pipe2(pair.as_mut_ptr(), 0),
					"socketpair" => libc::socketpair(libc::AF_UNIX, stream, 0, pair.as_mut_ptr()),
					_ => libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, pair.as_mut_ptr()),
				},
			);
		};
		let every = |pairs: &mut dyn FnMut(&str)| {
			pairs("pipe2");
			pairs("socketpair");
			pairs("seqpacket");
		};
		every(&mut pairs);
		full("open", libc::open(c"/dev/null".as_ptr(), 0));
		full("open of a kernel file", libc::open(c"/proc/meminfo".as_ptr(), 0));
		full("open of nothing", libc::open(c"/nonexistent".as_ptr(), 0));
		full("F_DUPFD", libc::fcntl(2, libc::F_DUPFD, 5));
		full("F_DUPFD_CLOEXEC", libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 5));
		full("unix socket", libc::socket(libc::AF_UNIX, stream, 0));
		full("inet socket", libc::socket(libc::AF_INET, stream, 0));
		full("epoll_create1", libc::epoll_create1(0));
		full("eventfd", libc::eventfd(0, 0));
		full("inotify_init1", libc::inotify_init1(0));
		full("accept4", accept());
		assert_eq!(libc::dup2(2, 1023), 1023);
		assert_eq!(failed(libc::dup2(2, 1024)), libc::EBADF);
		assert_eq!(failed(libc::fcntl(2, libc::F_DUPFD, 1024)), libc::EINVAL);
		// One free number is not enough for a pair, and the connection is still there to accept.
		assert_eq!(libc::close(700), 0);
		every(&mut pairs);
		assert_eq!(accept(), 700);
		assert_eq!((libc::close(300), libc::close(900)), (0, 0));
		assert_eq!(libc::pipe2(pair.as_mut_ptr(), 0), 0);
		assert_eq!(pair, [300, 900]);
		// A raised limit opens the next number.
		if soft.rlim_max > 1024 {
			soft.rlim_cur = 1025;
			assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &soft), 0);
			assert_eq!(libc::dup(2), 1024);
		}
		assert_eq!(libc::syscall(libc::SYS_close_range, 3, u32::MAX, 0), 0);
	}
	measure("kernel-limit", 10);
}

/// Every spelling of a file SwoleSim answers for gets its one answer.
fn paths() {
	let cstr = |path: &str| CString::new(path).unwrap();
	let readlinkat = move |dir: i32, path: &str| {
		let mut out = [0u8; 512];
		// SAFETY: a NUL-terminated path, and a buffer as large as said.
		let len = unsafe { libc::readlinkat(dir, cstr(path).as_ptr(), out.as_mut_ptr().cast(), out.len()) };
		if len < 0 {
			Err(errno())
		} else {
			Ok(String::from_utf8(out[..len as usize].to_vec()).unwrap())
		}
	};
	let readlink = move |path: &str| readlinkat(libc::AT_FDCWD, path).unwrap();
	// SAFETY: a NUL-terminated path.
	let open = |dir: i32, path: &str, flags: i32| unsafe {
		let fd = libc::openat(dir, cstr(path).as_ptr(), flags);
		if fd < 0 { Err(errno()) } else { Ok(fd) }
	};
	let pid = std::process::id();
	let dirs = libc::O_DIRECTORY | libc::O_RDONLY;
	let [proc, own, fds, dev] =
		["/proc", "/proc/self", "/proc/self/fd", "/dev"].map(|path| open(-100, path, dirs).unwrap());

	let exe = readlink("/proc/self/exe");
	assert_eq!(exe, std::env::args().next().unwrap());
	for path in [
		"/proc/thread-self/exe".to_owned(),
		"/proc/./self/exe".to_owned(),
		"//proc//self//exe".to_owned(),
		"/proc/self/../self/exe".to_owned(),
		"/dev/../proc/self/exe".to_owned(),
		"own/exe".to_owned(),
		format!("/proc/{pid}/exe"),
		format!("/proc/self/task/{pid}/exe"),
		format!("/proc/self/fd/{own}/exe"),
	] {
		assert_eq!(readlink(&path), exe, "{path}");
	}
	assert_eq!(readlinkat(own, "exe").unwrap(), exe);
	assert_eq!(readlinkat(proc, "thread-self/exe").unwrap(), exe);
	assert_eq!(readlinkat(fds, "../exe").unwrap(), exe);
	assert_eq!(readlinkat(fds, "exe"), Err(libc::ENOENT));
	std::thread::spawn(move || {
		// SAFETY: gettid has no preconditions.
		let tid = unsafe { libc::syscall(libc::SYS_gettid) };
		assert_eq!(readlink("/proc/thread-self"), format!("{pid}/task/{tid}"));
		assert_eq!(
			readlink(&format!("/proc/thread-self/../{tid}/exe")),
			readlink("/proc/self/exe")
		);
	})
	.join()
	.unwrap();

	// The links that name ids, and a descriptor's own.
	assert_eq!(readlink("/proc/self"), pid.to_string());
	assert_eq!(readlink("/proc/thread-self"), format!("{pid}/task/{pid}"));
	assert_eq!(readlink(&format!("/proc/self/fd/{own}")), "/proc/self");
	assert_eq!(readlink(&format!("/dev/fd/{dev}")), "/dev");
	assert_eq!(readlinkat(fds, "999"), Err(libc::ENOENT));
	assert_eq!(readlinkat(proc, "self/task/1"), Err(libc::ENOENT));

	// By its own number the process is a directory, which realpath walks through.
	let number = format!("/proc/{pid}");
	assert_eq!(readlinkat(-100, &number), Err(libc::EINVAL));
	assert!(std::fs::symlink_metadata(&number).unwrap().is_dir());
	assert!(std::fs::symlink_metadata("/proc/self").unwrap().is_symlink());
	open(-100, &number, dirs | libc::O_NOFOLLOW).unwrap();
	assert_eq!(
		std::fs::canonicalize("/proc/self/exe").unwrap().to_str(),
		Some(&exe[..])
	);

	// The image under any name: its descriptor's link is the path shown, and nothing writes it.
	// None of these truncate, as the runner's staged image may be a link to the build's own.
	let image = open(-100, "/proc/self/exe", libc::O_RDONLY).unwrap();
	assert_eq!(readlink(&format!("/proc/self/fd/{image}")), exe);
	for flags in [libc::O_WRONLY, libc::O_RDWR, libc::O_WRONLY | libc::O_CREAT] {
		for path in ["/proc/self/exe", "own/exe"] {
			assert_eq!(open(-100, path, flags), Err(libc::ETXTBSY), "{path} {flags:#o}");
		}
	}

	// No terminal, whatever the runner's.
	for (dir, path) in [
		(-100, "/dev/tty"),
		(-100, "/dev/./tty"),
		(-100, "/dev/../dev/tty"),
		(dev, "tty"),
	] {
		assert_eq!(open(dir, path, libc::O_RDWR), Err(libc::ENXIO), "{path}");
	}

	let memory = std::fs::read_to_string("/proc/meminfo").unwrap();
	assert!(memory.starts_with("MemTotal:       16777216 kB\n"), "{memory}");
	for (dir, path) in [
		(proc, "meminfo"),
		(-100, "/proc/./meminfo"),
		(-100, "memory"),
		(own, "../meminfo"),
	] {
		let file = open(dir, path, libc::O_RDONLY).unwrap();
		// SAFETY: a fresh descriptor this file owns.
		let mut file = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(file) };
		assert_eq!(std::io::read_to_string(&mut file).unwrap(), memory, "{path}");
	}
	let args = std::fs::read("/proc/self/cmdline").unwrap();
	assert_eq!(std::fs::read(format!("/proc/./{pid}/cmdline")).unwrap(), args);
	assert!(
		std::fs::read_to_string(format!("/proc/{pid}/maps"))
			.unwrap()
			.contains("[stack]")
	);

	// A kernel file opens as Linux opens one that any user may only read.
	for (flags, error) in [
		(libc::O_DIRECTORY, libc::ENOTDIR),
		(libc::O_WRONLY, libc::EACCES),
		(libc::O_RDWR, libc::EACCES),
		(libc::O_TRUNC, libc::EACCES),
		(libc::O_CREAT | libc::O_EXCL, libc::EEXIST),
	] {
		assert_eq!(open(proc, "meminfo", flags), Err(error), "{flags:#o}");
	}
	assert_eq!(open(-100, "/proc/meminfo/", 0), Err(libc::ENOTDIR));
	for (flags, cloexec) in [(0, 0), (libc::O_CLOEXEC, libc::FD_CLOEXEC)] {
		let fd = open(proc, "meminfo", flags).unwrap();
		// SAFETY: reads and closes this function's own descriptor.
		unsafe {
			assert_eq!(libc::fcntl(fd, libc::F_GETFD), cloexec);
			assert_eq!(libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE, libc::O_RDONLY);
			assert_eq!(libc::close(fd), 0);
		}
	}
	measure("kernel-paths", args.len() as u64);
}

/// A program starts with every signal at its default and none blocked, whatever its launcher's.
fn signals() {
	// SAFETY: queries that change nothing, into live outputs.
	unsafe {
		for signal in 1..=64 {
			// glibc keeps these two to itself.
			if matches!(signal, 32 | 33) {
				continue;
			}
			let mut action: libc::sigaction = std::mem::zeroed();
			assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut action), 0);
			assert_eq!(action.sa_sigaction, libc::SIG_DFL, "signal {signal}");
		}
		let mut mask: libc::sigset_t = std::mem::zeroed();
		assert_eq!(libc::sigprocmask(libc::SIG_BLOCK, std::ptr::null(), &mut mask), 0);
		assert!((1..=64).all(|signal| libc::sigismember(&mask, signal) != 1));
	}
	measure("kernel-signals", 10);
}

/// Forks a child that runs `child`, then exits.
///
/// SAFETY: as `fork`'s, for a process whose other threads hold no lock `child` takes.
unsafe fn fork(child: impl FnOnce() -> i32) -> i32 {
	// SAFETY: this function's own contract.
	unsafe {
		match libc::fork() {
			0 => libc::_exit(child()),
			pid => pid,
		}
	}
}

/// Linux's answers about children, by the ids the parent knows them by.
fn children() {
	// SAFETY: each child only makes system calls, and every output is live.
	unsafe {
		let me = libc::getpid();
		let mut status = 0;
		let pid = fork(|| i32::from(libc::getppid() != me || libc::getpid() == me));
		assert_ne!(pid, me);
		assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
		assert_eq!(status, 0);
		assert_eq!(failed(libc::waitpid(pid, &mut status, 0)), libc::ECHILD);
		assert_eq!(failed(libc::kill(pid, 0)), libc::ESRCH);

		// A child its parent's signal ends, seen twice by waitid, then by any wait.
		let pid = fork(|| {
			libc::poll(std::ptr::null_mut(), 0, -1);
			0
		});
		assert_eq!(libc::kill(pid, 0), 0);
		assert_eq!(libc::waitpid(pid, &mut status, libc::WNOHANG), 0);
		assert_eq!(libc::kill(pid, libc::SIGTERM), 0);
		for keep in [libc::WNOWAIT, 0] {
			let mut info: libc::siginfo_t = std::mem::zeroed();
			assert_eq!(
				libc::waitid(libc::P_PID, pid as u32, &mut info, libc::WEXITED | keep),
				0
			);
			assert_eq!(
				(info.si_pid(), info.si_status(), info.si_code),
				(pid, libc::SIGTERM, libc::CLD_KILLED)
			);
		}
		assert_eq!(failed(libc::wait(&mut status)), libc::ECHILD);

		// A broken pipe ends a child by its default.
		let pid = fork(|| {
			let mut pipe = [0; 2];
			libc::signal(libc::SIGPIPE, libc::SIG_DFL);
			libc::pipe(pipe.as_mut_ptr());
			libc::close(pipe[0]);
			libc::write(pipe[1], b"x".as_ptr().cast(), 1);
			0
		});
		assert_eq!(libc::wait(&mut status), pid);
		assert!(
			libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGPIPE,
			"{status:#x}"
		);

		// The kernel clears the first thread's id where its clone asked, for another to wait on.
		static ID: AtomicI32 = AtomicI32::new(0);
		extern "C" fn watch(_: *mut libc::c_void) -> *mut libc::c_void {
			loop {
				let id = ID.load(Ordering::SeqCst);
				// SAFETY: a wait on a live word, then the process's end.
				unsafe {
					if id == 0 {
						libc::_exit(7);
					}
					libc::syscall(libc::SYS_futex, ID.as_ptr(), libc::FUTEX_WAIT, id, 0);
				}
			}
		}
		let flags = libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID | libc::SIGCHLD;
		// The architectures swap the last two: the child's id and its TLS.
		#[cfg(target_arch = "x86_64")]
		let pid = libc::syscall(libc::SYS_clone, flags, 0, 0, ID.as_ptr(), 0) as i32;
		#[cfg(target_arch = "aarch64")]
		let pid = libc::syscall(libc::SYS_clone, flags, 0, 0, 0, ID.as_ptr()) as i32;
		if pid == 0 {
			let mut thread = 0;
			let made = libc::pthread_create(&mut thread, std::ptr::null(), watch, std::ptr::null_mut());
			if made != 0 || ID.load(Ordering::SeqCst) != libc::getpid() {
				libc::_exit(1);
			}
			libc::syscall(libc::SYS_exit, 0);
		}
		assert_eq!(ID.load(Ordering::SeqCst), 0);
		assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
		assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 7, "{status:#x}");
	}
	measure("kernel-children", 10);
}

/// The ids the guest's children take, which a count follows.
fn vpids() {
	// SAFETY: each child only makes system calls.
	unsafe {
		let me = libc::getpid();
		let mut sum = 0;
		for n in 1..=3 {
			let pid = fork(|| {
				// Its own children's ids repeat too, and its parent never counts them.
				let child = fork(|| 0);
				let mut status = 0;
				i32::from(child <= 1 << 16 || libc::wait(&mut status) != child)
			});
			assert_eq!((me, pid), (4242, 4242 + n));
			let mut status = 0;
			assert_eq!(libc::waitpid(-1, &mut status, 0), pid);
			assert_eq!(status, 0);
			sum += pid as u64;
		}
		measure("kernel-vpids", sum);
	}
}

/// Forks as the thread it just joined still tears down its host's.
fn teardown() {
	for _ in 0..100 {
		std::thread::spawn(|| std::hint::black_box(vec![0u8; 1 << 16]).len())
			.join()
			.unwrap();
		// SAFETY: the child allocates, which a lock a dying thread held would block for good.
		unsafe {
			let pid = fork(|| i32::from(std::hint::black_box(vec![1u8; 1 << 16]).len() != 1 << 16));
			let mut status = 0;
			assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
			assert_eq!(status, 0);
		}
	}
	measure("kernel-teardown", 10);
}

/// Runs `case` under `sim` in a directory of its own, launched as `launch` arranges, and returns
/// what its one benchmark counted and the hash of what it read.
fn count(case: &str, launch: impl Fn(&mut Command)) -> (serde_json::Value, serde_json::Value) {
	let dir = scratch(case);
	std::os::unix::fs::symlink("/proc/self", dir.join("own")).unwrap();
	std::os::unix::fs::symlink("/proc/meminfo", dir.join("memory")).unwrap();
	let mut command = command(&dir, case, "", &["--report", "report.json"]);
	launch(&mut command);
	let out = command.output().unwrap();
	assert!(out.status.success(), "{case}: {}", String::from_utf8_lossy(&out.stderr));
	let report: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("report.json")).unwrap()).unwrap();
	let row = &report["benchmarks"][case];
	assert!(row["head"]["instructions"]["value"].is_number(), "{case}: {report}");
	(row["head"].clone(), row["env"].clone())
}

/// Runs `case` on Linux itself.
fn native(case: &str) {
	let dir = scratch(&format!("{case}-native"));
	let out = Command::new(std::env::current_exe().unwrap())
		.env(FIXTURE, case)
		.env_remove("SWOLE_TIME")
		.current_dir(&*dir)
		.output()
		.unwrap();
	assert!(out.status.success(), "{case}: {}", String::from_utf8_lossy(&out.stderr));
}

fn refuses(case: &str, expected: &str, launch: impl Fn(&mut Command)) {
	let dir = scratch(case);
	std::os::unix::fs::symlink("/proc/meminfo", dir.join("memory")).unwrap();
	let mut command = command(&dir, case, "", &[]);
	launch(&mut command);
	let out = command.output().unwrap();
	let stderr = String::from_utf8_lossy(&out.stderr);
	assert!(!out.status.success() && stderr.contains(expected), "{case}: {stderr}");
}

/// Launches with a descriptor limit of `soft` of `hard`, and a descriptor of the launcher's open.
fn limited(soft: u64, hard: u64) -> impl Fn(&mut Command) {
	move |command| {
		// SAFETY: two system calls in the forked child.
		unsafe {
			command.pre_exec(move || {
				let limit = libc::rlimit {
					rlim_cur: soft,
					rlim_max: hard,
				};
				if libc::dup2(0, 40) != 40 || libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
					return Err(std::io::Error::last_os_error());
				}
				Ok(())
			})
		};
	}
}

#[test]
fn swolesim_numbers_descriptors_as_linux_does() {
	native("kernel-descriptors");
	let first = count("kernel-descriptors", |_| {});
	assert_eq!(count("kernel-descriptors", limited(300, 2000)), first);
}

#[test]
fn swolesim_limits_descriptors_whatever_the_hosts_limit() {
	native("kernel-limit");
	let first = count("kernel-limit", |_| {});
	for (soft, hard) in [(300, 600), (1024, 1024), (2000, 2000)] {
		assert_eq!(count("kernel-limit", limited(soft, hard)), first, "{soft} of {hard}");
	}
}

/// A host with no descriptor left for one the guest may open fails the run, never the guest.
#[test]
fn swolesim_refuses_to_pass_on_the_hosts_descriptor_limit() {
	refuses(
		"kernel-exhausted",
		"the host cannot allocate a guest descriptor: errno 24",
		limited(300, 300),
	);
}

/// Recording a refusal takes a descriptor too, which a child out of them must still find.
#[test]
fn swolesim_records_a_childs_refusal_without_a_free_descriptor() {
	refuses(
		"kernel-exhausted-child",
		"the host cannot allocate a guest descriptor: errno 24",
		limited(300, 300),
	);
}

#[test]
fn swolesim_refuses_a_measured_write_to_a_reused_stream() {
	refuses("kernel-reuse-1", "its measured call wrote", |_| {});
	// Its refusal still reaches the runner, though the guest closed its own standard error.
	refuses("kernel-reuse-2", "its measured call wrote", |_| {});
}

#[test]
fn swolesim_answers_every_spelling_of_a_kernel_path_alike() {
	let first = count("kernel-paths", |_| {});
	assert_eq!(count("kernel-paths", limited(300, 2000)), first);
}

#[test]
fn swolesim_refuses_kernel_paths_that_name_the_host() {
	// ARM64 Linux has no readlink of its own, so libc calls readlinkat.
	let readlink = if cfg!(target_arch = "aarch64") {
		"its measured call called readlinkat on /proc/self/exe"
	} else {
		"its measured call called readlink on /proc/self/exe"
	};
	for (case, expected) in [
		("kernel-list-task", "unpinned guest listing of /proc/self/task"),
		("kernel-list-fd", "unpinned guest listing of /proc/self/fd"),
		("kernel-list-cpu", "unpinned guest listing of /sys/devices/system/cpu"),
		("kernel-measured-link", "its measured call called open"),
		("kernel-relative", "unsupported path to another process, /proc/4241"),
		("kernel-measured-thread-exe", readlink),
		("kernel-measured-dot-exe", readlink),
	] {
		refuses(case, expected, |_| {});
	}
}

#[test]
fn swolesim_starts_each_program_with_default_signals() {
	let first = count("kernel-signals", |_| {});
	let ignoring = count("kernel-signals", |command| {
		// SAFETY: system calls in the forked child, on a live mask.
		unsafe {
			command.pre_exec(|| {
				let mut mask: libc::sigset_t = std::mem::zeroed();
				for signal in [libc::SIGHUP, libc::SIGUSR1, libc::SIGQUIT, libc::SIGWINCH] {
					libc::signal(signal, libc::SIG_IGN);
					libc::sigaddset(&mut mask, signal);
				}
				libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());
				Ok(())
			})
		};
	});
	assert_eq!(ignoring, first);
}

#[test]
fn swolesim_answers_for_children_as_linux_does() {
	native("kernel-children");
	count("kernel-children", |_| {});
}

#[test]
fn swolesim_repeats_its_childrens_ids() {
	let first = count("kernel-vpids", |_| {});
	assert_eq!(count("kernel-vpids", |_| {}), first);
}

#[test]
fn swolesim_forks_past_a_thread_tearing_down() {
	native("kernel-teardown");
	count("kernel-teardown", |_| {});
}

/// A forked child's refusal fails the run though its parent, itself the image an exec started,
/// carries on and measures.
#[test]
fn swolesim_fails_a_run_whose_child_it_refused() {
	let expected = format!("unsupported syscall {} (getpriority)", libc::SYS_getpriority);
	refuses("kernel-child-refusal", &expected, |_| {});
}

/// `posix_spawn`'s child says why its exec failed in the memory it shares, which SwoleSim's copy
/// cannot, so the run fails rather than tell its parent the program started.
#[test]
fn swolesim_refuses_a_failed_posix_spawn() {
	refuses(
		"kernel-spawn-missing",
		"a vfork or posix_spawn child ended without running a program",
		|_| {},
	);
}
