//! swole-sim: a spike of a built-in same-ISA x86_64 DBT for `swole sim`.
//!
//! `swole-sim [--out FILE] [--cpuid FILE] [--dump-cpuid] [--instr-atstart] -- PROGRAM ARGS...`
//!
//! Loads PROGRAM at fixed addresses, runs it through a copy-through JIT, pins its clock,
//! randomness, pid, CPUID and address layout, and writes one JSON line for each Callgrind
//! `DUMP_STATS_AT` client request: the bracketed Callgrind events and each function's.

mod dispatch;
mod heap;
mod jit;
mod loader;
mod mem;
mod sim;
mod state;
mod symbols;

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

use dispatch::{Cpuid, Dbt, dbt};

/// The leaves describing the core a read ran on (caches, TLBs, power, topology), which differ
/// between a hybrid CPU's cores: `swole`'s fingerprint leaves them out, so the guest reads them
/// as zero.
const CORE_LEAVES: &[u32] = &[
	0x4, 0x6, 0xb, 0x10, 0x14, 0x16, 0x18, 0x1a, 0x1c, 0x1f, 0x23, 0x8000_0005, 0x8000_0006, 0x8000_001d, 0x8000_001e,
	0x8000_0026,
];

/// The host's CPUID, as `swole`'s fingerprint reads it: every leaf and its first 64 subleaves,
/// with the fields naming the core masked, and RDRAND and RDSEED hidden.
fn host_cpuid() -> Cpuid {
	use std::arch::x86_64::__cpuid_count;
	let mut t = Cpuid::new();
	for base in [0, 0x8000_0000u32] {
		let max = __cpuid_count(base, 0).eax;
		let max = if max < base { base } else { max.min(base + 0xff) };
		for leaf in base..=max {
			for sub in 0..64 {
				let mut r = __cpuid_count(leaf, sub);
				if CORE_LEAVES.contains(&leaf) {
					continue;
				}
				match leaf {
					1 => {
						r.ebx &= 0x00ff_ffff;
						r.ecx &= !(1 << 30);
					}
					7 if sub == 0 => r.ebx &= !(1 << 18),
					0xb | 0x1f | 0x8000_0026 => r.edx = 0,
					0x1a => r.eax = 0,
					0x8000_001e => (r.eax, r.ebx, r.ecx) = (0, r.ebx & !0xff, r.ecx & !0xff),
					_ => {}
				}
				t.insert((leaf, sub), [r.eax, r.ebx, r.ecx, r.edx]);
			}
		}
	}
	t
}

fn print_cpuid(t: &Cpuid) -> String {
	t.iter()
		.map(|((l, s), r)| format!("{l:08x}.{s:x} {:08x} {:08x} {:08x} {:08x}\n", r[0], r[1], r[2], r[3]))
		.collect()
}

fn read_cpuid(path: &str) -> Cpuid {
	let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
	let hex = |s: &str| u32::from_str_radix(s, 16).unwrap();
	text.lines()
		.filter(|l| !l.trim().is_empty())
		.map(|l| {
			let f: Vec<&str> = l.split_whitespace().collect();
			let (leaf, sub) = f[0].split_once('.').unwrap();
			((hex(leaf), hex(sub)), [hex(f[1]), hex(f[2]), hex(f[3]), hex(f[4])])
		})
		.collect()
}

fn fnv(s: &str) -> u64 {
	s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn map_region(addr: u64, len: u64, prot: i32) {
	// SAFETY: reserving fixed addresses nothing else uses; NOREPLACE fails rather than clobber.
	let got = unsafe {
		libc::mmap(
			addr as *mut _,
			len as usize,
			prot,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE | libc::MAP_NORESERVE,
			-1,
			0,
		)
	};
	assert_eq!(got as u64, addr, "cannot map {addr:#x}: {}", std::io::Error::last_os_error());
}

fn main() {
	let mut args = std::env::args_os().skip(1);
	let (mut out, mut cpuid_file, mut dump, mut atstart) = (None, None, false, false);
	let mut program = Vec::new();
	while let Some(a) = args.next() {
		match a.to_str() {
			Some("--out") => out = Some(args.next().unwrap().to_string_lossy().into_owned()),
			Some("--cpuid") => cpuid_file = Some(args.next().unwrap().to_string_lossy().into_owned()),
			Some("--dump-cpuid") => dump = true,
			Some("--instr-atstart") => atstart = true,
			Some("--") => {
				program.extend(args.by_ref());
				break;
			}
			_ => {
				program.push(a);
				program.extend(args.by_ref());
				break;
			}
		}
	}
	let cpuid = match &cpuid_file {
		Some(f) => read_cpuid(f),
		None => host_cpuid(),
	};
	let text = print_cpuid(&cpuid);
	if dump {
		print!("{text}");
		return;
	}
	eprintln!("swole-sim: guest CPUID fingerprint {:016x}", fnv(&text));
	assert!(!program.is_empty(), "usage: swole-sim [--out FILE] [--cpuid FILE] -- PROGRAM ARGS...");

	// The DBT's own SIGPIPE disposition is the guest's: Rust ignores it, the guest expects default.
	// SAFETY: resetting a disposition.
	unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };

	map_region(state::REGION, state::REGION_SIZE, libc::PROT_READ | libc::PROT_WRITE);
	map_region(state::CODE, state::CODE_SIZE, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC);

	let hwcap = cpuid.get(&(1, 0)).map_or(0, |r| r[3] as u64);
	let minsigstksz = cpuid.get(&(0xd, 0)).map_or(2048, |r| r[1] as u64 + 1024);
	Dbt::install(cpuid, out);
	let d = dbt();

	let argv: Vec<CString> = program.iter().map(|a| CString::new(a.as_bytes()).unwrap()).collect();
	let envp: Vec<CString> = std::env::vars_os()
		.map(|(k, v)| {
			let mut kv = k.as_bytes().to_vec();
			kv.push(b'=');
			kv.extend(v.as_bytes());
			CString::new(kv).unwrap()
		})
		.collect();
	let loaded = loader::load(
		&program[0].to_string_lossy(),
		&argv,
		&envp,
		loader::Auxv { hwcap, minsigstksz },
		&mut d.mem,
	);
	d.exe = loaded.exe.clone();
	let files: Vec<(u64, String, u64)> = d
		.mem
		.maps
		.iter()
		.filter_map(|(s, m)| m.file.as_ref().map(|(p, o)| (*s, p.clone(), *o)))
		.collect();
	for (s, p, o) in files {
		d.syms.note_map(&p, s, o);
		if o == 0 {
			d.heap.note_map(&p, s);
		}
	}

	let s = state::state();
	s.gpr = [0; 16];
	s.gpr[state::reg::RSP] = loaded.sp;
	s.rflags = 0x202;
	s.fs = 0;
	s.enter = state::swolesim_enter as *const () as u64;
	d.reset_trace();
	d.mode = atstart as usize;
	s.next = d.code_for(loaded.entry, d.mode);
	// SAFETY: the guest's state is laid out; this never returns.
	unsafe { state::swolesim_start() }
}
