//! A test process in a process group of its own, so a bound that runs out kills everything left in
//! it, and no process still in the group outlives it.

use std::io::{PipeReader, PipeWriter, Read};
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

/// How long a process has between SIGTERM and SIGKILL, and how long another may hold its output
/// open once its group is killed. SIGTERM comes first because a runner such as `simctl spawn`
/// passes it on to the test, but dies to SIGKILL and leaves the test running.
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
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Waits for swole to die of the signal ending it, if one is, rather than report the tests it
/// stopped as failures.
pub fn yield_to_interrupt() {
	while INTERRUPTED.load(Ordering::SeqCst) {
		std::thread::park();
	}
}

/// The pipe the handler wakes the watcher through.
static WAKE: AtomicI32 = AtomicI32::new(-1);
static SIGNAL: AtomicI32 = AtomicI32::new(0);

fn ignored(signum: i32) -> Result<bool, String> {
	let mut current = std::mem::MaybeUninit::<libc::sigaction>::uninit();
	// SAFETY: passing a null action pointer only queries the current disposition, and the output
	// pointer points to valid uninitialized storage for the kernel to fill.
	if unsafe { libc::sigaction(signum, std::ptr::null(), current.as_mut_ptr()) } != 0 {
		return Err(format!(
			"cannot read signal {signum}'s action: {}",
			std::io::Error::last_os_error()
		));
	}
	// SAFETY: sigaction returned zero, so it initialized `current`.
	Ok(unsafe { current.assume_init() }.sa_sigaction == libc::SIG_IGN)
}

/// Wakes the watcher with `signum`, the only thing a handler can safely do.
extern "C" fn handle(signum: i32) {
	let byte = signum as u8;
	if SIGNAL
		.compare_exchange(0, signum, Ordering::SeqCst, Ordering::SeqCst)
		.is_ok()
	{
		// SAFETY: write is async-signal-safe, and the buffer is one byte.
		unsafe { write(WAKE.load(Ordering::SeqCst), &byte, 1) };
	}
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
		// Wait for in-flight spawns to publish their groups or reap them, then keep new ones
		// out until we die. Even a spawn stalled longer than GRACE cannot miss both sweeps.
		let _stopped = SPAWN.write().unwrap_or_else(PoisonError::into_inner);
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
		// Preserve nohup and other callers that deliberately ignore this signal. Reading the
		// disposition with sigaction avoids the temporary default action a signal() probe would
		// expose to a concurrent signal.
		if ignored(signum)? {
			continue;
		}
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
	/// It exited, and everything left in its group was killed.
	Done {
		status: ExitStatus,
		/// Whether a process that left its group still held its output open, so what was read may
		/// not be all of it.
		truncated: bool,
	},
}

enum Message {
	Output(Vec<u8>),
	Error(Vec<u8>),
	/// One of stdout and stderr ended, or was given up on.
	Closed {
		truncated: bool,
	},
	Exited,
}

/// A process running in its own group.
pub struct Child {
	child: std::process::Child,
	slot: usize,
	/// What the process did, each when it was seen, so a bound is judged by when it happened
	/// rather than by when the runner got to it.
	messages: Receiver<(Instant, Message)>,
	/// The next of them, taken but not yet handled.
	queued: Option<(Instant, Message)>,
	/// When the process exited, which [`Message::Exited`] may still be queued behind output for.
	exited: Arc<OnceLock<Instant>>,
	status: Option<ExitStatus>,
	/// How many of stdout and stderr closed.
	closed: usize,
	/// Whether either was given up on while still open.
	truncated: bool,
	/// Dropped once the group is killed, which tells the readers of its output.
	running: Option<PipeWriter>,
	/// When the group gets SIGKILL, once it got SIGTERM.
	kill: Option<Instant>,
}

#[cfg(test)]
thread_local! {
	/// How long the readers of each process this thread spawns sit on a read before sending it, as
	/// on a host too loaded to run them.
	pub static STALL: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Sends each read of `reader` as `wrap` makes it, then [`Message::Closed`].
fn forward(
	mut reader: PipeReader,
	running: Arc<PipeReader>,
	sender: SyncSender<(Instant, Message)>,
	wrap: fn(Vec<u8>) -> Message,
) {
	#[cfg(test)]
	let stall = STALL.get();
	std::thread::spawn(move || {
		let mut buffer = vec![0; 64 * 1024];
		// When a pipe still open is given up on, once the group is killed.
		let mut deadline = None;
		let truncated = loop {
			let now = Instant::now();
			let Ok((output, killed)) = poll(&reader, deadline.is_none().then_some(&*running), deadline) else {
				break true;
			};
			if killed {
				deadline = Some(Instant::now() + GRACE);
			}
			// Without a writer, what the pipe holds is all there is, however late it is read. With
			// one, `now` is from before the poll, so a stall since cannot pass for a pipe held open.
			if output & libc::POLLHUP == 0 && deadline.is_some_and(|deadline| now >= deadline) {
				break true;
			}
			if output == 0 {
				continue;
			}
			match reader.read(&mut buffer) {
				Ok(0) => break false,
				Ok(n) => {
					#[cfg(test)]
					std::thread::sleep(stall);
					if sender.send((Instant::now(), wrap(buffer[..n].to_vec()))).is_err() {
						return;
					}
				}
				Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
				Err(_) => break true,
			}
		};
		let _ = sender.send((Instant::now(), Message::Closed { truncated }));
	});
}

/// Waits until `reader` can be read or closes, `running` closes, or `deadline` passes, and
/// returns what `reader` is ready for and whether `running` closed.
fn poll(
	reader: &PipeReader,
	running: Option<&PipeReader>,
	deadline: Option<Instant>,
) -> std::io::Result<(libc::c_short, bool)> {
	let entry = |fd| libc::pollfd {
		fd,
		events: libc::POLLIN,
		revents: 0,
	};
	// A negative descriptor is skipped.
	let mut fds = [entry(reader.as_raw_fd()), entry(running.map_or(-1, AsRawFd::as_raw_fd))];
	let timeout = deadline.map_or(-1, |deadline| {
		// Rounded up, so it wakes past the deadline rather than spin just before it.
		deadline.saturating_duration_since(Instant::now()).as_millis() as i32 + 1
	});
	// SAFETY: `fds` holds as many entries as it says, and both pipes outlive the call.
	if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) } < 0 {
		let error = std::io::Error::last_os_error();
		return match error.kind() {
			std::io::ErrorKind::Interrupted => Ok((0, false)),
			_ => Err(error),
		};
	}
	Ok((fds[0].revents, fds[1].revents != 0))
}

/// Held to write while pipes open and to read while a process starts: macOS opens a pipe before
/// it marks it close-on-exec, and one started in between would hold another's output open.
static SPAWN: RwLock<()> = RwLock::new(());

/// Publish a newly started group while holding SPAWN. If an interrupt raced the spawn, kill
/// the group and reap its leader before the watcher takes over.
fn register(child: &mut std::process::Child, group: &AtomicI32, interrupted: &AtomicBool) {
	let pid = child.id() as i32;
	group.store(pid, Ordering::SeqCst);
	if interrupted.load(Ordering::SeqCst) {
		// SAFETY: the unreaped leader owns the process group this spawn just created.
		unsafe { kill(-pid, SIGKILL) };
		let _ = child.wait();
		group.store(0, Ordering::SeqCst);
	}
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
	let opening = SPAWN.write().unwrap_or_else(PoisonError::into_inner);
	let ((out, out_writer), (err, err_writer), (alive, running)) = (pipe()?, pipe()?, pipe()?);
	drop(opening);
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
	let starting = SPAWN.read().unwrap_or_else(PoisonError::into_inner);
	let mut child = match command.spawn() {
		Ok(child) => child,
		Err(e) => {
			GROUPS[slot].store(0, Ordering::SeqCst);
			return Err(format!("cannot run {:?}: {e}", command.get_program()));
		}
	};
	register(&mut child, &GROUPS[slot], &INTERRUPTED);
	drop(starting);
	// The command holds the pipes' write ends, which would keep them open after the process exits.
	drop(command);
	yield_to_interrupt();
	let pid = child.id();
	let (sender, messages) = std::sync::mpsc::sync_channel(QUEUED);
	let alive = Arc::new(alive);
	forward(out, alive.clone(), sender.clone(), Message::Output);
	forward(err, alive, sender.clone(), Message::Error);
	let exited = Arc::new(OnceLock::new());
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
		let now = Instant::now();
		let _ = observed.set(now);
		let _ = sender.send((now, Message::Exited));
	});
	Ok(Child {
		child,
		slot,
		messages,
		queued: None,
		exited,
		status: None,
		closed: 0,
		truncated: false,
		running: Some(running),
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
				&& self.closed == 2
			{
				return Ok(Next::Done {
					status,
					truncated: self.truncated,
				});
			}
			if self.queued.is_none() {
				match self.messages.try_recv() {
					Ok(queued) => self.queued = Some(queued),
					Err(TryRecvError::Empty) => {}
					Err(TryRecvError::Disconnected) => return Err("lost track of a test process".to_owned()),
				}
			}
			if self.status.is_none() {
				// As of the next thing the process did, or of now when it did nothing since.
				let at = self.queued.as_ref().map_or(now, |(at, _)| *at);
				match self.kill {
					None if timed_out(at, self.exited.get().copied(), deadline) => return Ok(Next::Timeout),
					Some(kill) if now >= kill => self.signal(SIGKILL),
					_ => {}
				}
			}
			let Some((_, message)) = self.queued.take() else {
				let until = match (self.status, self.kill) {
					// Its output ends or is given up on, and either is on the way.
					(Some(_), _) => now + GRACE,
					(None, Some(kill)) if now < kill => kill,
					(None, Some(_)) => now + GRACE,
					// It exited in time, and its exit is on the way.
					(None, None) if self.exited.get().is_some() => now + GRACE,
					(None, None) => deadline,
				};
				match self.messages.recv_timeout(until.saturating_duration_since(now)) {
					Ok(queued) => self.queued = Some(queued),
					Err(RecvTimeoutError::Timeout) => {}
					Err(RecvTimeoutError::Disconnected) => return Err("lost track of a test process".to_owned()),
				}
				continue;
			};
			match message {
				Message::Output(bytes) => return Ok(Next::Output(bytes)),
				Message::Error(bytes) => return Ok(Next::Error(bytes)),
				Message::Closed { truncated } => {
					self.closed += 1;
					self.truncated |= truncated;
				}
				Message::Exited => {
					// A wrapper such as `simctl spawn` may exit on SIGTERM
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
					self.running = None;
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

/// Whether a process ran past `deadline`, judged `at` the next thing it did: an exit before the
/// deadline is in time however late the runner reads it, and output read before the deadline may
/// still move it, as a test that started there gets its own.
fn timed_out(at: Instant, exited: Option<Instant>, deadline: Instant) -> bool {
	at >= deadline && !exited.is_some_and(|exited| exited < deadline)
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_sig_ign_without_changing_the_disposition() {
		let signum = libc::SIGURG;
		let mut old = std::mem::MaybeUninit::<libc::sigaction>::uninit();
		// SAFETY: zero initializes the platform action structure before setting its handler.
		let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
		action.sa_sigaction = libc::SIG_IGN;
		// SAFETY: install SIG_IGN for a signal reserved for this test and save its previous action.
		assert_eq!(unsafe { libc::sigaction(signum, &action, old.as_mut_ptr()) }, 0);
		assert!(ignored(signum).unwrap());
		// SAFETY: restore the action initialized by the preceding sigaction call.
		let restored = unsafe { libc::sigaction(signum, old.as_ptr(), std::ptr::null_mut()) };
		assert_eq!(restored, 0);
	}

	#[test]
	fn judges_a_timeout_by_when_the_process_acted() {
		let deadline = Instant::now() + Duration::from_secs(10);
		let before = deadline - Duration::from_secs(1);
		let after = deadline + Duration::from_secs(1);
		// Still running with nothing queued, or printing, past the deadline.
		assert!(timed_out(after, None, deadline));
		// Output from before the deadline is read first, however late.
		assert!(!timed_out(before, None, deadline));
		assert!(!timed_out(before, Some(after), deadline));
		// An exit in time, read late, behind output read late.
		assert!(!timed_out(after, Some(before), deadline));
		// An exit past the deadline, even with the runner only now reading it.
		assert!(timed_out(after, Some(after), deadline));
		assert!(timed_out(deadline, Some(deadline), deadline));
	}
}

#[cfg(test)]
mod test;
