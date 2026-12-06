//! The dispatcher: every exit from translated code lands here, with the guest's registers in
//! [`State`], to translate and link, run a pinned instruction, a syscall, or a client request.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use crate::jit::{self, Exit, Jit, Special};
use crate::mem::{self, Mem};
use crate::sim::{Costs, EVENTS, Sim};
use crate::state::{self, State, reg, state};
use crate::symbols::Symbolizer;

pub type Cpuid = BTreeMap<(u32, u32), [u32; 4]>;

pub struct Dbt {
	pub jit: Jit,
	pub mem: Mem,
	pub sim: Sim,
	pub syms: Symbolizer,
	pub heap: crate::heap::Heap,
	pub mode: usize,
	pub cpuid: Cpuid,
	pub exe: String,
	pub out: Option<String>,
	rng: u64,
	tsc: u64,
	clock: u64,
	sigactions: HashMap<u64, [u64; 4]>,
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

static mut DBT: *mut Dbt = std::ptr::null_mut();

pub fn dbt() -> &'static mut Dbt {
	// SAFETY: set once before the guest starts; the DBT runs on one thread.
	unsafe { &mut *DBT }
}

/// The guest's pid and tid, the same every run.
const VPID: u64 = 4242;

impl Dbt {
	pub fn install(cpuid: Cpuid, out: Option<String>) {
		let d = Box::new(Dbt {
			jit: Jit::new(),
			mem: Mem::default(),
			sim: Sim::new(),
			syms: Symbolizer::default(),
			heap: Default::default(),
			mode: 0,
			cpuid,
			exe: String::new(),
			out,
			rng: 0x5157_0e51_7e57_0000,
			tsc: 1 << 32,
			clock: 1_700_000_000_000_000_000,
			sigactions: HashMap::new(),
			stats: Stats::default(),
			started: std::time::Instant::now(),
		});
		// SAFETY: single-threaded setup.
		unsafe { DBT = Box::into_raw(d) };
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
		if s.tsc_left == 0 {
			for i in 0..state::TSC_ENTRIES {
				self.tsc += 1 + self.next_random() % 4096;
				// SAFETY: the table is ours, TSC_ENTRIES long.
				unsafe { *(state::TSC as *mut u64).add(i as usize) = self.tsc };
			}
			s.tsc_left = state::TSC_ENTRIES;
			s.tsc_ptr = state::TSC;
		}
		s.tsc_left -= 1;
		// SAFETY: tsc_ptr is within the table while tsc_left was nonzero.
		let v = unsafe { *(s.tsc_ptr as *const u64) };
		s.tsc_ptr += 8;
		v
	}

	pub fn code_for(&mut self, key: u64, mode: usize) -> u64 {
		if let Some(c) = self.jit.blocks[mode].get(&key) {
			return *c;
		}
		let rip = key & !jit::BODY;
		if key == rip && mode == 1 {
			if let Some(f) = self.heap.hooks.get(&rip).copied() {
				let code = self.jit.translate_hook(rip, mode, f);
				self.jit.blocks[mode].insert(key, code);
				return code;
			}
		}
		let (start, map) = self.mem.find(rip).unwrap_or_else(|| panic!("guest jumped to unmapped {rip:#x}"));
		assert!(map.prot & libc::PROT_EXEC != 0, "guest jumped to non-executable {rip:#x} (mapped at {start:#x})");
		let len = (map.end - rip).min(4096) as usize;
		// SAFETY: [rip, rip + len) lies in a readable guest mapping.
		let bytes = unsafe { std::slice::from_raw_parts(rip as *const u8, len) };
		let code = self.jit.translate(rip, mode, bytes);
		self.jit.blocks[mode].insert(key, code);
		code
	}

	pub fn reset_trace(&mut self) {
		let s = state();
		s.trace_ptr = state::TRACE;
		s.blocks_left = state::TRACE_ENTRIES / jit::MAX_ENTRIES - 1;
	}

	/// Simulates what the trace buffer holds.
	pub fn drain(&mut self) {
		let s = state();
		let n = ((s.trace_ptr - state::TRACE) / 8) as usize;
		if n > 0 {
			let t = std::time::Instant::now();
			// SAFETY: translated code wrote n entries from TRACE.
			let trace = unsafe { std::slice::from_raw_parts(state::TRACE as *const u64, n) };
			self.sim.process(trace, &self.jit.events, &self.jit.infos);
			self.stats.sim_ns += t.elapsed().as_nanos() as u64;
		}
		self.reset_trace();
	}

	fn dump(&mut self, name: &str) {
		self.drain();
		self.stats.dumps += 1;
		let mut total = Costs::default();
		let mut funcs: HashMap<(String, String), Costs> = HashMap::new();
		let mut unsimulated = 0u64;
		let blocks: Vec<(usize, Costs)> = self.sim.block_costs(&self.jit.infos).collect();
		for (b, c) in blocks {
			total.add(&c);
			let info = &self.jit.infos[b];
			unsimulated += info.unsimulated as u64 * (c.0[0] / info.instrs as u64);
			let key = self.syms.lookup(&self.mem, info.addr);
			funcs.entry(key).or_default().add(&c);
		}
		let mut funcs: Vec<_> = funcs.into_iter().collect();
		funcs.sort_by(|a, b| b.1.0[0].cmp(&a.1.0[0]).then(a.0.cmp(&b.0)));
		let mut line = format!("{{\"name\":{},\"events\":{{", json(name));
		for (i, e) in EVENTS.iter().enumerate() {
			line += &format!("{}\"{e}\":{}", if i > 0 { "," } else { "" }, total.0[i]);
		}
		let h = &self.heap;
		line += &format!(
			"}},\"heap\":{{\"allocs\":{},\"bytes\":{},\"peak_live\":{},\"retained\":{},\"hook_calls\":{}}}",
			h.count, h.bytes, h.peak, h.live, h.calls
		);
		line += &format!(",\"unsimulated\":{unsimulated},\"functions\":[");
		for (i, ((obj, f), c)) in funcs.iter().enumerate() {
			line += &format!(
				"{}[{},{},{}]",
				if i > 0 { "," } else { "" },
				json(obj),
				json(f),
				c.0.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
			);
		}
		line += "]}\n";
		match &self.out {
			Some(path) => {
				let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
				f.write_all(line.as_bytes()).unwrap();
			}
			None => eprint!("{line}"),
		}
		self.sim.zero();
		self.heap.zero();
	}

	fn finish(&mut self, code: i32) -> ! {
		self.dump("Program termination");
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
}

fn json(s: &str) -> String {
	let mut o = String::from("\"");
	for c in s.chars() {
		match c {
			'"' => o += "\\\"",
			'\\' => o += "\\\\",
			c if (c as u32) < 0x20 => o += &format!("\\u{:04x}", c as u32),
			c => o.push(c),
		}
	}
	o + "\""
}

/// Called by `swolesim_enter` with the guest's state saved; leaves the code to resume in
/// `state().next`.
pub extern "C" fn dispatch() {
	let s = state();
	let d = dbt();
	let id = s.exit as usize;
	if d.mem.code_dropped {
		d.mem.code_dropped = false;
		// Exits from the block that brought us here may not be linked after this.
		d.jit.flush();
		if let Exit::Direct { target, .. } = d.jit.exits[id] {
			s.next = d.code_for(target, d.mode);
			return;
		}
	}
	match d.jit.exits[id] {
		Exit::IblMiss => {
			d.stats.ibl_miss += 1;
			let target = s.ibl_target;
			let code = d.code_for(target, d.mode);
			let idx = (target & 0xffff) as usize;
			d.heap.returned(target, &s.gpr);
			if d.heap.watching(target) {
				s.next = code;
				return;
			}
			// SAFETY: the IBL tables are ours, 2^16 entries each.
			unsafe {
				*(state::ibl_tags(d.mode) as *mut u64).add(idx) = target.wrapping_neg();
				*(state::ibl_codes(d.mode) as *mut u64).add(idx) = code;
			}
			s.next = code;
		}
		Exit::Direct { target, stub, mode } => {
			d.stats.direct += 1;
			assert_eq!(mode, d.mode);
			let code = d.code_for(target, mode);
			d.jit.link(stub, code);
			s.next = code;
		}
		Exit::Flush { resume } => {
			d.stats.flushes += 1;
			d.drain();
			s.next = resume;
		}
		Exit::Special { kind, next, mode } => {
			d.stats.special += 1;
			assert_eq!(mode, d.mode);
			special(d, s, kind, next);
			if d.mem.code_dropped {
				d.mem.code_dropped = false;
				d.jit.flush();
			}
			s.next = d.code_for(next, d.mode);
		}
	}
}

fn special(d: &mut Dbt, s: &mut State, kind: Special, next: u64) {
	let g = &mut s.gpr;
	match kind {
		Special::Syscall => {
			d.stats.syscalls += 1;
			let ret = syscall(d, s);
			let g = &mut s.gpr;
			g[reg::RAX] = ret as u64;
			g[reg::RCX] = next;
			g[reg::R11] = s.rflags;
		}
		Special::Cpuid => {
			let (leaf, sub) = (g[reg::RAX] as u32, g[reg::RCX] as u32);
			let r = d.cpuid.get(&(leaf, sub)).or_else(|| d.cpuid.get(&(leaf, 0))).copied().unwrap_or([0; 4]);
			g[reg::RAX] = r[0] as u64;
			g[reg::RBX] = r[1] as u64;
			g[reg::RCX] = r[2] as u64;
			g[reg::RDX] = r[3] as u64;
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
		Special::Client => client(d, s),
		Special::Heap(f) => {
			if let Some(ret) = d.heap.enter(f, &s.gpr) {
				// The return must miss the IBL so the dispatcher sees the result.
				let idx = (ret & 0xffff) as usize;
				// SAFETY: the IBL tables are ours, 2^16 entries each.
				unsafe {
					let tag = (state::ibl_tags(d.mode) as *mut u64).add(idx);
					if *tag == ret.wrapping_neg() {
						*tag = 0;
					}
				}
			}
		}
		Special::Trap => {
			let (start, _) = d.mem.find(next).unwrap_or((0, &mem::Map { end: 0, prot: 0, file: None }));
			panic!("guest trapped before {next:#x} (mapping at {start:#x})");
		}
	}
}

const CT: u64 = ((b'C' as u64) << 24) | ((b'T' as u64) << 16);

fn client(d: &mut Dbt, s: &mut State) {
	// SAFETY: the guest passes a pointer to six words in rax.
	let args = unsafe { *(s.gpr[reg::RAX] as *const [u64; 6]) };
	match args[0] {
		0x1001 => s.gpr[reg::RDX] = 1,
		x if x == CT + 1 => {
			d.drain();
			d.sim.zero();
			d.heap.zero();
		}
		x if x == CT + 3 || x == CT => {
			let name = if x == CT || args[1] == 0 {
				String::new()
			} else {
				// SAFETY: a NUL-terminated name in guest memory.
				unsafe { std::ffi::CStr::from_ptr(args[1] as *const libc::c_char) }.to_string_lossy().into_owned()
			};
			d.dump(&name);
		}
		x if x == CT + 4 => {
			d.reset_trace();
			d.mode = 1;
		}
		x if x == CT + 5 => {
			d.drain();
			d.mode = 0;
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

fn c_str(p: u64) -> String {
	if p == 0 {
		return String::new();
	}
	// SAFETY: a NUL-terminated guest path.
	unsafe { std::ffi::CStr::from_ptr(p as *const libc::c_char) }.to_string_lossy().into_owned()
}

fn fd_path(fd: i64) -> String {
	std::fs::read_link(format!("/proc/self/fd/{fd}"))
		.map(|p| p.to_string_lossy().into_owned())
		.unwrap_or_else(|_| format!("fd:{fd}"))
}

fn syscall(d: &mut Dbt, s: &mut State) -> i64 {
	let g = &s.gpr;
	let nr = g[reg::RAX];
	let a = [g[reg::RDI], g[reg::RSI], g[reg::RDX], g[10], g[8], g[9]];
	match nr as i64 {
		libc::SYS_mmap => mmap(d, a),
		libc::SYS_munmap => {
			let r = raw(nr, a);
			if r == 0 {
				d.mem.remove(a[0], a[0] + mem::up(a[1]));
			}
			r
		}
		libc::SYS_mprotect => {
			let r = raw(nr, a);
			if r == 0 {
				d.mem.protect(a[0], a[0] + mem::up(a[1]), a[2] as i32);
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
				// SAFETY: the guest's out pointer.
				unsafe { *(a[1] as *mut u64) = s.fs };
				0
			}
			_ => -(libc::EINVAL as i64),
		},
		libc::SYS_rt_sigaction => {
			let sig = a[0];
			if a[2] != 0 {
				let old = d.sigactions.get(&sig).copied().unwrap_or([0; 4]);
				// SAFETY: the guest's out pointer to a kernel sigaction.
				unsafe { *(a[2] as *mut [u64; 4]) = old };
			}
			if a[1] != 0 {
				// SAFETY: the guest's kernel sigaction. Recorded, never installed: a handler the
				// kernel ran would run untranslated guest code.
				let new = unsafe { *(a[1] as *const [u64; 4]) };
				d.sigactions.insert(sig, new);
			}
			0
		}
		libc::SYS_sigaltstack => {
			if a[1] != 0 {
				// SAFETY: the guest's out stack_t: ss_sp, ss_flags, ss_size.
				unsafe { *(a[1] as *mut [u64; 3]) = [0, libc::SS_DISABLE as u64, 0] };
			}
			0
		}
		libc::SYS_rseq => -(libc::ENOSYS as i64),
		libc::SYS_getpid | libc::SYS_gettid => VPID as i64,
		libc::SYS_set_tid_address => {
			raw(nr, a);
			VPID as i64
		}
		libc::SYS_tgkill => {
			// SAFETY: getpid and gettid cannot fail.
			let (pid, tid) = unsafe { (libc::getpid() as u64, libc::gettid() as u64) };
			raw(nr, [if a[0] == VPID { pid } else { a[0] }, if a[1] == VPID { tid } else { a[1] }, a[2], 0, 0, 0])
		}
		libc::SYS_kill | libc::SYS_tkill => {
			// SAFETY: getpid cannot fail.
			let pid = unsafe { libc::getpid() as u64 };
			raw(nr, [if a[0] == VPID { pid } else { a[0] }, a[1], 0, 0, 0, 0])
		}
		libc::SYS_getrandom => {
			for i in 0..a[1] {
				let v = d.next_random() as u8;
				// SAFETY: the guest's buffer of a[1] bytes.
				unsafe { *((a[0] + i) as *mut u8) = v };
			}
			a[1] as i64
		}
		libc::SYS_clock_gettime => {
			d.clock += 1000;
			// SAFETY: the guest's timespec.
			unsafe { *(a[1] as *mut [u64; 2]) = [d.clock / 1_000_000_000, d.clock % 1_000_000_000] };
			0
		}
		libc::SYS_gettimeofday => {
			d.clock += 1000;
			if a[0] != 0 {
				// SAFETY: the guest's timeval.
				unsafe { *(a[0] as *mut [u64; 2]) = [d.clock / 1_000_000_000, d.clock % 1_000_000_000 / 1000] };
			}
			0
		}
		libc::SYS_time => {
			d.clock += 1000;
			let t = d.clock / 1_000_000_000;
			if a[0] != 0 {
				// SAFETY: the guest's time_t.
				unsafe { *(a[0] as *mut u64) = t };
			}
			t as i64
		}
		libc::SYS_clock_nanosleep | libc::SYS_nanosleep => {
			let ts = if nr as i64 == libc::SYS_nanosleep { a[0] } else { a[2] };
			// SAFETY: the guest's timespec.
			let [sec, ns] = unsafe { *(ts as *const [u64; 2]) };
			d.clock += sec * 1_000_000_000 + ns;
			0
		}
		libc::SYS_sched_getaffinity => {
			// SAFETY: the guest's mask of a[1] bytes.
			unsafe {
				std::ptr::write_bytes(a[2] as *mut u8, 0, a[1] as usize);
				*(a[2] as *mut u8) = 1;
			}
			8
		}
		libc::SYS_readlink | libc::SYS_readlinkat => {
			let (path, buf, len) =
				if nr as i64 == libc::SYS_readlink { (a[0], a[1], a[2]) } else { (a[1], a[2], a[3]) };
			if c_str(path) == "/proc/self/exe" {
				let exe = d.exe.as_bytes();
				let n = exe.len().min(len as usize);
				// SAFETY: the guest's buffer of len bytes.
				unsafe { std::ptr::copy_nonoverlapping(exe.as_ptr(), buf as *mut u8, n) };
				n as i64
			} else {
				raw(nr, a)
			}
		}
		libc::SYS_open | libc::SYS_openat => {
			let path = c_str(if nr as i64 == libc::SYS_open { a[0] } else { a[1] });
			if path == "/proc/self/maps" {
				let maps = d.mem.proc_maps();
				// SAFETY: a fresh memfd holding the guest's own maps.
				unsafe {
					let fd = libc::memfd_create(c"maps".as_ptr(), 0);
					libc::write(fd, maps.as_ptr() as *const _, maps.len());
					libc::lseek(fd, 0, libc::SEEK_SET);
					fd as i64
				}
			} else {
				raw(nr, a)
			}
		}
		libc::SYS_clone | libc::SYS_clone3 | libc::SYS_fork | libc::SYS_vfork | libc::SYS_execve | libc::SYS_execveat => {
			panic!("swole-sim does not support syscall {nr} (threads, fork, exec)")
		}
		libc::SYS_rt_sigreturn => panic!("rt_sigreturn without signal delivery"),
		libc::SYS_exit_group | libc::SYS_exit => d.finish(a[0] as i32),
		_ => raw(nr, a),
	}
}

fn mmap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [addr, len, prot, flags, fd, off] = a;
	let (prot, flags, fd) = (prot as i32, flags as i32, fd as i32);
	if len == 0 {
		return -(libc::EINVAL as i64);
	}
	let len = mem::up(len);
	let anon = flags & libc::MAP_ANONYMOUS != 0;
	let fixed = flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0;
	let at = if fixed {
		addr
	} else {
		let (lo, hi) = if anon { (state::ANON, state::ANON_END) } else { (state::FILES, state::FILES_END) };
		match d.mem.gap(lo, hi, len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	};
	let mut f = flags & !(libc::MAP_FIXED | libc::MAP_32BIT | libc::MAP_GROWSDOWN);
	f |= if fixed && flags & libc::MAP_FIXED_NOREPLACE == 0 { libc::MAP_FIXED } else { libc::MAP_FIXED_NOREPLACE };
	// SAFETY: [at, at + len) is the guest's, free unless the guest asked for MAP_FIXED.
	let got = unsafe { libc::mmap(at as *mut _, len as usize, prot, f, fd, off as i64) };
	if got == libc::MAP_FAILED {
		return errno();
	}
	assert_eq!(got as u64, at, "mmap landed elsewhere");
	let file = (!anon).then(|| (fd_path(fd as i64), off));
	if let Some((path, off)) = &file {
		d.syms.note_map(path, at, *off);
		if *off == 0 {
			d.heap.note_map(path, at);
		}
	}
	d.mem.insert(at, at + len, prot, file);
	at as i64
}

fn mremap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [old, old_len, new_len, flags, _] = [a[0], mem::up(a[1]), mem::up(a[2]), a[3], a[4]];
	let Some((start, map)) = d.mem.find(old).map(|(s, m)| (s, m.clone())) else {
		return -(libc::EFAULT as i64);
	};
	assert_eq!(start, old, "mremap of part of a mapping");
	let grow_in_place = new_len <= old_len
		|| d.mem.find(old + old_len).is_none() && d.mem.gap(old + old_len, old + new_len, new_len - old_len).is_some();
	let to = if grow_in_place {
		old
	} else if flags & libc::MREMAP_MAYMOVE as u64 != 0 {
		let (lo, hi) = if map.file.is_none() { (state::ANON, state::ANON_END) } else { (state::FILES, state::FILES_END) };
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
			[old, old_len, new_len, (libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64, to, 0],
		)
	};
	if r < 0 {
		return r;
	}
	d.mem.remove(old, old + old_len);
	d.mem.insert(to, to + new_len, map.prot, map.file);
	to as i64
}

fn brk(d: &mut Dbt, want: u64) -> i64 {
	let m = &mut d.mem;
	if want < m.brk_start {
		return m.brk as i64;
	}
	let (old, new) = (mem::up(m.brk), mem::up(want));
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	if new > old {
		if mem::map_fixed(old, new - old, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).is_err() {
			return m.brk as i64;
		}
		// Coalesce with the heap so far.
		let start = m.find(old.saturating_sub(1)).filter(|(s, _)| *s >= m.brk_start).map_or(old, |(s, _)| s);
		m.insert(start, new, rw, None);
	} else if new < old {
		// SAFETY: the guest's own heap pages.
		unsafe { libc::munmap(new as *mut _, (old - new) as usize) };
		m.remove(new, old);
	}
	m.brk = want;
	want as i64
}
