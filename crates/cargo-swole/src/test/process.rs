//! A test process in a process group of its own, with its stdout and stderr on one pipe, so a
//! bound that runs out kills everything it started, and nothing it started outlives it.

use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// How long a process has between SIGTERM and SIGKILL, and how long its output may stay open
/// once it exits. SIGTERM comes first because a runner such as `simctl spawn` passes it on to
/// the test, but dies to SIGKILL and leaves the test running.
const GRACE: Duration = Duration::from_secs(1);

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
}

/// The process groups running now, which a signal that ends swole kills first: they are not
/// in swole's own group, so the terminal's SIGINT never reaches them.
static GROUPS: [AtomicI32; 4096] = [const { AtomicI32::new(0) }; 4096];

/// Kills every group running, then dies of `signum` as swole would have.
extern "C" fn handle(signum: i32) {
	for group in &GROUPS {
		let pid = group.load(Ordering::SeqCst);
		if pid > 0 {
			// SAFETY: kill is async-signal-safe.
			unsafe { kill(-pid, SIGKILL) };
		}
	}
	// SAFETY: signal and raise are async-signal-safe.
	unsafe {
		signal(signum, SIG_DFL);
		raise(signum);
	}
}

/// What a process did next.
pub enum Next {
	/// It printed this.
	Output(Vec<u8>),
	/// The deadline passed with it still running.
	Timeout,
	/// It exited, and everything it started is gone.
	Done(ExitStatus),
}

enum Message {
	Output(Vec<u8>),
	Closed,
	Exited,
}

/// A process running in its own group.
pub struct Child {
	child: std::process::Child,
	slot: usize,
	messages: Receiver<Message>,
	status: Option<ExitStatus>,
	closed: bool,
	/// When output stops being waited for, once the process exited.
	drain: Option<Instant>,
	/// When the group gets SIGKILL, once it got SIGTERM.
	kill: Option<Instant>,
}

/// Starts `command` in a group of its own, its stdin empty and its stdout and stderr one pipe.
pub fn spawn(mut command: Command) -> Result<Child, String> {
	static INSTALL: std::sync::Once = std::sync::Once::new();
	INSTALL.call_once(|| {
		for signum in [SIGHUP, SIGINT, SIGTERM] {
			// SAFETY: the handler makes only async-signal-safe calls.
			unsafe { signal(signum, handle as extern "C" fn(i32) as usize) };
		}
	});
	let (mut reader, writer) = std::io::pipe().map_err(|e| format!("cannot open a pipe: {e}"))?;
	let copy = writer.try_clone().map_err(|e| format!("cannot open a pipe: {e}"))?;
	command
		.stdin(Stdio::null())
		.stdout(copy)
		.stderr(writer)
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
	// The command holds the pipe's write ends, which would keep it open after the process exits.
	drop(command);
	let pid = child.id();
	GROUPS[slot].store(pid as i32, Ordering::SeqCst);
	let (sender, messages) = std::sync::mpsc::channel();
	let output: Sender<Message> = sender.clone();
	std::thread::spawn(move || {
		let mut buffer = vec![0; 64 * 1024];
		loop {
			match reader.read(&mut buffer) {
				Ok(0) => break,
				Ok(n) => {
					if output.send(Message::Output(buffer[..n].to_vec())).is_err() {
						return;
					}
				}
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
				Err(_) => break,
			}
		}
		let _ = output.send(Message::Closed);
	});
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
		let _ = sender.send(Message::Exited);
	});
	Ok(Child {
		child,
		slot,
		messages,
		status: None,
		closed: false,
		drain: None,
		kill: None,
	})
}

impl Child {
	fn signal(&self, signal: i32) {
		// SAFETY: signals the process's own group, which outlives it until it is reaped.
		unsafe { kill(-(self.child.id() as i32), signal) };
	}

	/// What the process does next, or [`Next::Timeout`] once `deadline` passes while it runs.
	/// A process that was terminated or exited gets its own bounds instead.
	pub fn next(&mut self, deadline: Instant) -> Result<Next, String> {
		loop {
			let now = Instant::now();
			if let Some(status) = self.status
				&& (self.closed || self.drain.is_some_and(|drain| now >= drain))
			{
				return Ok(Next::Done(status));
			}
			if self.status.is_none()
				&& let Some(kill) = self.kill
				&& now >= kill
			{
				self.signal(SIGKILL);
			}
			let until = match (self.status, self.kill) {
				(Some(_), _) => self.drain.expect("an exited process drains"),
				(None, Some(kill)) if now < kill => kill,
				(None, Some(_)) => now + GRACE,
				(None, None) => deadline,
			};
			match self.messages.recv_timeout(until.saturating_duration_since(now)) {
				Ok(Message::Output(bytes)) => return Ok(Next::Output(bytes)),
				Ok(Message::Closed) => self.closed = true,
				Ok(Message::Exited) => {
					// Whatever it left behind in its group dies with it.
					self.signal(SIGKILL);
					let status = self.child.wait().map_err(|e| format!("cannot wait for a test: {e}"))?;
					GROUPS[self.slot].store(-1, Ordering::SeqCst);
					self.status = Some(status);
					self.drain = Some(Instant::now() + GRACE);
				}
				Err(RecvTimeoutError::Timeout) => {
					if self.status.is_none() && self.kill.is_none() && Instant::now() >= deadline {
						return Ok(Next::Timeout);
					}
				}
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
