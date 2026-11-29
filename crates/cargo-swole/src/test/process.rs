//! A test process in a process group of its own, so a bound that runs out kills everything it
//! started, and nothing it started outlives it.

use std::io::Read;
use std::os::fd::IntoRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

/// How long a process has between SIGTERM and SIGKILL, and how long its output may stay open
/// once it exits. SIGTERM comes first because a runner such as `simctl spawn` passes it on to
/// the test, but dies to SIGKILL and leaves the test running.
const GRACE: Duration = Duration::from_secs(1);

/// How many reads of output may wait to be handled, so a process that prints without end waits
/// for the runner rather than filling its memory.
const QUEUED: usize = 64;

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;
const SIG_DFL: usize = 0;
const P_PID: i32 = 1;
const WEXITED: i32 = 4;
#[cfg(target_os = "linux")]
const WNOWAIT: i32 = 0x0100_0000;
#[cfg(target_os = "macos")]
const WNOWAIT: i32 = 0x20;
const EINTR: i32 = 4;

unsafe extern "C" {
	fn kill(pid: i32, signal: i32) -> i32;
	fn waitid(idtype: i32, id: u32, info: *mut [u64; 16], options: i32) -> i32;
	fn signal(signum: i32, handler: usize) -> usize;
	fn raise(signum: i32) -> i32;
	fn write(fd: i32, buf: *const u8, count: usize) -> isize;
}

/// The process groups running now, which a signal that ends swole stops first: they are not in
/// swole's own group, so the terminal's SIGINT never reaches them.
static GROUPS: [AtomicI32; 4096] = [const { AtomicI32::new(0) }; 4096];

/// Whether a signal is ending swole, so what its tests did since is no result.
static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Waits for swole to die of the signal ending it, if one is, rather than report the tests it
/// stopped as failures.
pub fn yield_to_interrupt() {
	while INTERRUPTED.load(Ordering::SeqCst) {
		std::thread::park();
	}
}

/// The pipe the handler wakes the watcher through.
static WAKE: AtomicI32 = AtomicI32::new(-1);

/// Wakes the watcher with `signum`, the only thing a handler can safely do.
extern "C" fn handle(signum: i32) {
	let byte = signum as u8;
	// SAFETY: write is async-signal-safe, and the buffer is one byte.
	unsafe { write(WAKE.load(Ordering::SeqCst), &byte, 1) };
}

/// Sends every running group `signal`.
fn signal_groups(signal: i32) {
	for group in &GROUPS {
		let pid = group.load(Ordering::SeqCst);
		if pid > 0 {
			// SAFETY: signals a group swole started.
			unsafe { kill(-pid, signal) };
		}
	}
}

/// Has a signal that ends swole give each running group SIGTERM, then SIGKILL after the grace,
/// before swole dies of it as it would have.
fn watch_signals() -> Result<(), String> {
	let (mut reader, writer) = std::io::pipe().map_err(|e| format!("cannot open a pipe: {e}"))?;
	WAKE.store(writer.into_raw_fd(), Ordering::SeqCst);
	std::thread::spawn(move || {
		let mut byte = [0u8];
		if reader.read_exact(&mut byte).is_err() {
			return;
		}
		INTERRUPTED.store(true, Ordering::SeqCst);
		signal_groups(SIGTERM);
		std::thread::sleep(GRACE);
		signal_groups(SIGKILL);
		// SAFETY: restores the default action, then raises the signal that woke the watcher.
		unsafe {
			signal(i32::from(byte[0]), SIG_DFL);
			raise(i32::from(byte[0]));
		}
	});
	for signum in [SIGHUP, SIGINT, SIGTERM] {
		// SAFETY: the handler makes only an async-signal-safe call.
		unsafe { signal(signum, handle as extern "C" fn(i32) as usize) };
	}
	Ok(())
}

/// What a process did next.
pub enum Next {
	/// It wrote this to stdout.
	Output(Vec<u8>),
	/// It wrote this to stderr.
	Error(Vec<u8>),
	/// The deadline passed with it still running.
	Timeout,
	/// It exited, and everything it started is gone.
	Done(ExitStatus),
}

enum Message {
	Output(Vec<u8>),
	Error(Vec<u8>),
	Closed,
	Exited,
}

/// A process running in its own group.
pub struct Child {
	child: std::process::Child,
	slot: usize,
	messages: Receiver<Message>,
	/// Whether the process exited, which [`Message::Exited`] may still be queued behind output for.
	exited: Arc<AtomicBool>,
	status: Option<ExitStatus>,
	/// How many of stdout and stderr closed.
	closed: usize,
	/// When output stops being waited for, once the process exited.
	drain: Option<Instant>,
	/// When the group gets SIGKILL, once it got SIGTERM.
	kill: Option<Instant>,
}

/// Sends each read of `reader` as `wrap` makes it, then [`Message::Closed`].
fn forward(mut reader: std::io::PipeReader, sender: SyncSender<Message>, wrap: fn(Vec<u8>) -> Message) {
	std::thread::spawn(move || {
		let mut buffer = vec![0; 64 * 1024];
		loop {
			match reader.read(&mut buffer) {
				Ok(0) => break,
				Ok(n) => {
					if sender.send(wrap(buffer[..n].to_vec())).is_err() {
						return;
					}
				}
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
				Err(_) => break,
			}
		}
		let _ = sender.send(Message::Closed);
	});
}

/// Starts `command` in a group of its own, its stdin empty. Its stdout, which libtest's lines
/// are read from, stays apart from its stderr, where a test's children write progress that
/// would otherwise split them.
pub fn spawn(mut command: Command) -> Result<Child, String> {
	// No group starts once a signal is ending swole, which could outlive the watcher's sweep.
	yield_to_interrupt();
	static INSTALL: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
	INSTALL.get_or_init(watch_signals).clone()?;
	let pipe = || std::io::pipe().map_err(|e| format!("cannot open a pipe: {e}"));
	let ((out, out_writer), (err, err_writer)) = (pipe()?, pipe()?);
	command
		.stdin(Stdio::null())
		.stdout(out_writer)
		.stderr(err_writer)
		.process_group(0);
	let slot = GROUPS
		.iter()
		.position(|group| {
			group
				.compare_exchange(0, -1, Ordering::SeqCst, Ordering::SeqCst)
				.is_ok()
		})
		.ok_or("more than 4096 processes at once")?;
	let child = match command.spawn() {
		Ok(child) => child,
		Err(e) => {
			GROUPS[slot].store(0, Ordering::SeqCst);
			return Err(format!("cannot run {:?}: {e}", command.get_program()));
		}
	};
	// The command holds the pipes' write ends, which would keep them open after the process exits.
	drop(command);
	let pid = child.id();
	GROUPS[slot].store(pid as i32, Ordering::SeqCst);
	let (sender, messages) = std::sync::mpsc::sync_channel(QUEUED);
	forward(out, sender.clone(), Message::Output);
	forward(err, sender.clone(), Message::Error);
	let exited = Arc::new(AtomicBool::new(false));
	let observed = exited.clone();
	std::thread::spawn(move || {
		// Waits without reaping, so the group stays the process's until its stragglers are killed.
		let mut info = [0u64; 16];
		loop {
			// SAFETY: `info` is as large as a siginfo_t.
			if unsafe { waitid(P_PID, pid, &mut info, WEXITED | WNOWAIT) } == 0 {
				break;
			}
			if std::io::Error::last_os_error().raw_os_error() != Some(EINTR) {
				break;
			}
		}
		observed.store(true, Ordering::SeqCst);
		let _ = sender.send(Message::Exited);
	});
	Ok(Child {
		child,
		slot,
		messages,
		exited,
		status: None,
		closed: 0,
		drain: None,
		kill: None,
	})
}

impl Child {
	fn signal(&self, signal: i32) {
		// SAFETY: signals the process's own group, which outlives it until it is reaped.
		unsafe { kill(-(self.child.id() as i32), signal) };
	}

	/// What the process does next, or [`Next::Timeout`] once `deadline` passes while it runs,
	/// even while it keeps printing. A process that was terminated or exited gets its own bounds
	/// instead.
	pub fn next(&mut self, deadline: Instant) -> Result<Next, String> {
		loop {
			let now = Instant::now();
			if let Some(status) = self.status
				&& (self.closed == 2 || self.drain.is_some_and(|drain| now >= drain))
			{
				return Ok(Next::Done(status));
			}
			if self.status.is_none() {
				match self.kill {
					// One that exited in time is not timed out by its output still being read.
					None if now >= deadline && !self.exited.load(Ordering::SeqCst) => return Ok(Next::Timeout),
					Some(kill) if now >= kill => self.signal(SIGKILL),
					_ => {}
				}
			}
			let until = match (self.status, self.kill) {
				(Some(_), _) => self.drain.expect("an exited process drains"),
				(None, Some(kill)) if now < kill => kill,
				(None, Some(_)) => now + GRACE,
				(None, None) if self.exited.load(Ordering::SeqCst) => now + GRACE,
				(None, None) => deadline,
			};
			match self.messages.recv_timeout(until.saturating_duration_since(now)) {
				Ok(Message::Output(bytes)) => return Ok(Next::Output(bytes)),
				Ok(Message::Error(bytes)) => return Ok(Next::Error(bytes)),
				Ok(Message::Closed) => self.closed += 1,
				Ok(Message::Exited) => {
					// A wrapper such as `simctl spawn` or cross's docker client may exit on SIGTERM
					// while what it passed the signal to still winds down, so its group keeps the
					// grace: the watcher's while swole is interrupted, else the bound's.
					yield_to_interrupt();
					if let Some(kill) = self.kill {
						std::thread::sleep(kill.saturating_duration_since(Instant::now()));
					}
					// Whatever it left behind in its group dies with it.
					self.signal(SIGKILL);
					let status = self.child.wait().map_err(|e| format!("cannot wait for a test: {e}"))?;
					GROUPS[self.slot].store(-1, Ordering::SeqCst);
					self.status = Some(status);
					self.drain = Some(Instant::now() + GRACE);
				}
				Err(RecvTimeoutError::Timeout) => {}
				Err(RecvTimeoutError::Disconnected) => {
					return Err("lost track of a test process".to_owned());
				}
			}
		}
	}

	/// Sends the group SIGTERM, then SIGKILL once its grace runs out; [`Child::next`] reports it
	/// done.
	pub fn terminate(&mut self) {
		if self.status.is_none() && self.kill.is_none() {
			self.signal(SIGTERM);
			self.kill = Some(Instant::now() + GRACE);
		}
	}
}

impl Drop for Child {
	fn drop(&mut self) {
		if self.status.is_none() {
			self.signal(SIGKILL);
			let _ = self.child.wait();
		}
		GROUPS[self.slot].store(0, Ordering::SeqCst);
	}
}

/// How a status reads: the code it exited with, or the signal that killed it. A code past 128,
/// as a shell or `mbx reserve` exits when its child dies of a signal, also names the signal.
pub fn describe(status: ExitStatus) -> String {
	match (status.code(), status.signal()) {
		(Some(code), _) => match signal_name(code - 128) {
			Some(name) if code > 128 => format!("exit code {code} ({name})"),
			_ => format!("exit code {code}"),
		},
		(None, Some(signal)) => match signal_name(signal) {
			Some(name) => format!("signal {signal} ({name})"),
			None => format!("signal {signal}"),
		},
		(None, None) => status.to_string(),
	}
}

/// The name of a signal a crash or kill sends, if `signal` is one.
fn signal_name(signal: i32) -> Option<&'static str> {
	Some(match signal {
		4 => "SIGILL",
		6 => "SIGABRT",
		7 if cfg!(target_os = "linux") => "SIGBUS",
		10 if cfg!(target_os = "macos") => "SIGBUS",
		8 => "SIGFPE",
		9 => "SIGKILL",
		11 => "SIGSEGV",
		15 => "SIGTERM",
		_ => return None,
	})
}
