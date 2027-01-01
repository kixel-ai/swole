//! The dispatcher: every exit from translated code lands here, with the guest's registers in
//! [`State`], to translate and link, run a pinned instruction, a syscall, or a client request,
//! and deliver the guest's signals before it resumes.

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::io::{BufWriter, Write};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::fds::{self, Pipe};
#[cfg(target_arch = "x86_64")]
use super::jit;
use super::jit::Jit;
#[cfg(target_arch = "x86_64")]
use super::jit::{Exit, Special};
#[cfg(target_arch = "aarch64")]
mod arm;
use super::mem::Mem;
use super::observe::{self, Observations};
use super::sim::{Costs, Sim};
use super::state::{self, State};
#[cfg(target_arch = "x86_64")]
use super::{Cpuid, state::reg};
#[cfg(target_arch = "aarch64")]
pub(crate) use arm::run;

const CALLERS: usize = 40;

use super::frame;
use super::symbols::Symbolizer;
use super::thread::{self, Thread};
use super::{Dump, Report, ReturnKind, Scope, process, reactor, signal};
use crate::inputs::Detail;

mod mem;
mod path;
mod syscall;
mod vfile;

use super::mem as guest_mem;
use mem::{brk, mmap, mremap, unmap_guest};
pub use syscall::executable;
pub(crate) use syscall::syscall;
use syscall::{admitted, errno, raw};

/// One SWOLE_BENCH_FN request through its named dump. Only the requesting thread
/// crosses the boundaries, though all threads count between them.
#[derive(Clone, Copy)]
enum Benchmark {
	Armed { tid: u64, entry: u64 },
	Counting { tid: u64, ret: u64, rsp: u64 },
	Returned(ReturnKind),
}

pub struct Dbt {
	pub reactor: reactor::Reactor,
	pub checking_waits: bool,
	pub jit: Jit,
	pub mem: Mem,
	pub sim: Sim,
	pub syms: Symbolizer,
	pub heap: super::heap::Heap,
	pub observe: Observations,
	/// Each allocator hook's function, named once.
	hooked: HashMap<u64, u32>,
	benchmark: Option<Benchmark>,
	pub mode: usize,
	/// Number and instruction address of the running thread's syscall, including while it waits.
	syscall: Option<(u64, u64)>,
	#[cfg(target_arch = "x86_64")]
	pub cpuid: Cpuid,
	pub exe: String,
	/// The path of that image on the host.
	pub image: String,
	/// What `/proc/self/cmdline` holds: the image's `argv` as launched, each NUL-terminated.
	pub cmdline: Vec<u8>,
	pub dynamic: bool,
	allocator_reaches: Option<bool>,
	pub fds: fds::Table,
	/// The process's launch, which an `execve` passes on with its own image.
	pub launch: process::Launch,
	dumps: Vec<Dump>,
	rng: u64,
	pub tsc: u64,
	pub clock: u64,
	/// Each signal's kernel `sigaction`: handler, flags, restorer, and mask.
	pub sigactions: [[u64; 4]; 64],
	/// Signals sent to the process, not yet taken by a guest thread.
	pub pending: u64,
	/// The bytes of a guest signal frame's vector state.
	#[cfg(target_arch = "x86_64")]
	pub xsave_size: u64,
	/// Each live guest thread, by id.
	pub threads: BTreeMap<u64, Thread>,
	/// The host threads of ended guest threads, which may still be tearing down.
	pub retired: Vec<std::thread::JoinHandle<()>>,
	/// The guest id of each reaped child, by its host id, for another thread's wait that the host
	/// answered before the child went.
	pub reaped: BTreeMap<i32, u64>,
	/// In a `vfork` child that has not run another image, what its waiting parent holds the other
	/// end of.
	pub vfork: Option<OwnedFd>,
	/// Whether another guest thread was live during the count, even if it never took a turn.
	threaded: bool,
	/// Whether the process started a thread since the last dump: one a setup started and joined
	/// moved the setup's heap though none is live by the call.
	spawned: bool,
	/// Whether the guest forked before the current harness barrier.
	pub(crate) forked: bool,
	pub stats: Stats,
	pub started: std::time::Instant,
	#[cfg(test)]
	pub trace_hash: u64,
}

#[derive(Default, Debug)]
pub struct Stats {
	#[cfg(target_arch = "x86_64")]
	pub ibl_miss: u64,
	#[cfg(target_arch = "x86_64")]
	pub direct: u64,
	pub special: u64,
	pub syscalls: u64,
	pub flushes: u64,
	pub sim_ns: u64,
	pub dumps: u64,
}

/// What the dispatcher does once it has handled an exit.
pub enum Step {
	/// Run the guest from `state().next`.
	Resume,
	/// Let other guest threads run until `Blocked` is done, then finish it.
	Unlocked(Blocked),
	/// End the calling guest thread.
	Stop,
}

/// What a guest thread waits for without the lock.
pub enum Blocked {
	Io(reactor::Wait),
	Poll(Box<reactor::Poll>),
	/// Only other threads' turns, then continue the guest at `key`.
	Yield {
		key: u64,
	},
	/// A syscall's turn: the host's call with `args`, which waits until it is done.
	Syscall {
		nr: i64,
		args: [u64; 6],
		next: u64,
		held: Held,
		/// The host's deadline, for a `futex` wait the guest timed, and the guest clock's.
		deadline: Option<(libc::timespec, u64)>,
	},
}

/// What a host call keeps alive while it waits.
pub enum Held {
	None,
	/// The file it reads or writes, as Linux holds it past another thread's close.
	File(#[expect(dead_code, reason = "held only to keep it open")] Rc<OwnedFd>),
	/// Where a `wait` call reports its child, which the guest sees under its virtual id.
	Child(Box<process::Reaped>),
}

impl Blocked {
	fn run(&mut self, before: u64) -> i64 {
		match self {
			Self::Yield { .. } => 0,
			Self::Io(wait) => wait.run(before),
			Self::Poll(poll) => poll.run(before),
			Self::Syscall { nr, args, deadline, .. } => {
				if let Some((at, _)) = deadline {
					args[3] = std::ptr::from_ref(at).addr() as u64;
				}
				signal::wait(*nr, args, before)
			}
		}
	}
}

/// What a syscall does.
pub enum Outcome {
	/// Returns this in rax and continues after the syscall.
	Return(i64),
	/// Continues at this address, with the registers as the syscall left them.
	Jump(u64),
	Block(Blocked),
	/// Ends the calling guest thread with this status.
	Exit(i32),
}

impl Dbt {
	pub fn new(
		#[cfg(target_arch = "x86_64")] cpuid: Cpuid,
		mut launch: process::Launch,
		#[cfg(target_arch = "x86_64")] writable: u64,
		#[cfg(target_arch = "aarch64")] jit: Jit,
	) -> Self {
		#[cfg(target_arch = "x86_64")]
		let xsave_size = signal::xsave_size(&cpuid);
		Self {
			reactor: Default::default(),
			checking_waits: false,
			#[cfg(target_arch = "x86_64")]
			jit: Jit::new(writable),
			#[cfg(target_arch = "aarch64")]
			jit,
			mem: Mem::default(),
			sim: Sim::new(),
			syms: Symbolizer::default(),
			heap: Default::default(),
			observe: Observations::default(),
			hooked: HashMap::new(),
			benchmark: None,
			mode: 0,
			syscall: None,
			#[cfg(target_arch = "x86_64")]
			cpuid,
			exe: String::new(),
			image: String::new(),
			cmdline: Vec::new(),
			dynamic: false,
			allocator_reaches: None,
			fds: match launch.fds.take() {
				Some(kept) => fds::Table::inherit(kept),
				None => fds::Table::launch(),
			},
			dumps: Vec::new(),
			rng: 0x5157_0e51_7e57_0000,
			tsc: launch.tsc,
			clock: launch.clock,
			launch,
			sigactions: [[0; 4]; 64],
			pending: 0,
			#[cfg(target_arch = "x86_64")]
			xsave_size,
			threads: BTreeMap::new(),
			retired: Vec::new(),
			reaped: BTreeMap::new(),
			vfork: None,
			threaded: false,
			spawned: false,
			forked: false,
			stats: Stats::default(),
			started: std::time::Instant::now(),
			#[cfg(test)]
			trace_hash: 0,
		}
	}

	#[cold]
	pub fn unsupported(&self, message: std::fmt::Arguments<'_>) -> ! {
		self.refuse(message, super::NATIVE)
	}

	#[cold]
	pub fn refuse(&self, message: std::fmt::Arguments<'_>, hint: &str) -> ! {
		let Some((nr, pc)) = self.syscall else {
			super::refuse(&message.to_string(), None, hint)
		};
		self.refuse_at(
			pc,
			&format!("{message} [syscall {}]", super::syscall::describe(nr)),
			hint,
		)
	}

	#[cold]
	pub fn deadlock(&mut self) -> ! {
		// The last runnable thread may have exited, leaving only parked calls.
		// Use one blocked thread's syscall and callers together in that case.
		if self.syscall.is_none()
			&& let Some(calls) = self
				.threads
				.values_mut()
				.filter_map(|t| t.saved.last_mut())
				.find(|c| c.syscall.is_some())
		{
			self.syscall = calls.syscall;
			self.sim.shadow = std::mem::take(&mut calls.shadow);
		}
		self.refuse(
			format_args!("guest deadlock: all threads in unbounded waits"),
			super::DEADLOCK,
		)
	}

	#[cold]
	pub fn refuse_at(&self, pc: u64, message: &str, hint: &str) -> ! {
		let current = self.syms.resolve(&self.mem, pc);
		// A syscall's own block is already on the stack. Hooks and untranslated instructions
		// have no block yet, so the top can instead be their immediate caller.
		let stack = if self.mode != 0 { self.sim.stack() } else { Vec::new() };
		let mut callers = stack
			.into_iter()
			.map(|id| self.syms.name(id))
			.filter(|(object, name)| frame::guest(name, object))
			.map(|(_, name)| name.as_str())
			.skip_while(|&name| Some(name) == current.as_deref())
			.take(3);
		let site = current.as_deref().or_else(|| callers.next()).map(|name| {
			let callers = callers.collect::<Vec<_>>();
			if callers.is_empty() {
				name.to_owned()
			} else {
				format!("{name} (called from {})", callers.join(", "))
			}
		});
		super::refuse(message, site.as_deref(), hint)
	}

	/// Where `name` leads when under the directory SwoleSim shows the guest for the runner's
	/// staged executable: the same path in the launch's real directory, which the guest's reads
	/// of it, such as `realpath`'s or the loader's `$ORIGIN` probes, reach instead.
	pub fn launched(&self, name: &[u8]) -> Option<CString> {
		let pin = self.launch.pin.as_ref()?;
		let [shown, real] = [&pin.shown, &pin.real].map(|path| Path::new(path).parent().expect("a file's directory"));
		let rest = Path::new(std::ffi::OsStr::from_bytes(name)).strip_prefix(shown).ok()?;
		let real = if rest.as_os_str().is_empty() {
			real.to_owned()
		} else {
			real.join(rest)
		};
		Some(CString::new(real.into_os_string().into_vec()).expect("a guest path has no NUL"))
	}

	/// How the guest sees a path the host names: one in the launch's real directory is under the
	/// directory SwoleSim shows for it, which `launched` undoes.
	pub fn shown(&self, path: PathBuf) -> PathBuf {
		let Some(pin) = &self.launch.pin else { return path };
		let [shown, real] = [&pin.shown, &pin.real].map(|path| Path::new(path).parent().expect("a file's directory"));
		match path.strip_prefix(real) {
			Ok(rest) if rest.as_os_str().is_empty() => shown.to_owned(),
			Ok(rest) => shown.join(rest),
			Err(_) => path,
		}
	}

	/// The guest's process id, the same every run.
	pub fn vpid(&self) -> u64 {
		self.launch.pid
	}

	/// Whether the guest's descriptors are as the worker launched it with: the standard streams
	/// alone, never closed, copied, replaced, or marked close-on-exec. Each zygote child gets its own
	/// output files over them, while any other shares its offset or contents with the siblings.
	pub(crate) fn file_descriptors_are_safe_for_zygote(&self) -> bool {
		self.fds.iter().map(|(fd, _)| fd).eq(0..=2)
			&& self.fds.iter().all(|(fd, entry)| {
				!entry.cloexec && matches!(entry.target, fds::Target::Host(_, fds::Object::Stream(n)) if n == fd)
			})
	}

	/// Whether the guest has asked for or finished a count.
	pub(crate) fn has_counted(&self) -> bool {
		self.mode != 0 || self.benchmark.is_some() || !self.dumps.is_empty() || self.sim.events != 0
	}

	pub(crate) fn owns_launch_stream(&self, fd: i32) -> bool {
		matches!(self.fds.object(fd), Some(fds::Object::Stream(_)))
	}

	/// The path behind guest descriptor `fd`, or `?` for one of the launch's streams: the runner
	/// captures those with pipes for a fresh worker and per-case files for a zygote child, and
	/// neither is an input.
	pub fn fd_path(&self, fd: i32) -> PathBuf {
		match self.fds.host(fd) {
			Some((_, fds::Object::Stream(_))) => "?".into(),
			Some((_, fds::Object::Virtual { path, .. })) => path.into(),
			Some((host, _)) => self.own_proc(observe::fd_path(host.as_raw_fd())),
			None => format!("fd:{fd}").into(),
		}
	}

	/// A path the host names, with the translator's process and thread ids under `/proc` as the
	/// guest knows them.
	fn own_proc(&self, path: PathBuf) -> PathBuf {
		let Ok(rest) = path.strip_prefix(format!("/proc/{}", std::process::id())) else {
			return path;
		};
		let own = Path::new("/proc/self");
		for (tid, thread) in &self.threads {
			if let Ok(rest) = rest.strip_prefix(format!("task/{}", thread.host)) {
				return own.join(format!("task/{tid}")).join(rest);
			}
		}
		if rest.as_os_str().is_empty() { own.to_owned() } else { own.join(rest) }
	}

	/// The next id of the guest's threads and children, the same every run.
	pub fn next_id(&mut self) -> u64 {
		let id = self.launch.next;
		self.launch.next = process::following(id);
		id
	}

	/// The two lowest free descriptors, which a pair takes in order.
	pub fn vacant_pair(&self) -> Result<[i32; 2], i64> {
		let limit = self.launch.nofile_soft;
		let first = self.fds.vacant(0, limit)?;
		Ok([first, self.fds.vacant(first + 1, limit)?])
	}

	/// Opens `fd` on a host descriptor the guest just made.
	fn install(&mut self, fd: i32, host: OwnedFd, object: fds::Object, cloexec: bool) {
		self.fds.insert(fd, cloexec, fds::Target::Host(Rc::new(host), object));
	}

	fn next_random(&mut self) -> u64 {
		// SplitMix64.
		self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.rng;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	/// The next rdtsc value, from the table translated code reads, refilled when it runs out: a
	/// counter that each read advances by 1 to 4096, so jitter entropy's health tests pass, from a
	/// fixed seed.
	#[cfg(target_arch = "x86_64")]
	pub fn next_tsc(&mut self, s: &mut State) -> u64 {
		let table = s.base() + state::TSC;
		if s.tsc_left == 0 {
			for i in 0..state::TSC_ENTRIES {
				self.tsc += 1 + self.next_random() % 4096;
				// SAFETY: the table is the thread's, TSC_ENTRIES long.
				unsafe { *(table as *mut u64).add(i as usize) = self.tsc };
			}
			s.tsc_left = state::TSC_ENTRIES;
			s.tsc_ptr = table;
		}
		s.tsc_left -= 1;
		// SAFETY: tsc_ptr is within the table while tsc_left was nonzero.
		let v = unsafe { *(s.tsc_ptr as *const u64) };
		s.tsc_ptr += 8;
		v
	}

	#[cfg(target_arch = "x86_64")]
	pub fn code_for(&mut self, s: &mut State, key: u64) -> u64 {
		debug_assert!(self.executable(key));
		let mode = self.mode;
		if let Some(c) = self.jit.blocks[mode].get(&key) {
			return *c;
		}
		if let Some(code) = self.translate(s, key, mode) {
			return code;
		}
		self.flush_code();
		self.translate(s, key, mode)
			.expect("a single block fits in an empty cache")
	}

	#[cfg(target_arch = "x86_64")]
	fn translate(&mut self, s: &mut State, key: u64, mode: usize) -> Option<u64> {
		let rip = key & !jit::BODY;
		if !self.mem.find(rip).is_some_and(|(_, map)| {
			map.prot & (libc::PROT_EXEC | libc::PROT_READ) == (libc::PROT_EXEC | libc::PROT_READ)
		}) {
			return None;
		}
		let (_, map) = self.mem.find(rip).expect("executable mapping checked above");
		if key == rip {
			let hook = self
				.heap
				.hooks
				.get(&rip)
				.copied()
				.map(Special::Heap)
				.or_else(|| self.observe.hooks.get(&rip).copied().map(Special::Environment));
			if let Some(hook) = hook {
				let code = self.jit.translate_hook(rip, mode, hook)?;
				self.jit.blocks[mode].insert(key, code);
				return Some(code);
			}
		}
		// W^X reprotection splits a code arena into separate mappings, and an instruction may
		// straddle two of them.
		let mut end = map.end;
		let mut writable = (map.prot & libc::PROT_WRITE != 0).then_some(rip);
		while end - rip < 4096 {
			match self.mem.find(end) {
				Some((s, m))
					if s == end
						&& m.prot & (libc::PROT_EXEC | libc::PROT_READ) == (libc::PROT_EXEC | libc::PROT_READ) =>
				{
					if m.prot & libc::PROT_WRITE != 0 {
						writable = writable.or(Some(s));
					}
					end = m.end
				}
				_ => break,
			}
		}
		let len = (end - rip).min(4096) as usize;
		// SAFETY: [rip, rip + len) lies in contiguous readable guest mappings.
		let bytes = unsafe { std::slice::from_raw_parts(rip as *const u8, len) };
		let (code, end) = self
			.jit
			.translate(key, rip, mode, bytes, writable)
			.unwrap_or_else(|(pc, message)| {
				self.drain(s);
				self.refuse_at(pc, &message, super::ISA)
			})?;
		if writable.is_some_and(|at| at < end) {
			self.mem.protect_code(rip, end);
		}
		if mode == 1 {
			let places = &mut self.sim.places;
			places.resize(self.jit.infos.len(), Default::default());
			*places.last_mut().expect("the block just translated") = self.syms.place(&self.mem, rip);
		}
		self.jit.blocks[mode].insert(key, code);
		Some(code)
	}

	/// Continues the guest at `key`, first delivering the signals the thread takes there, unless
	/// it is the body of a hooked call whose hook already ran.
	#[cfg(target_arch = "x86_64")]
	pub fn go(&mut self, s: &mut State, key: u64) -> Step {
		self.syscall = None;
		self.checking_waits = false;
		let key = if key & jit::BODY == 0 {
			signal::deliver(self, s, key)
		} else {
			key
		};
		if !self.executable(key) {
			let rip = key & !jit::BODY;
			let fault = state::Fault {
				signal: libc::SIGSEGV as u64,
				code: u64::from(self.mem.find(rip).is_some()) + 1,
				addr: rip,
				rip,
				trapno: 14,
				err: 0,
			};
			let handler = signal::fault(self, s, &fault);
			return self.go(s, handler);
		}
		s.next = self.code_for(s, key);
		Step::Resume
	}

	#[cfg(target_arch = "x86_64")]
	fn executable(&self, key: u64) -> bool {
		if self.jit.blocks[self.mode].contains_key(&key) {
			return true;
		}
		self.mem.find(key & !jit::BODY).is_some_and(|(_, map)| {
			map.prot & (libc::PROT_EXEC | libc::PROT_READ) == (libc::PROT_EXEC | libc::PROT_READ)
		})
	}

	#[cfg(target_arch = "x86_64")]
	pub fn reset_trace(s: &mut State) {
		s.trace_ptr = s.base() + state::TRACE;
		s.blocks_left = state::TRACE_ENTRIES / jit::MAX_ENTRIES - 1;
	}

	/// Hooks the allocator and environment entry points the mapping at `start` holds, if it maps
	/// an ELF image. A hook lives exactly as long as the mapping that holds its code.
	pub(crate) fn note_map(&mut self, start: u64) {
		let Some(map) = self.mem.maps.get(&start) else { return };
		let Some((path, offset)) = &map.file else { return };
		if self.syms.replaced(path) {
			let running = self.mem.maps.iter().any(|(&at, other)| {
				at != start
					&& other.prot & libc::PROT_EXEC != 0
					&& other.file.as_ref().is_some_and(|(other, _)| other == path)
			});
			require!(self, !running, "loaded object {path} changed while its code is mapped");
			self.syms.forget(path);
		}
		if let Some(mapping) = self.syms.note_map(path, start..map.end, *offset) {
			self.heap.note_map(&mapping);
			self.observe.note_map(&mapping);
		}
	}

	/// Evicts the hooks of what the guest unmapped, and drops every translation once code they were
	/// made from changed, returning whether it did.
	fn drop_translations(&mut self) -> bool {
		for range in self.mem.unmapped.drain(..) {
			self.heap.hooks.retain(|addr, _| !range.contains(addr));
			self.observe.hooks.retain(|addr, _| !range.contains(addr));
			self.hooked.retain(|addr, _| !range.contains(addr));
		}
		if self.mem.dropped_code.is_empty() {
			return false;
		}
		self.mem.dropped_code.clear();
		self.flush_code();
		true
	}

	fn flush_code(&mut self) {
		#[cfg(target_arch = "x86_64")]
		self.jit.flush(self.threads.values().map(|t| t.state as u64));
		#[cfg(target_arch = "aarch64")]
		self.jit.flush();
		self.mem.unprotect_code();
	}

	pub fn prepare_output(&mut self, start: u64, len: u64) -> Result<(), i64> {
		self.mem.access(start, len, libc::PROT_WRITE)?;
		self.output(start, len);
		Ok(())
	}

	/// Reads one guest value after checking its architectural permission.
	pub fn read_guest<T: Copy>(&self, start: u64) -> Result<T, i64> {
		let bytes = self.mem.read_guest(start, size_of::<T>() as u64)?;
		// SAFETY: the checked bytes are valid for an unaligned copy of a `Copy` value.
		Ok(unsafe { (bytes.as_ptr() as *const T).read_unaligned() })
	}

	/// Writes one guest value after checking its architectural permission.
	pub fn write_guest<T: Copy>(&mut self, start: u64, value: T) -> Result<(), i64> {
		self.prepare_output(start, size_of::<T>() as u64)?;
		// SAFETY: `prepare_output` checked and unprotected the destination.
		unsafe { (start as *mut T).write_unaligned(value) };
		Ok(())
	}

	pub fn copy_from_guest(&self, start: u64, dst: &mut [u8]) -> Result<(), i64> {
		self.mem.copy_from_guest(start, dst)
	}

	pub fn copy_to_guest(&mut self, start: u64, src: &[u8]) -> Result<(), i64> {
		self.mem.access(start, src.len() as u64, libc::PROT_WRITE)?;
		self.output(start, src.len() as u64);
		self.mem.copy_to_guest(start, src)
	}

	/// Readies [start, start + len) for the translator or the kernel to write for the guest: a
	/// write-protected code page there drops its translations and becomes writable again.
	pub fn output(&mut self, start: u64, len: u64) {
		if self.mem.protects(start, start.saturating_add(len)) {
			self.code_written(None);
			self.drop_translations();
		}
	}

	/// Notes that the guest wrote write-protected code, which drops its translations.
	///
	/// Refuse if a dropped page holds a hooked entry point: the hook stands for the function its
	/// image put there, which the guest may just have replaced.
	fn code_written(&mut self, store: Option<&mut State>) {
		#[cfg(target_arch = "aarch64")]
		let _ = store;
		for &page in &self.mem.code_pages {
			let range = page..page + guest_mem::PAGE;
			let heap = self.heap.hooks.iter().map(|(&at, f)| (at, format!("{f:?}")));
			let observe = self.observe.hooks.iter().map(|(&at, f)| (at, format!("{f:?}")));
			if let Some((at, name)) = heap.chain(observe).filter(|(at, _)| range.contains(at)).min() {
				let message = format!(
					"the guest wrote writable code on the page of its hooked {name} at {at:#x}, which may no longer be the function SwoleSim hooked"
				);
				#[cfg(target_arch = "x86_64")]
				if let Some(s) = store
					&& let Some(point) = self.jit.point(s.written)
				{
					self.drain(s);
					self.refuse_at(point.rip, &message, super::NATIVE);
				}
				self.unsupported(format_args!("{message}"));
			}
		}
		let pages = self.mem.code_pages.iter().map(|&page| page..page + guest_mem::PAGE);
		self.mem.dropped_code.extend(pages);
	}

	/// Simulates what the thread's trace buffer holds.
	pub fn drain(&mut self, s: &mut State) {
		#[cfg(target_arch = "x86_64")]
		let (start, n) = {
			let start = s.base() + state::TRACE;
			(start, ((s.trace_ptr - start) / 8) as usize)
		};
		#[cfg(target_arch = "aarch64")]
		let (start, n) = {
			let start = s.trace.as_ptr() as u64;
			let n = (s.cpu.trace_ptr as u64 - start) / 8;
			assert!(n <= s.trace.len() as u64);
			(start, n as usize)
		};
		if n > 0 {
			let t = std::time::Instant::now();
			// SAFETY: translated code wrote n entries from TRACE.
			let trace = unsafe { std::slice::from_raw_parts(start as *const u64, n) };
			#[cfg(test)]
			for &entry in trace {
				self.trace_hash = self.trace_hash.rotate_left(7) ^ entry.wrapping_mul(0x9e37_79b9_7f4a_7c15);
			}
			if let Err((end, pc, message)) =
				self.observe
					.accesses(trace, &self.jit.events, &self.jit.infos, self.mode == 1)
			{
				// Later blocks in the buffer can already have returned from the offending call.
				self.sim.process(&trace[..end], &self.jit.events, &self.jit.infos);
				self.refuse_at(pc, &message, super::SETUP);
			}
			if self.mode == 1 {
				self.sim.process(trace, &self.jit.events, &self.jit.infos);
			}
			self.stats.sim_ns += t.elapsed().as_nanos() as u64;
		}
		// Allocation hooks can drain on every iteration of a busy loop. Only a
		// scheduling check may replenish the thread's remaining block budget.
		#[cfg(target_arch = "x86_64")]
		{
			s.trace_ptr = start;
		}
		#[cfg(target_arch = "aarch64")]
		{
			s.cpu.trace_ptr = s.trace.as_mut_ptr();
		}
	}

	/// Replay this thread before any other thread or signal handler runs. Caches and
	/// predictors are shared, but suspended calls must not accrue the next turn's costs.
	pub fn park(&mut self, s: &mut State, handler: Option<std::ops::RangeInclusive<u64>>) {
		self.drain(s);
		let thread = self.threads.get_mut(&s.tid).expect("a registered guest thread");
		thread.saved.push(thread::Calls {
			syscall: self.syscall.take(),
			shadow: std::mem::take(&mut self.sim.shadow),
			heap: self.heap.pending.take(),
			lookup: self.observe.lookup.take(),
			handler,
		});
	}

	/// An indirect jump out of a handler (siglongjmp) skips its rt_sigreturn.
	/// Resume each interrupted chain the jump crossed and unwind the calls it left.
	fn jump(&mut self, s: &mut State) {
		let rsp = s.sp();
		while let Some(range) = self.threads[&s.tid].saved.last().and_then(|c| c.handler.as_ref()) {
			if range.contains(&rsp) {
				break;
			}
			self.drain(s);
			self.unpark(s);
			self.sim.jump(rsp);
			self.heap.pending = self.heap.pending.take().filter(|p| rsp < p.rsp);
			self.observe.lookup = self.observe.lookup.take().filter(|p| rsp < p.rsp);
		}
	}

	/// Resume suspended calls, or start with an empty stack on a thread's first turn.
	pub fn unpark(&mut self, s: &State) {
		let thread = self.threads.get_mut(&s.tid).expect("a registered guest thread");
		let calls = thread.saved.pop().unwrap_or_default();
		self.syscall = calls.syscall;
		self.sim.shadow = calls.shadow;
		self.heap.pending = calls.heap;
		self.observe.lookup = calls.lookup;
	}

	fn zero(&mut self) {
		self.threaded = self.mode == 1 && self.threads.len() > 1;
		self.sim.zero();
		for calls in self.threads.values_mut().flat_map(|t| &mut t.saved) {
			calls.shadow.zero();
		}
	}

	fn unwind(&mut self) {
		self.sim.unwind();
		for calls in self.threads.values_mut().flat_map(|t| &mut t.saved) {
			calls.shadow = Default::default();
		}
	}

	fn start(&mut self) {
		self.heap.start();
		self.unwind();
		self.mode = 1;
		self.threaded |= self.threads.len() > 1 || self.spawned;
	}

	fn stop(&mut self) {
		self.heap.stop();
		self.unwind();
		self.mode = 0;
	}

	/// The harness calls through a black-boxed function pointer. Like allocator returns,
	/// that transfer and the outer return both go through the indirect branch table.
	/// Keep a miss uncached if an inner call used the same return site at another depth.
	fn benchmark_transfer(&mut self, s: &mut State, target: u64) -> bool {
		let sp = s.sp();
		match self.benchmark {
			Some(Benchmark::Armed { tid, entry }) if s.tid == tid && target == entry => {
				let state::Call { ret, sp: rsp, .. } = s
					.call(&self.mem)
					.expect("benchmark return address outside readable guest memory");
				#[cfg(target_arch = "x86_64")]
				unlink_indirect(s, ret);
				self.benchmark = Some(Benchmark::Counting { tid, ret, rsp });
				self.drain(s);
				self.zero();
				self.start();
				self.sim
					.benchmark_call(sp, ret, self.syms.place(&self.mem, entry).function);
			}
			Some(Benchmark::Counting { tid, ret, rsp }) if s.tid == tid && target == ret => {
				if sp != rsp {
					return true;
				}
				self.drain(s);
				let kind = self.sim.returned(sp, &self.jit.infos).map_or(ReturnKind::Work, |b| {
					let block = &self.jit.infos[b as usize];
					ReturnKind::classify(&self.mem, block.addr, block.instrs)
				});
				self.stop();
				self.benchmark = Some(Benchmark::Returned(kind));
			}
			_ => {}
		}
		false
	}

	fn dump(&mut self, s: &mut State, name: &str) {
		let scope = match self.benchmark.take() {
			None => Scope::Callgrind,
			Some(Benchmark::Returned(kind)) => Scope::Function(kind),
			Some(_) => panic!("SWOLE_BENCH_FN for {name:?} did not complete a call"),
		};
		self.drain(s);
		self.stats.dumps += 1;
		let mut total = Costs::default();
		let mut funcs: HashMap<u32, Costs> = HashMap::new();
		let blocks: Vec<(usize, Costs)> = self.sim.block_costs(&self.jit.infos).collect();
		for &(b, c) in &blocks {
			total.add(&c);
			funcs.entry(self.sim.places[b].function).or_default().add(&c);
		}
		let named = |syms: &Symbolizer, id: u32| syms.name(id).clone();
		let mut by_name: HashMap<(String, String), Costs> = HashMap::new();
		for (id, costs) in funcs {
			by_name.entry(named(&self.syms, id)).or_default().add(&costs);
		}
		let mut functions: Vec<_> = by_name.into_iter().map(|(name, costs)| (name, costs.0)).collect();
		functions.sort_unstable_by(|a, b| a.0.cmp(&b.0));
		let mut by_edge: HashMap<(super::Name, super::Name), (u64, Costs)> = HashMap::new();
		for (&edge, call) in &self.sim.calls {
			let (caller, callee) = ((edge >> 32) as u32, edge as u32);
			let edge = by_edge
				.entry((named(&self.syms, callee), named(&self.syms, caller)))
				.or_default();
			edge.0 += call.count;
			edge.1.add(&call.costs);
		}
		let mut calls: Vec<_> = by_edge
			.into_iter()
			.map(|((callee, caller), (count, costs))| (callee, caller, count, costs.0))
			.collect();
		calls.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
		let mut stacks: Vec<_> = self
			.heap
			.stacks
			.iter()
			.map(|(stack, &count)| (stack.iter().map(|&id| named(&self.syms, id)).collect(), count))
			.collect();
		stacks.sort_unstable();
		let detail = if self.sim.detail.is_some() {
			self.detail(&blocks)
		} else {
			Vec::new()
		};
		self.dumps.push(Dump {
			name: name.to_owned(),
			scope,
			costs: total.0,
			heap: self.heap.counts.clone(),
			functions,
			threaded: self.threaded,
			calls,
			stacks,
			detail,
		});
		self.spawned = false;
		self.zero();
		// The process's next benchmark counts the same whatever this one left there.
		self.sim.reset_model();
	}

	/// Each function's cost by instruction, with the source line each came from.
	fn detail(&mut self, blocks: &[(usize, Costs)]) -> Vec<((String, String), Vec<super::Instr>)> {
		use super::sim::{BC, BI, DR, DW, I1MR, ILMR, IR};
		use super::trace::{Kind, Rw};
		let detail = self.sim.detail.take().expect("a detailed simulation");
		let mut by_pc: HashMap<u64, (u32, Costs)> = HashMap::new();
		for &(b, _) in blocks {
			let info = &self.jit.infos[b];
			let runs = self.sim.runs[b];
			let function = self.sim.places[b].function;
			fn cost(by_pc: &mut HashMap<u64, (u32, Costs)>, pc: u64, function: u32) -> &mut [u64; 14] {
				&mut by_pc.entry(pc).or_insert((function, Costs::default())).1.0
			}
			for k in 0..info.pcs.len() {
				let costs = cost(&mut by_pc, info.pcs[k], function);
				costs[IR] += runs;
				costs[super::sim::BASE] += runs;
			}
			for (n, &(k, _)) in info.lines.iter().enumerate() {
				if let Some(&[l1, ll]) = detail.lines.get(&(b as u32, n as u16)) {
					let c = cost(&mut by_pc, info.pcs[k as usize], function);
					c[I1MR] += l1;
					c[ILMR] += ll;
				}
			}
			let first = info.first_event as usize + 1;
			for (e, ev) in (first..).zip(&self.jit.events[first..first + info.events as usize]) {
				let c = cost(&mut by_pc, info.pcs[ev.instr as usize], function);
				// What every execution counts; the event's detail adds its misses and what varies.
				match ev.kind {
					Kind::Read(_) | Kind::Masked { rw: Rw::Read, .. } => c[DR] += runs,
					Kind::Write(_) | Kind::Masked { rw: Rw::Write, .. } => c[DW] += runs,
					Kind::Cond => c[BC] += runs,
					Kind::Indirect => c[BI] += runs,
					// A `REP` counts its instructions per iteration, in its detail.
					Kind::Rep { .. } => {
						c[IR] -= runs;
						c[super::sim::BASE] -= runs;
					}
					Kind::Gather { .. } | Kind::EvexGather { .. } | Kind::EvexMasked { .. } | Kind::Stack | Kind::StackLink => {}
					Kind::Block => unreachable!("a block event inside a block"),
				}
				if let Some(d) = detail.events.get(&(e as u32)) {
					for (c, d) in c.iter_mut().zip(d.0) {
						*c += d;
					}
				}
			}
		}
		self.sim.detail = Some(detail);
		let mut functions: BTreeMap<(String, String), Vec<super::Instr>> = BTreeMap::new();
		for (pc, (function, costs)) in by_pc {
			let (address, file, line) = self.syms.line(&self.mem, pc);
			functions
				.entry(self.syms.name(function).clone())
				.or_default()
				.push((address, file, line, costs.0));
		}
		for instrs in functions.values_mut() {
			instrs.sort_unstable_by_key(|instr| instr.0);
		}
		functions.into_iter().collect()
	}

	/// Closes guest descriptor `fd`, which another may still share the file of.
	fn close(&mut self, fd: i32) {
		if let Some(entry) = self.fds.remove(fd)
			&& let fds::Target::Reactor(file) = entry.target
		{
			reactor::release(self, file);
		}
	}

	/// Makes guest descriptor `new` a copy of the open `old`, sharing its open file.
	fn duplicate(&mut self, old: i32, new: i32, cloexec: bool) {
		let target = self.fds.get(old).expect("an open descriptor").target.clone();
		if let fds::Target::Forked(_) = target {
			reactor::get(self, old);
		}
		self.close(new);
		self.fds.insert(new, cloexec, target);
	}

	/// In a forked child: counts and reports only what the child runs from here, uninstrumented
	/// until it asks.
	pub fn forked(&mut self) {
		// The sole survivor is the child process leader, even for a fork from a worker.
		let me = self.threads.get_mut(&self.launch.pid).expect("forking thread");
		// SAFETY: getpid has no preconditions.
		me.host = unsafe { libc::getpid() };
		#[cfg(target_arch = "x86_64")]
		self.jit.unshare(me.state as u64);
		#[cfg(target_arch = "aarch64")]
		self.jit.flush();
		self.mem.unprotect_code();
		self.dumps.clear();
		self.benchmark = None;
		self.zero();
		self.unwind();
		if self.mode == 1 {
			self.heap.stop();
			self.mode = 0;
		}
	}

	/// Writes this image's report, as the process ends or replaces it.
	pub fn report(&mut self) {
		let Some(dir) = &self.launch.reports else { return };
		let path = dir.join(super::report_name("json"));
		let result = std::fs::File::create(&path).expect("cannot create SwoleSim result");
		let mut result = BufWriter::new(result);
		serde_json::to_writer(
			&mut result,
			&Report {
				dumps: std::mem::take(&mut self.dumps),
				inputs: std::mem::take(&mut self.observe.inputs),
				enumerated: self.observe.enumerated,
				allocator_reaches: self.allocator_reaches,
				libc: self.observe.libc.take().unwrap_or_else(|| {
					if self.dynamic {
						super::refuse(
							"cannot identify the guest's dynamically linked libc",
							None,
							super::NATIVE,
						);
					}
					"static".to_owned()
				}),
			},
		)
		.expect("cannot write SwoleSim result");
		result.flush().expect("cannot flush SwoleSim result");
	}

	pub fn finish(&mut self, s: &mut State, code: i32) -> ! {
		self.check_vfork();
		self.drain(s);
		self.report();
		if std::env::var_os("SWOLESIM_STATS").is_some() {
			eprintln!(
				"swole-sim: exit {code}, {:?} elapsed, {} blocks translated, {} events simulated, {:?}",
				self.started.elapsed(),
				self.jit.translated,
				self.sim.events,
				self.stats
			);
		}
		// SAFETY: ends the process, as the guest asked.
		unsafe { libc::_exit(code) }
	}

	/// A `vfork` child shares its parent's memory, where it leaves why its exec failed, as
	/// `posix_spawn`'s does. SwoleSim's is a copy, so a child that ends without running another
	/// image would let its parent take the failure for success.
	pub(crate) fn check_vfork(&self) {
		require!(
			self,
			self.vfork.is_none(),
			"a vfork or posix_spawn child ended without running a program, whose error its parent cannot see"
		);
	}

	/// Ends the calling guest thread, and the process with the last.
	pub(crate) fn exit_thread(&mut self, s: &mut State, code: i32) -> Step {
		self.park(s, None);
		let mut thread = self.threads.remove(&s.tid).expect("a registered guest thread");
		for host in self.retired.extract_if(.., |host| host.is_finished()) {
			host.join().expect("a guest thread's host thread");
		}
		self.retired.extend(thread.join.take());
		if self.threads.is_empty() {
			self.finish(s, code);
		}
		signal::retire(self, s);
		// Like Linux, skip a clear_child_tid that is no longer writable at exit.
		if thread.clear_tid != 0 && self.prepare_output(thread.clear_tid, 4).is_ok() {
			// SAFETY: the guest's four-byte thread id, which a joining thread waits on.
			unsafe {
				(thread.clear_tid as *mut u32).write_unaligned(0);
				reactor::futex_wake(self, thread.clear_tid, 1, u32::MAX);
				libc::syscall(libc::SYS_futex, thread.clear_tid, libc::FUTEX_WAKE, 1);
			}
		}
		reactor::check_deadlock(self, s.tid);
		Step::Stop
	}
}

/// Called by `swolesim_enter` with the guest's state saved and the lock held; leaves the code to
/// resume in `state().next`, or returns true once the guest thread ended and the lock is let go.
#[cfg(target_arch = "x86_64")]
pub extern "C" fn dispatch() -> bool {
	let at = state::state();
	let step = {
		// SAFETY: the assembly saved this thread’s context before calling us with the lock held.
		let s = unsafe { &mut *at };
		// SAFETY: the worker installed its dispatcher before guest entry. The lock excludes other workers.
		exit(unsafe { &mut *s.dbt }, s)
	};
	complete(at, step)
}

fn complete(at: *mut State, mut step: Step) -> bool {
	loop {
		match step {
			Step::Resume => return false,
			Step::Stop => {
				thread::release();
				// SAFETY: getpid and SYS_gettid have no preconditions.
				if unsafe { libc::syscall(libc::SYS_gettid) as libc::pid_t == libc::getpid() } {
					// The process's first thread ends with the process: the last guest thread's exit.
					loop {
						// SAFETY: waits for a signal, which a later exit_group never needs.
						unsafe { libc::pause() };
					}
				}
				return true;
			}
			Step::Unlocked(blocked) => {
				let before = signal::epoch();
				let mut blocked = {
					// SAFETY: as above; the lock is still held.
					let s = unsafe { &mut *at };
					// SAFETY: the lock still protects the live dispatcher.
					let d = unsafe { &mut *s.dbt };
					match sleep(d, s, blocked) {
						Ok(blocked) => blocked,
						Err(next) => {
							step = next;
							continue;
						}
					}
				};
				thread::release();
				let ret = blocked.run(before);
				thread::acquire();
				// SAFETY: as above, with the lock taken again.
				let s = unsafe { &mut *at };
				// SAFETY: the dispatcher is exclusively ours again after reacquiring the lock.
				let d = unsafe { &mut *s.dbt };
				d.threads.get_mut(&s.tid).unwrap().sleep = None;
				d.unpark(s);
				step = unblocked(d, s, blocked, ret);
			}
		}
	}
}

/// Parks the calling thread to wait without the lock, or returns the step to take instead when the
/// wait already ended: for a signal it takes, or a futex word that no longer matches.
fn sleep(d: &mut Dbt, s: &mut State, blocked: Blocked) -> Result<Blocked, Step> {
	if !matches!(blocked, Blocked::Yield { .. }) && signal::restarts(d, s).is_some() {
		return Err(unblocked(d, s, blocked, -(libc::EINTR as i64)));
	}
	let sleep = match &blocked {
		Blocked::Poll(poll) => Some(reactor::Sleep::Io {
			timed: poll.can_finish() || poll.original & !s.sigmask != 0,
		}),
		Blocked::Io(wait) => Some(reactor::Sleep::Io {
			timed: wait.timed() || wait.signal_wake(s),
		}),
		Blocked::Syscall {
			nr: libc::SYS_futex,
			args,
			deadline,
			..
		} => match futex_word(&d.mem, args[0]) {
			// The kernel would answer EAGAIN. Answering under the lock keeps a wait that cannot
			// sleep from counting as asleep when another thread looks for a deadlock.
			Some(word) if word != args[2] as u32 => {
				return Err(unblocked(d, s, blocked, -(libc::EAGAIN as i64)));
			}
			Some(_) if deadline.is_none() => Some(reactor::Sleep::Futex),
			// A timed wait ends on its own, and the kernel refuses an unreadable word at once.
			_ => None,
		},
		_ => None,
	};
	if sleep.is_some() {
		d.threads.get_mut(&s.tid).unwrap().sleep = sleep;
		reactor::check_deadlock(d, s.tid);
	}
	d.park(s, None);
	Ok(blocked)
}

/// A futex word the kernel can compare: aligned and readable guest memory.
fn futex_word(mem: &Mem, addr: u64) -> Option<u32> {
	if !addr.is_multiple_of(4) || mem.access(addr, 4, libc::PROT_READ).is_err() {
		return None;
	}
	// SAFETY: a readable, aligned guest word under the dispatcher lock.
	Some(unsafe { (addr as *const u32).read() })
}

/// Finishes what a thread waited for without the lock.
fn unblocked(d: &mut Dbt, s: &mut State, blocked: Blocked, ret: i64) -> Step {
	match blocked {
		Blocked::Yield { key } => d.go(s, key),
		Blocked::Poll(poll) => {
			let next = poll.next;
			if ret == -(libc::EINTR as i64) && signal::restarts(d, s).is_some() {
				set_result(s, ret, next);
				let handler = signal::deliver_masked(d, s, next, poll.original);
				return d.go(s, handler);
			}
			match poll.resume(d, s, ret == 0) {
				Outcome::Return(ret) => returned(d, s, ret, next),
				Outcome::Block(blocked) => Step::Unlocked(blocked),
				_ => unreachable!(),
			}
		}
		Blocked::Io(wait) => {
			let expired = ret == -(libc::ETIMEDOUT as i64);
			assert!(expired || ret == -(libc::EINTR as i64), "unexpected reactor wake {ret}");
			if !expired && let Some(restart) = signal::restarts(d, s) {
				return wait.interrupted(d, s, restart);
			}
			let next = wait.next;
			match wait.resume(d, s, expired) {
				Outcome::Return(ret) => returned(d, s, ret, next),
				Outcome::Block(blocked) => Step::Unlocked(blocked),
				_ => unreachable!(),
			}
		}
		Blocked::Syscall {
			nr,
			args,
			next,
			deadline,
			held,
		} => {
			if ret == -(libc::EINTR as i64) {
				match signal::restarts(d, s) {
					// Woken for a signal this thread does not take now: wait again.
					None => {
						return Step::Unlocked(Blocked::Syscall {
							nr,
							args,
							next,
							deadline,
							held,
						});
					}
					Some(true) => {
						let restart = s.restart(next);
						return d.go(s, restart);
					}
					Some(false) => {}
				}
			}
			if ret == -(libc::ETIMEDOUT as i64)
				&& let Some((_, guest)) = deadline
			{
				d.clock = d.clock.max(guest);
			}
			let ret = match held {
				Held::Child(child) if ret >= 0 => child.reap(d, ret),
				_ => ret,
			};
			returned(d, s, ret, next)
		}
	}
}

/// A syscall's return to the guest, as the `syscall` instruction leaves the registers.
pub fn returned(d: &mut Dbt, s: &mut State, ret: i64, next: u64) -> Step {
	set_result(s, ret, next);
	d.go(s, next)
}

pub fn set_result(s: &mut State, ret: i64, next: u64) {
	s.set_result(ret, next);
}

#[cfg(target_arch = "x86_64")]
fn exit(d: &mut Dbt, s: &mut State) -> Step {
	let id = s.exit as usize;
	// Translated code wrote write-protected code since it last exited: what it made stale goes
	// before anything runs again, including the code this exit would link or resume.
	let stale = s.written != 0 && {
		d.code_written(Some(s));
		s.written = 0;
		d.drop_translations()
	};
	match d.jit.exits[id] {
		Exit::IblMiss => {
			d.stats.ibl_miss += 1;
			d.jump(s);
			let target = s.ibl_target;
			let watched = transfer(d, s, target);
			if !watched
				&& d.threads[&s.tid].saved.is_empty()
				&& !d.heap.watching(target)
				&& !d.observe.watching(target)
				&& d.executable(target)
			{
				let code = d.code_for(s, target);
				let idx = (target & 0xffff) as usize;
				// SAFETY: the IBL tables are the thread's, 2^16 entries each.
				unsafe {
					*((s.base() + state::ibl_tags(d.mode)) as *mut u64).add(idx) = target.wrapping_neg();
					*((s.base() + state::ibl_codes(d.mode)) as *mut u64).add(idx) = code;
				}
			}
			d.go(s, target)
		}
		Exit::Fault => {
			let fault = s.fault;
			assert_ne!(
				fault.rip, 0,
				"signal {} in translated code outside any guest instruction",
				fault.signal
			);
			let rip = signal::fault(d, s, &fault);
			d.go(s, rip)
		}
		Exit::Direct { target, stub, mode } => {
			d.stats.direct += 1;
			assert_eq!(mode, d.mode);
			if !stale {
				let generation = d.jit.generation;
				if d.executable(target) {
					let code = d.code_for(s, target);
					// A full cache may have reused this very stub for the new block.
					if generation == d.jit.generation {
						d.jit.link(stub, code);
					}
				}
			}
			d.go(s, target)
		}
		Exit::Flush { resume, key } => {
			d.stats.flushes += 1;
			d.drain(s);
			Dbt::reset_trace(s);
			if thread::contended() {
				return Step::Unlocked(Blocked::Yield { key });
			}
			if key & jit::BODY == 0 {
				let rip = signal::deliver(d, s, key);
				if rip != key {
					// A handler starts: the block runs once it returns.
					return d.go(s, rip);
				}
			}
			s.next = if stale { d.code_for(s, key) } else { resume };
			Step::Resume
		}
		Exit::Special { kind, next, mode } => {
			d.stats.special += 1;
			assert_eq!(mode, d.mode);
			special(d, s, kind, next)
		}
	}
}

#[cfg(target_arch = "x86_64")]
fn special(d: &mut Dbt, s: &mut State, kind: Special, next: u64) -> Step {
	let g = &mut s.gpr;
	match kind {
		Special::Syscall => {
			return service(d, s, next);
		}
		Special::Cpuid => {
			let (leaf, sub) = (g[reg::RAX] as u32, g[reg::RCX] as u32);
			let r = d.cpuid.get(leaf, sub);
			g[reg::RAX] = r[0] as u64;
			g[reg::RBX] = r[1] as u64;
			g[reg::RCX] = r[2] as u64;
			g[reg::RDX] = r[3] as u64;
		}
		Special::Xgetbv => {
			if g[reg::RCX] as u32 != 0 {
				d.drain(s);
				d.refuse_at(next - 1, "unsupported XGETBV register", super::ISA);
			}
			let value = super::xcr0();
			g[reg::RAX] = value & 0xffff_ffff;
			g[reg::RDX] = value >> 32;
		}
		Special::Rdtsc | Special::Rdtscp => {
			let tsc = d.next_tsc(s);
			let g = &mut s.gpr;
			g[reg::RAX] = tsc & 0xffff_ffff;
			g[reg::RDX] = tsc >> 32;
			if matches!(kind, Special::Rdtscp) {
				g[reg::RCX] = 0;
			}
		}
		Special::Rdrand(r, size) | Special::Rdseed(r, size) => {
			let v = d.next_random();
			let g = &mut s.gpr;
			g[r] = match size {
				2 => (g[r] & !0xffff) | (v & 0xffff),
				4 => v & 0xffff_ffff,
				_ => v,
			};
			// CF=1; OF, SF, ZF, AF, PF clear.
			s.rflags = (s.rflags & !0x8d5) | 1;
		}
		Special::Client => client(d, s, next),
		Special::Heap(f) => heap_entry(d, s, next & !jit::BODY, f),
		Special::Environment(call) => {
			if let Some(ret) = environment(d, s, next & !jit::BODY, call) {
				return d.go(s, ret);
			}
		}
		Special::Trap { signal, rip } => {
			let rip = signal::fault(d, s, &signal::trap(signal, rip));
			return d.go(s, rip);
		}
		Special::Transaction => {
			d.drain(s);
			d.refuse_at(
				next - 1,
				&format!("unsupported transactional memory instruction before {next:#x}"),
				super::ISA,
			)
		}
	}
	d.go(s, next)
}

fn service(d: &mut Dbt, s: &mut State, next: u64) -> Step {
	d.stats.syscalls += 1;
	let outcome = syscall(d, s, next);
	d.drop_translations();
	match outcome {
		Outcome::Return(ret) => returned(d, s, ret, next),
		Outcome::Jump(rip) => d.go(s, rip),
		Outcome::Block(Blocked::Yield { key }) if !thread::contended() => d.go(s, key),
		Outcome::Block(blocked) => Step::Unlocked(blocked),
		Outcome::Exit(code) => d.exit_thread(s, code),
	}
}

fn transfer(d: &mut Dbt, s: &mut State, target: u64) -> bool {
	if d.heap.returned(target, s.sp(), s.result(), &d.mem).is_err() {
		signal::die(d, s, libc::SIGSEGV, target, None);
	}
	if d.observe.returns_at(target, s.sp()) {
		d.drain(s);
		d.observe.returned(s.result(), &d.mem);
	}
	d.benchmark_transfer(s, target)
}

fn heap_entry(d: &mut Dbt, s: &mut State, hook: u64, f: crate::heap::Fn) {
	let Some(entry) = s.call(&d.mem) else {
		signal::die(d, s, libc::SIGSEGV, hook, Some(s.sp()));
	};
	let stack = d.heap.counting(f).then(|| {
		d.drain(s);

		let entry = match d.hooked.get(&hook) {
			Some(&entry) => entry,
			None => {
				let entry = d.syms.place(&d.mem, hook).function;
				d.hooked.insert(hook, entry);
				entry
			}
		};
		// One caller more for realloc, as Callgrind names its callers.
		let callers = CALLERS + usize::from(matches!(f, super::heap::Fn::Realloc | super::heap::Fn::ReallocArray));
		std::iter::once(entry)
			.chain(d.sim.stack().into_iter().take(callers))
			.collect()
	});

	if let Some(_ret) = d.heap.enter(f, entry, stack) {
		#[cfg(target_arch = "x86_64")]
		unlink_indirect(s, _ret);
	}
}

fn environment(d: &mut Dbt, s: &mut State, hook: u64, call: observe::EnvCall) -> Option<u64> {
	d.drain(s);
	let Some(entry) = s.call(&d.mem) else {
		signal::die(d, s, libc::SIGSEGV, hook, Some(s.sp()));
	};
	let name = entry.args[0];
	if matches!(call, observe::EnvCall::Getenv) {
		if d.mem
			.string(name, 12, libc::EINVAL)
			.is_ok_and(|name| name.to_bytes() == b"SWOLE_BENCH")
		{
			crate::zygote::barrier(d, s);
		}
		if name == 0 {
			s.set_sp(entry.sp);
			s.set_return(0);
			return Some(entry.ret);
		}
	}
	match d.observe.enter(call, entry, d.mode == 1, &d.mem) {
		Ok(Some(_ret)) => {
			#[cfg(target_arch = "x86_64")]
			unlink_indirect(s, _ret);
		}
		Ok(None) => {}
		Err(observe::ObserveError::Fault) => signal::die(d, s, libc::SIGSEGV, hook, Some(name)),
		Err(observe::ObserveError::Refusal(message)) => d.refuse_at(hook, &message, crate::SETUP),
	}
	None
}

// Force an indirect call or return through the dispatcher even after a warm-up cached it.
#[cfg(target_arch = "x86_64")]
fn unlink_indirect(s: &State, target: u64) {
	let idx = (target & 0xffff) as usize;
	// A peer can start or stop instrumentation while this call is parked.
	for mode in 0..2 {
		// SAFETY: this slot is in the thread's indirect branch table.
		unsafe {
			let tag = ((s.base() + state::ibl_tags(mode)) as *mut u64).add(idx);
			if *tag == target.wrapping_neg() {
				*tag = state::ibl_empty(idx);
			}
		}
	}
}

const CT: u64 = ((b'C' as u64) << 24) | ((b'T' as u64) << 16);

#[cfg(target_arch = "x86_64")]
fn client(d: &mut Dbt, s: &mut State, next: u64) {
	// Four rotations followed by xchg rbx, rbx, the Valgrind client request preamble.
	const MAGIC: [u8; 19] = [
		0x48, 0xc1, 0xc7, 3, 0x48, 0xc1, 0xc7, 13, 0x48, 0xc1, 0xc7, 61, 0x48, 0xc1, 0xc7, 51, 0x48, 0x87, 0xdb,
	];
	let Some(start) = next.checked_sub(MAGIC.len() as u64) else {
		return;
	};
	if !d.mem.covers_prot(start, next, libc::PROT_READ) {
		return;
	}
	// SAFETY: the bytes lie within the guest's mapped code.
	if unsafe { *(start as *const [u8; MAGIC.len()]) } != MAGIC {
		return;
	}
	request(d, s, next, s.gpr[reg::RAX]);
}

fn request(d: &mut Dbt, s: &mut State, next: u64, args: u64) {
	if d.mem.access(args, 48, libc::PROT_READ).is_err() {
		signal::die(d, s, libc::SIGSEGV, next, Some(args));
	}
	// SAFETY: the guest passes six words in its mapped memory.
	let args = unsafe { (args as *const [u64; 6]).read_unaligned() };
	match args[0] {
		0x1001 => s.client_result(1),
		0x5357_0001 => d.heap.setup(),
		0x5357_0002 => d.heap.sampler(args[1] as i64),
		0x5357_0003 => s.client_result(1),
		0x5357_0004 => {
			let live = d.heap.contains(args[1]);
			d.allocator_reaches = Some(live);
			s.client_result(u64::from(live));
		}
		0x5357_0005 => {
			assert!(
				d.mode == 0 && d.benchmark.is_none(),
				"overlapping SWOLE_BENCH_FN request"
			);
			d.benchmark = Some(Benchmark::Armed {
				tid: s.tid,
				entry: args[1],
			});
			#[cfg(target_arch = "x86_64")]
			unlink_indirect(s, args[1]);
		}
		x if d.benchmark.is_some() && (x == CT + 1 || x == CT + 4 || x == CT + 5) => {
			panic!("Callgrind request would change a SWOLE_BENCH_FN count");
		}
		x if x == CT + 1 => {
			d.drain(s);
			d.zero();
		}
		x if x == CT + 3 || x == CT => {
			let name = if x == CT || args[1] == 0 {
				String::new()
			} else {
				let Ok(name) = d.mem.string(args[1], isize::MAX as u64, libc::EINVAL) else {
					signal::die(d, s, libc::SIGSEGV, next, Some(args[1]));
				};
				name.to_string_lossy().into_owned()
			};
			d.dump(s, &name);
		}
		x if x == CT + 4 => {
			d.drain(s);
			d.start();
		}
		x if x == CT + 5 => {
			d.drain(s);
			d.stop();
		}
		#[cfg(target_arch = "aarch64")]
		unknown => d.refuse_at(
			next - 20,
			&format!("unsupported AArch64 client request {unknown:#x}"),
			crate::NATIVE,
		),
		#[cfg(target_arch = "x86_64")]
		_ => {}
	}
}

/// A new thread, or a new process when the guest does not share its memory with it.
fn clone(d: &mut Dbt, s: &mut State, clone: &thread::Clone, next: u64) -> i64 {
	#[cfg(target_arch = "aarch64")]
	let _ = next;
	let flags = clone.flags;
	for (flag, at) in [
		(libc::CLONE_PARENT_SETTID, clone.parent_tid),
		(libc::CLONE_CHILD_SETTID, clone.child_tid),
	] {
		if flags & flag as u64 != 0
			&& let Err(e) = d.prepare_output(at, 4)
		{
			return e;
		}
	}
	if flags & libc::CLONE_THREAD as u64 != 0 {
		#[cfg(target_arch = "aarch64")]
		d.unsupported(format_args!("unsupported AArch64 thread clone"));
		#[cfg(target_arch = "x86_64")]
		{
			let tid = thread::spawn(d, s, clone, next);
			d.spawned |= tid > 0;
			d.threaded |= d.mode == 1 && tid > 0;
			return tid;
		}
	}
	// A vfork child that shares memory until it execs is a fork that copies it, whose parent waits
	// for the exec as Linux's does, and which must not end without one.
	let vfork = (libc::CLONE_VM | libc::CLONE_VFORK) as u64;
	let allowed = vfork | (libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID) as u64 | 0xff;
	require!(
		d,
		flags & !allowed == 0 && (flags & vfork == 0 || flags & vfork == vfork) && flags & 0xff == libc::SIGCHLD as u64,
		"unsupported clone flags {flags:#x}"
	);
	let id = |flag: i32| (flags & flag as u64 != 0).then_some(clone.child_tid);
	process::fork(
		d,
		s,
		&process::Fork {
			stack: clone.stack,
			set_tid: id(libc::CLONE_CHILD_SETTID),
			clear_tid: id(libc::CLONE_CHILD_CLEARTID).unwrap_or(0),
			vfork: flags & vfork != 0,
		},
	)
}

/// A guest deadline paired with the absolute host time to use across interrupted waits.
pub fn deadline(clock: u64, guest: u64) -> (libc::timespec, u64) {
	let left = guest.saturating_sub(clock);
	let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
	// SAFETY: writes the host's monotonic time.
	unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
	let at = (now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64).saturating_add(left);
	let host = libc::timespec {
		tv_sec: (at / 1_000_000_000) as i64,
		tv_nsec: (at % 1_000_000_000) as i64,
	};
	(host, guest)
}

/// `futex`: wakes pass through; a wait lets the other guest threads run, ending by the guest
/// clock's deadline when it has one.
fn futex(d: &mut Dbt, a: [u64; 6], next: u64) -> Outcome {
	let op = a[1] as i32;
	let cmd = op & libc::FUTEX_CMD_MASK;
	if !a[0].is_multiple_of(4) {
		return Outcome::Return(-(libc::EINVAL as i64));
	}
	if d.mem.access(a[0], 4, libc::PROT_READ).is_err() {
		return Outcome::Return(-(libc::EFAULT as i64));
	}
	match cmd {
		libc::FUTEX_WAKE | libc::FUTEX_WAKE_BITSET => {
			let bitset = if cmd == libc::FUTEX_WAKE { u32::MAX } else { a[5] as u32 };
			// Linux wakes one waiter even when asked for none.
			let limit = (a[2] as i32).max(1);
			let woken = if bitset == 0 {
				0
			} else {
				reactor::futex_wake(d, a[0], limit, bitset)
			};
			if woken == limit {
				return Outcome::Return(i64::from(woken));
			}
			let mut rest = a;
			rest[2] = (limit - woken) as u64;
			let host = raw(libc::SYS_futex as u64, rest);
			Outcome::Return(if host < 0 && woken > 0 {
				i64::from(woken)
			} else {
				host + i64::from(woken)
			})
		}
		libc::FUTEX_REQUEUE | libc::FUTEX_CMP_REQUEUE => {
			if !a[4].is_multiple_of(4) {
				return Outcome::Return(-(libc::EINVAL as i64));
			}
			if d.mem.access(a[4], 4, libc::PROT_READ).is_err() {
				return Outcome::Return(-(libc::EFAULT as i64));
			}
			futex_unwatched(d, a);
			Outcome::Return(raw(libc::SYS_futex as u64, a))
		}
		libc::FUTEX_WAKE_OP => {
			if !a[4].is_multiple_of(4) {
				return Outcome::Return(-(libc::EINVAL as i64));
			}
			if d.mem.access(a[4], 4, libc::PROT_WRITE).is_err() {
				return Outcome::Return(-(libc::EFAULT as i64));
			}
			futex_unwatched(d, a);
			// The kernel updates the second word.
			if let Err(e) = d.prepare_output(a[4], 4) {
				return Outcome::Return(e);
			}
			Outcome::Return(raw(libc::SYS_futex as u64, a))
		}
		libc::FUTEX_WAIT | libc::FUTEX_WAIT_BITSET => {
			if cmd == libc::FUTEX_WAIT_BITSET && a[5] as u32 == 0 {
				return Outcome::Return(-(libc::EINVAL as i64));
			}
			let mut args = a;
			let deadline = if a[3] == 0 {
				None
			} else {
				if let Err(e) = d.mem.access(a[3], 16, libc::PROT_READ) {
					return Outcome::Return(e);
				}
				// SAFETY: the guest's timespec, checked above.
				let [sec, ns] = unsafe { (a[3] as *const [u64; 2]).read_unaligned() };
				let Some(span) = sec.checked_mul(1_000_000_000).and_then(|sec| sec.checked_add(ns)) else {
					return Outcome::Return(-(libc::EINVAL as i64));
				};
				if ns >= 1_000_000_000 {
					return Outcome::Return(-(libc::EINVAL as i64));
				}
				// Every guest clock is the one guest clock, which a relative timeout starts from.
				let guest = if cmd == libc::FUTEX_WAIT {
					d.clock.saturating_add(span)
				} else {
					span
				};
				// The host waits on its monotonic clock to an absolute deadline, which an
				// interrupted wait can wait for again.
				args[1] = (op & !(libc::FUTEX_CMD_MASK | libc::FUTEX_CLOCK_REALTIME) | libc::FUTEX_WAIT_BITSET) as u64;
				if cmd == libc::FUTEX_WAIT {
					args[5] = libc::FUTEX_BITSET_MATCH_ANY as u32 as u64;
				}
				Some(deadline(d.clock, guest))
			};
			Outcome::Block(Blocked::Syscall {
				nr: libc::SYS_futex,
				args,
				next,
				held: Held::None,
				deadline,
			})
		}
		_ => d.unsupported(format_args!("unsupported futex operation {cmd}")),
	}
}

/// Fails a requeue or wake-op of a word an io_uring futex wait watches, which only the host
/// kernel's waiters would see.
fn futex_unwatched(d: &Dbt, a: [u64; 6]) {
	require!(
		d,
		![a[0], a[4]].into_iter().any(|addr| reactor::futex_watched(d, addr)),
		"unsupported futex requeue or wake-op of an io_uring futex wait"
	);
}

#[cfg(target_arch = "x86_64")]
#[cfg(test)]
mod test;

#[cfg(test)]
pub(crate) fn test_dbt() -> (Option<memmap2::MmapMut>, Dbt) {
	let launch = process::Launch::new(None, None, String::new(), false);
	#[cfg(target_arch = "x86_64")]
	{
		let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let d = Dbt::new(Cpuid::default(), launch, code.as_mut_ptr() as u64);
		(Some(code), d)
	}
	#[cfg(target_arch = "aarch64")]
	(None, Dbt::new(launch, Jit::new().unwrap()))
}
