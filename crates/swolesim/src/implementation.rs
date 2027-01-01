/// A condition the guest must meet for this syscall to be simulated faithfully.
macro_rules! require {
    ($d:expr, $cond:expr, $($message:tt)*) => {
        if !$cond {
            $d.unsupported(format_args!($($message)*))
        }
    };
}

/// An operation whose host inputs can only be observed outside the measurement.
macro_rules! setup_only {
    ($d:expr, $($message:tt)*) => {
        if $d.mode != 0 {
            $d.refuse(format_args!($($message)*), $crate::SETUP)
        }
    };
}

// asm-generic omits the legacy syscalls. Never assign synthetic numbers to
// them: an unknown number must reach the refusal arm.
#[cfg(target_arch = "x86_64")]
macro_rules! with_legacy {
	($common:pat, $legacy:pat) => {
		$common | $legacy
	};
}
#[cfg(target_arch = "aarch64")]
macro_rules! with_legacy {
	($common:pat, $legacy:pat) => {
		$common
	};
}

mod body;
mod dispatch;
mod fds;
mod heap;
#[cfg(target_arch = "x86_64")]
mod jit;
#[cfg(target_arch = "aarch64")]
#[path = "aarch64/linux/jit.rs"]
mod jit;
mod loader;
mod mem;
mod observe;
mod process;
#[doc(hidden)]
pub use process::{Launch, Pin};
mod reactor;
mod signal;
mod state;
mod symbols;
mod syscall;
mod thread;
mod zygote;

use std::ffi::{CString, OsStr};
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[doc(hidden)]
pub use body::ReturnKind;
use dispatch::Dbt;
#[doc(hidden)]
pub use heap::Counts;
/// The host inputs a worker observed for one guest image.
#[doc(hidden)]
pub type Observations = inputs::Trace;
use serde::{Deserialize, Serialize};

#[doc(hidden)]
pub const WORKER: &str = "__swolesim";
#[doc(hidden)]
pub const BACKEND: &str = "SwoleSim v7";
#[cfg(target_arch = "x86_64")]
#[doc(hidden)]
pub const EVENTS: &str = "block cache fetch, 32 KiB 8-way I1/D1, 8 MiB 16-way LL, 64-byte lines, gshare and \
	 512-entry BTB, per-iteration REP, per-lane gather, and EVEX masks v3";
#[cfg(target_arch = "x86_64")]
#[doc(hidden)]
pub const POLICY: &str = "host CPUID with pinned topology and random features, AVX-512F without AVX-512BW, \
	AVX10, AMX and APX hidden, cache leaves synthesized from the simulated caches v5";

/// Variables libc and its loader consume directly, including before the first getenv hook.
pub(crate) fn loader_variable(name: &[u8]) -> bool {
	name == b"GLIBC_TUNABLES"
		|| name.starts_with(b"MALLOC_")
		|| (name.starts_with(b"LD_")
			&& !matches!(
				name,
				b"LD_BIND_NOW" | b"LD_FOR_BUILD" | b"LD_FOR_HOST" | b"LD_FOR_TARGET"
			))
}

/// Names determine the slots of later environment strings, even if setup ignores their values.
#[doc(hidden)]
pub fn launch_layout<'a>(names: impl IntoIterator<Item = &'a OsStr>) -> String {
	let mut hash = blake3::Hasher::new();
	for name in names {
		hash.update(name.as_bytes());
		hash.update(b"\0");
	}
	hash.finalize().to_hex().to_string()
}

#[cfg(target_arch = "x86_64")]
include!("cpuid.rs");

#[cfg(target_arch = "aarch64")]
#[doc(hidden)]
pub const EVENTS: &str = "block cache fetch, 32 KiB 8-way I1/D1, 8 MiB 16-way LL, 64-byte lines, gshare and \
	512-entry BTB, and one access per memory instruction, AArch64 v1";
#[cfg(target_arch = "aarch64")]
#[doc(hidden)]
pub const POLICY: &str = "pinned Armv8.0-A with FP and Advanced SIMD alone, every other HWCAP hidden, EL0 system \
	registers pinned AArch64 v1";

/// The pinned CPU the guest sees, the same on every host: what its auxiliary vector and the
/// system registers it can read report.
#[cfg(target_arch = "aarch64")]
#[doc(hidden)]
pub fn cpu() -> String {
	use aarch64::{GuestState, SystemRegister as Register, linux};
	let register = |register| {
		linux::read_system_register(&GuestState::default(), register, 0, &mut 0).expect("a pinned register")
	};
	format!(
		"hwcap: {:016x}\nhwcap2: {:016x}\nctr_el0: {:016x}\ndczid_el0: {:016x}\ncntfrq_el0: {}\n",
		linux::AUXV.hwcap,
		linux::AUXV.hwcap2,
		register(Register::CtrEl0),
		register(Register::DczidEl0),
		register(Register::CntfrqEl0),
	)
}

/// The executable this worker runs, which a failure names.
static IMAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// Where this image's failure is recorded, so a program's shell that carries on past the failed
/// process still fails the run.
static FAILED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// The guest's id for this process, and how many images it ran before this one.
static VPID: AtomicU64 = AtomicU64::new(0);
static RAN: AtomicU32 = AtomicU32::new(0);

/// Names this process's image in its reports, as a fork or an exec starts it.
pub(crate) fn identify(vpid: u64, image: u32) {
	VPID.store(vpid, Ordering::Relaxed);
	RAN.store(image, Ordering::Relaxed);
}

/// What this image's report or failure is called: in the order of the guest's ids, which repeat
/// every run, and unique by the host's, as two processes' descendants can share one.
pub(crate) fn report_name(kind: &str) -> String {
	let (vpid, image) = (VPID.load(Ordering::Relaxed), RAN.load(Ordering::Relaxed));
	format!("{vpid:07}-{:07}-{image:05}.{kind}", std::process::id())
}

const NATIVE: &str = "run this benchmark natively with `swole bench`";
const SETUP: &str = "move host environment/file reads (and lazy static initialization) into #[bench(setup = ...)], or time natively with `swole bench`";
#[cfg(target_arch = "aarch64")]
const ISA: &str = "use baseline AArch64 instructions or run natively with `swole bench`";
#[cfg(target_arch = "x86_64")]
const ISA: &str = "check RUSTFLAGS and .cargo/config.toml for -C target-cpu=native or AVX-512/AMX/APX target features, or use `swole bench` / `swole inspect --native`";
const LOOPBACK: &str = "SwoleSim emulates loopback (127.0.0.1 / ::1) in memory only; bind/connect on loopback or use `swole bench` for real networking";
const AFFINITY: &str = "SwoleSim pins simulated runs to 1 CPU; pin to a single CPU or skip CPU-affinity pinning under `sim`, or time multi-core runs with `swole bench`";
const DEADLOCK: &str = "all guest threads are blocked with no pending timers or I/O; check channel/lock/socket waits, or use `swole bench` if waiting on an external peer";

fn image_name() -> &'static str {
	IMAGE
		.get()
		.and_then(|path| Path::new(path).file_name())
		.and_then(OsStr::to_str)
		.unwrap_or("guest")
}

/// A wrapper can ignore its child's exit status and redirect stderr. Leave the same diagnostic
/// for the runner in the image's failure report.
fn fail(message: &str) -> ! {
	use std::io::Write as _;
	if let Some(failed) = FAILED.get() {
		// The host may have no descriptor left, which is itself a refusal to record. The worker
		// reads its request before the guest runs, and nothing after.
		// SAFETY: the process only writes its failure and ends.
		unsafe { libc::close(0) };
		let _ = std::fs::write(failed.join(report_name("failed")), message);
	}
	let _ = writeln!(std::io::stderr(), "swole: {message}");
	// SAFETY: neither a refusal nor a translator bug may unwind across the context switch.
	unsafe { libc::_exit(125) }
}

/// An intentional guest refusal. Only the panic hook reports translator source locations.
#[cold]
pub(crate) fn refuse(message: &str, site: Option<&str>, hint: &str) -> ! {
	let image = image_name();
	let site = site.map_or_else(String::new, |site| format!(" in {site}"));
	let message = format!("SwoleSim running {image}: {message}{site}\nhint: {hint}");
	// Dispatcher unit tests exercise individual calls in the test process, without a worker.
	#[cfg(test)]
	if IMAGE.get().is_none() {
		panic!("{message}");
	}
	fail(&message)
}

fn install_panic_hook() {
	std::panic::set_hook(Box::new(|err| {
		let message = match IMAGE.get() {
			Some(_) => format!("SwoleSim running {} {err}", image_name()),
			None => format!("SwoleSim {err}"),
		};
		fail(&message);
	}));
}

/// Installs the report destination for a zygote child before it resumes the guest. Keeping this
/// in the worker module makes refusals from a child use the same `.failed` contract as a fresh
/// worker.
pub(crate) fn child_failed(reports: PathBuf) {
	let _ = FAILED.set(reports);
}

#[derive(Serialize, Deserialize)]
#[doc(hidden)]
pub struct Request {
	/// The guest executable.
	pub program: Vec<u8>,
	/// Its full argv.
	pub args: Vec<Vec<u8>>,
	pub env: Vec<Vec<u8>>,
	pub launch: Launch,
}

#[derive(Default, Deserialize, Serialize)]
#[doc(hidden)]
pub struct Report {
	pub dumps: Vec<Dump>,
	pub inputs: inputs::Trace,
	pub enumerated: bool,
	pub allocator_reaches: Option<bool>,
	pub libc: String,
}

/// A function as (object, demangled name).
#[doc(hidden)]
pub type Name = (String, String);

/// An instruction's address in its object, its source file and line, and its costs.
#[doc(hidden)]
pub type Instr = (u64, String, u64, [u64; 14]);

/// The boundary the guest used to count this benchmark.
#[derive(Default, Deserialize, Serialize)]
#[doc(hidden)]
pub enum Scope {
	#[default]
	Callgrind,
	Function(ReturnKind),
}

#[derive(Default, Deserialize, Serialize)]
#[doc(hidden)]
pub struct Dump {
	pub name: String,
	pub scope: Scope,
	pub costs: [u64; 14],
	pub heap: Counts,
	/// Whether another guest thread ran while it counted.
	pub threaded: bool,
	pub functions: Vec<(Name, [u64; 14])>,
	/// Each (callee, caller)'s outermost calls: how many, and their inclusive costs.
	pub calls: Vec<(Name, Name, u64, [u64; 14])>,
	/// Each counted allocation's stack, the allocating function first, and how many it made.
	pub stacks: Vec<(Vec<Name>, u64)>,
	/// Each function's cost by instruction, when the launch asked for detail.
	pub detail: Vec<(Name, Vec<Instr>)>,
}

/// Takes every descriptor the host allows. The guest's own limit is virtual, and one the host's
/// cannot hold fails the run rather than answer `EMFILE`.
fn raise_descriptor_limit() {
	let mut limit = libc::rlimit {
		rlim_cur: 0,
		rlim_max: 0,
	};
	// SAFETY: reads, then raises to its hard limit, this process's own soft limit.
	let raised = unsafe {
		libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && {
			limit.rlim_cur = limit.rlim_max;
			libc::setrlimit(libc::RLIMIT_NOFILE, &limit) == 0
		}
	};
	assert!(raised, "cannot raise the descriptor limit: {}", std::io::Error::last_os_error());
}

#[doc(hidden)]
pub fn worker() -> Result<(), String> {
	#[repr(C)]
	struct CapHeader {
		version: u32,
		pid: i32,
	}
	let header = CapHeader {
		version: 0x2008_0522,
		pid: 0,
	};
	let data = [[0u32; 3]; 2];
	// SAFETY: Linux capability ABI v3 takes two effective/permitted/inheritable triplets.
	// The worker may have been invoked directly from a file-capability-bearing binary.
	if unsafe { libc::syscall(libc::SYS_capset, &raw const header, data.as_ptr()) } != 0 {
		return Err(format!(
			"cannot clear SwoleSim worker capabilities: {}",
			std::io::Error::last_os_error()
		));
	}
	install_panic_hook();
	// The runner's launch comes on stdin, an `execve`'s in the descriptor it names.
	let packet = match std::env::args_os().nth(2) {
		Some(fd) => process::passed(&fd)?,
		None => {
			let mut packet = Vec::new();
			std::io::stdin()
				.read_to_end(&mut packet)
				.map_err(|e| format!("cannot read guest launch: {e}"))?;
			packet
		}
	};
	let Request {
		program,
		args,
		env,
		launch,
	} = serde_json::from_slice(&packet).map_err(|e| format!("cannot decode guest launch: {e}"))?;
	let strings = |items: Vec<Vec<u8>>| {
		items
			.into_iter()
			.map(CString::new)
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| format!("guest launch contains a NUL: {e}"))
	};
	let argv = strings(args)?;
	let envp = strings(env)?;
	let program = String::from_utf8(program).map_err(|_| "SwoleSim requires a UTF-8 guest executable path")?;
	let _ = IMAGE.set(program.clone());
	identify(launch.pid, launch.image);
	raise_descriptor_limit();
	if let Some(path) = std::env::var_os("SWOLE_ZYGOTE_FILE") {
		let spec = std::fs::read_to_string(&path)
			.map_err(|error| format!("cannot read SwoleSim zygote batch {}: {error}", path.to_string_lossy()))?;
		zygote::install(&spec, &envp)?;
	}
	if let Some(reports) = &launch.reports
		&& std::env::var_os("SWOLE_ZYGOTE_FILE").is_none()
	{
		let _ = FAILED.set(reports.clone());
	}

	let altstack = signal::install();
	let exec = launch.image > 0;
	let sigmask = launch.sigmask;
	let ignored = launch.ignored;

	#[cfg(target_arch = "x86_64")]
	let (scratch, code, aux, mut d) = {
		let scratch = state::install()?;
		let code = mem::code()?;
		let cpuid = cpuid();
		if cpu_description(&cpuid) != launch.cpu {
			return Err("SwoleSim worker's pinned CPU differs from the fingerprint".to_owned());
		}
		let aux = loader::Auxv {
			hwcap: u64::from(cpuid.get(1, 0)[3]),
			minsigstksz: u64::from(cpuid.get(0xd, 0)[1]) + 1024,
		};
		let d = Dbt::new(cpuid, launch, code.as_ptr() as u64);
		(scratch, code, aux, d)
	};
	#[cfg(target_arch = "aarch64")]
	let (aux, mut d) = {
		if launch.cpu != cpu() {
			return Err("SwoleSim worker's pinned CPU differs from the fingerprint".to_owned());
		}
		let aux = aarch64::linux::AUXV;
		(aux, Dbt::new(launch, jit::Jit::new()?))
	};
	if d.launch.detail {
		d.sim.detail = Some(Default::default());
	}
	signal::start(&mut d, ignored);
	// A parent shell may ignore this exit, so record a rejected image like any guest refusal.
	let loaded = loader::load(&program, &argv, &envp, aux, d.launch.pin.as_ref(), &mut d.mem)
		.unwrap_or_else(|err| refuse(&err, None, NATIVE));
	d.observe = observe::Observations::new(&envp, &loaded, &d.launch);
	if exec {
		// The runner's own launch is the build's; an image a guest exec'd is the host's.
		let exe = Path::new(&loaded.exe);
		d.observe.library(exe, exe);
	}
	d.exe = process::Pin::show(d.launch.pin.as_ref(), &loaded.exe).to_owned();
	d.image = loaded.exe.clone();
	d.cmdline = argv.iter().flat_map(|arg| arg.as_bytes_with_nul()).copied().collect();
	d.dynamic = loaded.interpreter_path.is_some();
	if let Some(path) = loaded.interpreter_path {
		d.observe.library(Path::new(&path), Path::new(&path));
	}
	let starts: Vec<u64> = d.mem.maps.keys().copied().collect();
	for start in starts {
		d.note_map(start);
	}
	#[cfg(target_arch = "aarch64")]
	let mut scratch = state::State::default();
	#[cfg(target_arch = "aarch64")]
	let s = &mut scratch;
	#[cfg(target_arch = "aarch64")]
	{
		s.cpu.guest.sp = loaded.sp;
		s.cpu.guest.tpidr_el0 = loaded.tpidr_el0;
	}
	#[cfg(target_arch = "x86_64")]
	// SAFETY: scratch is installed on this thread and starts zeroed.
	let s = unsafe { &mut *state::state() };
	#[cfg(target_arch = "x86_64")]
	{
		s.gpr[state::reg::RSP] = loaded.sp;
		s.rflags = 0x202;
		s.enter = state::swolesim_enter as *const () as u64;
	}
	s.tid = d.vpid();
	s.sigmask = sigmask;
	s.altstack = [0, libc::SS_DISABLE as u64, 0];
	d.threads.insert(s.tid, thread::Thread::new(s, 0));
	Dbt::reset_trace(s);
	thread::acquire();
	d.unpark(s);
	let dbt = Box::into_raw(Box::new(d));
	s.dbt = dbt;
	// SAFETY: the lock is held, and the dispatcher was just installed.
	let _ = unsafe { &mut *dbt }.go(s, loaded.entry);
	#[cfg(target_arch = "x86_64")]
	{
		// SAFETY: the guest's initial context and code cache are live until the process exits, which
		// its last guest thread's exit does: this thread parks once its own guest thread ends.
		unsafe { state::swolesim_run() };
		drop((scratch, code));
	}
	#[cfg(target_arch = "aarch64")]
	dispatch::run(&raw mut *s);
	drop(altstack);
	unreachable!("the first guest thread's host thread outlives it")
}

#[cfg(all(test, target_arch = "x86_64"))]
mod test;
