//! Each benchmark child has its own group on Unix. A signal stops the groups, then their owners
//! reap and unwind normally, dropping launch copies and scratch, before we take the signal.

use std::io::{self, Read};
use std::process::{Command, ExitStatus, Output};

#[cfg(unix)]
mod signals {
	use std::collections::BTreeSet;
	use std::io::{self, Read};
	use std::os::fd::IntoRawFd;
	use std::sync::Mutex;
	use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

	// As for kill(2), a negative ID targets a benchmark group, a positive one a helper.
	static CHILDREN: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());
	pub(super) static SIGNAL: AtomicI32 = AtomicI32::new(0);
	static WAKE: AtomicI32 = AtomicI32::new(-1);

	#[cfg(target_os = "linux")]
	unsafe extern "C" {
		fn __errno_location() -> *mut libc::c_int;
	}
	#[cfg(target_os = "macos")]
	unsafe extern "C" {
		fn __error() -> *mut libc::c_int;
	}

	pub(super) fn errno() -> *mut libc::c_int {
		#[cfg(target_os = "linux")]
		// SAFETY: libc exposes the calling thread's errno slot for this target.
		unsafe {
			__errno_location()
		}
		#[cfg(target_os = "macos")]
		// SAFETY: libc exposes the calling thread's errno slot for this target.
		unsafe {
			__error()
		}
	}

	pub(super) extern "C" fn interrupt(signal: i32) {
		// libc::write is allowed to overwrite errno. Preserve the interrupted operation's error so
		// a signal cannot turn a caller's real failure into EPIPE or EBADF.
		// SAFETY: errno() returns the calling thread's valid errno slot.
		let saved = unsafe { *errno() };
		// A single byte, even across repeated interrupts, so the handler cannot fill the pipe.
		if SIGNAL.compare_exchange(0, signal, SeqCst, SeqCst).is_ok() {
			// SAFETY: write is async-signal-safe. The pipe lives until process exit.
			unsafe { libc::write(WAKE.load(SeqCst), (&raw const signal).cast(), 1) };
		}
		// SAFETY: errno() returns the same valid slot captured above.
		unsafe { *errno() = saved };
	}

	fn handlers(action: libc::sighandler_t) -> io::Result<()> {
		for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
			let mut current = std::mem::MaybeUninit::uninit();
			// SAFETY: no replacement action, just read the current disposition.
			if unsafe { libc::sigaction(signal, std::ptr::null(), current.as_mut_ptr()) } != 0 {
				return Err(io::Error::last_os_error());
			}
			// SAFETY: sigaction wrote current on success. Respect nohup and background jobs.
			if unsafe { current.assume_init() }.sa_sigaction == libc::SIG_IGN {
				continue;
			}
			// SAFETY: either SIG_DFL or the async-signal-safe handler above.
			if unsafe { libc::signal(signal, action) } == libc::SIG_ERR {
				return Err(io::Error::last_os_error());
			}
		}
		Ok(())
	}

	pub(super) fn install() -> io::Result<()> {
		let (mut reader, writer) = io::pipe()?;
		WAKE.store(writer.into_raw_fd(), SeqCst);
		std::thread::Builder::new().spawn(move || {
			reader.read_exact(&mut [0]).expect("the signal pipe stays open");
			// Hold the lock until the last kill so a concurrent wait cannot recycle a group ID.
			for &target in CHILDREN.lock().unwrap().iter() {
				stop(target);
			}
		})?;
		handlers(interrupt as *const () as libc::sighandler_t)
	}

	pub(super) fn finish() -> io::Result<()> {
		let no_children = CHILDREN.lock().unwrap().is_empty();
		if no_children {
			handlers(libc::SIG_DFL)?;
		}
		let signal = SIGNAL.load(SeqCst);
		if signal != 0 && no_children {
			// SAFETY: our own thread, after restoring the default action.
			unsafe { libc::raise(signal) };
			return Err(io::ErrorKind::Interrupted.into());
		}
		Ok(())
	}

	pub(super) fn watching() -> bool {
		WAKE.load(SeqCst) >= 0
	}

	pub(super) fn interrupted() -> bool {
		SIGNAL.load(SeqCst) != 0
	}

	pub(super) fn register(target: i32) {
		let mut children = CHILDREN.lock().unwrap();
		children.insert(target);
		// The watcher may have finished before spawn returned.
		if interrupted() {
			stop(target);
		}
	}

	fn stop(target: i32) {
		// A guest may ignore signals. Give foreground tools like Git a chance to remove locks.
		let signal = if target < 0 { libc::SIGKILL } else { libc::SIGTERM };
		// SAFETY: the owner hasn't reaped the process yet.
		unsafe { libc::kill(target, signal) };
	}

	pub(super) fn unregister(target: i32) {
		let mut children = CHILDREN.lock().unwrap();
		if target < 0 {
			// Stop any remaining descendants, including those holding a pipe open.
			stop(target);
		}
		children.remove(&target);
	}

	/// Wait without freeing the ID. Only the owner may reap, after unregistering.
	pub(super) fn exited(id: u32) -> io::Result<()> {
		let mut info = std::mem::MaybeUninit::uninit();
		loop {
			// SAFETY: id names our child and info has space for one siginfo_t.
			if unsafe { libc::waitid(libc::P_PID, id, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT) } == 0 {
				return Ok(());
			}
			let err = io::Error::last_os_error();
			if err.kind() != io::ErrorKind::Interrupted {
				return Err(err);
			}
		}
	}

	// The two run locks are taken between phases, with no children or scratch outstanding.
	// A blocking lock can wait indefinitely, so let the signal terminate us there as usual.
	pub(super) fn lock(file: &std::fs::File) -> io::Result<()> {
		if !watching() {
			return file.lock();
		}
		let no_children = CHILDREN.lock().unwrap().is_empty();
		if no_children {
			finish()?;
		}
		let result = file.lock();
		if no_children {
			handlers(interrupt as *const () as libc::sighandler_t)?;
		}
		result
	}

	pub(super) fn block<T>(f: impl FnOnce() -> T) -> io::Result<T> {
		if !watching() {
			return Ok(f());
		}
		let no_children = CHILDREN.lock().unwrap().is_empty();
		if no_children {
			handlers(libc::SIG_DFL)?;
		}
		let result = f();
		if no_children {
			handlers(interrupt as *const () as libc::sighandler_t)?;
		}
		Ok(result)
	}
}

pub fn run(args: &[String]) -> Result<(), String> {
	#[cfg(unix)]
	if matches!(args.first().map(String::as_str), Some("bench" | "sim" | "inspect")) {
		signals::install().map_err(|e| format!("cannot handle interrupts: {e}"))?;
		let result = crate::cli(args);
		signals::finish().map_err(|e| format!("cannot restore signals: {e}"))?;
		return result;
	}
	crate::cli(args)
}

pub fn lock(file: &std::fs::File) -> io::Result<()> {
	#[cfg(unix)]
	return signals::lock(file);
	#[cfg(windows)]
	file.lock()
}

/// A file whose flock is released before its descriptor closes.
///
/// On Linux a forked child inherits the open file description. Explicitly unlocking in `Drop`
/// prevents that inherited descriptor from extending the lock's lifetime until the child execs.
pub(crate) struct LockedFile(std::fs::File);

impl LockedFile {
	pub(crate) fn new(file: std::fs::File) -> Self {
		Self(file)
	}

	#[cfg(test)]
	pub(crate) fn lock(file: std::fs::File) -> io::Result<Self> {
		crate::lifecycle::lock(&file)?;
		Ok(Self(file))
	}
}

impl std::ops::Deref for LockedFile {
	type Target = std::fs::File;

	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

impl Drop for LockedFile {
	fn drop(&mut self) {
		if let Err(error) = self.0.unlock() {
			eprintln!("swole: cannot release file lock, which closing it releases instead: {error}");
		}
	}
}

pub fn interrupted() -> bool {
	#[cfg(unix)]
	return signals::interrupted();
	#[cfg(windows)]
	false
}

pub fn block<T>(f: impl FnOnce() -> T) -> io::Result<T> {
	#[cfg(unix)]
	return signals::block(f);
	#[cfg(windows)]
	Ok(f())
}

pub struct Child {
	pub inner: std::process::Child,
	done: bool,
	#[cfg(unix)]
	target: i32,
}

impl Child {
	/// A foreground command can ask for input from the controlling terminal.
	pub fn spawn(command: &mut Command) -> io::Result<Self> {
		Self::start(command, false)
	}

	pub fn spawn_grouped(command: &mut Command) -> io::Result<Self> {
		Self::start(command, true)
	}

	fn start(command: &mut Command, grouped: bool) -> io::Result<Self> {
		if interrupted() {
			return Err(io::ErrorKind::Interrupted.into());
		}
		#[cfg(windows)]
		let _ = grouped;
		#[cfg(unix)]
		let group = grouped && signals::watching();
		#[cfg(unix)]
		if group {
			std::os::unix::process::CommandExt::process_group(command, 0);
		}
		let inner = command.spawn()?;
		#[cfg(unix)]
		let target = {
			let id = inner.id() as i32;
			let target = if group { -id } else { id };
			if signals::watching() {
				signals::register(target);
			}
			target
		};
		Ok(Self {
			inner,
			done: false,
			#[cfg(unix)]
			target,
		})
	}

	pub fn wait(&mut self) -> io::Result<ExitStatus> {
		drop(self.inner.stdin.take());
		#[cfg(unix)]
		if !self.done && signals::watching() {
			signals::exited(self.inner.id())?;
			signals::unregister(self.target);
		}
		self.done = true;
		self.inner.wait()
	}

	pub fn stop(&mut self) -> io::Result<ExitStatus> {
		if !self.done {
			#[cfg(unix)]
			if signals::watching() {
				signals::unregister(self.target);
			}
			let _ = self.inner.kill();
			self.done = true;
		}
		self.inner.wait()
	}

	/// Drain both streams while waiting. A descendant may keep a pipe open past the leader's
	/// exit, so stop the group before joining the readers.
	pub fn output(mut self) -> io::Result<Output> {
		fn bytes(mut pipe: impl Read) -> io::Result<Vec<u8>> {
			let mut out = Vec::new();
			pipe.read_to_end(&mut out)?;
			Ok(out)
		}
		std::thread::scope(move |scope| {
			let out = self.inner.stdout.take().expect("stdout is piped");
			let stdout = std::thread::Builder::new().spawn_scoped(scope, move || bytes(out))?;
			let stderr = self
				.inner
				.stderr
				.take()
				.map(|err| std::thread::Builder::new().spawn_scoped(scope, move || bytes(err)))
				.transpose()?;
			let status = self.wait()?;
			Ok(Output {
				status,
				stdout: stdout.join().unwrap()?,
				stderr: stderr.map(|t| t.join().unwrap()).transpose()?.unwrap_or_default(),
			})
		})
	}
}

impl Drop for Child {
	fn drop(&mut self) {
		if !self.done {
			let _ = self.stop();
		}
	}
}

/// Cargo probes are also used by test and check, which have their own signal handling.
pub trait Capture {
	fn capture(&mut self) -> io::Result<Output>;
}

impl Capture for Command {
	fn capture(&mut self) -> io::Result<Output> {
		#[cfg(unix)]
		if signals::watching() {
			use std::process::Stdio;
			return Child::spawn(self.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?.output();
		}
		self.output()
	}
}

#[cfg(all(test, unix))]
mod test {
	use super::signals;
	use std::sync::atomic::Ordering::SeqCst;

	fn current_action(signal: libc::c_int) -> libc::sighandler_t {
		let mut action = std::mem::MaybeUninit::uninit();
		let result = {
			// SAFETY: sigaction writes one sigaction to the valid output pointer and changes nothing.
			unsafe { libc::sigaction(signal, std::ptr::null(), action.as_mut_ptr()) }
		};
		assert_eq!(result, 0);
		// SAFETY: the call above initialized the action on success.
		unsafe { action.assume_init() }.sa_sigaction
	}

	#[test]
	fn interrupt_preserves_errno() {
		#[cfg(any(target_os = "linux", target_os = "macos"))]
		{
			signals::SIGNAL.store(0, SeqCst);
			let errno = signals::errno();
			// SAFETY: errno() returns the calling thread's valid errno slot.
			unsafe { *errno = libc::EAGAIN };
			signals::interrupt(libc::SIGINT);
			// SAFETY: errno() remains the calling thread's valid errno slot.
			assert_eq!(unsafe { *errno }, libc::EAGAIN);
			signals::SIGNAL.store(0, SeqCst);
		}
	}

	#[test]
	fn block_restores_default_only_without_registered_children() {
		const CHILD: &str = "SWOLE_LIFECYCLE_SIGNAL_TEST_CHILD";
		if std::env::var_os(CHILD).is_none() {
			let status = std::process::Command::new(std::env::current_exe().unwrap())
				.args([
					"--exact",
					"lifecycle::test::block_restores_default_only_without_registered_children",
					"--nocapture",
				])
				.env(CHILD, "1")
				.status()
				.unwrap();
			assert!(status.success(), "isolated lifecycle test exited with {status}");
			return;
		}
		signals::install().unwrap();
		signals::SIGNAL.store(0, SeqCst);

		let path = std::env::temp_dir().join(format!("swole-lifecycle-test-{}", std::process::id()));
		let file = std::fs::File::create(&path).unwrap();
		assert!(signals::block(|| current_action(libc::SIGINT) == libc::SIG_DFL).unwrap());
		assert_ne!(current_action(libc::SIGINT), libc::SIG_DFL);

		signals::register(std::process::id() as i32);
		assert!(!signals::block(|| current_action(libc::SIGINT) == libc::SIG_DFL).unwrap());
		assert_ne!(current_action(libc::SIGINT), libc::SIG_DFL);
		assert!(signals::lock(&file).is_ok());
		signals::unregister(std::process::id() as i32);
		assert!(signals::lock(&file).is_ok());
		signals::finish().unwrap();
		std::fs::remove_file(path).unwrap();
	}
}
