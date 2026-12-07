//! The split that keeps administrator rights out of what swole runs on Windows. An elevated
//! swole runs nothing itself: it relaunches itself under a restricted token, which runs Cargo,
//! build scripts, and benchmarks unelevated, and holds only the ETW sessions that need elevation,
//! for it, over a pair of anonymous pipes: probe what the host counts, start a session counting
//! some sources, stop it and count a pass's calls from its trace, or abort it.
//!
//! The protocol takes no path, so the unelevated run, which builds untrusted code, never names a
//! file the elevated broker writes: each trace lives in the broker's own scratch directory, which
//! only administrators may open or replace, and whose owner may not re-ACL, and only its counts
//! cross back. It counts only a
//! process the run started, which runs as this account, unelevated, at medium integrity. The run
//! marks its pipe handles uninheritable before it starts anything, and the broker stops any
//! session once the pipe closes, however the run ended.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};

use super::session::{self, Probed, Refused, Session, Unprobed};

/// The variable that names the run's ends of its pipes to the broker, as `<read>,<write>`.
const VARIABLE: &str = "SWOLE_BROKER";

/// The longest message either side reads, far past any a run sends.
const LONGEST: u64 = 1 << 20;

/// What the run asks the broker.
#[derive(serde::Deserialize, serde::Serialize)]
enum Request {
	/// What the host lets swole count: answered with a [`Probe`].
	Probe,
	/// Start a session counting `sources` at every context switch, for `process`, which started
	/// suspended and is the only process the session counts.
	Start { sources: Vec<(String, u32)>, process: u32 },
	/// Stop the session, whose process ran on `cpus`, and count what the harness's `swole windows`
	/// record `values` marked from its trace: answered with a [`super::Count`].
	Stop {
		cpus: Vec<usize>,
		values: Vec<u64>,
		every_thread: bool,
	},
	/// Stop the session, counting nothing.
	Abort,
}

/// What the broker's probe found: whether it runs elevated, and what [`session::probe`] said.
#[derive(serde::Deserialize, serde::Serialize)]
pub struct Probe {
	pub elevated: bool,
	pub probed: Result<Result<Probed, Unprobed>, String>,
}

/// Runs first in swole: in an elevated process, relaunches swole unelevated and serves it until it
/// exits, then exits as it did; in the run a broker started, takes the broker's pipes. Returns
/// only where swole runs on, or fails.
pub fn enter() -> Option<ExitCode> {
	let failed = |err: String| {
		eprintln!("swole: {err}");
		Some(ExitCode::FAILURE)
	};
	if let Some(value) = std::env::var_os(VARIABLE) {
		return adopt(&value.to_string_lossy()).err().and_then(failed);
	}
	match crate::windows::elevated() {
		Ok(false) => None,
		// Exits as the run did, which ExitCode cannot say past 255.
		Ok(true) => match serve() {
			Ok(code) => std::process::exit(code as i32),
			Err(err) => failed(err),
		},
		Err(err) => failed(err),
	}
}

/// The broker's pipe, in the run a broker started.
static CLIENT: OnceLock<Mutex<Client>> = OnceLock::new();

struct Client {
	replies: BufReader<std::fs::File>,
	requests: std::fs::File,
}

/// Takes the pipes `value` names, first marking them uninheritable, so nothing the run starts
/// holds them, and drops the variable, so nothing it starts sees it.
fn adopt(value: &str) -> Result<(), String> {
	let malformed = || format!("{VARIABLE} is {value:?}, which no broker sets");
	let (read, write) = value.split_once(',').ok_or_else(malformed)?;
	let [read, write] = [read, write].map(|handle| handle.parse::<usize>().map_err(|_| malformed()));
	let (read, write) = (read? as HANDLE, write? as HANDLE);
	for handle in [read, write] {
		// SAFETY: changes only the flag of a handle the variable names, which fails if it is none.
		if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
			return Err(format!(
				"{VARIABLE} names a handle this process does not hold: {}",
				std::io::Error::last_os_error()
			));
		}
	}
	if crate::windows::elevated()? {
		return Err(format!(
			"{VARIABLE} names a broker's pipes, but this process runs elevated, as a broker's run never does"
		));
	}
	// SAFETY: swole's first act, before it starts a thread.
	unsafe { std::env::remove_var(VARIABLE) };
	// SAFETY: the broker handed this process these handles, which nothing else here owns.
	let (read, write) = unsafe { (OwnedHandle::from_raw_handle(read), OwnedHandle::from_raw_handle(write)) };
	let client = Client {
		replies: BufReader::new(std::fs::File::from(read)),
		requests: std::fs::File::from(write),
	};
	CLIENT
		.set(Mutex::new(client))
		.map_err(|_| format!("{VARIABLE} was taken twice"))
}

/// Sends `request`, and reads the reply.
fn call<T: serde::de::DeserializeOwned>(request: &Request) -> Result<T, String> {
	let client = CLIENT
		.get()
		.ok_or("counting on Windows needs swole's elevated broker, which only an elevated swole starts")?;
	let mut client = client.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
	send(&mut client.requests, request).map_err(|e| format!("cannot ask swole's elevated broker: {e}"))?;
	receive(&mut client.replies)
		.map_err(|e| format!("cannot read swole's elevated broker's reply: {e}"))?
		.ok_or_else(|| "swole's elevated broker exited".to_owned())
}

fn send(to: &mut impl Write, message: &impl serde::Serialize) -> std::io::Result<()> {
	let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
	line.push(b'\n');
	to.write_all(&line)?;
	to.flush()
}

/// The next message, or none once the other side closed its end.
fn receive<T: serde::de::DeserializeOwned>(from: &mut impl BufRead) -> std::io::Result<Option<T>> {
	let mut line = Vec::new();
	from.take(LONGEST).read_until(b'\n', &mut line)?;
	if line.is_empty() {
		return Ok(None);
	}
	if line.last() != Some(&b'\n') {
		return Err(std::io::Error::other(format!("a message ran past {LONGEST} bytes")));
	}
	serde_json::from_slice(&line).map(Some).map_err(std::io::Error::other)
}

/// Whether the process that would count runs elevated: the broker, where one runs, else this one.
pub fn elevated() -> Result<bool, String> {
	if CLIENT.get().is_some() {
		return Ok(true);
	}
	crate::windows::elevated()
}

/// What this host lets swole count, and whether the process counting runs elevated: the broker's,
/// where one runs, else this process's own.
pub fn probe() -> Result<Probe, String> {
	if CLIENT.get().is_some() {
		return call(&Request::Probe);
	}
	Ok(Probe {
		elevated: crate::windows::elevated()?,
		probed: session::probe(),
	})
}

/// Runs `command`, which counts `pass`, pinned to `cpus`, while the broker's session counts it:
/// its exit status, and the pass to count, which aborts the session unless counted.
pub fn run(mut command: Command, cpus: &[usize], pass: &crate::perf::Pass) -> Result<(ExitStatus, Ran), String> {
	let sources: Vec<(String, u32)> = pass
		.events()
		.map(|event| (event.name.clone(), event.source()))
		.collect();
	// Suspended until the broker holds it and it is pinned, so none of its threads runs uncounted
	// or elsewhere.
	crate::inject::suspended(&mut command);
	let mut child = command.spawn().map_err(|e| format!("cannot run it: {e}"))?;
	let started = call::<Result<(), String>>(&Request::Start {
		sources,
		process: child.id(),
	})
	.and_then(|started| started);
	if let Err(err) = started {
		let _ = child.kill();
		let _ = child.wait();
		return Err(err);
	}
	let ran = Ran {
		cpus: cpus.to_vec(),
		open: true,
	};
	crate::windows::pin(&mut child, cpus)?;
	let status = child.wait().map_err(|e| format!("cannot wait for it: {e}"))?;
	Ok((status, ran))
}

/// A pass [`run`] ran, whose session still runs.
pub struct Ran {
	cpus: Vec<usize>,
	open: bool,
}

impl Ran {
	/// `reading`, the pass's harness record, with what the session counted between its windows'
	/// edges in place of its windows.
	pub fn count(mut self, reading: &crate::perf::Reading, every_thread: bool) -> Result<crate::perf::Reading, String> {
		self.open = false;
		let count: super::Count = call::<Result<_, String>>(&Request::Stop {
			cpus: self.cpus.clone(),
			values: reading.values.clone(),
			every_thread,
		})??;
		Ok(crate::perf::Reading {
			name: reading.name.clone(),
			values: count.values,
			calls: reading.calls,
			usage: reading.usage,
			threaded: reading.threaded || count.threaded,
			libc: reading.libc.clone(),
		})
	}
}

impl Drop for Ran {
	fn drop(&mut self) {
		if self.open {
			let _ = call::<Result<(), String>>(&Request::Abort);
		}
	}
}

/// Relaunches swole unelevated with the pipes it asks over, serves it until it closes them, and
/// waits for it: its exit code.
fn serve() -> Result<u32, String> {
	session::hold_interrupts();
	crate::windows::enable_profiling()?;
	// Before the run starts, so a broker that cannot serve it never leaves it running alone.
	let scratch = crate::cargo::Scratch::administrators()?;
	let pipe = || std::io::pipe().map_err(|e| format!("cannot open a pipe to swole's unelevated run: {e}"));
	let (requests, asks) = pipe()?;
	let (answers, replies) = pipe()?;
	let ends = [
		crate::windows::inheritable(answers.as_raw_handle() as HANDLE)?,
		crate::windows::inheritable(asks.as_raw_handle() as HANDLE)?,
	];
	let [read, write] = [&ends[0], &ends[1]].map(|end| end.as_raw_handle() as usize);
	// SAFETY: the broker's first act, before it starts a thread.
	unsafe { std::env::set_var(VARIABLE, format!("{read},{write}")) };
	let run = crate::windows::relaunch(&ends.each_ref().map(|end| end.as_raw_handle() as HANDLE));
	// SAFETY: as above.
	unsafe { std::env::remove_var(VARIABLE) };
	// The run holds its ends now, so the requests end once it does.
	drop((ends, answers, asks));
	let run = run?;
	let mut broker = Broker {
		session: None,
		scratch,
		run: &run,
	};
	let mut requests = BufReader::new(requests);
	let mut replies = replies;
	// Served until the run closes its end, or a reply finds it gone; either way it is ending.
	while let Ok(Some(request)) = receive::<Request>(&mut requests) {
		if broker.answer(request, &mut replies).is_err() {
			break;
		}
	}
	// Closed first, so a run still writing a request or reading a reply sees the pipe break.
	drop((requests, replies, broker));
	run.wait()
}

/// The broker's state: the session running, if one does, its scratch directory, where each
/// trace lives, which drops after the session, once the session's file is closed, and the run it
/// serves.
struct Broker<'a> {
	session: Option<Counting>,
	scratch: crate::cargo::Scratch,
	run: &'a crate::windows::Relaunched,
}

/// A running session, how many counters it counts, and the process it counts, held open so its
/// ID names it.
struct Counting {
	session: Session,
	counters: usize,
	id: u32,
	_process: std::os::windows::io::OwnedHandle,
}

impl Broker<'_> {
	fn answer(&mut self, request: Request, to: &mut impl Write) -> std::io::Result<()> {
		match request {
			Request::Probe => send(
				to,
				&Probe {
					elevated: true,
					probed: session::probe(),
				},
			),
			Request::Start { sources, process } => send(to, &self.start(sources, process)),
			Request::Stop {
				cpus,
				values,
				every_thread,
			} => send(to, &self.stop(&cpus, &values, every_thread)),
			Request::Abort => {
				self.session = None;
				send(to, &Ok::<(), String>(()))
			}
		}
	}

	fn start(&mut self, sources: Vec<(String, u32)>, id: u32) -> Result<(), String> {
		if self.session.is_some() {
			return Err("an ETW session already runs for this swole".to_owned());
		}
		if sources.is_empty() || sources.len() > super::EVENTS.len() {
			return Err(format!(
				"a pass counts 1 to {} sources, not {}",
				super::EVENTS.len(),
				sources.len()
			));
		}
		// Only a process the run started and could read itself, so the elevated session tells it
		// nothing more.
		let process = crate::windows::unelevated_process(id)?;
		if !self.run.holds(&process)? {
			return Err(format!("process {id} is not one swole's unelevated run started"));
		}
		let session = Session::start(&self.scratch.0.join("trace.etl"), &sources).map_err(Refused::why)?;
		self.session = Some(Counting {
			session,
			counters: sources.len(),
			id,
			_process: process,
		});
		Ok(())
	}

	fn stop(&mut self, cpus: &[usize], values: &[u64], every_thread: bool) -> Result<super::Count, String> {
		let counting = self.session.take().ok_or("no ETW session runs to stop")?;
		if cpus.is_empty() || cpus.iter().any(|&cpu| cpu >= usize::BITS as usize) {
			return Err(format!("a pass runs on the first processor group's CPUs, not {cpus:?}"));
		}
		let trace = counting.session.stop(cpus)?;
		let (thread, told, windows) = super::windows(values)?;
		super::count(
			&trace,
			counting.id,
			thread,
			&told,
			&windows,
			counting.counters,
			every_thread,
		)
	}
}
