//! The elevated ETW session behind Windows' hardware counts: what this host lets swole count,
//! probed once, and the system-logger session that records every context switch, with the
//! counters' values attached, while one pass of a benchmark runs.
//!
//! A system-logger session (`EVENT_TRACE_SYSTEM_LOGGER_MODE`) rather than the one global NT Kernel
//! Logger, so swole takes nothing another tool may hold. It writes a file, which ETW sorts by time
//! and counts what it lost in, read once the pass ends.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::{
	Foundation::{
		CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BUSY, ERROR_PRIVILEGE_NOT_HELD, HANDLE,
		WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
	},
	System::{
		Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler},
		Diagnostics::Etw::{
			CLASSIC_EVENT_ID, CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_HEADER_EXT_TYPE_PMC_COUNTERS,
			EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_FILE_MODE_SEQUENTIAL, EVENT_TRACE_FLAG_CSWITCH,
			EVENT_TRACE_FLAG_THREAD, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_SYSTEM_LOGGER_MODE,
			OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_RAW_TIMESTAMP, PROFILE_SOURCE_INFO,
			ProcessTrace, StartTraceW, ThreadGuid, TracePmcCounterListInfo, TracePmcCounterOwners,
			TracePmcEventListInfo, TraceProfileSourceListInfo, TraceQueryInformation, TraceSetInformation,
			TraceSystemTraceEnableFlagsInfo, WNODE_FLAG_TRACED_GUID,
		},
		Performance::QueryPerformanceCounter,
		Threading::{
			CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateMutexW, CreateWaitableTimerExW, GetCurrentProcessId,
			GetCurrentThread, GetCurrentThreadId, INFINITE, ReleaseMutex, SetThreadAffinityMask, SetWaitableTimer,
			TIMER_ALL_ACCESS, WaitForSingleObject,
		},
	},
};

use super::{Owner, Record, Trace, Window};

/// The session's name, one on the host, so two swoles never count at once and a session a killed
/// one left is found by name.
const NAME: &str = "swole";

/// The opcodes of the thread events swole reads: a thread starting, or there as the session
/// started, its end, and a context switch.
const STARTED: u8 = 1;
const ENDED: u8 = 2;
const THERE: u8 = 3;
const SWITCH: u8 = 36;

/// How many empty windows the probe marks to measure the edges' own count.
const EMPTY_WINDOWS: usize = 16;

/// What this host lets swole count on Windows.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct Probed {
	/// Every PMC source Windows lists, by its name.
	pub sources: Vec<String>,
	/// The CPUs a pass runs on: the performance cores of a hybrid host, which a bench times on.
	pub cpus: Vec<usize>,
	/// Whether those are the host's performance cores, of a host with several kinds.
	pub hybrid: bool,
	/// The events each pass counts, each by perf's name and its source, packed so each fits the
	/// PMU at once.
	pub passes: Vec<Vec<(String, u32)>>,
	/// The events no source Windows lists counts.
	pub absent: Vec<String>,
	/// What an empty window of the first pass counted, the edges' own work, which each counted
	/// call holds.
	pub edges: Vec<u64>,
	/// The least and most of each event over those empty windows, since the edges' work moves.
	pub edges_spread: Vec<(u64, u64)>,
}

/// Why this host lets swole count nothing, and whether that is Windows refusing the session for
/// want of privilege, which an elevated terminal grants, rather than the host lacking a counter.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct Unprobed {
	pub why: String,
	pub denied: bool,
}

impl Unprobed {
	fn denied(why: String) -> Self {
		Self { why, denied: true }
	}

	fn lacking(why: String) -> Self {
		Self { why, denied: false }
	}
}

/// Probes once what this host lets swole count, as each pass will: an elevated session, whose
/// sources fit the PMU at once, and whose edges a pass's count holds; or, inside, why this host
/// lets swole count nothing, which a bench times by wall clock for. What fails outside, such as a
/// session another swole left running, fails the run.
pub fn probe() -> Result<Result<Probed, Unprobed>, String> {
	if !crate::windows::elevated()? {
		return Ok(Err(Unprobed::denied(unelevated("this terminal is not elevated"))));
	}
	// A token elevated but restricted otherwise may still be refused a session, which comes first,
	// whatever the PMU lists.
	// Out of the reach of an unelevated run, whose account could replace a profile's entries.
	let scratch = crate::cargo::Scratch::administrators()?;
	match Session::start(&scratch.0.join("access.etl"), &[]) {
		Ok(session) => drop(session),
		Err(Refused::Denied(why)) => return Ok(Err(Unprobed::denied(why))),
		Err(refused) => return Err(refused.why()),
	}
	let listed = sources()?;
	let (wanted, absent): (Vec<_>, Vec<_>) = super::EVENTS
		.iter()
		.map(|(name, names)| {
			let source = names
				.iter()
				.find_map(|wanted| listed.iter().find(|(_, listed)| listed == wanted).map(|&(id, _)| id));
			(name.to_string(), source)
		})
		.partition(|(_, source)| source.is_some());
	let wanted: Vec<(String, u32)> = wanted
		.into_iter()
		.map(|(name, source)| (name, source.expect("partitioned")))
		.collect();
	let absent: Vec<String> = absent.into_iter().map(|(name, _)| name).collect();
	if wanted.first().is_none_or(|(name, _)| name != "instructions") {
		// AMD's sources, which may name retired instructions otherwise, are not validated yet.
		return Ok(Err(Unprobed::lacking(format!(
			"Windows lists none of the PMC sources swole counts instructions with ({}), only {}: a VM without \
			 its PMU passed through lists none, and a CPU whose sources swole does not know yet lists others",
			super::EVENTS[0].1.join(", "),
			listed
				.iter()
				.map(|(_, name)| name.as_str())
				.collect::<Vec<_>>()
				.join(", ")
		))));
	}
	// Each pass's stop reads who owns the counters, which takes a privilege an elevated token can
	// lack, as an S4U task's does: asked once the host lists a counter to own.
	match query_owners(0) {
		Ok(_) => {}
		Err(status @ ERROR_PRIVILEGE_NOT_HELD) => return Ok(Err(Unprobed::denied(unelevated(error(status))))),
		Err(status) => return Err(format!("cannot read who owns CPU 0's counters: {}", error(status))),
	}
	match crate::windows::primary_group()? {
		Some(0) => {}
		Some(group) => {
			return Ok(Err(Unprobed::lacking(format!(
				"Windows runs swole in processor group {group}, and swole counts on the first group's CPUs alone"
			))));
		}
		None => {
			return Ok(Err(Unprobed::lacking(
				"Windows runs swole across several processor groups, and swole counts on the first group's CPUs alone"
					.to_owned(),
			)));
		}
	}
	let (cpus, hybrid) = crate::windows::performance()?;
	let passes = fit(&wanted, &scratch.0.join("fit.etl"))?;
	let measured = edges(&passes[0], &cpus, &scratch.0.join("edges.etl"))?;
	let edges = measured.iter().map(|&[median, ..]| median).collect();
	let edges_spread = measured.iter().map(|&[_, least, most]| (least, most)).collect();
	Ok(Ok(Probed {
		sources: listed.into_iter().map(|(_, name)| name).collect(),
		cpus,
		hybrid,
		passes,
		absent,
		edges,
		edges_spread,
	}))
}

/// Why swole counts nothing for want of elevation: `detail`, as Windows said it.
fn unelevated(detail: impl std::fmt::Display) -> String {
	format!(
		"Windows lets only an elevated process start the ETW session that reads hardware counters ({detail}): run \
		 swole from an elevated terminal for them"
	)
}

/// Each PMC source Windows lists, by its ID.
fn sources() -> Result<Vec<(u32, String)>, String> {
	let mut buffer = vec![0u64; 4096];
	let mut len = 0;
	// SAFETY: the buffer is as long as it says, and aligned for PROFILE_SOURCE_INFO.
	let status = unsafe {
		TraceQueryInformation(
			CONTROLTRACE_HANDLE { Value: 0 },
			TraceProfileSourceListInfo,
			buffer.as_mut_ptr().cast(),
			(buffer.len() * 8) as u32,
			&mut len,
		)
	};
	match status {
		0 => {}
		ERROR_ACCESS_DENIED => return Err(unelevated(error(status))),
		status => return Err(format!("cannot list Windows' PMC sources: {}", error(status))),
	}
	let bytes = (len as usize).min(buffer.len() * 8);
	let base = buffer.as_ptr().cast::<u8>();
	let mut listed = Vec::new();
	let mut offset = 0;
	while len > 0 && offset + size_of::<PROFILE_SOURCE_INFO>() <= bytes {
		// SAFETY: each entry starts within what Windows wrote, 8-byte aligned, and its
		// description is terminated within it.
		let (info, name) = unsafe {
			let info = &*base.add(offset).cast::<PROFILE_SOURCE_INFO>();
			let start = info.Description.as_ptr();
			let len = (0..).take_while(|&i| *start.add(i) != 0).count();
			(info, String::from_utf16_lossy(std::slice::from_raw_parts(start, len)))
		};
		listed.push((info.Source, name));
		if info.NextEntryOffset == 0 {
			break;
		}
		offset += info.NextEntryOffset as usize;
	}
	Ok(listed)
}

/// `wanted`'s events packed into passes in order, each as many as the PMU takes at once.
fn fit(wanted: &[(String, u32)], file: &Path) -> Result<Vec<Vec<(String, u32)>>, String> {
	let mut passes: Vec<Vec<(String, u32)>> = Vec::new();
	let mut pass: Vec<(String, u32)> = Vec::new();
	for event in wanted {
		let mut tried = pass.clone();
		tried.push(event.clone());
		match Session::start(file, &tried) {
			Ok(session) => {
				drop(session);
				pass = tried;
			}
			Err(Refused::Unfit(_)) if !pass.is_empty() => {
				passes.push(std::mem::replace(&mut pass, vec![event.clone()]));
				// Alone, it must fit, or no pass counts it.
				Session::start(file, &pass)
					.map_err(|refused| format!("the PMU cannot count {} even alone: {}", event.0, refused.why()))?;
			}
			Err(Refused::Unfit(why)) => return Err(format!("the PMU cannot count {} even alone: {why}", event.0)),
			Err(refused) => return Err(refused.why()),
		}
	}
	passes.push(pass);
	Ok(passes)
}

/// What each of `pass`'s counters counted over an empty window, which the edges' own work is: the
/// median of several, then their least and most, since that work moves with the kernel's.
fn edges(pass: &[(String, u32)], cpus: &[usize], file: &Path) -> Result<Vec<[u64; 3]>, String> {
	let session = Session::start(file, pass).map_err(|refused| refused.why())?;
	let cpu = cpus[0];
	let marked = std::thread::scope(|scope| {
		scope
			.spawn(|| {
				// SAFETY: the pseudo-handle names this thread.
				if unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << cpu) } == 0 {
					return Err(format!(
						"cannot pin the probe to CPU {cpu}: {}",
						std::io::Error::last_os_error()
					));
				}
				let edge = Edge::new()?;
				let mut windows = Vec::with_capacity(EMPTY_WINDOWS);
				for _ in 0..EMPTY_WINDOWS {
					let before = now();
					edge.wait()?;
					let opened = now();
					let closed = now();
					edge.wait()?;
					windows.push(Window {
						before,
						opened,
						closed,
						after: now(),
					});
				}
				// SAFETY: it reads this thread's ID.
				Ok((unsafe { GetCurrentThreadId() }, windows))
			})
			.join()
			.expect("the probe's thread never panics")
	});
	let trace = session.stop(cpus);
	let (thread, windows) = marked?;
	let trace = trace?;
	// SAFETY: it reads this process's ID.
	let process = unsafe { GetCurrentProcessId() };
	let counts = windows
		.iter()
		.map(|window| {
			super::count(
				&trace,
				process,
				thread,
				&super::Told::Every,
				std::slice::from_ref(window),
				pass.len(),
				false,
			)
			.map(|count| count.values)
		})
		.collect::<Result<Vec<_>, _>>()
		.map_err(|err| format!("the probe's empty windows: {err}"))?;
	let median = super::median(&counts);
	Ok((0..pass.len())
		.map(|i| {
			let values = counts.iter().map(|count| count[i]);
			[median[i], values.clone().min().unwrap_or(0), values.max().unwrap_or(0)]
		})
		.collect())
}

/// Why a session did not start.
pub(super) enum Refused {
	/// The PMU cannot count its sources at once, or another tool holds its counters.
	Unfit(String),
	/// This process may not start a session, for want of elevation.
	Denied(String),
	Failed(String),
}

impl Refused {
	pub(super) fn why(self) -> String {
		match self {
			Self::Unfit(why) => {
				format!("the PMU cannot count them at once, or another tool holds its counters ({why})")
			}
			Self::Denied(why) | Self::Failed(why) => why,
		}
	}
}

/// A running session, which writes its file until [`Session::stop`]; dropped, it stops unread.
pub(super) struct Session {
	handle: CONTROLTRACE_HANDLE,
	/// Its `EVENT_TRACE_PROPERTIES`, then its name and file's, in u64s for alignment.
	properties: Vec<u64>,
	file: PathBuf,
	sources: Vec<(String, u32)>,
	stopped: bool,
	/// This process's turn at the session's name, released once the session stops.
	_turn: Turn,
}

/// Where in its properties a session's name and file's lie, in u16s: up to 32 for the name.
const NAME_AT: usize = size_of::<EVENT_TRACE_PROPERTIES>();
const FILE_AT: usize = NAME_AT + 32 * 2;

impl Session {
	/// Starts the session writing `file`, counting `sources` at every context switch, or none.
	pub(super) fn start(file: &Path, sources: &[(String, u32)]) -> Result<Self, Refused> {
		let turn = Turn::take()?;
		let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
		let size = FILE_AT + path.len() * 2;
		let mut session = Self {
			handle: CONTROLTRACE_HANDLE::default(),
			properties: vec![0u64; size.div_ceil(8)],
			file: file.to_owned(),
			sources: sources.to_vec(),
			// Not yet started, so not stopped on drop.
			stopped: true,
			_turn: turn,
		};
		let properties = session.properties();
		// SAFETY: the buffer holds the properties, then room for the name and the file's path.
		unsafe {
			(*properties).Wnode.BufferSize = size as u32;
			(*properties).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
			// Stamped with the performance counter, which the harness reads around each edge.
			(*properties).Wnode.ClientContext = 1;
			(*properties).BufferSize = 1024;
			(*properties).MinimumBuffers = 64;
			(*properties).MaximumBuffers = 1024;
			// In MB: logging every context switch of the host, a session a killed swole left running
			// stops writing here, and a count that reached it fails for the events it then lost.
			(*properties).MaximumFileSize = MAXIMUM_FILE_MB;
			(*properties).LogFileMode = EVENT_TRACE_FILE_MODE_SEQUENTIAL | EVENT_TRACE_SYSTEM_LOGGER_MODE;
			(*properties).LoggerNameOffset = NAME_AT as u32;
			(*properties).LogFileNameOffset = FILE_AT as u32;
			std::ptr::copy_nonoverlapping(
				path.as_ptr(),
				properties.cast::<u8>().add(FILE_AT).cast::<u16>(),
				path.len(),
			);
		}
		let name = wide(NAME);
		// SAFETY: the name is terminated, and the properties as StartTraceW needs them.
		let status = unsafe { StartTraceW(&mut session.handle, name.as_ptr(), properties) };
		match status {
			0 => {
				session.stopped = false;
				RUNNING.store(true, Ordering::SeqCst);
				handle_interrupts();
			}
			ERROR_ALREADY_EXISTS => {
				// This process holds the turn every swole takes, so no swole runs the session.
				return Err(Refused::Failed(format!(
					"an ETW session named {NAME} already runs, which a swole killed mid-count left running, or another \
					 tool started: `logman stop {NAME} -ets` stops it"
				)));
			}
			ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD => return Err(Refused::Denied(unelevated(error(status)))),
			status => {
				return Err(Refused::Failed(format!(
					"cannot start an ETW session writing {}: {}",
					file.display(),
					error(status)
				)));
			}
		}
		if sources.is_empty() {
			return Ok(session);
		}
		let ids: Vec<u32> = sources.iter().map(|&(_, source)| source).collect();
		match session.set(TracePmcCounterListInfo, &ids) {
			0 => {}
			ERROR_BUSY => return Err(Refused::Unfit(error(ERROR_BUSY).to_string())),
			status => {
				return Err(Refused::Failed(format!(
					"cannot have the ETW session count {}: {}",
					names(sources),
					error(status)
				)));
			}
		}
		let switch = [CLASSIC_EVENT_ID {
			EventGuid: ThreadGuid,
			Type: SWITCH,
			Reserved: [0; 7],
		}];
		let status = session.set(TracePmcEventListInfo, &switch);
		if status != 0 {
			return Err(Refused::Failed(format!(
				"cannot attach the counters to context switches: {}",
				error(status)
			)));
		}
		// The group mask's first word holds the classic kernel flags.
		let flags = [EVENT_TRACE_FLAG_CSWITCH | EVENT_TRACE_FLAG_THREAD, 0, 0, 0, 0, 0, 0, 0];
		let status = session.set(TraceSystemTraceEnableFlagsInfo, &flags);
		if status != 0 {
			return Err(Refused::Failed(format!(
				"cannot record context switches and threads: {}",
				error(status)
			)));
		}
		Ok(session)
	}

	fn properties(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
		self.properties.as_mut_ptr().cast()
	}

	fn set<T>(&self, class: i32, values: &[T]) -> u32 {
		// SAFETY: the values are as long as their size says.
		unsafe {
			TraceSetInformation(
				self.handle,
				class,
				values.as_ptr().cast(),
				std::mem::size_of_val(values) as u32,
			)
		}
	}

	/// Stops the session, then fails unless ETW held its counters on `cpus` to the end, and
	/// reads its trace.
	pub(super) fn stop(mut self, cpus: &[usize]) -> Result<Trace, String> {
		let owners = cpus
			.iter()
			.map(|&cpu| owners(cpu as u32).map(|owners| (cpu as u32, owners)))
			.collect::<Result<Vec<_>, _>>();
		self.stopped = true;
		RUNNING.store(false, Ordering::SeqCst);
		let properties = self.properties();
		// SAFETY: the session's own handle and properties.
		let status = unsafe { ControlTraceW(self.handle, std::ptr::null(), properties, EVENT_TRACE_CONTROL_STOP) };
		if status != 0 {
			return Err(format!("cannot stop the ETW session: {}", error(status)));
		}
		// SAFETY: ControlTraceW filled in the properties.
		let (events, buffers) = unsafe {
			(
				(*properties).EventsLost,
				(*properties).LogBuffersLost + (*properties).RealTimeBuffersLost,
			)
		};
		super::held(&owners?, &self.sources)?;
		let mut trace = read(&self.file)?;
		trace.lost_events += u64::from(events);
		trace.lost_buffers += u64::from(buffers);
		let _ = std::fs::remove_file(&self.file);
		Ok(trace)
	}
}

/// A process's turn at running the session, a mutex of every logon session's, so two swoles on a
/// host take turns rather than fail, and one that finds the session running with its turn knows
/// no swole runs it. A swole killed holding it leaves it abandoned, which the next takes.
struct Turn(HANDLE);

impl Turn {
	const NAME: &str = "Global\\swole-etw-session";

	fn take() -> Result<Self, Refused> {
		let name = wide(Self::NAME);
		// SAFETY: the name is terminated; the handle is closed by drop.
		let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
		if mutex.is_null() {
			let err = std::io::Error::last_os_error();
			return Err(if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
				Refused::Denied(unelevated(err))
			} else {
				Refused::Failed(format!("cannot open {}: {err}", Self::NAME))
			});
		}
		let turn = Self(mutex);
		// SAFETY: the mutex's handle, open until drop.
		let mut waited = unsafe { WaitForSingleObject(mutex, 0) };
		if waited == WAIT_TIMEOUT {
			eprintln!("swole: waiting for another swole's ETW session to stop");
			// SAFETY: as above.
			waited = unsafe { WaitForSingleObject(mutex, INFINITE) };
		}
		match waited {
			WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(turn),
			_ => Err(Refused::Failed(format!(
				"cannot wait for {}: {}",
				Self::NAME,
				std::io::Error::last_os_error()
			))),
		}
	}
}

impl Drop for Turn {
	fn drop(&mut self) {
		// SAFETY: this thread took the mutex, whose handle is closed once.
		unsafe {
			ReleaseMutex(self.0);
			CloseHandle(self.0);
		}
	}
}

/// The most a session's file holds, in MB, some minutes of a busy host's context switches.
const MAXIMUM_FILE_MB: u32 = 4096;

/// Whether this process runs the session, which [`interrupted`] then stops.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Whether this process is the broker, which outlives an interrupt until the unelevated run it
/// started exits, and forwards how that exited.
static BROKER: AtomicBool = AtomicBool::new(false);

/// Has this process, the broker, hold on through the console's interrupts, which stop its session.
pub(super) fn hold_interrupts() {
	BROKER.store(true, Ordering::SeqCst);
	handle_interrupts();
}

fn handle_interrupts() {
	static HANDLER: Once = Once::new();
	// SAFETY: the handler is a function for the process's whole life.
	HANDLER.call_once(|| unsafe {
		SetConsoleCtrlHandler(Some(interrupted), 1);
	});
}

/// Stops the session by its name as the console interrupts or closes swole, whose default handler
/// then exits without running a drop, so no session outlives the swole that started it. The
/// broker then holds on through Ctrl-C and Ctrl-Break, which reach its unelevated run too.
unsafe extern "system" fn interrupted(event: u32) -> windows_sys::core::BOOL {
	if RUNNING.swap(false, Ordering::SeqCst) {
		// Room for the properties, the name, and any file's path, which the stop writes back.
		let mut properties = vec![0u64; (FILE_AT + 65536).div_ceil(8)];
		let at = properties.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
		let name = wide(NAME);
		// SAFETY: the properties are as long as they say, and the name is terminated.
		unsafe {
			(*at).Wnode.BufferSize = (properties.len() * 8) as u32;
			(*at).LoggerNameOffset = NAME_AT as u32;
			(*at).LogFileNameOffset = FILE_AT as u32;
			ControlTraceW(
				CONTROLTRACE_HANDLE { Value: 0 },
				name.as_ptr(),
				at,
				EVENT_TRACE_CONTROL_STOP,
			);
		}
	}
	// Otherwise the default handler then exits swole.
	(BROKER.load(Ordering::SeqCst) && matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT)).into()
}

impl Drop for Session {
	fn drop(&mut self) {
		if !self.stopped {
			RUNNING.store(false, Ordering::SeqCst);
			let properties = self.properties();
			// SAFETY: the session's own handle and properties.
			unsafe { ControlTraceW(self.handle, std::ptr::null(), properties, EVENT_TRACE_CONTROL_STOP) };
		}
		let _ = std::fs::remove_file(&self.file);
	}
}

/// Who owns each counter of `cpu`.
fn owners(cpu: u32) -> Result<Vec<Owner>, String> {
	query_owners(cpu).map_err(|status| format!("cannot read who owns CPU {cpu}'s counters: {}", error(status)))
}

/// Who owns each counter of `cpu`, or the status Windows refused the query with.
fn query_owners(cpu: u32) -> Result<Vec<Owner>, u32> {
	// The CPU in, then its count and each owner's three words out.
	let mut buffer = vec![0u32; 2 + 3 * 64];
	buffer[0] = cpu;
	let mut len = 0;
	// SAFETY: the buffer is as long as it says.
	let status = unsafe {
		TraceQueryInformation(
			CONTROLTRACE_HANDLE { Value: 0 },
			TracePmcCounterOwners,
			buffer.as_mut_ptr().cast(),
			(buffer.len() * 4) as u32,
			&mut len,
		)
	};
	if status != 0 {
		return Err(status);
	}
	let count = (buffer[1] as usize).min(64);
	Ok(buffer[2..2 + 3 * count]
		.as_chunks::<3>()
		.0
		.iter()
		.map(|&[kind, source, tag]| Owner {
			kind: kind as i32,
			source,
			tag,
		})
		.collect())
}

/// The records of the session's file at `file`.
fn read(file: &Path) -> Result<Trace, String> {
	let mut path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
	let mut trace = Trace::default();
	// SAFETY: a zeroed EVENT_TRACE_LOGFILEW is valid, all its pointers null.
	let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
	logfile.LogFileName = path.as_mut_ptr();
	logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
	logfile.Anonymous2.EventRecordCallback = Some(record);
	logfile.Context = (&raw mut trace).cast();
	// SAFETY: the path is terminated, and the callback's context the trace, both of which outlive
	// the handle, closed below.
	let handle = unsafe { OpenTraceW(&mut logfile) };
	if handle.Value == u64::MAX {
		return Err(format!(
			"cannot open the ETW trace {}: {}",
			file.display(),
			std::io::Error::last_os_error()
		));
	}
	// SAFETY: the handle OpenTraceW returned, processed on this thread, then closed.
	let status = unsafe {
		let status = ProcessTrace(&handle, 1, std::ptr::null(), std::ptr::null());
		CloseTrace(handle);
		status
	};
	if status != 0 {
		return Err(format!(
			"cannot read the ETW trace {}: {}",
			file.display(),
			error(status)
		));
	}
	trace.lost_events += u64::from(logfile.EventsLost);
	trace.lost_buffers += u64::from(logfile.LogfileHeader.BuffersLost);
	Ok(trace)
}

/// Adds one event of a trace to the trace its context names: a thread's start or end, or a
/// context switch with its CPU's counters.
unsafe extern "system" fn record(event: *mut EVENT_RECORD) {
	// SAFETY: ProcessTrace passes a valid record, whose context `read` set to its trace, and which
	// no other thread reads meanwhile.
	let (event, trace) = unsafe {
		(
			&*event,
			&mut *event.as_ref().expect("a record").UserContext.cast::<Trace>(),
		)
	};
	let header = &event.EventHeader;
	let provider = header.ProviderId;
	if (provider.data1, provider.data2, provider.data3, provider.data4)
		!= (ThreadGuid.data1, ThreadGuid.data2, ThreadGuid.data3, ThreadGuid.data4)
	{
		return;
	}
	// SAFETY: the payload is as long as it says.
	let data = unsafe { std::slice::from_raw_parts(event.UserData.cast::<u8>(), usize::from(event.UserDataLength)) };
	let word = |at: usize| {
		data.get(at..at + 4)
			.map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
	};
	let at = header.TimeStamp;
	match header.EventDescriptor.Opcode {
		// A thread's process, then its ID.
		STARTED | THERE => {
			if let (Some(process), Some(thread)) = (word(0), word(4)) {
				trace.records.push(Record::Started { at, process, thread });
			}
		}
		ENDED => {
			if let Some(thread) = word(4) {
				trace.records.push(Record::Ended { at, thread });
			}
		}
		// The new thread's ID, then the old one's.
		SWITCH => {
			let (Some(new), Some(old)) = (word(0), word(4)) else {
				return;
			};
			let mut values = Vec::new();
			for i in 0..usize::from(event.ExtendedDataCount) {
				// SAFETY: the record holds as many extended items as it counts, each data as long as it says.
				let item = unsafe { &*event.ExtendedData.add(i) };
				if u32::from(item.ExtType) == EVENT_HEADER_EXT_TYPE_PMC_COUNTERS {
					let counts = usize::from(item.DataSize) / 8;
					// SAFETY: the item's data holds `counts` u64s, which ETW aligns.
					values = unsafe { std::slice::from_raw_parts(item.DataPtr as *const u64, counts) }.to_vec();
				}
			}
			// SAFETY: a processor index is the union's whole.
			let cpu = u32::from(unsafe { event.BufferContext.Anonymous.ProcessorIndex });
			trace.records.push(Record::Switch {
				at,
				cpu,
				old,
				new,
				values,
			});
		}
		_ => {}
	}
}

/// A high-resolution timer the probe's thread waits on at each edge, as the harness does.
struct Edge(HANDLE);

impl Edge {
	fn new() -> Result<Self, String> {
		// SAFETY: no attributes or name, and the access a wait needs.
		let timer = unsafe {
			CreateWaitableTimerExW(
				std::ptr::null(),
				std::ptr::null(),
				CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
				TIMER_ALL_ACCESS,
			)
		};
		if timer.is_null() {
			return Err(format!(
				"cannot create a high-resolution timer: {}",
				std::io::Error::last_os_error()
			));
		}
		Ok(Self(timer))
	}

	/// Waits half a millisecond, as the harness's edge does.
	fn wait(&self) -> Result<(), String> {
		let due: i64 = -5000;
		// SAFETY: the timer is this one's, and the due time a relative 500 µs.
		let waited = unsafe {
			SetWaitableTimer(self.0, &due, 0, None, std::ptr::null::<c_void>(), 0) != 0
				&& WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0
		};
		if !waited {
			return Err(format!("cannot wait on the timer: {}", std::io::Error::last_os_error()));
		}
		Ok(())
	}
}

impl Drop for Edge {
	fn drop(&mut self) {
		// SAFETY: the handle is this one's, and closed once.
		unsafe { CloseHandle(self.0) };
	}
}

fn now() -> i64 {
	let mut count = 0;
	// SAFETY: it writes one i64.
	unsafe { QueryPerformanceCounter(&mut count) };
	count
}

fn wide(text: &str) -> Vec<u16> {
	text.encode_utf16().chain([0]).collect()
}

fn error(status: u32) -> std::io::Error {
	std::io::Error::from_raw_os_error(status as i32)
}

fn names(sources: &[(String, u32)]) -> String {
	sources
		.iter()
		.map(|(name, _)| name.as_str())
		.collect::<Vec<_>>()
		.join(" ")
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Retires `2 * n` instructions: a decrement and a branch a turn.
	#[inline(never)]
	fn spin(n: u64) {
		// SAFETY: it touches only its own register.
		unsafe { std::arch::asm!("2:", "dec {0}", "jnz 2b", inout(reg) n => _, options(nomem, nostack)) };
	}

	/// What `probe` found, or why the host counts nothing, which skips these tests: an unelevated
	/// terminal, or a VM without its PMU passed through, as a hosted runner may be.
	fn probed() -> Option<Probed> {
		match probe().unwrap() {
			Ok(probed) => Some(probed),
			Err(Unprobed { why, .. }) => {
				eprintln!("skipped: this host counts no hardware events, since {why}");
				None
			}
		}
	}

	fn pin(cpu: usize) {
		// SAFETY: the pseudo-handle names this thread.
		assert_ne!(
			unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << cpu) },
			0,
			"CPU {cpu}"
		);
	}

	/// The instructions a known loop retired, between the harness's edges, on each kind of core,
	/// across a wait off the CPU and a move to another CPU inside the window: the second count, by
	/// construction, that the session's counts are each call's own.
	#[test]
	fn counts_a_known_loop_on_every_kind_of_core() {
		let Some(probed) = probed() else { return };
		let instructions = vec![probed.passes[0][0].clone()];
		assert_eq!(instructions[0].0, "instructions");
		let all = crate::windows::cpu_sets().unwrap();
		const TURNS: u64 = 50_000_000;
		let scratch = crate::cargo::Scratch::create().unwrap();
		let session = Session::start(&scratch.0.join("loop.etl"), &instructions)
			.map_err(Refused::why)
			.unwrap();
		// Each kind's first two CPUs, the window moving from one to the other mid-loop.
		let kinds: Vec<(u8, usize, usize)> = {
			let mut kinds: Vec<(u8, Vec<usize>)> = Vec::new();
			for &(class, cpu) in &all {
				match kinds.iter_mut().find(|(kind, _)| *kind == class) {
					Some((_, cpus)) => cpus.push(cpu),
					None => kinds.push((class, vec![cpu])),
				}
			}
			kinds
				.into_iter()
				.map(|(class, cpus)| (class, cpus[0], *cpus.get(1).unwrap_or(&cpus[0])))
				.collect()
		};
		let marked: Vec<(u8, u32, Window)> = kinds
			.iter()
			.map(|&(class, first, second)| {
				std::thread::scope(|scope| {
					scope
						.spawn(|| {
							pin(first);
							let edge = Edge::new().unwrap();
							let before = now();
							edge.wait().unwrap();
							let opened = now();
							spin(TURNS / 2);
							std::thread::sleep(std::time::Duration::from_millis(2));
							pin(second);
							spin(TURNS / 2);
							let closed = now();
							edge.wait().unwrap();
							let window = Window {
								before,
								opened,
								closed,
								after: now(),
							};
							// SAFETY: it reads this thread's ID.
							(class, unsafe { GetCurrentThreadId() }, window)
						})
						.join()
						.unwrap()
				})
			})
			.collect();
		let used: Vec<usize> = kinds.iter().flat_map(|&(_, first, second)| [first, second]).collect();
		let trace = session.stop(&used).unwrap();
		// SAFETY: it reads this process's ID.
		let process = unsafe { GetCurrentProcessId() };
		let (stretches, _) = super::super::stretches(&trace, process, 1).unwrap();
		for (class, thread, window) in marked {
			let count =
				super::super::count(&trace, process, thread, &super::super::Told::Every, &[window], 1, false).unwrap();
			let expected = 2 * TURNS;
			let off = count.values[0].abs_diff(expected);
			// Each stretch past the first holds a switch's kernel work, as an edge does, which the
			// count holds: more of them the more the CPU is contended, as by the tests beside.
			let switched = stretches
				.iter()
				.filter(|stretch| {
					stretch.thread == thread && stretch.start >= window.opened && stretch.end <= window.closed
				})
				.count() as u64;
			// The wait off the CPU, the move, and interrupts the CPUs took meanwhile, which a count
			// holds too: well under the quarter a stretch missed or summed twice would move it.
			assert!(
				off < expected / 200 + switched.saturating_sub(1) * probed.edges[0],
				"efficiency class {class}: counted {} instructions of {expected} over {switched} stretches",
				count.values[0]
			);
		}
	}
}
