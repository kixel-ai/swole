//! SwoleSim, `sim`'s x86-64 Linux simulator, run in a fresh worker for each guest.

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
            $d.refuse(format_args!($($message)*), $crate::swolesim::SETUP)
        }
    };
}

mod body;
mod dispatch;
mod heap;
mod jit;
mod loader;
mod mem;
mod observe;
mod process;
mod reactor;
mod signal;
mod sim;
mod state;
mod symbols;
mod syscall;
mod thread;
mod trace;

use std::ffi::{CString, OsStr};
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use body::ReturnKind;
use dispatch::Dbt;
use serde::{Deserialize, Serialize};

pub(crate) const WORKER: &str = "__swolesim";
pub(crate) const GRANTED: &str = "__swolesim-granted";
pub(crate) const BACKEND: &str = "SwoleSim v5";
pub(crate) const EVENTS: &str = "block cache fetch, 32 KiB 8-way I1/D1, 8 MiB 16-way LL, 64-byte lines, gshare and \
	 512-entry BTB, per-iteration REP and per-lane gather v2";
pub(crate) const POLICY: &str = "host CPUID with pinned topology and random features, AVX-512, AVX10, AMX and APX \
	 hidden, cache leaves synthesized from the simulated caches v3";

/// Variables libc and its loader consume directly, including before the first getenv hook.
pub(crate) fn loader_variable(name: &[u8]) -> bool {
	name == b"GLIBC_TUNABLES"
		|| name.starts_with(b"MALLOC_")
		|| (name.starts_with(b"LD_") && !matches!(name, b"LD_FOR_BUILD" | b"LD_FOR_HOST" | b"LD_FOR_TARGET"))
}

/// Names determine the slots of later environment strings, even if setup ignores their values.
pub(crate) fn launch_layout<'a>(names: impl IntoIterator<Item = &'a OsStr>) -> String {
	let mut hash = blake3::Hasher::new();
	for name in names {
		hash.update(name.as_bytes());
		hash.update(b"\0");
	}
	hash.finalize().to_hex().to_string()
}

// These leaves describe the core, so they can vary within one host. The cache leaves among them
// describe the simulated caches instead, see [`cache_leaves`].
const CORE_LEAVES: &[u32] = &[
	0x2,
	0x4,
	0x6,
	0xb,
	0x10,
	0x14,
	0x16,
	0x18,
	0x1a,
	0x1c,
	0x1f,
	0x23,
	0x8000_0005,
	0x8000_0006,
	0x8000_001d,
	0x8000_001e,
	0x8000_0026,
];

// EVEX, AMX and APX code uses masked and tile memory accesses the translator cannot trace exactly,
// so hiding these keeps glibc's ifuncs and Rust's runtime feature detection on VEX and SSE paths
// (code compiled with them enabled still reaches the translator's refusal). XCR0 and
// leaf 0xd still report the state the hardware saves, since a guest's native XSAVEC writes it all.
/// AVX512F, DQ, IFMA, PF, ER, CD, BW and VL.
const AVX512_7_0_EBX: u32 = 1 << 16 | 1 << 17 | 1 << 21 | 1 << 26 | 1 << 27 | 1 << 28 | 1 << 30 | 1 << 31;
/// AVX512_VBMI, VBMI2, VNNI, BITALG and VPOPCNTDQ.
const AVX512_7_0_ECX: u32 = 1 << 1 | 1 << 6 | 1 << 11 | 1 << 12 | 1 << 14;
/// AVX512_4VNNIW, 4FMAPS, VP2INTERSECT and FP16.
const AVX512_7_0_EDX: u32 = 1 << 2 | 1 << 3 | 1 << 8 | 1 << 23;
/// AMX-BF16, AMX-TILE and AMX-INT8.
const AMX_7_0_EDX: u32 = 1 << 22 | 1 << 24 | 1 << 25;
/// AVX512_BF16 and AMX-FP16.
const HIDDEN_7_1_EAX: u32 = 1 << 5 | 1 << 21;
/// AMX-COMPLEX, AVX10 and APX_F.
const HIDDEN_7_1_EDX: u32 = 1 << 8 | 1 << 19 | 1 << 21;

/// A CPUID leaf as the guest reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leaf {
	/// The same registers for every subleaf.
	Flat([u32; 4]),
	/// Registers per subleaf, zero past the last, as an enumeration's terminator.
	Indexed(Vec<[u32; 4]>),
}

/// The guest's CPUID, every leaf it does not list reading zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cpuid(std::collections::BTreeMap<u32, Leaf>);

impl Cpuid {
	pub fn get(&self, leaf: u32, sub: u32) -> [u32; 4] {
		match self.0.get(&leaf) {
			Some(Leaf::Flat(regs)) => *regs,
			Some(Leaf::Indexed(subs)) => subs.get(sub as usize).copied().unwrap_or_default(),
			None => [0; 4],
		}
	}

	fn flat(&mut self, leaf: u32) -> &mut [u32; 4] {
		match self.0.get_mut(&leaf) {
			Some(Leaf::Flat(regs)) => regs,
			_ => panic!("CPUID leaf {leaf:#x} is not flat"),
		}
	}
}

/// The simulated caches as `0x4`/`0x8000_001d` describe one: type and level, then the ways, line
/// and sets, unshared and non-inclusive, so a guest's thresholds follow [`sim::Sim`] alone.
fn cache_descriptor(kind: u32, level: u32, size: u32, ways: u32) -> [u32; 4] {
	let sets = size / 64 / ways;
	[kind | level << 5 | 1 << 8, (ways - 1) << 22 | 63, sets - 1, 0]
}

/// CPUID's cache leaves synthesized from the simulated I1 and D1 (32 KiB 8-way) and LL (8 MiB
/// 16-way, presented as an L2 with no L3), with 64-byte lines, the same on every host: leaf `0x2`
/// defers to `0x4`, which Intel's enumeration reads, AMD's `0x8000_001d` repeats it, and the
/// legacy AMD `0x8000_0005` and `0x8000_0006` encode the same sizes.
fn cache_leaves() -> [(u32, Leaf); 5] {
	let ((l1, l1_ways), (ll, ll_ways)) = (sim::L1, sim::LL);
	let enumeration = vec![
		cache_descriptor(1, 1, l1, l1_ways),
		cache_descriptor(2, 1, l1, l1_ways),
		cache_descriptor(3, 2, ll, ll_ways),
	];
	// KiB, ways, lines per tag and line size, for the L1 data (ecx) and instruction (edx) caches.
	let l1_legacy = (l1 >> 10) << 24 | l1_ways << 16 | 1 << 8 | 64;
	// The legacy L2 associativity field encodes 16 ways as 8; an absent L3 (edx) reads zero.
	assert_eq!(ll_ways, 16, "no legacy encoding for the LL's ways");
	let ll_legacy = (ll >> 10) << 16 | 8 << 12 | 1 << 8 | 64;
	[
		// One round of descriptors, whose 0xff says to read leaf 0x4.
		(0x2, Leaf::Flat([0xff01, 0, 0, 0])),
		(0x4, Leaf::Indexed(enumeration.clone())),
		(0x8000_0005, Leaf::Flat([0, 0, l1_legacy, l1_legacy])),
		(0x8000_0006, Leaf::Flat([0, 0, ll_legacy, 0])),
		(0x8000_001d, Leaf::Indexed(enumeration)),
	]
}

/// The host's registers `regs` of CPUID `leaf` and `sub` as the guest reads them: without what
/// names the core, and without the features [`POLICY`] hides.
fn pinned(leaf: u32, sub: u32, [mut eax, mut ebx, mut ecx, mut edx]: [u32; 4]) -> [u32; 4] {
	match leaf {
		1 => {
			ebx &= 0x0000_ffff; // APIC ID and maximum addressable logical IDs
			ecx &= !(1 << 30); // RDRAND
		}
		7 if sub == 0 => {
			ebx &= !(1 << 18); // RDSEED
			ebx &= !AVX512_7_0_EBX;
			ecx &= !AVX512_7_0_ECX;
			edx &= !(AVX512_7_0_EDX | AMX_7_0_EDX);
		}
		7 if sub == 1 => {
			eax &= !HIDDEN_7_1_EAX;
			edx &= !HIDDEN_7_1_EDX;
		}
		// AMX tile and TMUL parameters, and AVX10's version and vector lengths.
		0x1d | 0x1e | 0x24 => return [0; 4],
		0x8000_0008 => ecx &= !0xf0ff, // core count and APIC ID size
		_ => {}
	}
	[eax, ebx, ecx, edx]
}

fn cpuid() -> Cpuid {
	let read = std::arch::x86_64::__cpuid_count;
	let mut table = Cpuid::default();
	for base in [0, 0x8000_0000u32] {
		let max = read(base, 0).eax.clamp(base, base + 0xff);
		for leaf in (base..=max).filter(|leaf| !CORE_LEAVES.contains(leaf)) {
			let mut subs = Vec::new();
			for sub in 0..64 {
				let r = read(leaf, sub);
				subs.push(pinned(leaf, sub, [r.eax, r.ebx, r.ecx, r.edx]));
			}
			table.0.insert(leaf, leaf_from(subs));
		}
	}
	for (leaf, regs) in cache_leaves() {
		table.0.insert(leaf, regs);
	}
	// AMD's glibc reads `0x8000_001d` when the topology extensions say it exists.
	let [_, b, c, d] = table.get(0, 0);
	if [b, d, c] == vendor(b"AuthenticAMD") || [b, d, c] == vendor(b"HygonGenuine") {
		let max = &mut table.flat(0x8000_0000)[0];
		*max = (*max).max(0x8000_001d);
		table.flat(0x8000_0001)[2] |= 1 << 22; // TOPOEXT
	}
	table
}

/// A vendor string as leaf 0's ebx, edx and ecx hold it.
fn vendor(vendor: &[u8; 12]) -> [u32; 3] {
	std::array::from_fn(|i| u32::from_le_bytes(vendor[i * 4..i * 4 + 4].try_into().unwrap()))
}

/// A leaf every subleaf reads the same is flat; an enumeration drops its trailing zeros.
fn leaf_from(mut subs: Vec<[u32; 4]>) -> Leaf {
	if subs.iter().all(|r| *r == subs[0]) {
		return Leaf::Flat(subs[0]);
	}
	while subs.last() == Some(&[0; 4]) {
		subs.pop();
	}
	Leaf::Indexed(subs)
}

pub(crate) fn cpu() -> String {
	cpu_description(&cpuid())
}

fn cpu_description(cpu: &Cpuid) -> String {
	let line =
		|leaf: u32, sub: usize, [a, b, c, d]: [u32; 4]| format!("{leaf:08x}.{sub:x} {a:08x} {b:08x} {c:08x} {d:08x}\n");
	let leaves: String = cpu
		.0
		.iter()
		.flat_map(|(&leaf, regs)| match regs {
			Leaf::Flat(regs) => vec![line(leaf, 0, *regs)],
			Leaf::Indexed(subs) => subs
				.iter()
				.enumerate()
				.map(|(sub, regs)| line(leaf, sub, *regs))
				.collect(),
		})
		.collect();
	format!("{leaves}xcr0: {:016x}\n", xcr0())
}

fn xcr0() -> u64 {
	if std::arch::is_x86_feature_detected!("xsave") {
		// SAFETY: OSXSAVE is set, so user mode can read XCR0.
		unsafe { std::arch::x86_64::_xgetbv(0) }
	} else {
		0
	}
}

/// The executable this worker runs, which a failure names.
static IMAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// Where this image's failure is recorded, so a program's shell that carries on past the failed
/// process still fails the run.
static FAILED: std::sync::OnceLock<Failed> = std::sync::OnceLock::new();

const NATIVE: &str = "run this benchmark natively with `swole bench`";
const SETUP: &str = "move host environment/file reads (and lazy static initialization) into #[bench(setup = ...)], or time natively with `swole bench`";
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
		let _ = std::fs::write(failed.path(), message);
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

struct Failed {
	reports: PathBuf,
	image: u32,
}

impl Failed {
	/// The file this image, in the calling process, records its failure in.
	fn path(&self) -> PathBuf {
		// SAFETY: getpid has no preconditions.
		self.reports
			.join(format!("{}-{}.failed", unsafe { libc::getpid() }, self.image))
	}
}

#[derive(Serialize, Deserialize)]
struct Request {
	/// The guest executable.
	program: Vec<u8>,
	/// Its full argv.
	args: Vec<Vec<u8>>,
	env: Vec<Vec<u8>>,
	launch: process::Launch,
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Default))]
struct Report {
	dumps: Vec<Dump>,
	inputs: crate::inputs::Trace,
	enumerated: bool,
	allocator_reaches: Option<bool>,
	libc: String,
}

/// A function as (object, demangled name).
type Name = (String, String);

/// An instruction's address in its object, its source file and line, and its costs.
type Instr = (u64, String, u64, [u64; 13]);

/// The boundary the guest used to count this benchmark.
#[derive(Default, Deserialize, Serialize)]
enum Scope {
	#[default]
	Callgrind,
	Function(ReturnKind),
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(test, derive(Default))]
struct Dump {
	name: String,
	scope: Scope,
	costs: [u64; 13],
	heap: heap::Counts,
	/// Whether another guest thread ran while it counted.
	threaded: bool,
	functions: Vec<(Name, [u64; 13])>,
	/// Each (callee, caller)'s outermost calls: how many, and their inclusive costs.
	calls: Vec<(Name, Name, u64, [u64; 13])>,
	/// Each counted allocation's stack, the allocating function first, and how many it made.
	stacks: Vec<(Vec<Name>, u64)>,
	/// Each function's cost by instruction, when the launch asked for detail.
	detail: Vec<(Name, Vec<Instr>)>,
}

fn worker_command(helper: &Path, mbx: Option<&Path>) -> Command {
	let mut worker = if let Some(mbx) = mbx {
		let mut command = Command::new(mbx);
		command
			.args(["reserve", "--cpus", "1", "--"])
			.args([helper.as_os_str(), GRANTED.as_ref()]);
		command
	} else {
		Command::new(helper)
	};
	worker.arg(WORKER);
	if mbx.is_none() {
		worker.env_clear();
	}
	worker.stdin(Stdio::piped());
	worker
}

/// The worker's command and the launch it reads: the runner's own `staged` launch with the
/// directory its images report to, or none when only listing.
fn launch(
	command: &Command,
	staged: Option<(&Path, &crate::Launch)>,
	cpu: &str,
	detail: bool,
) -> Result<(Command, Request), String> {
	let helper = crate::perf::helper()?;
	let mut worker = worker_command(&helper, crate::mbx::scheduler().as_deref());
	if let Some(cwd) = command.get_current_dir() {
		worker.current_dir(cwd);
	}
	let program = command.get_program();
	let mut args: Vec<Vec<u8>> = std::iter::once(program)
		.chain(command.get_args())
		.map(|arg| arg.as_bytes().to_vec())
		.collect();
	let env = crate::launched(command)
		.iter()
		.map(|(key, value)| [key.as_bytes(), b"=", value.as_bytes()].concat())
		.collect();
	// The guest may change directory before reporting or starting another image.
	let reports = staged
		.map(|(dir, _)| {
			dir.canonicalize()
				.map_err(|e| format!("cannot resolve {}: {e}", dir.display()))
		})
		.transpose()?;
	let aliases = staged.map(|(_, staged)| {
		let aliases = staged.aliases();
		assert!(aliases.is_absolute());
		aliases
	});
	let mut launch = process::Launch::new(reports, aliases, cpu.to_owned(), detail);
	if let Some((_, staged)) = staged {
		let real = staged
			.path()
			.canonicalize()
			.map_err(|e| format!("cannot resolve {}: {e}", staged.path().display()))?;
		let utf8 = |path: PathBuf| {
			path.into_os_string().into_string().map_err(|path| {
				format!(
					"SwoleSim requires a UTF-8 guest executable path, not {}",
					path.display()
				)
			})
		};
		let shown = utf8(staged.shown())?;
		args[0] = shown.clone().into_bytes();
		launch.pin = Some(process::Pin {
			shown,
			real: utf8(real)?,
		});
	}
	Ok((
		worker,
		Request {
			program: program.as_bytes().to_vec(),
			args,
			env,
			launch,
		},
	))
}

fn run(
	command: &Command,
	staged: Option<(&Path, &crate::Launch)>,
	cpu: usize,
	policy: &str,
	detail: bool,
) -> Result<std::process::Output, String> {
	let (mut worker, request) = launch(command, staged, policy, detail)?;
	if crate::mbx::scheduler().is_none() {
		crate::perf::pin_command(&mut worker, &[cpu]);
	}
	let mut child = crate::lifecycle::Child::spawn_grouped(worker.stdout(Stdio::piped()).stderr(Stdio::piped()))
		.map_err(|e| format!("cannot start SwoleSim: {e}"))?;
	let mut input = child.inner.stdin.take().expect("worker's launch pipe");
	let sent = serde_json::to_writer(&mut input, &request);
	drop(input);
	let output = child.output().map_err(|e| format!("cannot wait for SwoleSim: {e}"))?;
	if output.status.success() {
		sent.map_err(|e| format!("cannot send the SwoleSim launch: {e}"))?;
	}
	Ok(output)
}

pub(crate) fn worker() -> Result<(), String> {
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
	let cpu = crate::sim_cpu()?;
	crate::perf::pin(&[cpu]).map_err(|e| format!("cannot pin SwoleSim worker: {e}"))?;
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
		mut launch,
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
	if let Some(reports) = &launch.reports {
		let _ = FAILED.set(Failed {
			reports: reports.clone(),
			image: launch.image,
		});
	}

	let scratch = state::install()?;
	let altstack = signal::install();
	let code = mem::code()?;
	let cpuid = cpuid();
	if cpu_description(&cpuid) != launch.cpu {
		return Err("SwoleSim worker's pinned CPU differs from the fingerprint".to_owned());
	}
	let aux = loader::Auxv {
		hwcap: u64::from(cpuid.get(1, 0)[3]),
		minsigstksz: u64::from(cpuid.get(0xd, 0)[1]) + 1024,
	};
	launch.ignored |= signal::host_ignored();
	let exec = launch.image > 0;
	let sigmask = launch.sigmask;
	let ignored = launch.ignored;
	let mut d = Dbt::new(cpuid, launch, code.as_ptr() as u64);
	if d.launch.detail {
		d.sim.detail = Some(Default::default());
	}
	signal::ignore(&mut d, ignored);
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
	d.cmdline = argv.iter().flat_map(|arg| arg.as_bytes_with_nul()).copied().collect();
	d.dynamic = loaded.interpreter_path.is_some();
	if let Some(path) = loaded.interpreter_path {
		d.observe.library(Path::new(&path), Path::new(&path));
	}
	for (start, map) in &d.mem.maps {
		if let Some((path, off)) = &map.file
			&& let Some(file) = d.syms.note_map(path, *start, *off)
		{
			d.heap.note_map(&file, *start);
			d.observe.note_map(&file, *start);
		}
	}
	// SAFETY: scratch is installed on this thread and starts zeroed.
	let s = unsafe { &mut *state::state() };
	s.gpr[state::reg::RSP] = loaded.sp;
	s.rflags = 0x202;
	s.enter = state::swolesim_enter as *const () as u64;
	s.tid = d.vpid();
	s.sigmask = sigmask;
	s.altstack = [0, libc::SS_DISABLE as u64, 0];
	d.next_tid = d.vpid() + 1;
	d.threads.insert(s.tid, thread::Thread::new(s, 0));
	Dbt::reset_trace(s);
	thread::acquire();
	d.unpark(s);
	let dbt = Box::into_raw(Box::new(d));
	s.dbt = dbt;
	// SAFETY: the lock is held, and the dispatcher was just installed.
	let _ = unsafe { &mut *dbt }.go(s, loaded.entry);
	// SAFETY: the guest's initial context and code cache are live until the process exits, which
	// its last guest thread's exit does: this thread parks once its own guest thread ends.
	unsafe { state::swolesim_run() };
	drop((scratch, altstack, code));
	unreachable!("the first guest thread's host thread outlives it")
}

/// Each report the images of a job's processes wrote to `dir`, in file name order.
fn reports(dir: &Path) -> Result<Vec<Report>, String> {
	let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?
		.map(|entry| entry.map(|entry| entry.path()))
		.collect::<Result<_, _>>()
		.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
	paths.sort();
	// A failed image's own error comes first: what the others measured is incomplete without it.
	if let Some(failed) = paths
		.iter()
		.find(|path| path.extension().is_some_and(|ext| ext == "failed"))
	{
		return Err(std::fs::read_to_string(failed).map_err(|e| format!("cannot read {}: {e}", failed.display()))?);
	}
	paths
		.iter()
		.map(|path| {
			let file = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
			serde_json::from_reader(std::io::BufReader::new(file))
				.map_err(|e| format!("cannot read {}: {e}", path.display()))
		})
		.collect()
}

/// Only measuring images share the job's fingerprint. A wrapper can use another libc.
fn measured_libc(images: &[Report]) -> Result<Option<String>, String> {
	let measured = images
		.iter()
		.filter_map(|image| Some((image.dumps.first()?.name.as_str(), Some(image.libc.as_str()))));
	crate::fingerprint::require_single_libc(measured, true)?
		.as_deref()
		.map(crate::fingerprint::validate_libc_record)
		.transpose()
}

/// Run the guest for one job, following every process it starts, and parse the single-pass
/// result each image wrote.
pub(crate) fn count(job: &crate::Job, dir: &crate::Work, cpu: usize, policy: &str) -> crate::Measured {
	Ok(measure(job, dir, cpu, policy, false)?
		.into_iter()
		.map(|(found, ..)| found)
		.collect())
}

type Measurement = (crate::Found, crate::callgrind::Costs, crate::callgrind::Detail);

/// Run the guest for one job, costing each instruction when `detail`, and parse its result: what
/// it found, its costs, and that detail.
pub(crate) fn measure(
	job: &crate::Job,
	dir: &crate::Work,
	cpu: usize,
	policy: &str,
	detail: bool,
) -> Result<Vec<Measurement>, String> {
	let label = &job.label;
	let results = dir.join("swolesim");
	std::fs::create_dir_all(&results).map_err(|e| format!("cannot create {}: {e}", results.display()))?;
	let mut command = job.command();
	let layout = launch_layout(crate::launched(&command).keys().map(|name| name.as_os_str()));
	command.env(crate::protocol::ONE_CPU, "1");
	let launch = crate::Launch::new(&command, &job.owned)?;
	let command = launch.command(&command);
	let output = run(&command, Some((&results, &launch)), cpu, policy, detail).map_err(|e| format!("{label}: {e}"))?;
	std::fs::write(dir.join("stdout"), &output.stdout).map_err(|e| e.to_string())?;
	std::fs::write(dir.join("stderr"), &output.stderr).map_err(|e| e.to_string())?;
	if !output.status.success() {
		return Err(format!(
			"{label}: SwoleSim failed ({}), its output kept in {}\n{}",
			output.status,
			dir.kept(),
			String::from_utf8_lossy(&output.stderr).trim_end()
		));
	}
	let images = reports(&results).map_err(|e| format!("{label}: {e}; its output is in {}", dir.kept()))?;
	let mut harness = crate::protocol::Simulated::parse(&output.stdout).map_err(|e| format!("{label}: {e}"))?;
	let mut inputs = crate::inputs::Trace::default();
	let libc = measured_libc(&images).map_err(|e| format!("{label}: {e}"))?;
	// A job that measured another benchmark fails as such, before anything it measured is read.
	let names: Vec<&str> = images
		.iter()
		.flat_map(|image| image.dumps.iter().map(|dump| dump.name.as_str()))
		.collect();
	match (&job.expect, names.as_slice()) {
		(Some(name), [only]) if only == name => {}
		(Some(name), _) => {
			return Err(format!(
				"{label}: SwoleSim should measure {name} alone, but measured [{}], its output is in {}",
				names.join(", "),
				dir.kept()
			));
		}
		(None, []) => {
			return Err(format!(
				"{label} measured no benchmark, its output is in {}",
				dir.kept()
			));
		}
		(None, _) => {}
	}
	let mut measured = Vec::new();
	for image in images {
		let Report {
			dumps,
			inputs: mut one,
			enumerated,
			allocator_reaches,
			libc: _,
		} = image;
		if enumerated {
			// The ordered set of names and values can affect an array scan even when it
			// only tests pointers. Use the command before its temporary path aliases.
			let mut hash = blake3::Hasher::new();
			for (name, value) in crate::launched(&job.command) {
				hash.update(name.as_encoded_bytes());
				hash.update(b"\0");
				hash.update(value.as_encoded_bytes());
				hash.update(b"\0");
			}
			one.environment_arrays.insert(hash.finalize().to_hex().to_string());
		}
		// Helpers contribute their reads, but only a measuring image supplies first values.
		if dumps.is_empty() {
			one.first.clear();
		}
		inputs.extend(&one);
		for dump in dumps {
			match dump.scope {
				// A harness run via --program skips listing and the protocol handshake,
				// but SWOLE_SETUP still identifies its windows, even on protocol 2.
				Scope::Callgrind if job.watched() || dump.heap.setup.is_some() => {
					return Err(format!(
						"{label}: harness did not request SWOLE_BENCH_FN for {:?}, rebuild with an updated swole",
						dump.name
					));
				}
				Scope::Function(ReturnKind::Empty) => {
					return Err(format!(
						"{label}: SwoleSim measured no work for {:?}: body is empty or optimized away",
						dump.name
					));
				}
				Scope::Function(ReturnKind::Constant) => {
					return Err(format!(
						"{label}: SwoleSim measured no work for {:?}: body folded to returning a constant (pass constant inputs through swole::black_box)",
						dump.name
					));
				}
				_ => {}
			}
			if dump.costs[0] == 0 {
				return Err(format!("{label}: SwoleSim measured nothing for {:?}", dump.name));
			}
			let costs = crate::callgrind::Costs(dump.costs);
			let mut details = costs.measures();
			details.extend(harness.recorded.remove(dump.name.as_str()).unwrap_or_default());
			crate::recorded::distinct(&dump.name, &details)?;
			let allocs = if !job.watched() {
				None
			} else if !allocator_reaches
				.ok_or_else(|| format!("{label}: harness did not probe its global allocator"))?
			{
				eprintln!("swole: {label}'s global allocator never reaches SwoleSim's libc hooks");
				Some(crate::heap::Allocs::Bypassed)
			} else {
				let setup = dump
					.heap
					.setup
					.ok_or_else(|| format!("{label}: harness did not bracket its setup for SwoleSim"))?;
				let measures = crate::heap::MEASURES
					.iter()
					.zip([
						dump.heap.allocs as f64,
						dump.heap.bytes as f64,
						dump.heap.peak as f64,
						dump.heap.retained as f64,
						setup as f64,
					])
					.map(|(&(name, unit), value)| crate::Measure::new(name, value, unit))
					.collect();
				Some(crate::heap::Allocs::Counted { measures })
			};
			let function = |(object, name): &Name| crate::callgrind::Function {
				name: name.clone(),
				object: object.clone(),
			};
			let functions = dump
				.functions
				.iter()
				.map(|(name, costs)| (function(name), crate::callgrind::Costs(*costs)))
				.collect();
			let mut callers = crate::callgrind::Callers::new();
			for (callee, caller, count, costs) in &dump.calls {
				callers.entry(function(callee)).or_default().insert(
					function(caller),
					crate::callgrind::Call {
						count: *count,
						costs: crate::callgrind::Costs(*costs),
					},
				);
			}
			let stacks = dump
				.stacks
				.iter()
				.map(|(stack, count)| {
					let frames = stack
						.iter()
						.map(|(object, name)| crate::sites::Frame::new(name, object))
						.collect();
					(frames, *count)
				})
				.collect();
			let detail = instructions(&dump.detail, &costs).map_err(|e| format!("{}: {e}", job.label))?;
			measured.push((
				crate::Found {
					self_timed: harness.self_timed.contains(dump.name.as_str()),
					throughput: harness.declared.get(&dump.name).copied(),
					name: dump.name,
					count: costs.ir(),
					threaded: dump.threaded,
					libc: libc.clone(),
					details,
					allocs,
					functions,
					callers,
					stacks,
					inputs: Default::default(),
				},
				costs,
				detail,
			));
		}
	}
	if let Some(name) = harness.recorded.keys().next() {
		return Err(format!("{label} recorded counts for unmeasured {name}"));
	}
	inputs.layout.insert(layout);
	inputs.linked_library_path(launch.library_path_read().as_ref());
	for (found, ..) in &mut measured {
		found.inputs = inputs.clone();
	}
	Ok(measured)
}

/// The [`crate::callgrind::Detail`] of a dump's instructions, which must add up to its `total`.
fn instructions(
	dumped: &[(Name, Vec<Instr>)],
	total: &crate::callgrind::Costs,
) -> Result<crate::callgrind::Detail, String> {
	use crate::callgrind::{Costs, Function, Hot, Instr};
	let mut detail = crate::callgrind::Detail::new();
	if dumped.is_empty() {
		return Ok(detail);
	}
	let mut sum = Costs::default();
	for ((object, name), instrs) in dumped {
		let hot: &mut Hot = detail
			.entry(Function {
				name: name.clone(),
				object: object.clone(),
			})
			.or_default();
		for (address, file, line, costs) in instrs {
			let costs = Costs(*costs);
			sum.add(&costs);
			hot.lines.entry((file.clone(), *line)).or_default().add(&costs);
			let instr = hot.instrs.entry(*address).or_insert_with(|| Instr {
				costs: Costs::default(),
				at: (file.clone(), *line),
			});
			instr.costs.add(&costs);
		}
	}
	if sum != *total {
		return Err("SwoleSim's instruction costs do not add up to its totals".to_owned());
	}
	Ok(detail)
}

pub(crate) fn relist(
	discovered: &mut crate::cargo::Discovered,
	policy: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
	discovered.relist(|command, label| {
		run(command, None, crate::sim_cpu()?, policy, false).map_err(|e| format!("{label}: {e}"))
	})
}

#[cfg(test)]
mod test;
