//! The dispatcher: every exit from translated code lands here, with the guest's registers in
//! [`State`], to translate and link, run a pinned instruction, a syscall, or a client request,
//! and deliver the guest's signals before it resumes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::CString;
use std::io::{BufWriter, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use super::jit::{self, Exit, Jit, Special};
use super::mem::{self, Mem};
use super::observe::{self, Observations};
use super::process::Pipe;
use super::sim::{Costs, Sim};
use super::state::{self, State, reg};
use super::symbols::Symbolizer;
use super::thread::{self, Thread};
use super::{Cpuid, Dump, Report, Scope, process, reactor, signal};
use crate::inputs::Detail;

struct VirtualFile {
	path: &'static str,
	len: usize,
	/// Whether its contents are the same on every host, so a measured call may read it too.
	pinned: bool,
}

/// The filesystems the guest's kernel registers, a stock x86-64 Linux's, in place of the host's,
/// whose modules and configuration differ.
const PROC_FILESYSTEMS: &[u8] =
	b"nodev\tsysfs\nnodev\ttmpfs\nnodev\tbdev\nnodev\tproc\nnodev\tcgroup\nnodev\tcgroup2\n\
nodev\tdevtmpfs\nnodev\tdebugfs\nnodev\ttracefs\nnodev\tsecurityfs\nnodev\tsockfs\nnodev\tbpf\n\
nodev\tpipefs\nnodev\tramfs\nnodev\thugetlbfs\nnodev\tdevpts\n\text3\n\text2\n\text4\n\
nodev\tautofs\nnodev\tmqueue\nnodev\toverlay\n\txfs\n\tbtrfs\n\tvfat\n";

/// `/proc/stat` as the guest's one CPU would show it, having spent no time.
const PROC_STAT: &[u8] = b"cpu  0 0 0 0 0 0 0 0 0 0
cpu0 0 0 0 0 0 0 0 0 0 0
intr 0
ctxt 0
btime 0
processes 1
procs_running 1
procs_blocked 0
softirq 0 0 0 0 0 0 0 0 0 0 0
";

/// `/proc/meminfo` as a fresh x86_64 16 GiB host with no swap would show it, all of it free, with
/// every field a current kernel writes so a parser that wants one finds it: what
/// [`crate::fingerprint::MEMORY`] names. `CommitLimit` is half of it, as no swap and Linux's
/// default `overcommit_ratio` make it.
const PROC_MEMINFO: &[u8] = b"MemTotal:       16777216 kB
MemFree:        16777216 kB
MemAvailable:   16777216 kB
Buffers:               0 kB
Cached:                0 kB
SwapCached:            0 kB
Active:                0 kB
Inactive:              0 kB
Active(anon):          0 kB
Inactive(anon):        0 kB
Active(file):          0 kB
Inactive(file):        0 kB
Unevictable:           0 kB
Mlocked:               0 kB
SwapTotal:             0 kB
SwapFree:              0 kB
Zswap:                 0 kB
Zswapped:              0 kB
Dirty:                 0 kB
Writeback:             0 kB
AnonPages:             0 kB
Mapped:                0 kB
Shmem:                 0 kB
KReclaimable:          0 kB
Slab:                  0 kB
SReclaimable:          0 kB
SUnreclaim:            0 kB
KernelStack:           0 kB
PageTables:            0 kB
SecPageTables:         0 kB
NFS_Unstable:          0 kB
Bounce:                0 kB
WritebackTmp:          0 kB
CommitLimit:     8388608 kB
Committed_AS:          0 kB
VmallocTotal:   34359738367 kB
VmallocUsed:           0 kB
VmallocChunk:          0 kB
Percpu:                0 kB
HardwareCorrupted:       0 kB
AnonHugePages:         0 kB
ShmemHugePages:        0 kB
ShmemPmdMapped:        0 kB
FileHugePages:         0 kB
FilePmdMapped:         0 kB
HugePages_Total:       0
HugePages_Free:        0
HugePages_Rsvd:        0
HugePages_Surp:        0
Hugepagesize:       2048 kB
Hugetlb:               0 kB
DirectMap4k:           0 kB
DirectMap2M:           0 kB
DirectMap1G:           0 kB
";

const GUEST_MEMORY_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The reported path and fixed contents of a kernel file SwoleSim supplies to the guest.
fn pinned_file(name: &[u8]) -> Option<(&'static str, &'static [u8])> {
	Some(match name {
		b"/proc/self/cgroup" | b"/proc/thread-self/cgroup" => ("/proc/self/cgroup", b""),
		b"/proc/filesystems" => ("/proc/filesystems", PROC_FILESYSTEMS),
		b"/proc/meminfo" => ("/proc/meminfo", PROC_MEMINFO),
		b"/proc/stat" => ("/proc/stat", PROC_STAT),
		b"/proc/sys/vm/overcommit_memory" => ("/proc/sys/vm/overcommit_memory", b"0\n"),
		b"/sys/devices/system/cpu/online" => ("/sys/devices/system/cpu/online", b"0\n"),
		b"/sys/devices/system/cpu/possible" => ("/sys/devices/system/cpu/possible", b"0\n"),
		_ => return None,
	})
}

/// Whether `name` is the guest's own command line, by `self`, `thread-self`, or its process id
/// `pid`. Another process's stays the host's, which fails loudly as any other `/proc` read.
fn own_cmdline(name: &[u8], pid: u64) -> bool {
	let Some(rest) = name
		.strip_prefix(b"/proc/")
		.and_then(|rest| rest.strip_suffix(b"/cmdline"))
	else {
		return false;
	};
	rest == b"self" || rest == b"thread-self" || rest == pid.to_string().as_bytes()
}

/// One SWOLE_BENCH_FN request through its named dump. Only the requesting thread
/// crosses the boundaries, though all threads count between them.
#[derive(Clone, Copy)]
enum Benchmark {
	Armed { tid: u64, entry: u64 },
	Counting { tid: u64, ret: u64, rsp: u64 },
	Returned { empty: bool },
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
	pub cpuid: Cpuid,
	pub exe: String,
	/// What `/proc/self/cmdline` holds: the image's `argv` as launched, each NUL-terminated.
	pub cmdline: Vec<u8>,
	pub dynamic: bool,
	allocator_reaches: Option<bool>,
	file_fds: HashSet<i32>,
	/// Descriptors setup opened to write, which only it writes.
	written_fds: HashSet<i32>,
	/// `AF_UNIX` sockets, which only setup binds or connects, and nothing reads or writes.
	socket_fds: HashSet<i32>,
	virtual_fds: HashMap<i32, VirtualFile>,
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
	pub xsave_size: u64,
	/// Each live guest thread, by id.
	pub threads: BTreeMap<u64, Thread>,
	pub next_tid: u64,
	/// Whether another guest thread was live during the count, even if it never took a turn.
	threaded: bool,
	/// Whether the process started a thread since the last dump: one a setup started and joined
	/// moved the setup's heap though none is live by the call.
	spawned: bool,
	pub stats: Stats,
	pub started: std::time::Instant,
}

#[derive(Default, Debug)]
pub struct Stats {
	pub ibl_miss: u64,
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
	Poll(reactor::Poll),
	/// Only other threads' turns, then continue the guest at `key`.
	Yield {
		key: u64,
	},
	/// A syscall's turn: the host's call with `args`, which waits until it is done.
	Syscall {
		nr: i64,
		args: [u64; 6],
		next: u64,
		/// The host's deadline, for a `futex` wait the guest timed, and the guest clock's.
		deadline: Option<(libc::timespec, u64)>,
	},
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
	pub fn new(cpuid: Cpuid, launch: process::Launch, writable: u64) -> Self {
		let xsave_size = signal::xsave_size(&cpuid);
		Self {
			reactor: Default::default(),
			checking_waits: false,
			jit: Jit::new(writable),
			mem: Mem::default(),
			sim: Sim::new(),
			syms: Symbolizer::default(),
			heap: Default::default(),
			observe: Observations::default(),
			hooked: HashMap::new(),
			benchmark: None,
			mode: 0,
			syscall: None,
			cpuid,
			exe: String::new(),
			cmdline: Vec::new(),
			dynamic: false,
			allocator_reaches: None,
			file_fds: HashSet::new(),
			written_fds: HashSet::new(),
			socket_fds: HashSet::new(),
			virtual_fds: HashMap::new(),
			dumps: Vec::new(),
			rng: 0x5157_0e51_7e57_0000,
			tsc: launch.tsc,
			clock: launch.clock,
			launch,
			sigactions: [[0; 4]; 64],
			pending: 0,
			xsave_size,
			threads: BTreeMap::new(),
			next_tid: 0,
			threaded: false,
			spawned: false,
			stats: Stats::default(),
			started: std::time::Instant::now(),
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
			.filter(|(object, name)| crate::sites::Frame::guest(name, object))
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

	/// The guest's process id, the same every run.
	pub fn vpid(&self) -> u64 {
		self.launch.pid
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

	pub fn code_for(&mut self, s: &mut State, key: u64) -> u64 {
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

	fn translate(&mut self, s: &mut State, key: u64, mode: usize) -> Option<u64> {
		let rip = key & !jit::BODY;
		let (start, map) = self
			.mem
			.find(rip)
			.unwrap_or_else(|| panic!("guest jumped to unmapped {rip:#x}"));
		assert!(
			map.prot & (libc::PROT_EXEC | libc::PROT_READ) == (libc::PROT_EXEC | libc::PROT_READ),
			"guest jumped to non-executable {rip:#x} (mapped at {start:#x})"
		);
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
	pub fn go(&mut self, s: &mut State, key: u64) -> Step {
		self.syscall = None;
		self.checking_waits = false;
		let key = if key & jit::BODY == 0 {
			signal::deliver(self, s, key)
		} else {
			key
		};
		s.next = self.code_for(s, key);
		Step::Resume
	}

	pub fn reset_trace(s: &mut State) {
		s.trace_ptr = s.base() + state::TRACE;
		s.blocks_left = state::TRACE_ENTRIES / jit::MAX_ENTRIES - 1;
	}

	/// Drops every translation once code they were made from changed, returning whether it did.
	fn drop_translations(&mut self) -> bool {
		if self.mem.dropped_code.is_empty() {
			return false;
		}
		for range in self.mem.dropped_code.drain(..) {
			self.heap.hooks.retain(|addr, _| !range.contains(addr));
			self.observe.hooks.retain(|addr, _| !range.contains(addr));
			self.hooked.retain(|addr, _| !range.contains(addr));
		}
		self.flush_code();
		true
	}

	fn flush_code(&mut self) {
		self.jit.flush(self.threads.values().map(|t| t.state as u64));
		self.mem.unprotect_code();
	}

	pub fn prepare_output(&mut self, start: u64, len: u64) -> Result<(), i64> {
		self.mem.access(start, len, libc::PROT_WRITE)?;
		self.output(start, len);
		Ok(())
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
	/// Refuse if a dropped page holds a hooked entry point: retranslating would lose its hook and
	/// silently stop counting the calls it sees.
	fn code_written(&mut self, store: Option<&mut State>) {
		for &page in &self.mem.code_pages {
			let range = page..page + mem::PAGE;
			let heap = self.heap.hooks.iter().map(|(&at, f)| (at, format!("{f:?}")));
			let observe = self.observe.hooks.iter().map(|(&at, f)| (at, format!("{f:?}")));
			if let Some((at, name)) = heap.chain(observe).filter(|(at, _)| range.contains(at)).min() {
				let message = format!(
					"the guest wrote writable code on the page of its hooked {name} at {at:#x}, which SwoleSim cannot retranslate without losing the hook"
				);
				if let Some(s) = store
					&& let Some(point) = self.jit.point(s.written)
				{
					self.drain(s);
					self.refuse_at(point.rip, &message, super::NATIVE);
				}
				self.unsupported(format_args!("{message}"));
			}
		}
		let pages = self.mem.code_pages.iter().map(|&page| page..page + mem::PAGE);
		self.mem.dropped_code.extend(pages);
	}

	/// Simulates what the thread's trace buffer holds.
	pub fn drain(&mut self, s: &mut State) {
		let start = s.base() + state::TRACE;
		let n = ((s.trace_ptr - start) / 8) as usize;
		if n > 0 {
			let t = std::time::Instant::now();
			// SAFETY: translated code wrote n entries from TRACE.
			let trace = unsafe { std::slice::from_raw_parts(start as *const u64, n) };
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
		s.trace_ptr = start;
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
		let rsp = s.gpr[reg::RSP];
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
		let sp = s.gpr[reg::RSP];
		match self.benchmark {
			Some(Benchmark::Armed { tid, entry }) if s.tid == tid && target == entry => {
				assert!(
					self.mem
						.find(sp)
						.is_some_and(|(_, m)| m.prot & libc::PROT_READ != 0 && m.end - sp >= 8),
					"benchmark return address outside readable guest memory"
				);
				// SAFETY: the call's return slot is entirely in a readable guest mapping.
				let ret = unsafe { (sp as *const u64).read_unaligned() };
				unlink_indirect(s, ret);
				self.benchmark = Some(Benchmark::Counting { tid, ret, rsp: sp + 8 });
				self.drain(s);
				self.zero();
				self.start();
				self.sim.benchmark(sp, self.syms.place(&self.mem, entry).function);
			}
			Some(Benchmark::Counting { tid, ret, rsp }) if s.tid == tid && target == ret => {
				if sp != rsp {
					return true;
				}
				self.drain(s);
				let empty = self.sim.returned(sp, &self.jit.infos);
				self.stop();
				self.benchmark = Some(Benchmark::Returned { empty });
			}
			_ => {}
		}
		false
	}

	fn dump(&mut self, s: &mut State, name: &str) {
		let scope = match self.benchmark.take() {
			None => Scope::Callgrind,
			Some(Benchmark::Returned { empty }) => Scope::Function { empty },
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
			fn cost(by_pc: &mut HashMap<u64, (u32, Costs)>, pc: u64, function: u32) -> &mut [u64; 13] {
				&mut by_pc.entry(pc).or_insert((function, Costs::default())).1.0
			}
			for k in 0..info.pcs.len() {
				cost(&mut by_pc, info.pcs[k], function)[IR] += runs;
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
					Kind::Rep { .. } => c[IR] -= runs,
					Kind::Gather { .. } | Kind::Stack => {}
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

	/// Drops what the dispatcher knew of a descriptor the guest closed or replaced.
	fn forget(&mut self, fd: i32) {
		reactor::forget(self, fd);
		self.file_fds.remove(&fd);
		self.written_fds.remove(&fd);
		self.socket_fds.remove(&fd);
		self.virtual_fds.remove(&fd);
		self.launch.pipes.remove(&fd);
		self.launch.stdio.remove(&fd);
	}

	/// Tracks `new` as the copy of `old` the host just made, sharing its open file.
	fn duplicated(&mut self, old: i32, new: i32, flags: i32) {
		self.forget(new);
		reactor::Reactor::duplicate(self, old, new, flags);
		if let Some(&pipe) = self.launch.pipes.get(&old) {
			self.launch.pipes.insert(new, pipe);
		}
		if self.launch.stdio.contains(&old) {
			self.launch.stdio.insert(new);
		}
		for set in [&mut self.file_fds, &mut self.written_fds, &mut self.socket_fds] {
			if set.contains(&old) {
				set.insert(new);
			}
		}
	}

	/// In a forked child: counts and reports only what the child runs from here, uninstrumented
	/// until it asks.
	pub fn forked(&mut self) {
		// The sole survivor is the child process leader, even for a fork from a worker.
		let me = self.threads.get_mut(&self.launch.pid).expect("forking thread");
		me.host = self.launch.pid as i32;
		self.jit.unshare(me.state as u64);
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
		// SAFETY: getpid has no preconditions.
		let path = dir.join(format!("{}-{}.json", unsafe { libc::getpid() }, self.launch.image));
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

	/// Ends the calling guest thread, and the process with the last.
	fn exit_thread(&mut self, s: &mut State, code: i32) -> Step {
		self.park(s, None);
		let thread = self.threads.remove(&s.tid).expect("a registered guest thread");
		if self.threads.is_empty() {
			self.finish(s, code);
		}
		signal::retire(self, s);
		// Like Linux, skip a clear_child_tid that is no longer writable at exit.
		if thread.clear_tid != 0 && self.prepare_output(thread.clear_tid, 4).is_ok() {
			// SAFETY: the guest's four-byte thread id, which a joining thread waits on.
			unsafe {
				(thread.clear_tid as *mut u32).write_unaligned(0);
				libc::syscall(libc::SYS_futex, thread.clear_tid, libc::FUTEX_WAKE, 1);
			}
		}
		reactor::check_deadlock(self, s.tid);
		Step::Stop
	}
}

/// Called by `swolesim_enter` with the guest's state saved and the lock held; leaves the code to
/// resume in `state().next`, or returns true once the guest thread ended and the lock is let go.
pub extern "C" fn dispatch() -> bool {
	let at = state::state();
	// SAFETY: the assembly saved the guest into this thread's context before calling us, and the
	// worker installed its dispatcher before entering guest code; the lock keeps both this
	// thread's, until a step lets the lock go, after which both are borrowed again.
	let mut step = {
		let s = unsafe { &mut *at };
		exit(unsafe { &mut *s.dbt }, s)
	};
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
			timed: poll.can_finish(),
		}),
		Blocked::Io(wait) => Some(reactor::Sleep::Io { timed: wait.timed() }),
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
						});
					}
					Some(true) => {
						s.gpr[reg::RCX] = next;
						s.gpr[reg::R11] = s.rflags;
						return d.go(s, next - 2);
					}
					Some(false) => {}
				}
			}
			if ret == -(libc::ETIMEDOUT as i64)
				&& let Some((_, guest)) = deadline
			{
				d.clock = d.clock.max(guest);
			}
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
	s.gpr[reg::RAX] = ret as u64;
	s.gpr[reg::RCX] = next;
	s.gpr[reg::R11] = s.rflags;
}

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
			d.heap.returned(target, &s.gpr);
			if d.observe.returns_at(target, s.gpr[reg::RSP]) {
				d.drain(s);
				d.observe.returned(&s.gpr, &d.mem);
			}
			let watched = d.benchmark_transfer(s, target);
			if !watched && d.threads[&s.tid].saved.is_empty() && !d.heap.watching(target) && !d.observe.watching(target)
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
				let code = d.code_for(s, target);
				// A full cache may have reused this very stub for the new block.
				if generation == d.jit.generation {
					d.jit.link(stub, code);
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
					s.next = d.code_for(s, rip);
					return Step::Resume;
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

fn special(d: &mut Dbt, s: &mut State, kind: Special, next: u64) -> Step {
	let g = &mut s.gpr;
	match kind {
		Special::Syscall => {
			d.stats.syscalls += 1;
			let outcome = syscall(d, s, next);
			d.drop_translations();
			return match outcome {
				Outcome::Return(ret) => returned(d, s, ret, next),
				Outcome::Jump(rip) => d.go(s, rip),
				Outcome::Block(Blocked::Yield { key }) if !thread::contended() => d.go(s, key),
				Outcome::Block(blocked) => Step::Unlocked(blocked),
				Outcome::Exit(code) => d.exit_thread(s, code),
			};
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
		Special::Heap(f) => {
			let rsp = g[reg::RSP];
			if d.mem.access(rsp, 8, libc::PROT_READ).is_err() {
				signal::die(d, s, libc::SIGSEGV, next & !jit::BODY, Some(rsp));
			}
			let stack = d.heap.counting(f).then(|| {
				d.drain(s);
				let hook = next & !jit::BODY;
				let entry = match d.hooked.get(&hook) {
					Some(&entry) => entry,
					None => {
						let entry = d.syms.place(&d.mem, hook).function;
						d.hooked.insert(hook, entry);
						entry
					}
				};
				// One caller more for realloc, as Callgrind names its callers.
				let callers = crate::sites::CALLERS
					+ usize::from(matches!(f, super::heap::Fn::Realloc | super::heap::Fn::ReallocArray));
				std::iter::once(entry)
					.chain(d.sim.stack().into_iter().take(callers))
					.collect()
			});
			if let Some(ret) = d.heap.enter(f, &s.gpr, stack) {
				unlink_indirect(s, ret);
			}
		}
		Special::Environment(call) => {
			d.drain(s);
			let rsp = s.gpr[reg::RSP];
			if matches!(call, observe::EnvCall::Getenv) {
				if d.mem.access(rsp, 8, libc::PROT_READ).is_err() {
					signal::die(d, s, libc::SIGSEGV, next & !jit::BODY, Some(rsp));
				}
				// A null name has no lookup. Return NULL without running libc's dereference.
				if s.gpr[reg::RDI] == 0 {
					// SAFETY: the return address is readable, checked above.
					let ret = unsafe { (rsp as *const u64).read_unaligned() };
					let Some(next_rsp) = rsp.checked_add(8) else {
						signal::die(d, s, libc::SIGSEGV, next & !jit::BODY, Some(rsp));
					};
					s.gpr[reg::RAX] = 0;
					s.gpr[reg::RSP] = next_rsp;
					return d.go(s, ret);
				}
			}
			match d.observe.enter(call, &s.gpr, d.mode == 1, &d.mem) {
				Ok(Some(ret)) => unlink_indirect(s, ret),
				Ok(None) => {}
				Err(observe::ObserveError::Fault) => {
					signal::die(d, s, libc::SIGSEGV, next & !jit::BODY, Some(s.gpr[reg::RDI]))
				}
				Err(observe::ObserveError::Refusal(message)) => d.refuse_at(next & !jit::BODY, &message, super::SETUP),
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

// Force an indirect call or return through the dispatcher even after a warm-up cached it.
fn unlink_indirect(s: &State, target: u64) {
	let idx = (target & 0xffff) as usize;
	// A peer can start or stop instrumentation while this call is parked.
	for mode in 0..2 {
		// SAFETY: this slot is in the thread's indirect branch table.
		unsafe {
			let tag = ((s.base() + state::ibl_tags(mode)) as *mut u64).add(idx);
			if *tag == target.wrapping_neg() {
				*tag = 0;
			}
		}
	}
}

const CT: u64 = ((b'C' as u64) << 24) | ((b'T' as u64) << 16);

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
	let args = s.gpr[reg::RAX];
	if d.mem.access(args, 48, libc::PROT_READ).is_err() {
		signal::die(d, s, libc::SIGSEGV, next, Some(args));
	}
	// SAFETY: the guest passes six words in its mapped memory.
	let args = unsafe { (args as *const [u64; 6]).read_unaligned() };
	match args[0] {
		0x1001 => s.gpr[reg::RDX] = 1,
		0x5357_0001 => d.heap.setup(),
		0x5357_0002 => d.heap.sampler(args[1] as i64),
		0x5357_0003 => s.gpr[reg::RDX] = 1,
		0x5357_0004 => d.allocator_reaches = Some(d.heap.contains(args[1])),
		0x5357_0005 => {
			assert!(
				d.mode == 0 && d.benchmark.is_none(),
				"overlapping SWOLE_BENCH_FN request"
			);
			d.benchmark = Some(Benchmark::Armed {
				tid: s.tid,
				entry: args[1],
			});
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
		_ => {}
	}
}

fn errno() -> i64 {
	-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64)
}

fn raw(nr: u64, a: [u64; 6]) -> i64 {
	// SAFETY: a syscall the guest made, with its own arguments, in its own address space.
	let r = unsafe { libc::syscall(nr as i64, a[0], a[1], a[2], a[3], a[4], a[5]) };
	if r == -1 { errno() } else { r }
}

/// `a` with its path argument `at` pointing to `real`, the staged executable a guest's path to its
/// own image reaches, when it names it.
fn reaching(mut a: [u64; 6], at: usize, real: Option<&CString>) -> [u64; 6] {
	if let Some(real) = real {
		a[at] = real.as_ptr() as u64;
	}
	a
}

pub fn path_bytes(mem: &Mem, p: u64) -> Result<&[u8], i64> {
	Ok(mem.string(p, libc::PATH_MAX as u64, libc::ENAMETOOLONG)?.to_bytes())
}

fn capget(d: &mut Dbt, a: [u64; 6], vpid: u64) -> i64 {
	const V1: u32 = 0x1998_0330;
	const V2: u32 = 0x2007_1026;
	const V3: u32 = 0x2008_0522;
	let hdr = a[0];
	if let Err(e) = d.mem.access(hdr, 8, libc::PROT_READ) {
		return e;
	}
	// SAFETY: the header range was checked above.
	let version = unsafe { (hdr as *const u32).read_unaligned() };
	let pid = unsafe { (hdr as *const i32).add(1).read_unaligned() };
	if !matches!(version, V1 | V2 | V3) {
		if let Err(e) = d.mem.access(hdr, 4, libc::PROT_WRITE) {
			return e;
		}
		d.output(hdr, 4);
		unsafe { (hdr as *mut u32).write_unaligned(V3) };
		return if a[1] == 0 { 0 } else { -(libc::EINVAL as i64) };
	}
	if a[1] == 0 {
		return 0;
	}
	if pid < 0 {
		return -(libc::EINVAL as i64);
	}
	if pid != 0 && pid as u64 != vpid && !d.threads.contains_key(&(pid as u64)) {
		return -(libc::ESRCH as i64);
	}
	let words = if version == V1 { 1 } else { 2 };
	let len = words * 12;
	if let Err(e) = d.mem.access(a[1], len, libc::PROT_WRITE) {
		return e;
	}
	d.output(a[1], len);
	// SAFETY: the data range was checked above and all fields are zero.
	unsafe { std::ptr::write_bytes(a[1] as *mut u8, 0, len as usize) };
	0
}

fn syscall(d: &mut Dbt, s: &mut State, next: u64) -> Outcome {
	if d.mode != 0 {
		d.drain(s);
	}
	d.syscall = Some((s.gpr[reg::RAX], next.saturating_sub(2)));
	try_syscall(d, s, next).unwrap_or_else(Outcome::Return)
}

fn try_syscall(d: &mut Dbt, s: &mut State, next: u64) -> Result<Outcome, i64> {
	let g = &s.gpr;
	let nr = g[reg::RAX];
	let a = [g[reg::RDI], g[reg::RSI], g[reg::RDX], g[10], g[8], g[9]];
	let vpid = d.vpid();
	d.observe.syscall(next);
	Ok(Outcome::Return(match nr as i64 {
		// A child reports a failed exec to the process that forked it over one of these, so it is the
		// host's, as a pipe is.
		libc::SYS_socketpair if a[1] as i32 & !libc::SOCK_CLOEXEC == libc::SOCK_SEQPACKET => {
			require!(d, a[0] as i32 == libc::AF_UNIX && a[2] == 0, "unsupported socketpair");
			host_pair(d, nr, a, a[3], Pipe::Packets)
		}
		libc::SYS_epoll_create1 | libc::SYS_eventfd2 | libc::SYS_socketpair | libc::SYS_inotify_init1 => {
			reactor::create(d, nr as i64, a)
		}
		libc::SYS_inotify_init => reactor::create(d, libc::SYS_inotify_init1, [0; 6]),
		libc::SYS_inotify_add_watch => {
			let mask = a[2] as u32;
			let name = path_bytes(&d.mem, a[1])?;
			let real = d.launched(name);
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, libc::AT_FDCWD, name);
			setup_only!(d, "its measured call called inotify_add_watch on {}", path.display());
			require!(
				d,
				mask & libc::IN_MASK_CREATE == 0,
				"unsupported inotify_add_watch IN_MASK_CREATE"
			);
			// Whether the path is there, and which file it names, decide the result: the error, or
			// the watch descriptor a file already watched shares.
			let found = if mask & libc::IN_ALL_EVENTS == 0 {
				Err(-(libc::EINVAL as i64))
			} else if name.is_empty() {
				Err(-(libc::ENOENT as i64))
			} else {
				let meta = if mask & libc::IN_DONT_FOLLOW != 0 {
					std::fs::symlink_metadata(&path)
				} else {
					std::fs::metadata(&path)
				};
				match meta {
					Ok(meta) if mask & libc::IN_ONLYDIR != 0 && !meta.is_dir() => Err(-(libc::ENOTDIR as i64)),
					Ok(meta) => Ok((meta.dev(), meta.ino())),
					Err(err) => Err(-i64::from(err.raw_os_error().expect("an OS error"))),
				}
			};
			let ret = reactor::add_watch(d, a[0] as i32, found);
			// Report the mask bits that decide how the path is found.
			let finding = mask & (libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW);
			d.observe
				.file("inotify_add_watch", ret, finding as i32, &path, Detail::None);
			ret
		}
		libc::SYS_inotify_rm_watch => reactor::rm_watch(d, a[0] as i32, a[1] as i32),
		libc::SYS_socket if matches!(a[0] as i32, libc::AF_INET | libc::AF_INET6) => reactor::create(d, nr as i64, a),
		// A registered ring passes a slot index, not a descriptor, so these route on the call alone.
		libc::SYS_io_uring_setup | libc::SYS_io_uring_enter | libc::SYS_io_uring_register => {
			return Ok(reactor::uring(d, s, nr as i64, a, next));
		}
		libc::SYS_epoll_ctl
		| libc::SYS_bind
		| libc::SYS_listen
		| libc::SYS_connect
		| libc::SYS_accept
		| libc::SYS_accept4
		| libc::SYS_getsockname
		| libc::SYS_getpeername
		| libc::SYS_setsockopt
		| libc::SYS_getsockopt
		| libc::SYS_shutdown
		| libc::SYS_sendmmsg
		| libc::SYS_recvmmsg
		| libc::SYS_epoll_wait
		| libc::SYS_epoll_pwait
		| libc::SYS_epoll_pwait2
		| libc::SYS_fcntl
		| libc::SYS_read
		| libc::SYS_write
		| libc::SYS_readv
		| libc::SYS_writev
		| libc::SYS_recvfrom
		| libc::SYS_sendto
		| libc::SYS_recvmsg
		| libc::SYS_sendmsg
			if d.reactor.owns(a[0] as i32) =>
		{
			return Ok(reactor::syscall(d, s, nr as i64, a, next));
		}
		libc::SYS_ioctl if a[1] == libc::FIONBIO && d.reactor.owns(a[0] as i32) => {
			return Ok(reactor::syscall(d, s, nr as i64, a, next));
		}
		libc::SYS_ioctl if a[1] == libc::FIOCLEX => {
			let set = [a[0], libc::F_SETFD as u64, libc::FD_CLOEXEC as u64, 0, 0, 0];
			if d.reactor.owns(a[0] as i32) {
				return Ok(reactor::syscall(d, s, libc::SYS_fcntl, set, next));
			}
			setup_only!(d, "its measured call set descriptor {} close-on-exec", a[0]);
			raw(libc::SYS_fcntl as u64, set)
		}
		libc::SYS_mmap => mmap(d, a),
		libc::SYS_munmap | libc::SYS_mprotect => {
			let unmap = nr as i64 == libc::SYS_munmap;
			if !a[0].is_multiple_of(mem::PAGE) || unmap && a[1] == 0 {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] == 0 {
				return Ok(Outcome::Return(0));
			}
			let Some(end) = mem::try_up(a[1]).and_then(|len| a[0].checked_add(len)) else {
				return Err(-i64::from(if unmap { libc::EINVAL } else { libc::ENOMEM }));
			};
			if unmap {
				unmap_guest(&mut d.mem, a[0], end)?;
				return Ok(Outcome::Return(0));
			}
			if !d.mem.covers(a[0], end) {
				return Err(-(libc::ENOMEM as i64));
			}
			// The guest's code runs from translations alone, so its pages never execute.
			let r = raw(nr, [a[0], a[1], a[2] & !(libc::PROT_EXEC as u64), 0, 0, 0]);
			if r == 0 {
				d.mem.protect(a[0], end, a[2] as i32);
			}
			r
		}
		libc::SYS_mremap => mremap(d, a),
		libc::SYS_brk => brk(d, a[0]),
		libc::SYS_arch_prctl => match a[0] {
			0x1002 => {
				s.fs = a[1];
				0
			}
			0x1003 => {
				d.prepare_output(a[1], 8)?;
				// SAFETY: the guest's out pointer.
				unsafe { (a[1] as *mut u64).write_unaligned(s.fs) };
				0
			}
			_ => -(libc::EINVAL as i64),
		},
		libc::SYS_rt_sigaction => {
			if a[3] != 8 {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] != 0 {
				d.mem.access(a[1], 32, libc::PROT_READ)?;
			}
			if a[2] != 0 {
				d.mem.access(a[2], 32, libc::PROT_WRITE)?;
			}
			// SAFETY: the guest's kernel sigaction, checked above.
			let new = (a[1] != 0).then(|| unsafe { (a[1] as *const [u64; 4]).read_unaligned() });
			match signal::action(d, a[0], new) {
				Ok(old) => {
					if a[2] != 0 {
						d.output(a[2], 32);
						// SAFETY: the guest's out sigaction, checked above.
						unsafe { (a[2] as *mut [u64; 4]).write_unaligned(old) };
					}
					0
				}
				Err(err) => err,
			}
		}
		libc::SYS_sigaltstack => signal::altstack(d, s, a[0], a[1]),
		libc::SYS_rt_sigreturn => return Ok(Outcome::Jump(signal::sigreturn(d, s))),
		libc::SYS_rseq => -(libc::ENOSYS as i64),
		libc::SYS_getpid => vpid as i64,
		libc::SYS_sysinfo => {
			let out = a[0];
			let len = std::mem::size_of::<libc::sysinfo>() as u64;
			d.prepare_output(out, len)?;
			let mut info: libc::sysinfo = unsafe { std::mem::zeroed() };
			info.uptime = (d.clock / 1_000_000_000) as libc::c_long;
			info.totalram = GUEST_MEMORY_BYTES;
			info.freeram = info.totalram;
			info.procs = 1;
			info.mem_unit = 1;
			// SAFETY: the guest output range was checked above.
			unsafe { (out as *mut libc::sysinfo).write_unaligned(info) };
			0
		}
		libc::SYS_capget => capget(d, a, vpid),
		libc::SYS_getppid => d.launch.parent as i64,
		libc::SYS_gettid => s.tid as i64,
		libc::SYS_set_tid_address => {
			d.threads.get_mut(&s.tid).expect("a registered guest thread").clear_tid = a[0];
			s.tid as i64
		}
		libc::SYS_kill if a[0] == vpid => signal::send(d, s, None, a[1]),
		// A process the guest forked knows its parent's host id; any other is a child's own.
		libc::SYS_kill if a[0] == d.launch.parent => {
			let parent = d
				.launch
				.parent_host
				.unwrap_or_else(|| d.unsupported(format_args!("unsupported signal to the guest's launcher")));
			raw(nr, [parent as u64, a[1], 0, 0, 0, 0])
		}
		libc::SYS_kill if (a[0] as i32) > 0 => raw(nr, a),
		libc::SYS_tgkill if a[0] == vpid => signal::send(d, s, Some(a[1]), a[2]),
		libc::SYS_tkill => signal::send(d, s, Some(a[0]), a[1]),
		libc::SYS_tgkill
		| libc::SYS_kill
		| libc::SYS_rt_sigqueueinfo
		| libc::SYS_rt_tgsigqueueinfo
		| libc::SYS_rt_sigsuspend
		| libc::SYS_rt_sigtimedwait
		| libc::SYS_pause => d.unsupported(format_args!("unsupported signal operation")),
		libc::SYS_getrandom => {
			d.prepare_output(a[0], a[1])?;
			for i in 0..a[1] {
				let v = d.next_random() as u8;
				// SAFETY: the guest's buffer of a[1] bytes.
				unsafe { *((a[0] + i) as *mut u8) = v };
			}
			a[1] as i64
		}
		libc::SYS_clock_gettime => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			d.prepare_output(a[1], 16)?;
			d.clock = clock;
			// SAFETY: the guest's timespec.
			unsafe { (a[1] as *mut [u64; 2]).write_unaligned([d.clock / 1_000_000_000, d.clock % 1_000_000_000]) };
			0
		}
		libc::SYS_clock_getres => {
			// Every clock the guest names is the one guest clock, which moves 1 µs a read.
			require!(d, a[0] <= libc::CLOCK_TAI as u64, "unsupported clock {}", a[0] as i32);
			if a[1] != 0 {
				d.prepare_output(a[1], 16)?;
				// SAFETY: the guest's timespec, checked above.
				unsafe { (a[1] as *mut [u64; 2]).write_unaligned([0, 1000]) };
			}
			0
		}
		libc::SYS_gettimeofday => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			if a[0] != 0 {
				d.prepare_output(a[0], 16)?;
			}
			if a[1] != 0 {
				d.prepare_output(a[1], 8)?;
				// SAFETY: the guest's writable timezone, pinned to UTC.
				unsafe { (a[1] as *mut u64).write_unaligned(0) };
			}
			d.clock = clock;
			if a[0] != 0 {
				// SAFETY: the guest's timeval.
				unsafe {
					(a[0] as *mut [u64; 2]).write_unaligned([d.clock / 1_000_000_000, d.clock % 1_000_000_000 / 1000])
				};
			}
			0
		}
		libc::SYS_time => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			if a[0] != 0 {
				d.prepare_output(a[0], 8)?;
			}
			d.clock = clock;
			let t = d.clock / 1_000_000_000;
			if a[0] != 0 {
				// SAFETY: the guest's time_t.
				unsafe { (a[0] as *mut u64).write_unaligned(t) };
			}
			t as i64
		}
		libc::SYS_clock_nanosleep | libc::SYS_nanosleep => {
			// The guest clock moves without waiting, but the other guest threads take their turn.
			let (ts, absolute) = if nr as i64 == libc::SYS_nanosleep {
				(a[0], false)
			} else {
				if !matches!(a[1], 0 | 1) {
					return Err(-(libc::EINVAL as i64));
				}
				(a[2], a[1] == libc::TIMER_ABSTIME as u64)
			};
			d.mem.access(ts, 16, libc::PROT_READ)?;
			// SAFETY: the guest's readable timespec.
			let [sec, ns] = unsafe { (ts as *const [u64; 2]).read_unaligned() };
			let Some(nanos) = sec.checked_mul(1_000_000_000).and_then(|sec| sec.checked_add(ns)) else {
				return Err(-(libc::EINVAL as i64));
			};
			if ns >= 1_000_000_000 {
				return Err(-(libc::EINVAL as i64));
			}
			d.clock = if absolute {
				d.clock.max(nanos)
			} else {
				d.clock.checked_add(nanos).ok_or(-(libc::EINVAL as i64))?
			};
			return Ok(yielded(s, next));
		}
		libc::SYS_sched_yield => return Ok(yielded(s, next)),
		// A guest thread runs under Linux's default policy, whose only priority is zero, whatever the
		// runner's. V8's mutexes ask when threads contend for one.
		libc::SYS_sched_getscheduler | libc::SYS_sched_getparam => {
			let pid = a[0] as i32;
			if pid < 0 || nr as i64 == libc::SYS_sched_getparam && a[1] == 0 {
				return Err(-(libc::EINVAL as i64));
			}
			if pid != 0 && pid as u64 != vpid && !d.threads.contains_key(&(pid as u64)) {
				return Err(-(libc::ESRCH as i64));
			}
			if nr as i64 == libc::SYS_sched_getparam {
				d.prepare_output(a[1], 4)?;
				// SAFETY: a sched_param holds one int, checked above.
				unsafe { (a[1] as *mut i32).write_unaligned(0) };
			}
			i64::from(libc::SCHED_OTHER)
		}
		libc::SYS_sched_getaffinity => {
			if a[0] != 0 && a[0] != vpid && !d.threads.contains_key(&a[0]) {
				return Err(-(libc::ESRCH as i64));
			}
			if a[1] < 8 || !a[1].is_multiple_of(8) {
				return Err(-(libc::EINVAL as i64));
			}
			d.prepare_output(a[2], a[1])?;
			// SAFETY: the guest's mask of a[1] bytes.
			unsafe {
				std::ptr::write_bytes(a[2] as *mut u8, 0, a[1] as usize);
				*(a[2] as *mut u8) = 1;
			}
			8
		}
		libc::SYS_poll | libc::SYS_ppoll => return Ok(reactor::poll_fds(d, s, nr as i64, a, next)),
		libc::SYS_readlink | libc::SYS_readlinkat => {
			let (dir, ptr, buf, len, call) = if nr as i64 == libc::SYS_readlink {
				(libc::AT_FDCWD, a[0], a[1], a[2], "readlink")
			} else {
				(a[0] as i32, a[1], a[2], a[3], "readlinkat")
			};
			if len as i32 <= 0 {
				return Err(-(libc::EINVAL as i64));
			}
			let len = u64::from(len as u32);
			let name = path_bytes(&d.mem, ptr)?;
			let real = d.launched(name);
			let a = reaching(a, usize::from(nr as i64 == libc::SYS_readlinkat), real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			if name == b"/proc/self/exe" {
				setup_only!(d, "its measured call called {call} on /proc/self/exe");
				let n = d.exe.len().min(len as usize);
				d.prepare_output(buf, n as u64)?;
				let exe = d.exe.as_bytes();
				d.observe
					.metadata(std::path::Path::new("/proc/self/exe"), blake3::hash(&exe[..n]));
				// SAFETY: the guest's buffer of len bytes.
				unsafe { std::ptr::copy_nonoverlapping(exe.as_ptr(), buf as *mut u8, n) };
				n as i64
			} else {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				d.output(buf, len);
				let ret = raw(nr, a);
				// SAFETY: a successful readlink wrote exactly ret bytes to the guest's buffer.
				let target = if ret > 0 {
					unsafe { std::slice::from_raw_parts(buf as *const u8, ret as usize) }
				} else {
					b""
				};
				if ret > 0 && (path.starts_with("/proc") || ret as u64 == len) {
					// Keyed by where the link leads, so a target the checkout owns drops as its other
					// reads do, and one naming no path, such as a pipe's inode, is `?`.
					let target = std::path::Path::new(std::ffi::OsStr::from_bytes(target));
					let target = if target.is_absolute() {
						target
					} else {
						std::path::Path::new("?")
					};
					d.observe.metadata(target, blake3::hash(target.as_os_str().as_bytes()));
				}
				d.observe.file(
					call,
					ret,
					0,
					&path,
					Detail::Target(String::from_utf8_lossy(target).into_owned()),
				);
				ret
			}
		}
		libc::SYS_open | libc::SYS_openat => {
			let (dir, ptr, flags, call) = if nr as i64 == libc::SYS_open {
				(libc::AT_FDCWD, a[0], a[1] as i32, "open")
			} else {
				(a[0] as i32, a[1], a[2] as i32, "openat")
			};
			let name = path_bytes(&d.mem, ptr)?;
			// The guest has no controlling terminal, whatever the runner's.
			if name == b"/dev/tty" {
				return Err(-(libc::ENXIO as i64));
			}
			let tmpfile = flags & libc::O_TMPFILE == libc::O_TMPFILE;
			let writes = flags & (libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC) != 0 || tmpfile;
			if writes {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				// Writes to the null device go nowhere; any other kernel file's change the host.
				require!(
					d,
					path == std::path::Path::new("/dev/null") || !observe::pseudo(&path),
					"unsupported writable guest open of {}",
					path.display()
				);
				let ret = raw(nr, a);
				// An open setup can read names the file it found, and any other
				// only its path, since what setup writes is no input. Setup reads back its own unnamed file.
				let reads = flags & libc::O_ACCMODE != libc::O_WRONLY;
				if reads && !tmpfile {
					d.observe.open(call, ret, flags, &path);
				} else {
					d.observe.file(call, ret, flags, &path, Detail::None);
				}
				if ret >= 0 {
					if reads {
						d.file_fds.insert(ret as i32);
					}
					if flags & libc::O_ACCMODE != libc::O_RDONLY {
						d.written_fds.insert(ret as i32);
					}
				}
				return Ok(Outcome::Return(ret));
			}
			let real = d.launched(name);
			let a = reaching(a, usize::from(nr as i64 == libc::SYS_openat), real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let by_pid = name == format!("/proc/{}/maps", d.vpid()).as_bytes();
			if name == b"/proc/self/maps" || by_pid {
				setup_only!(d, "its measured call read /proc/self/maps");
				let maps = d.mem.proc_maps(by_pid);
				if by_pid {
					// These paths follow the host, and move the count of what reads them. The key names no
					// process, whose id can differ each run, and the rest of the text follows the guest.
					let paths = Vec::from_iter(d.mem.installed()).join("\0");
					d.observe
						.metadata(std::path::Path::new("/proc/self/maps"), blake3::hash(paths.as_bytes()));
				}
				virtual_file(&mut d.virtual_fds, "/proc/self/maps", maps.as_bytes(), false)
			} else if own_cmdline(name, d.vpid()) {
				// The image's own argv, which its stack already holds, so a measured call may read it.
				virtual_file(&mut d.virtual_fds, "/proc/self/cmdline", &d.cmdline, true)
			} else if let Some((path, contents)) = pinned_file(name) {
				virtual_file(&mut d.virtual_fds, path, contents, true)
			} else {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				let ret = raw(nr, a);
				d.observe.open(call, ret, flags, &path);
				if ret >= 0 {
					d.file_fds.insert(ret as i32);
				}
				ret
			}
		}
		libc::SYS_newfstatat | libc::SYS_statx | libc::SYS_stat | libc::SYS_lstat | libc::SYS_fstat => {
			let (dir, ptr, flags, output, call) = match nr as i64 {
				libc::SYS_newfstatat => (a[0] as i32, a[1], a[3] as i32, a[2], "fstatat"),
				libc::SYS_statx => (a[0] as i32, a[1], a[2] as i32, a[4], "statx"),
				libc::SYS_fstat => (a[0] as i32, 0, libc::AT_EMPTY_PATH, a[1], "fstat"),
				libc::SYS_stat => (libc::AT_FDCWD, a[0], 0, a[1], "stat"),
				_ => (libc::AT_FDCWD, a[0], 0, a[1], "lstat"),
			};
			require!(d, !d.reactor.owns(dir), "unsupported stat on guest reactor descriptor");
			let size = if call == "statx" {
				std::mem::size_of::<libc::statx>()
			} else {
				std::mem::size_of::<libc::stat>()
			};
			d.prepare_output(output, size as u64)?;
			let name = if ptr == 0 && flags & libc::AT_EMPTY_PATH != 0 {
				&b""[..]
			} else {
				path_bytes(&d.mem, ptr)?
			};
			if name.is_empty()
				&& flags & libc::AT_EMPTY_PATH != 0
				&& let Some(file) = d.virtual_fds.get(&dir)
			{
				if !file.pinned {
					setup_only!(d, "its measured call statted {}", file.path);
				};
				return Ok(Outcome::Return(virtual_stat(file, output, call == "statx")));
			}
			let real = d.launched(name);
			let at = usize::from(matches!(nr as i64, libc::SYS_newfstatat | libc::SYS_statx));
			let a = reaching(a, at, real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, dir, name);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			let detail = if call == "statx" {
				Detail::Mask(a[3] as i32)
			} else {
				Detail::None
			};
			d.observe.file(call, ret, flags, &path, detail);
			if ret == 0 {
				d.observe.stat_value(next, &path, call == "statx", output);
			}
			ret
		}
		libc::SYS_statfs | libc::SYS_fstatfs => {
			let (path, call, real) = if nr as i64 == libc::SYS_statfs {
				let name = path_bytes(&d.mem, a[0])?;
				let real = d.launched(name);
				let name = real.as_ref().map_or(name, |real| real.to_bytes());
				(d.observe.path(d, libc::AT_FDCWD, name), "statfs", real)
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.reactor.owns(fd) && !d.virtual_fds.contains_key(&fd),
					"unsupported fstatfs on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fstatfs", None)
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			d.prepare_output(a[1], std::mem::size_of::<libc::statfs>() as u64)?;
			let ret = raw(nr, reaching(a, 0, real.as_ref()));
			d.observe.file(call, ret, 0, &path, Detail::None);
			if ret == 0 {
				d.observe.statfs_value(next, &path, a[1]);
			}
			ret
		}
		libc::SYS_access | libc::SYS_faccessat | libc::SYS_faccessat2 => {
			let (dir, ptr, mode, flags, call) = if nr as i64 == libc::SYS_access {
				(libc::AT_FDCWD, a[0], a[1], 0, "access")
			} else {
				(
					a[0] as i32,
					a[1],
					a[2],
					if nr as i64 == libc::SYS_faccessat2 {
						a[3] as i32
					} else {
						0
					},
					"faccessat",
				)
			};
			let name = path_bytes(&d.mem, ptr)?;
			let real = d.launched(name);
			let a = reaching(a, usize::from(nr as i64 != libc::SYS_access), real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, dir, name);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe.file(call, ret, flags, &path, Detail::Mode(mode));
			ret
		}
		libc::SYS_getdents64 => {
			let fd = a[0] as i32;
			let path = observe::fd_path(fd);
			setup_only!(d, "its measured call called getdents64 on {}", path.display());
			require!(
				d,
				d.file_fds.contains(&fd),
				"getdents64 on an unobserved guest descriptor {fd}"
			);
			d.output(a[1], a[2]);
			let ret = raw(nr, a);
			d.observe.file("getdents64", ret, 0, &path, Detail::None);
			if ret > 0 {
				// SAFETY: getdents64 succeeded and returned this much of the guest buffer.
				let entries = unsafe { std::slice::from_raw_parts(a[1] as *const u8, ret as usize) };
				d.observe.metadata(&path, blake3::hash(entries));
			}
			ret
		}
		libc::SYS_prlimit64 => {
			require!(d, a[0] == 0 || a[0] == vpid, "prlimit64 of another process");
			// Pinned: the stack the loader mapped, and fixed descriptor and process limits.
			let resource = a[1] as u32;
			let limit = match resource {
				libc::RLIMIT_STACK => [state::STACK_SIZE; 2],
				libc::RLIMIT_NOFILE => [d.launch.nofile_soft, 4096],
				libc::RLIMIT_NPROC => [4096; 2],
				libc::RLIMIT_AS | libc::RLIMIT_DATA => [libc::RLIM_INFINITY; 2],
				resource => d.unsupported(format_args!("unsupported prlimit64 resource {resource}")),
			};
			if a[3] != 0 {
				d.mem.access(a[3], 16, libc::PROT_WRITE)?;
			}
			if a[2] != 0 {
				d.mem.access(a[2], 16, libc::PROT_READ)?;
				// SAFETY: the new limit is a fully covered guest rlimit64.
				let new_limit = unsafe { (a[2] as *const [u64; 2]).read_unaligned() };
				if new_limit[0] > new_limit[1] {
					return Err(-(libc::EINVAL as i64));
				}
				match resource {
					libc::RLIMIT_NOFILE => {
						if new_limit[1] > 4096 {
							return Err(-(libc::EPERM as i64));
						}
						require!(d, new_limit[1] == 4096, "lowering RLIMIT_NOFILE hard limit");
						require!(
							d,
							new_limit[0] >= d.launch.nofile_soft,
							"lowering RLIMIT_NOFILE soft limit"
						);
						d.launch.nofile_soft = new_limit[0];
					}
					_ => require!(d, new_limit == limit, "modifying pinned resource limit"),
				}
			}
			if a[3] != 0 {
				d.output(a[3], 16);
				// SAFETY: prlimit64 is querying a limit into the guest's rlimit64, checked above.
				unsafe { (a[3] as *mut [u64; 2]).write_unaligned(limit) };
			}
			0
		}
		libc::SYS_uname => {
			setup_only!(d, "its measured call called uname");
			d.prepare_output(a[0], std::mem::size_of::<libc::utsname>() as u64)?;
			let ret = raw(nr, a);
			let bytes = if ret == 0 {
				// SAFETY: uname succeeded and wrote a fully initialized utsname.
				unsafe { std::slice::from_raw_parts(a[0] as *const u8, std::mem::size_of::<libc::utsname>()) }
			} else {
				b""
			};
			let hash = crate::inputs::traced_hash(bytes);
			d.observe
				.file("uname", ret, 0, std::path::Path::new(&hash), Detail::None);
			ret
		}
		libc::SYS_chdir | libc::SYS_fchdir => {
			let (path, call) = if nr as i64 == libc::SYS_chdir {
				let name = path_bytes(&d.mem, a[0])?;
				(d.observe.path(d, libc::AT_FDCWD, name), "chdir")
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.reactor.owns(fd) && !d.virtual_fds.contains_key(&fd),
					"unsupported fchdir on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fchdir")
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			// An open of the shown directory reaches the real staging directory. Check
			// where the kernel landed, including through symlinks and /proc/self/fd.
			if ret == 0
				&& let Some(pin) = &d.launch.pin
			{
				let cwd = std::env::current_dir().expect("cannot resolve the guest working directory");
				for image in [&pin.shown, &pin.real] {
					require!(
						d,
						!cwd.starts_with(Path::new(image).parent().expect("a file's directory")),
						"unsupported {call} under SwoleSim's pinned directory"
					);
				}
			}
			d.observe.file(call, ret, 0, &path, Detail::None);
			ret
		}
		libc::SYS_getcwd => {
			setup_only!(d, "its measured call called getcwd");
			d.output(a[0], a[1]);
			let ret = raw(nr, a);
			let path = if ret > 0 {
				// SAFETY: getcwd succeeded and terminated the path.
				unsafe { std::ffi::CStr::from_ptr(a[0] as *const _) }.to_bytes()
			} else {
				b"?"
			};
			d.observe.file(
				"getcwd",
				ret,
				0,
				std::path::Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path)),
				Detail::None,
			);
			ret
		}
		libc::SYS_getrusage => {
			require!(d, a[0] as i32 == libc::RUSAGE_SELF, "unsupported getrusage target");
			let len = std::mem::size_of::<libc::rusage>() as u64;
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			d.prepare_output(a[1], len)?;
			d.clock = clock;
			// SAFETY: every field is an integer, for which zero is valid.
			let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
			// What the guest's process CPU clock reads, all of it the guest's own.
			usage.ru_utime = libc::timeval {
				tv_sec: (d.clock / 1_000_000_000) as i64,
				tv_usec: (d.clock % 1_000_000_000 / 1000) as i64,
			};
			// SAFETY: the guest output range was checked above.
			unsafe { (a[1] as *mut libc::rusage).write_unaligned(usage) };
			0
		}
		libc::SYS_close => {
			let ret = raw(nr, a);
			d.forget(a[0] as i32);
			ret
		}
		// GLib closes, or marks close-on-exec, every descriptor but the ones it passes before a
		// spawn's exec. SwoleSim holds none of its own past setup, so the guest's are all it hits.
		libc::SYS_close_range => {
			let (first, last, flags) = (a[0] as u32, a[1] as u32, a[2] as u32);
			require!(
				d,
				flags & !libc::CLOSE_RANGE_CLOEXEC == 0,
				"unsupported close_range flags {flags:#x}"
			);
			let ret = raw(nr, a);
			let within = |fd: i32| u32::try_from(fd).is_ok_and(|fd| (first..=last).contains(&fd));
			if ret == 0 && flags == 0 {
				let closed: BTreeSet<i32> = d
					.reactor
					.fds()
					.chain(d.file_fds.iter().copied())
					.chain(d.written_fds.iter().copied())
					.chain(d.socket_fds.iter().copied())
					.chain(d.virtual_fds.keys().copied())
					.chain(d.launch.pipes.keys().copied())
					.chain(d.launch.stdio.iter().copied())
					.filter(|&fd| within(fd))
					.collect();
				for fd in closed {
					d.forget(fd);
				}
			} else if ret == 0 {
				d.reactor.close_on_exec(within);
			}
			ret
		}
		libc::SYS_pipe | libc::SYS_pipe2 => {
			// Pipes between guest processes carry only what they wrote, which is pinned already.
			// A blocking read waits for the writer, so a read to its end gets the same bytes
			// whatever the host's timing, though how each read splits them can differ.
			let flags = if nr as i64 == libc::SYS_pipe2 { a[1] as i32 } else { 0 };
			require!(
				d,
				flags & !(libc::O_CLOEXEC | libc::O_NONBLOCK) == 0,
				"unsupported pipe flags {flags:#x}"
			);
			if flags & libc::O_NONBLOCK != 0 {
				return Ok(Outcome::Return(reactor::create(d, libc::SYS_pipe2, a)));
			}
			host_pair(d, nr, a, a[0], Pipe::Bytes)
		}
		// No pidfds, as before Linux 5.3: asyncio, which asks as it starts, then waits for a child from
		// a thread, by calls SwoleSim answers.
		libc::SYS_pidfd_open => -(libc::ENOSYS as i64),

		libc::SYS_dup | libc::SYS_dup2 | libc::SYS_dup3 => {
			let (old, new) = (a[0] as i32, a[1] as i32);
			require!(
				d,
				!d.virtual_fds.contains_key(&old),
				"unsupported dup of a virtual guest file"
			);
			let flags = if nr as i64 == libc::SYS_dup3 { a[2] as i32 } else { 0 };
			require!(d, flags & !libc::O_CLOEXEC == 0, "unsupported dup3 flags {flags:#x}");
			// The kernel placeholder must never survive exec, even if the guest
			// sets FD_CLOEXEC later. Leave same-fd semantics to the original syscall.
			let ret = if nr as i64 == libc::SYS_dup && d.reactor.owns(old) {
				raw(libc::SYS_fcntl as u64, [a[0], libc::F_DUPFD_CLOEXEC as u64, 0, 0, 0, 0])
			} else if old != new && d.reactor.owns(old) {
				raw(libc::SYS_dup3 as u64, [a[0], a[1], libc::O_CLOEXEC as u64, 0, 0, 0])
			} else {
				raw(nr, a)
			};
			let new = ret as i32;
			if ret >= 0 && old != new {
				d.duplicated(old, new, flags);
			}
			ret
		}
		libc::SYS_fadvise64 => {
			// A hint, which changes no byte a read returns.
			let fd = a[0] as i32;
			require!(
				d,
				d.file_fds.contains(&fd) || d.launch.pipes.contains_key(&fd),
				"fadvise64 on an unobserved guest descriptor {fd}"
			);
			raw(nr, a)
		}
		// The guest copies through its own reads and writes instead, which carry the same bytes.
		libc::SYS_splice | libc::SYS_tee | libc::SYS_vmsplice => -(libc::ENOSYS as i64),
		libc::SYS_lseek | libc::SYS_pread64 if d.launch.pipes.contains_key(&(a[0] as i32)) => -(libc::ESPIPE as i64),
		libc::SYS_lseek if d.launch.stdio.contains(&(a[0] as i32)) => -(libc::ESPIPE as i64),
		libc::SYS_read | libc::SYS_recvfrom if d.launch.pipes.contains_key(&(a[0] as i32)) => {
			setup_only!(d, "its measured call read from a pipe");
			require!(
				d,
				nr as i64 == libc::SYS_read || d.launch.pipes[&(a[0] as i32)] == Pipe::Packets && a[3..] == [0; 3],
				"unsupported recvfrom of guest descriptor {}",
				a[0]
			);
			d.prepare_output(a[1], a[2])?;
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
		// The runner gives the worker pipes for all three standard streams. Treat
		// untracked standard descriptors as those pipes when CPython probes seekability.
		libc::SYS_lseek
			if a[0] <= 2
				&& !d.file_fds.contains(&(a[0] as i32))
				&& !d.written_fds.contains(&(a[0] as i32))
				&& !d.virtual_fds.contains_key(&(a[0] as i32)) =>
		{
			-(libc::ESPIPE as i64)
		}
		libc::SYS_write | libc::SYS_writev if d.launch.pipes.contains_key(&(a[0] as i32)) => {
			// A full pipe waits for its reader, which may be another guest thread of this process.
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
		libc::SYS_read | libc::SYS_pread64 | libc::SYS_lseek => {
			let fd = a[0] as i32;
			if let Some(file) = d.virtual_fds.get(&fd) {
				if !file.pinned {
					setup_only!(d, "its measured call read {}", file.path);
				};
			} else {
				let path = observe::fd_path(fd);
				setup_only!(d, "its measured call read {}", path.display());
				// CPython asks its position in each `.pyc` it writes. An end, or an append's position, would
				// tell the file's size, which its open did not record.
				let sought = (nr as i64, a[1], a[2] as i32) == (libc::SYS_lseek, 0, libc::SEEK_CUR)
					&& d.written_fds.contains(&fd)
					&& raw(libc::SYS_fcntl as u64, [a[0], libc::F_GETFL as u64, 0, 0, 0, 0]) as i32 & libc::O_APPEND
						== 0;
				require!(
					d,
					sought || d.file_fds.contains(&fd),
					"read from an unobserved guest descriptor {fd}"
				);
				require!(
					d,
					!observe::pseudo(&path),
					"unpinned guest read from {}",
					path.display()
				);
			}
			if nr as i64 != libc::SYS_lseek {
				d.output(a[1], a[2]);
			}
			raw(nr, a)
		}
		libc::SYS_clone => clone(
			d,
			s,
			&thread::Clone {
				flags: a[0],
				stack: a[1],
				parent_tid: a[2],
				child_tid: a[3],
				tls: a[4],
			},
			next,
		),
		libc::SYS_clone3 => {
			// flags, pidfd, child_tid, parent_tid, exit_signal, stack, stack_size, tls,
			// set_tid, set_tid_size, cgroup.
			if a[1] < 64 || !a[1].is_multiple_of(8) {
				return Err(-(libc::EINVAL as i64));
			}
			let size = a[1].min(88);
			d.mem.access(a[0], size, libc::PROT_READ)?;
			let mut args = [0u64; 11];
			// SAFETY: the guest's clone_args, as long as it says, checked above.
			unsafe { std::ptr::copy_nonoverlapping(a[0] as *const u8, args.as_mut_ptr().cast(), size as usize) };
			// The kernel reads pidfd only for CLONE_PIDFD, which `clone` below rejects.
			require!(
				d,
				args[8..].iter().all(|&arg| arg == 0),
				"unsupported clone3 set_tid or cgroup"
			);
			// glibc probes CLONE_CLEAR_SIGHAND with clone3 and resets dispositions
			// itself on kernels that return EINVAL for the unsupported flag.
			const CLONE_CLEAR_SIGHAND: u64 = 1 << 32;
			if args[0] & CLONE_CLEAR_SIGHAND != 0 {
				return Err(-(libc::EINVAL as i64));
			}
			let stack = if args[5] == 0 {
				0
			} else {
				args[5].checked_add(args[6]).ok_or(-(libc::EINVAL as i64))?
			};
			clone(
				d,
				s,
				&thread::Clone {
					flags: args[0] | args[4],
					stack,
					parent_tid: args[3],
					child_tid: args[2],
					tls: args[7],
				},
				next,
			)
		}
		libc::SYS_fork | libc::SYS_vfork => process::fork(d, s, 0, None),
		libc::SYS_execve => process::execve(d, s, a),
		libc::SYS_execveat => d.unsupported(format_args!("unsupported execveat")),
		libc::SYS_wait4 | libc::SYS_waitid => {
			let (rusage, idtype) = if nr as i64 == libc::SYS_wait4 {
				(a[3], None)
			} else {
				(a[4], Some(a[0] as u32))
			};
			require!(d, rusage == 0, "unsupported host resource usage of a child");
			// The status, or the siginfo, which the host writes while the lock is let go.
			let (out, len) = if idtype.is_none() { (a[1], 4) } else { (a[2], 128) };
			if out != 0 {
				d.prepare_output(out, len)?;
			}
			require!(
				d,
				idtype.is_none_or(|idtype| matches!(idtype, libc::P_ALL | libc::P_PID)),
				"unsupported waitid id type"
			);
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
		libc::SYS_exit_group => d.finish(s, a[0] as i32),
		libc::SYS_exit => return Ok(Outcome::Exit(a[0] as i32)),
		libc::SYS_getuid | libc::SYS_geteuid | libc::SYS_getgid | libc::SYS_getegid => 1000,
		libc::SYS_getresuid | libc::SYS_getresgid => {
			for at in [a[0], a[1], a[2]] {
				d.mem.access(at, 4, libc::PROT_WRITE)?;
			}
			for at in [a[0], a[1], a[2]] {
				d.output(at, 4);
				// SAFETY: the guest's id, checked above.
				unsafe { (at as *mut u32).write_unaligned(1000) };
			}
			0
		}
		// The guest leads its own process group and session.
		libc::SYS_getpgrp => vpid as i64,
		libc::SYS_getpgid | libc::SYS_getsid if a[0] == 0 || a[0] == vpid => vpid as i64,
		libc::SYS_write | libc::SYS_writev if matches!(a[0], 1 | 2) || d.launch.stdio.contains(&(a[0] as i32)) => {
			match write_whole(d, nr, a)? {
				Written { done: 0, stopped, .. } => stopped,
				Written { done, .. } => done,
			}
		}
		libc::SYS_write | libc::SYS_writev | libc::SYS_pwrite64 => written(d, nr, a)?,
		libc::SYS_ftruncate => {
			let fd = a[0] as i32;
			let path = observe::fd_path(fd);
			setup_only!(d, "its measured call truncated {}", path.display());
			require!(
				d,
				d.written_fds.contains(&fd),
				"unsupported ftruncate of guest descriptor {fd}"
			);
			let ret = uninterrupted(nr, a);
			require!(d, ret == 0, "setup's ftruncate of {} failed", path.display());
			0
		}
		// GStreamer's plugin loader flushes its pipe with fsync, which Linux refuses, and syncs the
		// registry it wrote. Neither changes a byte the guest reads back.
		libc::SYS_fsync | libc::SYS_fdatasync => {
			let fd = a[0] as i32;
			setup_only!(d, "its measured call synced descriptor {fd}");
			if d.launch.pipes.contains_key(&fd) {
				-(libc::EINVAL as i64)
			} else {
				require!(
					d,
					d.written_fds.contains(&fd),
					"unsupported sync of guest descriptor {fd}"
				);
				let ret = uninterrupted(nr, a);
				require!(d, ret == 0, "setup's sync of {} failed", observe::fd_path(fd).display());
				0
			}
		}
		libc::SYS_unlink | libc::SYS_unlinkat | libc::SYS_rmdir | libc::SYS_mkdir | libc::SYS_mkdirat => {
			let (dir, ptr, flags, call) = match nr as i64 {
				libc::SYS_unlink => (libc::AT_FDCWD, a[0], 0, "unlink"),
				libc::SYS_rmdir => (libc::AT_FDCWD, a[0], 0, "rmdir"),
				libc::SYS_unlinkat => (a[0] as i32, a[1], a[2] as i32, "unlinkat"),
				libc::SYS_mkdir => (libc::AT_FDCWD, a[0], 0, "mkdir"),
				_ => (a[0] as i32, a[1], 0, "mkdirat"),
			};
			let path = d.observe.path(d, dir, path_bytes(&d.mem, ptr)?);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe.file(call, ret, flags, &path, Detail::None);
			ret
		}
		libc::SYS_rename | libc::SYS_renameat | libc::SYS_renameat2 => {
			let (from, to, flags) = match nr as i64 {
				libc::SYS_rename => ((libc::AT_FDCWD, a[0]), (libc::AT_FDCWD, a[1]), 0),
				libc::SYS_renameat => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), 0),
				_ => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), a[4] as i32),
			};
			let from = d.observe.path(d, from.0, path_bytes(&d.mem, from.1)?);
			let to = d.observe.path(d, to.0, path_bytes(&d.mem, to.1)?);
			setup_only!(d, "its measured call renamed {}", from.display());
			let ret = raw(nr, a);
			// Both names are inputs: what each held decides the result.
			d.observe.file("rename", ret, flags, &from, Detail::None);
			d.observe.file("rename-to", ret, flags, &to, Detail::None);
			ret
		}
		libc::SYS_socket => {
			require!(d, a[0] == libc::AF_UNIX as u64, "unsupported socket domain {}", a[0]);
			let ret = raw(nr, a);
			assert!(
				ret >= 0,
				"cannot make a guest socket: {}",
				std::io::Error::from_raw_os_error(-ret as i32)
			);
			// Making a socket takes nothing in, so a measured call may.
			d.observe.started("socket");
			d.socket_fds.insert(ret as i32);
			ret
		}
		libc::SYS_bind | libc::SYS_connect => {
			let call = if nr as i64 == libc::SYS_bind { "bind" } else { "connect" };
			let fd = a[0] as i32;
			require!(
				d,
				d.socket_fds.contains(&fd),
				"unsupported {call} on guest descriptor {fd}"
			);
			let path = match unix_address(d, a[1], a[2])? {
				// An abstract name is in no directory.
				(true, name) => std::path::PathBuf::from(
					<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec([b"@", name.as_slice()].concat()),
				),
				(false, name) => d.observe.path(d, libc::AT_FDCWD, &name),
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe.file(call, ret, 0, &path, Detail::None);
			ret
		}
		libc::SYS_sched_setaffinity => {
			if a[0] != 0 && a[0] != vpid && !d.threads.contains_key(&a[0]) {
				return Err(-(libc::ESRCH as i64));
			}
			if a[1] == 0 {
				return Err(-(libc::EINVAL as i64));
			}
			d.mem.access(a[2], a[1], libc::PROT_READ)?;
			// SAFETY: the guest's mask of a[1] bytes, checked above.
			let mask = unsafe { std::slice::from_raw_parts(a[2] as *const u8, a[1] as usize) };
			// Every guest thread already runs one at a time, as on one CPU, whichever a mask names.
			match mask.iter().map(|byte| byte.count_ones()).sum::<u32>() {
				0 => -(libc::EINVAL as i64),
				1 => 0,
				_ => d.refuse(
					format_args!("the benchmark asks for more than the one CPU sim pins every count to"),
					super::AFFINITY,
				),
			}
		}
		libc::SYS_fcntl
			if a[1] == libc::F_GETPIPE_SZ as u64 && d.launch.pipes.get(&(a[0] as i32)) == Some(&Pipe::Bytes) =>
		{
			setup_only!(d, "its measured call queried pipe {}", a[0]);
			// Linux's default capacity, which a new pipe has unless its user holds too many.
			1 << 16
		}
		libc::SYS_fcntl
			if a[1] == libc::F_SETPIPE_SZ as u64 && d.launch.pipes.get(&(a[0] as i32)) == Some(&Pipe::Bytes) =>
		{
			setup_only!(d, "its measured call resized pipe {}", a[0]);
			// What a resize allows follows the host's `pipe-max-size`, so the guest's never does.
			-(libc::EPERM as i64)
		}
		libc::SYS_fcntl => {
			setup_only!(d, "its measured call queried descriptor {}", a[0]);
			let fd = a[0] as i32;
			match a[1] as i32 {
				libc::F_GETFL if d.launch.stdio.contains(&fd) => stdio_flags(fd),
				libc::F_SETFL if d.launch.stdio.contains(&fd) => {
					let flags = a[2] as i32;
					require!(
						d,
						flags & (libc::O_APPEND | libc::O_ASYNC | libc::O_DIRECT | libc::O_NOATIME) == 0,
						"unsupported status flags on standard stream {fd}"
					);
					set_stdio_nonblock(fd, flags & libc::O_NONBLOCK != 0)
				}
				// Close-on-exec decides only what an exec passes on, which the host applies as
				// Linux would.
				libc::F_GETFD | libc::F_SETFD | libc::F_GETFL => raw(nr, a),
				// A non-blocking pipe or socket would return what the host's timing left in it; a
				// file's reads return the same bytes either way.
				libc::F_SETFL => {
					require!(
						d,
						d.file_fds.contains(&fd) || d.written_fds.contains(&fd),
						"unsupported F_SETFL on guest descriptor {fd}, which is not a file"
					);
					raw(nr, a)
				}
				libc::F_DUPFD | libc::F_DUPFD_CLOEXEC => {
					require!(
						d,
						!d.virtual_fds.contains_key(&fd),
						"unsupported dup of a virtual guest file"
					);
					// The guest's limit, not the host's, bounds the lowest number it may ask for.
					if u64::from(a[2] as u32) >= d.launch.nofile_soft {
						return Err(-(libc::EINVAL as i64));
					}
					let ret = raw(nr, a);
					if ret >= 0 {
						d.duplicated(fd, ret as i32, 0);
					}
					ret
				}
				op => d.unsupported(format_args!("unsupported fcntl operation {op}")),
			}
		}
		libc::SYS_ioctl => match a[1] {
			// No guest descriptor is a terminal, whatever the runner's are.
			libc::TCGETS
			| libc::TCGETS2
			| libc::TCGETA
			| libc::TIOCGWINSZ
			| libc::TIOCGPGRP
			| libc::TIOCSCTTY
			| libc::TIOCSPGRP => -(libc::ENOTTY as i64),
			// libuv makes a standard stream nonblocking before it writes there.
			libc::FIONBIO => {
				let fd = a[0] as i32;
				setup_only!(d, "its measured call made descriptor {fd} nonblocking");
				require!(
					d,
					d.launch.stdio.contains(&fd),
					"unsupported FIONBIO on guest descriptor {fd}, which is not a standard stream"
				);
				d.mem.access(a[2], 4, libc::PROT_READ)?;
				// SAFETY: FIONBIO takes one guest int, checked above.
				set_stdio_nonblock(fd, unsafe { (a[2] as *const i32).read_unaligned() } != 0)
			}
			_ => d.unsupported(format_args!("unsupported ioctl request {:#x}", a[1])),
		},
		libc::SYS_set_robust_list => 0,
		// A thread's name is for debuggers, which never see the guest's.
		libc::SYS_prctl if a[0] == libc::PR_SET_NAME as u64 => 0,
		// Rewriting the argument area needs CAP_SYS_RESOURCE, which the guest is pinned without, as
		// coreutils' `env` finds when it renames itself.
		libc::SYS_prctl if a[0] == libc::PR_SET_MM as u64 => -(libc::EPERM as i64),
		// Naming a mapping for /proc/self/maps, as a kernel without CONFIG_ANON_VMA_NAME answers.
		libc::SYS_prctl if a[0] == libc::PR_SET_VMA as u64 && a[1] == libc::PR_SET_VMA_ANON_NAME as u64 => {
			-(libc::EINVAL as i64)
		}
		libc::SYS_prctl => d.unsupported(format_args!("unsupported prctl option {}", a[0])),
		libc::SYS_madvise => {
			// Glibc probes MADV_GUARD_INSTALL before falling back to mprotect for guard pages.
			const MADV_GUARD_INSTALL: i32 = 102;
			let advice = a[2] as i32;
			// As a kernel without them would: callers fall back to clearing memory a fork copies
			// themselves, and to mprotect.
			if advice < 0 || matches!(advice, libc::MADV_WIPEONFORK | MADV_GUARD_INSTALL) {
				return Err(-(libc::EINVAL as i64));
			}
			if !a[0].is_multiple_of(mem::PAGE) {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] == 0 {
				return Ok(Outcome::Return(0));
			}
			let Some(end) = mem::try_up(a[1]).and_then(|len| a[0].checked_add(len)) else {
				return Err(-(libc::EINVAL as i64));
			};
			let complete = d.mem.covers(a[0], end);
			// Linux skips holes and applies the advice on both sides before reporting ENOMEM.
			for range in d.mem.ranges(a[0], end) {
				let (_, map) = d.mem.find(range.start).unwrap();
				match advice {
					// io_uring's rings ask for this. A forked child loses those pages, as Linux's would.
					libc::MADV_DONTFORK | libc::MADV_DOFORK => {
						require!(
							d,
							map.prot & libc::PROT_EXEC == 0,
							"unsupported madvise fork advice on guest code"
						);
					}
					libc::MADV_DONTNEED => require!(d, map.file.is_none(), "unsupported madvise on a file mapping"),
					_ => d.unsupported(format_args!("unsupported madvise advice {advice}")),
				}
				let r = raw(nr, [range.start, range.end - range.start, a[2], 0, 0, 0]);
				if r != 0 {
					return Err(r);
				}
				if advice == libc::MADV_DONTNEED {
					// Discarded code reads back as zeros, so its translations are stale.
					d.mem.discard(range.start, range.end);
				}
			}
			if complete { 0 } else { -(libc::ENOMEM as i64) }
		}
		libc::SYS_futex => return Ok(futex(d, a, next)),
		libc::SYS_rt_sigprocmask => {
			if a[3] != 8 {
				return Err(-(libc::EINVAL as i64));
			}
			let old = s.sigmask;
			if a[2] != 0 {
				d.mem.access(a[2], 8, libc::PROT_WRITE)?;
			}
			if a[1] != 0 {
				d.mem.access(a[1], 8, libc::PROT_READ)?;
				// SAFETY: the guest passes its kernel sigset_t as an eight-byte word.
				let mask = unsafe { (a[1] as *const u64).read_unaligned() };
				s.sigmask = match a[0] as i32 {
					libc::SIG_BLOCK => old | mask,
					libc::SIG_UNBLOCK => old & !mask,
					libc::SIG_SETMASK => mask,
					_ => return Err(-(libc::EINVAL as i64)),
				} & !(signal::bit(libc::SIGSTOP) | signal::bit(libc::SIGKILL));
			}
			if a[2] != 0 {
				d.output(a[2], 8);
				// SAFETY: the guest's output sigset_t is an eight-byte word.
				unsafe { (a[2] as *mut u64).write_unaligned(old) };
			}
			0
		}
		_ => d.refuse_at(
			next.saturating_sub(2),
			&format!("unsupported syscall {}", super::syscall::describe(nr)),
			super::NATIVE,
		),
	}))
}

/// The host flag that records a standard stream's `O_NONBLOCK`. The host's pipe stays blocking, so
/// its reader's timing never cuts a write short, and the flag lives in the pipe's open file, which
/// the kernel shares with every copy a dup, a fork, or an `execve` makes, as Linux shares the
/// guest's own. A pipe ignores `O_APPEND`, and the runner's end has flags of its own.
const STDIO_NONBLOCK: i32 = libc::O_APPEND;

/// `F_GETFL` of the standard stream `fd`.
fn stdio_flags(fd: i32) -> i64 {
	let flags = raw(libc::SYS_fcntl as u64, [fd as u64, libc::F_GETFL as u64, 0, 0, 0, 0]);
	assert!(flags >= 0, "cannot read the flags of standard stream {fd}: {flags}");
	let marked = flags as i32 & STDIO_NONBLOCK != 0;
	flags & !i64::from(STDIO_NONBLOCK) | i64::from(libc::O_NONBLOCK * i32::from(marked))
}

fn set_stdio_nonblock(fd: i32, nonblock: bool) -> i64 {
	let flags = STDIO_NONBLOCK * i32::from(nonblock);
	raw(
		libc::SYS_fcntl as u64,
		[fd as u64, libc::F_SETFL as u64, flags as u64, 0, 0, 0],
	)
}

/// Makes a host pipe or socketpair, whose two descriptors the kernel writes at `out`.
fn host_pair(d: &mut Dbt, nr: u64, a: [u64; 6], out: u64, pipe: Pipe) -> i64 {
	if let Err(e) = d.prepare_output(out, 8) {
		return e;
	}
	let ret = raw(nr, a);
	if ret == 0 {
		// SAFETY: the kernel wrote the two descriptors to the guest's array.
		for fd in unsafe { (out as *const [i32; 2]).read_unaligned() } {
			d.forget(fd);
			d.launch.pipes.insert(fd, pipe);
		}
	}
	ret
}

/// The guest's sleep or yield already completed. Any signal after the handoff
/// must resume after the syscall, even with SA_RESTART.
fn yielded(s: &mut State, next: u64) -> Outcome {
	set_result(s, 0, next);
	Outcome::Block(Blocked::Yield { key: next })
}

/// A new thread, or a new process when the guest does not share its memory with it.
fn clone(d: &mut Dbt, s: &mut State, clone: &thread::Clone, next: u64) -> i64 {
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
		let tid = thread::spawn(d, s, clone, next);
		d.spawned |= tid > 0;
		d.threaded |= d.mode == 1 && tid > 0;
		return tid;
	}
	// A vfork child that shares memory until it execs is a fork that copies it: the parent
	// cannot see what the child writes, as only a failed exec's error would show.
	let vfork = (libc::CLONE_VM | libc::CLONE_VFORK) as u64;
	let allowed = vfork | (libc::CLONE_CHILD_SETTID | libc::CLONE_CHILD_CLEARTID) as u64 | 0xff;
	require!(
		d,
		flags & !allowed == 0 && matches!(flags & vfork, 0 | 0x4100) && flags & 0xff == libc::SIGCHLD as u64,
		"unsupported clone flags {flags:#x}"
	);
	let settid = flags & libc::CLONE_CHILD_SETTID as u64 != 0;
	process::fork(d, s, clone.stack, settid.then_some(clone.child_tid))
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
			futex_unwatched(d, a);
			Outcome::Return(raw(libc::SYS_futex as u64, a))
		}
		libc::FUTEX_WAKE_OP => {
			futex_unwatched(d, a);
			// The kernel updates the second word.
			if let Err(e) = d.prepare_output(a[4], 4) {
				return Outcome::Return(e);
			}
			Outcome::Return(raw(libc::SYS_futex as u64, a))
		}
		libc::FUTEX_WAIT | libc::FUTEX_WAIT_BITSET => {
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

fn virtual_file(fds: &mut HashMap<i32, VirtualFile>, path: &'static str, contents: &[u8], pinned: bool) -> i64 {
	use std::io::Seek;
	use std::os::fd::{FromRawFd, IntoRawFd};
	// SAFETY: a NUL-terminated name for a new private descriptor.
	let fd = unsafe { libc::memfd_create(c"swolesim-guest-file".as_ptr(), libc::MFD_CLOEXEC) };
	assert!(fd >= 0, "cannot create {path}");
	// SAFETY: we own this fresh descriptor until handing it to the guest.
	let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
	file.write_all(contents)
		.unwrap_or_else(|e| panic!("cannot write {path}: {e}"));
	file.rewind().expect("cannot rewind virtual file");
	fds.insert(
		fd,
		VirtualFile {
			path,
			len: contents.len(),
			pinned,
		},
	);
	i64::from(file.into_raw_fd())
}

fn uninterrupted(nr: u64, args: [u64; 6]) -> i64 {
	loop {
		let ret = raw(nr, args);
		if ret != -(libc::EINTR as i64) {
			return ret;
		}
	}
}

/// A write, which only setup makes, to a file it opened to write, whole or failing the run: how
/// much a write took is no input the series names.
fn written(d: &mut Dbt, nr: u64, a: [u64; 6]) -> Result<i64, i64> {
	let fd = a[0] as i32;
	let path = observe::fd_path(fd);
	setup_only!(d, "its measured call wrote {}", path.display());
	require!(
		d,
		d.written_fds.contains(&fd),
		"unsupported write to guest descriptor {fd}"
	);
	let Written { done, len, stopped } = write_whole(d, nr, a)?;
	require!(
		d,
		done == len,
		"setup's write to {} stopped after {done} of {len} bytes ({stopped})",
		path.display()
	);
	Ok(done)
}

/// How much of a write's `len` bytes the host took, and what its last call returned.
struct Written {
	done: i64,
	len: i64,
	stopped: i64,
}

/// Writes all of the guest's bytes, however the host's signals and timing split them, until the
/// host refuses the rest.
fn write_whole(d: &Dbt, nr: u64, a: [u64; 6]) -> Result<Written, i64> {
	let mut vectors = Vec::new();
	if nr as i64 == libc::SYS_writev {
		if a[2] > libc::UIO_MAXIOV as u64 {
			return Err(-(libc::EINVAL as i64));
		}
		let Some(bytes) = a[2].checked_mul(size_of::<libc::iovec>() as u64) else {
			return Err(-(libc::EINVAL as i64));
		};
		d.mem.access(a[1], bytes, libc::PROT_READ)?;
		for i in 0..a[2] as usize {
			// SAFETY: checked the entire guest iovec array. Advance only our private copy.
			vectors.push(unsafe { (a[1] as *const libc::iovec).add(i).read_unaligned() });
		}
	} else {
		vectors.push(libc::iovec {
			iov_base: a[1] as *mut _,
			iov_len: a[2] as usize,
		});
	}
	let mut len = 0i64;
	for v in &vectors {
		let Ok(size) = i64::try_from(v.iov_len) else {
			return Err(-(libc::EINVAL as i64));
		};
		let Some(total) = len.checked_add(size) else {
			return Err(-(libc::EINVAL as i64));
		};
		len = total;
		d.mem.access(v.iov_base as u64, v.iov_len as u64, libc::PROT_READ)?;
	}
	let mut pending = vectors.as_mut_slice();
	let mut done = 0;
	let mut stopped = 0;
	while done < len {
		let mut args = a;
		if nr as i64 == libc::SYS_writev {
			args[1] = pending.as_ptr() as u64;
			args[2] = pending.len() as u64;
		} else {
			args[1] = pending[0].iov_base as u64;
			args[2] = pending[0].iov_len as u64;
			if nr as i64 == libc::SYS_pwrite64 {
				let Some(offset) = a[3].checked_add(done as u64) else {
					return Err(-(libc::EOVERFLOW as i64));
				};
				args[3] = offset;
			}
		}
		let ret = uninterrupted(nr, args);
		stopped = ret;
		if ret <= 0 {
			break;
		}
		done += ret;
		let mut n = ret as usize;
		while let Some(v) = pending.first_mut() {
			if n < v.iov_len {
				v.iov_base = v.iov_base.wrapping_byte_add(n);
				v.iov_len -= n;
				break;
			}
			n -= v.iov_len;
			pending = &mut pending[1..];
		}
	}
	Ok(Written { done, len, stopped })
}

/// The name an `AF_UNIX` address holds, and whether it is abstract.
fn unix_address(d: &Dbt, addr: u64, len: u64) -> Result<(bool, Vec<u8>), i64> {
	let mem = &d.mem;
	let family = std::mem::size_of::<libc::sa_family_t>() as u64;
	if !(family..=size_of::<libc::sockaddr_un>() as u64).contains(&len) {
		return Err(-(libc::EINVAL as i64));
	}
	mem.access(addr, len, libc::PROT_READ)?;
	// SAFETY: the guest's address of len bytes, checked above.
	let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, len as usize) };
	require!(
		d,
		u16::from_ne_bytes([bytes[0], bytes[1]]) == libc::AF_UNIX as u16,
		"unsupported socket address family"
	);
	let path = &bytes[family as usize..];
	Ok(match path.split_first() {
		// An unnamed address, as an autobind's, names no path either.
		None => (true, Vec::new()),
		Some((0, name)) => (true, name.to_vec()),
		_ => (false, path.split(|&b| b == 0).next().unwrap_or_default().to_vec()),
	})
}

fn virtual_stat(file: &VirtualFile, output: u64, extended: bool) -> i64 {
	let mode = libc::S_IFREG | 0o444;
	// SAFETY: the guest provided the syscall's ABI output buffer.
	unsafe {
		if extended {
			let mut stat: libc::statx = std::mem::zeroed();
			stat.stx_mask = libc::STATX_BASIC_STATS;
			stat.stx_mode = mode as u16;
			stat.stx_nlink = 1;
			stat.stx_size = file.len as u64;
			stat.stx_blksize = mem::PAGE as u32;
			(output as *mut libc::statx).write_unaligned(stat);
		} else {
			let mut stat: libc::stat = std::mem::zeroed();
			stat.st_mode = mode;
			stat.st_nlink = 1;
			stat.st_size = file.len as i64;
			stat.st_blksize = mem::PAGE as i64;
			(output as *mut libc::stat).write_unaligned(stat);
		}
	}
	0
}

fn mmap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [addr, len, prot, flags, fd, off] = a;
	let (prot, flags, fd) = (prot as i32, flags as i32, fd as i32);
	if len == 0 {
		return -(libc::EINVAL as i64);
	}
	if !off.is_multiple_of(mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	let Some(len) = mem::try_up(len) else {
		return -(libc::ENOMEM as i64);
	};
	if flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0 && !addr.is_multiple_of(mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	// An io_uring's rings map like anonymous memory: the reactor's memfd, at an address that
	// depends only on the guest's other mappings.
	let ring = (flags & libc::MAP_ANONYMOUS == 0)
		.then(|| reactor::Reactor::region(d, fd, off, len))
		.flatten();
	let off = match ring {
		None => off,
		Some(Ok(offset)) => offset,
		Some(Err(e)) => return e,
	};
	require!(
		d,
		ring.is_none() || flags & libc::MAP_TYPE == libc::MAP_SHARED,
		"unsupported private io_uring mapping"
	);
	let anon = flags & libc::MAP_ANONYMOUS != 0 || ring.is_some();
	// A writable descriptor would let mprotect upgrade a shared mapping later.
	let readonly_shared =
		flags & libc::MAP_TYPE == libc::MAP_SHARED && prot == libc::PROT_READ && !d.written_fds.contains(&fd);
	require!(
		d,
		anon || flags & libc::MAP_TYPE == libc::MAP_PRIVATE || readonly_shared,
		"unsupported shared file mapping"
	);
	if !anon {
		setup_only!(d, "its measured call mapped {}", observe::fd_path(fd).display());
	};
	if !anon {
		let path = observe::fd_path(fd);
		require!(
			d,
			d.file_fds.contains(&fd),
			"mmap of an unobserved guest descriptor {fd}"
		);
		require!(d, !observe::pseudo(&path), "unpinned guest mmap of {}", path.display());
	}
	if !anon && off.checked_add(len).is_none() {
		return -(libc::EOVERFLOW as i64);
	}
	let fixed = flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0;
	let at = if fixed {
		addr
	} else {
		let (lo, hi) = if flags & libc::MAP_32BIT != 0 {
			(state::MAP32, state::MAP32_END)
		} else if anon {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	};
	let mut f = flags & !(libc::MAP_FIXED | libc::MAP_32BIT | libc::MAP_GROWSDOWN);
	let Some(end) = at.checked_add(len) else {
		return -(libc::ENOMEM as i64);
	};
	// Never let a guest MAP_FIXED overwrite simulator mappings. A replacement is safe only when
	// the whole requested range already belongs to the guest.
	let replace = fixed && flags & libc::MAP_FIXED_NOREPLACE == 0 && d.mem.covers(at, end);
	f |= if replace {
		libc::MAP_FIXED
	} else {
		libc::MAP_FIXED_NOREPLACE
	};
	// SAFETY: [at, at + len) is the guest's, free unless the guest asked for MAP_FIXED.
	let got = unsafe { libc::mmap(at as *mut _, len as usize, prot & !libc::PROT_EXEC, f, fd, off as i64) };
	if got == libc::MAP_FAILED {
		return errno();
	}
	assert_eq!(got as u64, at, "mmap landed elsewhere");
	let file = (!anon).then(|| (observe::fd_path(fd).to_string_lossy().into_owned(), off));
	d.mem.insert(at, end, prot, file.clone());
	d.drop_translations();
	if let Some((path, off)) = &file {
		if prot & libc::PROT_EXEC != 0 {
			d.observe.library(
				std::path::Path::new(path),
				std::path::Path::new(&format!("/proc/self/fd/{fd}")),
			);
		}
		if let Some(file) = d.syms.note_map(path, at, *off) {
			d.heap.note_map(&file, at);
			d.observe.note_map(&file, at);
		}
	}
	at as i64
}

fn mremap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [old, old_len, new_len, flags, ..] = a;
	let (Some(old_len), Some(new_len)) = (mem::try_up(old_len), mem::try_up(new_len)) else {
		return -(libc::EINVAL as i64);
	};
	if !old.is_multiple_of(mem::PAGE) || old_len == 0 || new_len == 0 {
		return -(libc::EINVAL as i64);
	}
	let Some(old_end) = old.checked_add(old_len) else {
		return -(libc::EFAULT as i64);
	};
	let Some((start, map)) = d.mem.find(old).map(|(start, map)| (start, map.clone())) else {
		return -(libc::EFAULT as i64);
	};
	if start != old || map.end != old_end {
		if d.mem.covers(old, old_end) {
			d.unsupported(format_args!("mremap of part of or across guest mappings"));
		}
		return -(libc::EFAULT as i64);
	}
	require!(
		d,
		map.prot & libc::PROT_EXEC == 0,
		"mremap of guest code is unsupported"
	);
	require!(
		d,
		flags & !(libc::MREMAP_MAYMOVE as u64) == 0,
		"unsupported mremap flags"
	);
	let grow_in_place = new_len <= old_len
		|| old_end
			.checked_add(new_len - old_len)
			.is_some_and(|new_end| d.mem.gap(old_end, new_end, new_len - old_len).is_some());
	let to = if grow_in_place {
		old
	} else if flags & libc::MREMAP_MAYMOVE as u64 != 0 {
		let (lo, hi) = if map.file.is_none() {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, new_len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	} else {
		return -(libc::ENOMEM as i64);
	};
	let r = if to == old {
		raw(libc::SYS_mremap as u64, [old, old_len, new_len, 0, 0, 0])
	} else {
		raw(
			libc::SYS_mremap as u64,
			[
				old,
				old_len,
				new_len,
				(libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64,
				to,
				0,
			],
		)
	};
	if r < 0 {
		return r;
	}
	d.mem.remove(old, old_end);
	d.mem.insert(to, to + new_len, map.prot, map.file);
	to as i64
}

/// Holes in the guest address space can contain translator mappings. Never
/// pass those to the host, and keep the ledger current even on partial failure.
fn unmap_guest(mem: &mut Mem, start: u64, end: u64) -> Result<(), i64> {
	for range in mem.ranges(start, end) {
		let ret = raw(
			libc::SYS_munmap as u64,
			[range.start, range.end - range.start, 0, 0, 0, 0],
		);
		if ret != 0 {
			return Err(ret);
		}
		mem.remove(range.start, range.end);
	}
	Ok(())
}

fn brk(d: &mut Dbt, want: u64) -> i64 {
	let m = &mut d.mem;
	if want < m.brk_start {
		return m.brk as i64;
	}
	let old = mem::try_up(m.brk).expect("previously accepted brk");
	let Some(new) = mem::try_up(want) else {
		return m.brk as i64;
	};
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	if new > old {
		if mem::map_new(old, new - old, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).is_err() {
			return m.brk as i64;
		}
		// Coalesce with the heap so far, unless the guest reprotected its top, which keeps its own
		// protection.
		let start = m
			.find(old.saturating_sub(1))
			.filter(|(s, map)| *s >= m.brk_start && map.prot == rw)
			.map_or(old, |(s, _)| s);
		m.insert(start, new, rw, None);
	} else if new < old && unmap_guest(m, new, old).is_err() {
		return m.brk as i64;
	}
	m.brk = want;
	want as i64
}

#[cfg(test)]
mod test;
