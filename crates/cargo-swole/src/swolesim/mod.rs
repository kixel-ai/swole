//! The opt-in x86-64 Linux simulator, run in a fresh worker for each guest.

mod dispatch;
mod heap;
mod jit;
mod loader;
mod mem;
mod observe;
mod sim;
mod state;
mod symbols;
mod trace;

use std::collections::BTreeSet;
use std::ffi::{CString, OsStr};
use std::io::Read as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dispatch::Dbt;
use serde::{Deserialize, Serialize};

pub(crate) const WORKER: &str = "__swolesim";
pub(crate) const BACKEND: &str = "SwoleSim v1";
/// Shared result-cache version, bumped when replay records change without moving counts.
pub(crate) const CACHE: &str = "SwoleSim cache v2";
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

fn cpuid() -> Cpuid {
	let read = std::arch::x86_64::__cpuid_count;
	let mut table = Cpuid::default();
	for base in [0, 0x8000_0000u32] {
		let max = read(base, 0).eax.clamp(base, base + 0xff);
		for leaf in (base..=max).filter(|leaf| !CORE_LEAVES.contains(leaf)) {
			let mut subs = Vec::new();
			for sub in 0..64 {
				let mut r = read(leaf, sub);
				match leaf {
					1 => {
						r.ebx &= 0x0000_ffff; // APIC ID and maximum addressable logical IDs
						r.ecx &= !(1 << 30); // RDRAND
					}
					7 if sub == 0 => {
						r.ebx &= !(1 << 18); // RDSEED
						r.ebx &= !AVX512_7_0_EBX;
						r.ecx &= !AVX512_7_0_ECX;
						r.edx &= !(AVX512_7_0_EDX | AMX_7_0_EDX);
					}
					7 if sub == 1 => {
						r.eax &= !HIDDEN_7_1_EAX;
						r.edx &= !HIDDEN_7_1_EDX;
					}
					// AMX tile and TMUL parameters, and AVX10's version and vector lengths.
					0x1d | 0x1e | 0x24 => {
						r = std::arch::x86_64::CpuidResult {
							eax: 0,
							ebx: 0,
							ecx: 0,
							edx: 0,
						}
					}
					0x8000_0008 => r.ecx &= !0xf0ff, // core count and APIC ID size
					_ => {}
				}
				subs.push([r.eax, r.ebx, r.ecx, r.edx]);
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

#[derive(Serialize, Deserialize)]
struct Request {
	/// Full argv, starting with the guest executable.
	args: Vec<Vec<u8>>,
	env: Vec<Vec<u8>>,
	result: Option<PathBuf>,
	cpu: String,
}

#[derive(Deserialize, Serialize)]
struct Report {
	dumps: Vec<Dump>,
	trace: String,
	evidence: String,
	libraries: std::collections::BTreeMap<PathBuf, String>,
	enumerated: bool,
	metadata: BTreeSet<String>,
	cache_partial: bool,
	allocator_reaches: Option<bool>,
	libc: String,
}

#[derive(Deserialize, Serialize)]
struct Dump {
	name: String,
	costs: [u64; 13],
	heap: heap::Counts,
	functions: Vec<((String, String), [u64; 13])>,
}

fn launch(command: &Command, result: Option<&Path>, cpu: &str) -> Result<(Command, Request), String> {
	let mut worker = Command::new(crate::perf::helper()?);
	worker.arg(WORKER).env_clear().stdin(Stdio::piped());
	if let Some(cwd) = command.get_current_dir() {
		worker.current_dir(cwd);
	}
	let args = std::iter::once(command.get_program())
		.chain(command.get_args())
		.map(|arg| arg.as_bytes().to_vec())
		.collect();
	let env = crate::launched(command)
		.iter()
		.map(|(key, value)| [key.as_bytes(), b"=", value.as_bytes()].concat())
		.collect();
	Ok((
		worker,
		Request {
			args,
			env,
			result: result.map(Path::to_owned),
			cpu: cpu.to_owned(),
		},
	))
}

fn run(command: &Command, result: Option<&Path>, cpu: usize, policy: &str) -> Result<std::process::Output, String> {
	let (mut worker, request) = launch(command, result, policy)?;
	crate::perf::pin_command(&mut worker, &[cpu]);
	let mut child = worker
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|e| format!("cannot start SwoleSim: {e}"))?;
	let mut input = child.stdin.take().expect("worker's launch pipe");
	let sent = serde_json::to_writer(&mut input, &request);
	drop(input);
	let output = child
		.wait_with_output()
		.map_err(|e| format!("cannot wait for SwoleSim: {e}"))?;
	if !output.status.success() {
		return Err(format!(
			"SwoleSim failed ({})\n{}",
			output.status,
			String::from_utf8_lossy(&output.stderr).trim_end()
		));
	}
	sent.map_err(|e| format!("cannot send the SwoleSim launch: {e}"))?;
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
	std::panic::set_hook(Box::new(|err| {
		eprintln!("swole: SwoleSim {err}");
		// SAFETY: an error in translated code must never unwind across the context switch.
		unsafe { libc::_exit(125) };
	}));
	let mut packet = Vec::new();
	std::io::stdin()
		.read_to_end(&mut packet)
		.map_err(|e| format!("cannot read guest launch: {e}"))?;
	let Request { args, env, result, cpu } =
		serde_json::from_slice(&packet).map_err(|e| format!("cannot decode guest launch: {e}"))?;
	let strings = |items: Vec<Vec<u8>>| {
		items
			.into_iter()
			.map(CString::new)
			.collect::<Result<Vec<_>, _>>()
			.map_err(|e| format!("guest launch contains a NUL: {e}"))
	};
	let argv = strings(args)?;
	let envp = strings(env)?;
	let program = argv
		.first()
		.ok_or("SwoleSim requires a guest executable")?
		.to_str()
		.map_err(|_| "SwoleSim requires a UTF-8 guest executable path")?;

	let _scratch = state::install()?;
	let code = mem::code()?;
	let cpuid = cpuid();
	if cpu_description(&cpuid) != cpu {
		return Err("SwoleSim worker's pinned CPU differs from the fingerprint".to_owned());
	}
	let aux = loader::Auxv {
		hwcap: u64::from(cpuid.get(1, 0)[3]),
		minsigstksz: u64::from(cpuid.get(0xd, 0)[1]) + 1024,
	};
	let aliases = result
		.as_ref()
		.and_then(|_| Path::new(program).parent())
		.map(|dir| dir.join(".lib"));
	let mut d = Dbt::new(cpuid, result, code.as_ptr() as u64);
	let loaded = loader::load(program, &argv, &envp, aux, &mut d.mem);
	d.observe = observe::Observations::new(&envp, &loaded, aliases);
	d.exe = loaded.exe;
	d.dynamic = loaded.interpreter_path.is_some();
	if let Some(path) = loaded.interpreter_path {
		d.observe.library(Path::new(&path), Path::new(&path));
	}
	for (start, map) in &d.mem.maps {
		if let Some((path, off)) = &map.file {
			d.syms.note_map(path, *start, *off);
			if *off == 0 {
				d.heap.note_map(path, *start);
				d.observe.note_map(path, *start);
			}
		}
	}
	// SAFETY: scratch is installed on this thread and starts zeroed.
	let s = unsafe { &mut *state::state() };
	s.gpr[state::reg::RSP] = loaded.sp;
	s.rflags = 0x202;
	s.enter = state::swolesim_enter as *const () as u64;
	s.next = d.code_for(loaded.entry, 0);
	Dbt::reset_trace(s);
	s.dbt = Box::into_raw(Box::new(d));
	// SAFETY: the guest's initial context and code cache are live until the child exits.
	unsafe { state::swolesim_start() }
}

/// Run the guest for one job and parse its single-pass result.
pub(crate) fn count(job: &crate::Job, dir: &Path, cpu: usize, policy: &str) -> crate::Measured {
	let result = dir.join("counts.jsonl");
	std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
	let mut command = job.command();
	let layout = launch_layout(crate::launched(&command).keys().map(|name| name.as_os_str()));
	command
		.env_remove("SWOLE_SIM_BACKEND")
		.env_remove(crate::perf::COUNTERS)
		.env_remove(crate::perf::INHERIT)
		.env_remove(crate::perf::ITERATIONS)
		.env_remove("SWOLE_HEAP")
		.env(crate::ONE_CPU, "1");
	let launch = crate::Launch::new(&command, &job.owned, &[])?;
	let command = launch.command(&command);
	let output = run(&command, Some(&result), cpu, policy).map_err(|e| format!("{}: {e}", job.label))?;
	std::fs::write(dir.join("stdout"), &output.stdout).map_err(|e| e.to_string())?;
	std::fs::write(dir.join("stderr"), &output.stderr).map_err(|e| e.to_string())?;
	let stdout = String::from_utf8_lossy(&output.stdout);
	let Report {
		dumps,
		trace,
		evidence,
		libraries,
		enumerated,
		mut metadata,
		cache_partial,
		allocator_reaches,
		libc,
	} = serde_json::from_reader(std::fs::File::open(&result).map_err(|e| e.to_string())?)
		.map_err(|e| format!("cannot read {}: {e}", result.display()))?;
	let [dump] = dumps.as_slice() else {
		return Err(format!(
			"{}: SwoleSim expected one benchmark dump, got {}",
			job.label,
			dumps.len()
		));
	};
	if job.expect.as_deref() != Some(dump.name.as_str()) || dump.costs[0] == 0 {
		return Err(format!(
			"{}: SwoleSim measured nothing or measured the wrong benchmark {:?}",
			job.label, dump.name
		));
	}
	let costs = crate::callgrind::Costs(dump.costs);
	let mut details = costs.measures();
	let mut recorded = crate::recorded::parse(&stdout)?;
	details.extend(recorded.remove(&dump.name).unwrap_or_default());
	crate::recorded::distinct(&dump.name, &details)?;
	if let Some(name) = recorded.keys().next() {
		return Err(format!("{} recorded counts for unmeasured {name}", job.label));
	}
	let allocs = if !job.watched() {
		None
	} else if !allocator_reaches.ok_or_else(|| format!("{}: harness did not probe its global allocator", job.label))? {
		eprintln!(
			"swole: {}'s global allocator never reaches SwoleSim's libc hooks",
			job.label
		);
		Some(crate::heap::Allocs::Bypassed)
	} else {
		let setup = dump
			.heap
			.setup
			.ok_or_else(|| format!("{}: harness did not bracket its setup for SwoleSim", job.label))?;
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
	let functions = dump
		.functions
		.iter()
		.map(|((object, name), costs)| {
			(
				crate::callgrind::Function {
					name: name.clone(),
					object: object.clone(),
				},
				crate::callgrind::Costs(*costs),
			)
		})
		.collect();
	let libc = Some(crate::fingerprint::validate_libc_record(&libc)?);
	metadata.insert(layout);
	let mut inputs = crate::inputs::Trace {
		processes: 1,
		libraries,
		metadata,
		cache_partial,
		..Default::default()
	};
	inputs.parse(&trace, Some(&evidence))?;
	inputs.linked_library_path(launch.library_path_read().as_ref());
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
		inputs.environment_arrays.insert(hash.finalize().to_hex().to_string());
	}
	Ok(vec![crate::Found {
		name: dump.name.clone(),
		count: costs.ir(),
		threaded: false,
		libc,
		details,
		throughput: crate::metrics::Throughput::declared(&stdout)?.get(&dump.name).copied(),
		allocs,
		heap_input_error: None,
		functions,
		callers: Default::default(),
		stacks: Default::default(),
		inputs,
	}])
}

pub(crate) fn relist(
	discovered: &mut crate::cargo::Discovered,
	policy: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
	discovered.relist("SwoleSim", |command, label| {
		run(command, None, crate::sim_cpu()?, policy).map_err(|e| format!("{label}: {e}"))
	})
}

#[cfg(test)]
mod test;
