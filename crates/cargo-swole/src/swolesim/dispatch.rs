//! The dispatcher: every exit from translated code lands here, with the guest's registers in
//! [`State`], to translate and link, run a pinned instruction, a syscall, or a client request.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::jit::{self, Exit, Jit, Special};
use super::mem::{self, Mem};
use super::observe::{self, Observations};
use super::sim::{Costs, Sim};
use super::state::{self, State, reg};
use super::symbols::Symbolizer;
use super::{Cpuid, Dump, Report};

struct VirtualFile {
	path: &'static str,
	len: usize,
}

pub struct Dbt {
	pub jit: Jit,
	pub mem: Mem,
	pub sim: Sim,
	pub syms: Symbolizer,
	pub heap: super::heap::Heap,
	pub observe: Observations,
	/// Each allocator hook's function, named once.
	hooked: HashMap<u64, u32>,
	pub mode: usize,
	pub cpuid: Cpuid,
	pub exe: String,
	pub dynamic: bool,
	allocator_reaches: Option<bool>,
	file_fds: HashSet<i32>,
	virtual_fds: HashMap<i32, VirtualFile>,
	out: Option<std::path::PathBuf>,
	dumps: Vec<Dump>,
	rng: u64,
	tsc: u64,
	clock: u64,
	sigactions: HashMap<u64, [u64; 4]>,
	sigmask: u64,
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

/// The guest's pid and tid, the same every run.
const VPID: u64 = 4242;

impl Dbt {
	pub fn new(cpuid: Cpuid, out: Option<std::path::PathBuf>, writable: u64) -> Self {
		Self {
			jit: Jit::new(writable),
			mem: Mem::default(),
			sim: Sim::new(),
			syms: Symbolizer::default(),
			heap: Default::default(),
			observe: Observations::default(),
			hooked: HashMap::new(),
			mode: 0,
			cpuid,
			exe: String::new(),
			dynamic: false,
			allocator_reaches: None,
			file_fds: HashSet::new(),
			virtual_fds: HashMap::new(),
			out,
			dumps: Vec::new(),
			rng: 0x5157_0e51_7e57_0000,
			tsc: 1 << 32,
			clock: 1_700_000_000_000_000_000,
			sigactions: HashMap::new(),
			sigmask: 0,
			stats: Stats::default(),
			started: std::time::Instant::now(),
		}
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
				unsafe { *((state::base() + state::TSC) as *mut u64).add(i as usize) = self.tsc };
			}
			s.tsc_left = state::TSC_ENTRIES;
			s.tsc_ptr = state::base() + state::TSC;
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
				let code = self.jit.translate_hook(rip, mode, hook);
				self.jit.blocks[mode].insert(key, code);
				return code;
			}
		}
		// W^X reprotection splits a code arena into separate mappings, and an instruction may
		// straddle two of them.
		let mut end = map.end;
		while end - rip < 4096 {
			match self.mem.find(end) {
				Some((s, m))
					if s == end
						&& m.prot & (libc::PROT_EXEC | libc::PROT_READ) == (libc::PROT_EXEC | libc::PROT_READ) =>
				{
					end = m.end
				}
				_ => break,
			}
		}
		let len = (end - rip).min(4096) as usize;
		// SAFETY: [rip, rip + len) lies in contiguous readable guest mappings.
		let bytes = unsafe { std::slice::from_raw_parts(rip as *const u8, len) };
		let code = self.jit.translate(rip, mode, bytes);
		if mode == 1 {
			let places = &mut self.sim.places;
			places.resize(self.jit.infos.len(), Default::default());
			*places.last_mut().expect("the block just translated") = self.syms.place(&self.mem, rip);
		}
		self.jit.blocks[mode].insert(key, code);
		code
	}

	pub fn reset_trace(s: &mut State) {
		s.trace_ptr = state::base() + state::TRACE;
		s.blocks_left = state::TRACE_ENTRIES / jit::MAX_ENTRIES - 1;
	}

	fn drop_translations(&mut self) {
		if !self.mem.dropped_code.is_empty() {
			for range in self.mem.dropped_code.drain(..) {
				self.heap.hooks.retain(|addr, _| !range.contains(addr));
				self.observe.hooks.retain(|addr, _| !range.contains(addr));
				self.hooked.retain(|addr, _| !range.contains(addr));
			}
			self.jit.flush();
		}
	}

	/// Simulates what the trace buffer holds.
	pub fn drain(&mut self, s: &mut State) {
		let start = state::base() + state::TRACE;
		let n = ((s.trace_ptr - start) / 8) as usize;
		if n > 0 {
			let t = std::time::Instant::now();
			// SAFETY: translated code wrote n entries from TRACE.
			let trace = unsafe { std::slice::from_raw_parts(start as *const u64, n) };
			self.observe
				.accesses(trace, &self.jit.events, &self.jit.infos, self.mode == 1);
			if self.mode == 1 {
				self.sim.process(trace, &self.jit.events, &self.jit.infos);
			}
			self.stats.sim_ns += t.elapsed().as_nanos() as u64;
		}
		Self::reset_trace(s);
	}

	fn dump(&mut self, s: &mut State, name: &str) {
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
			costs: total.0,
			heap: self.heap.counts.clone(),
			functions,
			calls,
			stacks,
			detail,
		});
		self.sim.zero();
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

	fn finish(&mut self, s: &mut State, code: i32) -> ! {
		self.drain(s);
		if code == 0
			&& let Some(out) = &self.out
		{
			let result = std::fs::File::create(out).expect("cannot create SwoleSim result");
			let (trace, evidence) = self.observe.output();
			let dumps = std::mem::take(&mut self.dumps);
			let libraries = std::mem::take(&mut self.observe.libraries);
			let metadata = std::mem::take(&mut self.observe.metadata);
			serde_json::to_writer(
				result,
				&Report {
					dumps,
					trace,
					evidence,
					libraries,
					enumerated: self.observe.enumerated,
					metadata,
					cache_partial: self.observe.cache_partial,
					allocator_reaches: self.allocator_reaches,
					libc: self.observe.libc.take().unwrap_or_else(|| {
						assert!(!self.dynamic, "cannot identify the guest's dynamically linked libc");
						"static".to_owned()
					}),
				},
			)
			.expect("cannot write SwoleSim result");
		}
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

/// Called by `swolesim_enter` with the guest's state saved; leaves the code to resume in
/// `state().next`.
pub extern "C" fn dispatch() {
	// SAFETY: the assembly saved the guest into this thread's context before calling us.
	let s = unsafe { &mut *state::state() };
	// SAFETY: the worker installed its owned dispatcher before entering guest code.
	let d = unsafe { &mut *s.dbt };
	let id = s.exit as usize;
	match d.jit.exits[id] {
		Exit::IblMiss => {
			d.stats.ibl_miss += 1;
			let target = s.ibl_target;
			let code = d.code_for(target, d.mode);
			let idx = (target & 0xffff) as usize;
			d.heap.returned(target, &s.gpr);
			if d.observe.returns_at(target, s.gpr[reg::RSP]) {
				d.drain(s);
				d.observe.returned(&s.gpr);
			}
			if d.heap.watching(target) || d.observe.watching(target) {
				s.next = code;
				return;
			}
			// SAFETY: the IBL tables are ours, 2^16 entries each.
			unsafe {
				*((state::base() + state::ibl_tags(d.mode)) as *mut u64).add(idx) = target.wrapping_neg();
				*((state::base() + state::ibl_codes(d.mode)) as *mut u64).add(idx) = code;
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
			d.drain(s);
			s.next = resume;
		}
		Exit::Special { kind, next, mode } => {
			d.stats.special += 1;
			assert_eq!(mode, d.mode);
			special(d, s, kind, next);
			d.drop_translations();
			s.next = d.code_for(next, d.mode);
		}
	}
}

fn special(d: &mut Dbt, s: &mut State, kind: Special, next: u64) {
	let g = &mut s.gpr;
	match kind {
		Special::Syscall => {
			d.stats.syscalls += 1;
			let ret = syscall(d, s, next);
			let g = &mut s.gpr;
			g[reg::RAX] = ret as u64;
			g[reg::RCX] = next;
			g[reg::R11] = s.rflags;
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
			assert_eq!(g[reg::RCX] as u32, 0, "unsupported XGETBV register");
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
				let callers = crate::sites::CALLERS + usize::from(f == super::heap::Fn::Realloc);
				std::iter::once(entry)
					.chain(d.sim.stack().into_iter().take(callers))
					.collect()
			});
			if let Some(ret) = d.heap.enter(f, &s.gpr, stack) {
				unlink_return(d.mode, ret);
			}
		}
		Special::Environment(call) => {
			d.drain(s);
			if let Some(ret) = d.observe.enter(call, &s.gpr, d.mode == 1) {
				unlink_return(d.mode, ret);
			}
		}
		Special::Trap => {
			let (start, _) = d.mem.find(next).unwrap_or((
				0,
				&mem::Map {
					end: 0,
					prot: 0,
					file: None,
				},
			));
			panic!("guest trapped before {next:#x} (mapping at {start:#x})");
		}
	}
}

// A pending hook needs to see the call's return even if translated code already knows its target.
fn unlink_return(mode: usize, target: u64) {
	let idx = (target & 0xffff) as usize;
	// SAFETY: this slot is in the active mode's indirect branch table.
	unsafe {
		let tag = ((state::base() + state::ibl_tags(mode)) as *mut u64).add(idx);
		if *tag == target.wrapping_neg() {
			*tag = 0;
		}
	}
}

const CT: u64 = ((b'C' as u64) << 24) | ((b'T' as u64) << 16);

fn client(d: &mut Dbt, s: &mut State, next: u64) {
	// Four rotations followed by xchg rbx, rbx, the Valgrind client request preamble.
	const MAGIC: [u8; 19] = [
		0x48, 0xc1, 0xc7, 3, 0x48, 0xc1, 0xc7, 13, 0x48, 0xc1, 0xc7, 61, 0x48, 0xc1, 0xc7, 51, 0x48, 0x87, 0xdb,
	];
	let start = next - MAGIC.len() as u64;
	if !d.mem.covers(start, next) {
		return;
	}
	// SAFETY: the bytes lie within the guest's mapped code.
	if unsafe { *(start as *const [u8; MAGIC.len()]) } != MAGIC {
		return;
	}
	let args = s.gpr[reg::RAX];
	assert!(d.mem.covers(args, args + 48), "client request outside guest memory");
	// SAFETY: the guest passes six words in its mapped memory.
	let args = unsafe { (args as *const [u64; 6]).read_unaligned() };
	match args[0] {
		0x1001 => s.gpr[reg::RDX] = 1,
		0x5357_0001 => d.heap.setup(),
		0x5357_0002 => d.heap.sampler(args[1] as i64),
		0x5357_0003 => s.gpr[reg::RDX] = 1,
		0x5357_0004 => d.allocator_reaches = Some(d.heap.contains(args[1])),
		x if x == CT + 1 => {
			d.drain(s);
			d.sim.zero();
		}
		x if x == CT + 3 || x == CT => {
			let name = if x == CT || args[1] == 0 {
				String::new()
			} else {
				// SAFETY: a NUL-terminated name in guest memory.
				unsafe { std::ffi::CStr::from_ptr(args[1] as *const libc::c_char) }
					.to_string_lossy()
					.into_owned()
			};
			d.dump(s, &name);
		}
		x if x == CT + 4 => {
			d.drain(s);
			d.heap.start();
			d.sim.unwind();
			d.mode = 1;
		}
		x if x == CT + 5 => {
			d.drain(s);
			d.heap.stop();
			d.sim.unwind();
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

fn path_bytes(mem: &Mem, p: u64) -> &[u8] {
	if p == 0 {
		return b"";
	}
	let (_, map) = mem.find(p).expect("pathname outside guest memory");
	assert!(map.prot & libc::PROT_READ != 0, "unreadable guest pathname");
	let len = (map.end - p).min(libc::PATH_MAX as u64) as usize;
	// SAFETY: these bytes are in the guest's readable mapping.
	let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, len) };
	std::ffi::CStr::from_bytes_until_nul(bytes)
		.expect("unterminated guest pathname")
		.to_bytes()
}

fn syscall(d: &mut Dbt, s: &mut State, next: u64) -> i64 {
	let g = &s.gpr;
	let nr = g[reg::RAX];
	let a = [g[reg::RDI], g[reg::RSI], g[reg::RDX], g[10], g[8], g[9]];
	match nr as i64 {
		libc::SYS_mmap => mmap(d, a),
		libc::SYS_munmap => {
			assert!(d.mem.covers(a[0], a[0] + mem::up(a[1])), "munmap outside guest memory");
			let r = raw(nr, a);
			if r == 0 {
				d.mem.remove(a[0], a[0] + mem::up(a[1]));
			}
			r
		}
		libc::SYS_mprotect => {
			assert!(
				d.mem.covers(a[0], a[0] + mem::up(a[1])),
				"mprotect outside guest memory"
			);
			// The guest's code runs from translations alone, so its pages never execute.
			let r = raw(nr, [a[0], a[1], a[2] & !(libc::PROT_EXEC as u64), 0, 0, 0]);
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
		libc::SYS_set_tid_address => VPID as i64,
		libc::SYS_tgkill
		| libc::SYS_kill
		| libc::SYS_tkill
		| libc::SYS_rt_sigqueueinfo
		| libc::SYS_rt_tgsigqueueinfo
		| libc::SYS_rt_sigreturn => panic!("unsupported signal delivery (syscall {nr})"),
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
			let (ts, absolute) = if nr as i64 == libc::SYS_nanosleep {
				(a[0], false)
			} else {
				assert!(matches!(a[1], 0 | 1), "unsupported clock_nanosleep flags {}", a[1]);
				(a[2], a[1] == libc::TIMER_ABSTIME as u64)
			};
			// SAFETY: the guest's timespec.
			let [sec, ns] = unsafe { (ts as *const [u64; 2]).read_unaligned() };
			let Some(nanos) = sec.checked_mul(1_000_000_000).and_then(|sec| sec.checked_add(ns)) else {
				return -(libc::EINVAL as i64);
			};
			if ns >= 1_000_000_000 {
				return -(libc::EINVAL as i64);
			}
			d.clock = if absolute {
				d.clock.max(nanos)
			} else {
				d.clock.checked_add(nanos).expect("guest clock overflow")
			};
			0
		}
		libc::SYS_sched_getaffinity => {
			if !matches!(a[0], 0 | VPID) {
				return -(libc::ESRCH as i64);
			}
			if a[1] < 8 || !a[1].is_multiple_of(8) {
				return -(libc::EINVAL as i64);
			}
			// SAFETY: the guest's mask of a[1] bytes.
			unsafe {
				std::ptr::write_bytes(a[2] as *mut u8, 0, a[1] as usize);
				*(a[2] as *mut u8) = 1;
			}
			8
		}
		libc::SYS_poll => {
			assert_eq!(a[2], 0, "unsupported blocking poll");
			assert!(a[1] <= 3, "unsupported poll descriptor count");
			let len = a[1] as usize * std::mem::size_of::<libc::pollfd>();
			assert!(
				len == 0 || d.mem.covers(a[0], a[0] + len as u64),
				"poll outside guest memory"
			);
			for i in 0..a[1] as usize {
				// SAFETY: pollfd lies in the guest's buffer. poll permits unaligned buffers.
				let p = unsafe { (a[0] as *mut libc::pollfd).add(i) };
				let mut fd = unsafe { p.read_unaligned() };
				assert!(
					fd.fd >= 0 && fd.fd <= 2 && fd.events == 0,
					"unsupported poll event or descriptor"
				);
				fd.revents = 0;
				unsafe { p.write_unaligned(fd) };
			}
			0
		}
		libc::SYS_readlink | libc::SYS_readlinkat => {
			let (dir, ptr, buf, len, call) = if nr as i64 == libc::SYS_readlink {
				(libc::AT_FDCWD, a[0], a[1], a[2], "readlink")
			} else {
				(a[0] as i32, a[1], a[2], a[3], "readlinkat")
			};
			let name = path_bytes(&d.mem, ptr);
			if name == b"/proc/self/exe" {
				assert!(d.mode == 0, "its measured call called {call} on /proc/self/exe");
				if len == 0 {
					return -(libc::EINVAL as i64);
				}
				let exe = d.exe.as_bytes();
				let n = exe.len().min(len as usize);
				d.observe.unreplayed(blake3::hash(&exe[..n]));
				// SAFETY: the guest's buffer of len bytes.
				unsafe { std::ptr::copy_nonoverlapping(exe.as_ptr(), buf as *mut u8, n) };
				n as i64
			} else {
				let path = d.observe.path(dir, name);
				assert!(d.mode == 0, "its measured call called {call} on {}", path.display());
				let ret = raw(nr, a);
				// SAFETY: a successful readlink wrote exactly ret bytes to the guest's buffer.
				let target = if ret > 0 {
					unsafe { std::slice::from_raw_parts(buf as *const u8, ret as usize) }
				} else {
					b""
				};
				if ret > 0 && (path.starts_with("/proc") || ret as u64 == len) {
					d.observe.unreplayed(blake3::hash(target));
				}
				d.observe.file(false, call, ret, 0, &path, target);
				ret
			}
		}
		libc::SYS_open | libc::SYS_openat => {
			let (dir, ptr, flags, call) = if nr as i64 == libc::SYS_open {
				(libc::AT_FDCWD, a[0], a[1] as i32, "open")
			} else {
				(a[0] as i32, a[1], a[2] as i32, "openat")
			};
			let name = path_bytes(&d.mem, ptr);
			assert!(
				flags & (libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC | libc::O_TMPFILE & !libc::O_DIRECTORY) == 0,
				"unsupported writable guest open"
			);
			if name == b"/proc/self/maps" {
				assert!(d.mode == 0, "its measured call read /proc/self/maps");
				let maps = d.mem.proc_maps();
				virtual_file(d, "/proc/self/maps", maps.as_bytes())
			} else if matches!(name, b"/proc/self/cgroup" | b"/proc/thread-self/cgroup") {
				virtual_file(d, "/proc/self/cgroup", b"")
			} else {
				let path = d.observe.path(dir, name);
				assert!(d.mode == 0, "its measured call called {call} on {}", path.display());
				let ret = raw(nr, a);
				d.observe.open(false, call, ret, flags, &path);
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
			let name = path_bytes(&d.mem, ptr);
			if name.is_empty()
				&& flags & libc::AT_EMPTY_PATH != 0
				&& let Some(file) = d.virtual_fds.get(&dir)
			{
				assert!(
					d.mode == 0 || file.path == "/proc/self/cgroup",
					"its measured call statted {}",
					file.path
				);
				return virtual_stat(file, output, call == "statx");
			}
			let path = d.observe.path(dir, name);
			assert!(d.mode == 0, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			let mask = (a[3] as i32).to_string();
			let detail = if call == "statx" { mask.as_bytes() } else { b"" };
			let line = d.observe.file(false, call, ret, flags, &path, detail);
			if ret == 0 {
				let extended;
				let legacy;
				let snapshot: &[u8] = if call == "statx" {
					// SAFETY: statx succeeded and wrote to the guest's buffer.
					extended = unsafe { crate::reuse::stat::extended(output as *const _, a[3] as u32) }
						.expect("unsupported fields returned by statx");
					&extended
				} else {
					// SAFETY: stat succeeded and wrote to the guest's buffer.
					legacy = unsafe { crate::reuse::stat::legacy(output as *const _) };
					&legacy
				};
				d.observe.stat_value(next, call == "statx", output);
				if name.is_empty() && flags & libc::AT_EMPTY_PATH != 0 {
					d.observe.descriptor(line, dir, &path);
				} else {
					d.observe.stat(line, snapshot);
				}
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
			let path = d.observe.path(dir, path_bytes(&d.mem, ptr));
			assert!(d.mode == 0, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe
				.file(false, call, ret, flags, &path, mode.to_string().as_bytes());
			ret
		}
		libc::SYS_getdents64 => {
			let fd = a[0] as i32;
			let path = observe::fd_path(fd);
			assert!(d.mode == 0, "its measured call called getdents64 on {}", path.display());
			assert!(
				d.file_fds.contains(&fd),
				"getdents64 on an unobserved guest descriptor {fd}"
			);
			let ret = raw(nr, a);
			d.observe.file(false, "getdents64", ret, 0, &path, b"");
			if ret > 0 {
				// SAFETY: getdents64 succeeded and returned this much of the guest buffer.
				let entries = unsafe { std::slice::from_raw_parts(a[1] as *const u8, ret as usize) };
				d.observe.unreplayed(blake3::hash(entries));
			}
			ret
		}
		libc::SYS_prlimit64 => {
			assert!(
				matches!(a[0], 0 | VPID) && a[1] == libc::RLIMIT_STACK as u64 && a[2] == 0,
				"unsupported prlimit64 query or modification"
			);
			if a[3] != 0 {
				// SAFETY: prlimit64 is querying the stack limit into the guest's rlimit64.
				unsafe { (a[3] as *mut [u64; 2]).write_unaligned([state::STACK_SIZE, state::STACK_SIZE]) };
			}
			0
		}
		libc::SYS_uname => {
			assert!(d.mode == 0, "its measured call called uname");
			let ret = raw(nr, a);
			let bytes = if ret == 0 {
				// SAFETY: uname succeeded and wrote a fully initialized utsname.
				unsafe { std::slice::from_raw_parts(a[0] as *const u8, std::mem::size_of::<libc::utsname>()) }
			} else {
				b""
			};
			let hash = crate::inputs::traced_hash(bytes);
			d.observe.file(false, "uname", ret, 0, std::path::Path::new(&hash), b"");
			ret
		}
		libc::SYS_getcwd => {
			assert!(d.mode == 0, "its measured call called getcwd");
			let ret = raw(nr, a);
			let path = if ret > 0 {
				// SAFETY: getcwd succeeded and terminated the path.
				unsafe { std::ffi::CStr::from_ptr(a[0] as *const _) }.to_bytes()
			} else {
				b"?"
			};
			d.observe.file(
				false,
				"getcwd",
				ret,
				0,
				std::path::Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path)),
				b"",
			);
			ret
		}
		libc::SYS_getrusage => panic!("unsupported host resource usage query (getrusage)"),
		libc::SYS_close => {
			d.file_fds.remove(&(a[0] as i32));
			d.virtual_fds.remove(&(a[0] as i32));
			raw(nr, a)
		}
		libc::SYS_read | libc::SYS_pread64 | libc::SYS_lseek => {
			let fd = a[0] as i32;
			if let Some(file) = d.virtual_fds.get(&fd) {
				assert!(
					d.mode == 0 || file.path == "/proc/self/cgroup",
					"its measured call read {}",
					file.path
				);
			} else {
				let path = observe::fd_path(fd);
				assert!(d.mode == 0, "its measured call read {}", path.display());
				assert!(
					d.file_fds.contains(&fd),
					"read from an unobserved guest descriptor {fd}"
				);
				assert!(!observe::pseudo(&path), "unpinned guest read from {}", path.display());
			}
			raw(nr, a)
		}
		libc::SYS_clone | libc::SYS_clone3 | libc::SYS_fork | libc::SYS_vfork => {
			panic!("unsupported thread or process creation (syscall {nr})")
		}
		libc::SYS_execve | libc::SYS_execveat => panic!("unsupported execve (syscall {nr})"),
		libc::SYS_exit_group | libc::SYS_exit => d.finish(s, a[0] as i32),
		libc::SYS_getuid | libc::SYS_geteuid | libc::SYS_getgid | libc::SYS_getegid => 1000,
		libc::SYS_write | libc::SYS_writev => {
			assert!(matches!(a[0], 1 | 2), "unsupported write to guest descriptor {}", a[0]);
			raw(nr, a)
		}
		libc::SYS_fcntl => {
			assert!(d.mode == 0, "its measured call queried descriptor {}", a[0]);
			assert_eq!(a[1], libc::F_GETFD as u64, "unsupported fcntl operation {}", a[1]);
			raw(nr, a)
		}
		libc::SYS_ioctl => match a[1] {
			libc::TCGETS | libc::TIOCGWINSZ => -(libc::ENOTTY as i64),
			_ => panic!("unsupported ioctl request {:#x}", a[1]),
		},
		libc::SYS_set_robust_list | libc::SYS_sched_yield => 0,
		libc::SYS_madvise => {
			// Glibc probes MADV_GUARD_INSTALL before falling back to mprotect for guard pages.
			const MADV_GUARD_INSTALL: i32 = 102;
			let advice = a[2] as i32;
			// A guest cannot fork, so the kernel cannot implement this advice for it.
			if advice < 0 || matches!(advice, libc::MADV_WIPEONFORK | MADV_GUARD_INSTALL) {
				return -(libc::EINVAL as i64);
			}
			assert!(d.mem.covers(a[0], a[0] + mem::up(a[1])), "madvise outside guest memory");
			assert_eq!(advice, libc::MADV_DONTNEED, "unsupported madvise advice {advice}");
			let end = a[0] + mem::up(a[1]);
			assert!(
				d.mem
					.maps
					.range(..end)
					.all(|(_, map)| map.end <= a[0] || map.file.is_none()),
				"unsupported madvise on a file mapping"
			);
			let r = raw(nr, a);
			if r == 0 {
				// Discarded code reads back as zeros, so its translations are stale.
				d.mem.discard(a[0], end);
			}
			r
		}
		libc::SYS_futex if a[1] & libc::FUTEX_CMD_MASK as u64 == libc::FUTEX_WAKE as u64 => 0,
		libc::SYS_rt_sigprocmask => {
			if a[3] != 8 {
				return -(libc::EINVAL as i64);
			}
			let old = d.sigmask;
			if a[1] != 0 {
				// SAFETY: the guest passes its kernel sigset_t as an eight-byte word.
				let mask = unsafe { (a[1] as *const u64).read_unaligned() };
				d.sigmask = match a[0] as i32 {
					libc::SIG_BLOCK => old | mask,
					libc::SIG_UNBLOCK => old & !mask,
					libc::SIG_SETMASK => mask,
					_ => return -(libc::EINVAL as i64),
				} & !((1 << (libc::SIGSTOP - 1)) | (1 << (libc::SIGKILL - 1)));
			}
			if a[2] != 0 {
				// SAFETY: the guest's output sigset_t is an eight-byte word.
				unsafe { (a[2] as *mut u64).write_unaligned(old) };
			}
			0
		}
		_ => panic!("unsupported syscall {nr}"),
	}
}

fn virtual_file(d: &mut Dbt, path: &'static str, contents: &[u8]) -> i64 {
	// SAFETY: the memfd belongs to the guest. The byte slice is live for write.
	unsafe {
		let fd = libc::memfd_create(c"swolesim-guest-file".as_ptr(), libc::MFD_CLOEXEC);
		assert!(fd >= 0, "cannot create {path}");
		assert_eq!(
			libc::write(fd, contents.as_ptr() as *const _, contents.len()),
			contents.len() as isize
		);
		assert_eq!(libc::lseek(fd, 0, libc::SEEK_SET), 0);
		d.virtual_fds.insert(
			fd,
			VirtualFile {
				path,
				len: contents.len(),
			},
		);
		fd as i64
	}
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
	let len = mem::up(len);
	let anon = flags & libc::MAP_ANONYMOUS != 0;
	assert!(
		anon || flags & libc::MAP_TYPE == libc::MAP_PRIVATE,
		"unsupported shared file mapping"
	);
	assert!(
		anon || d.mode == 0,
		"its measured call mapped {}",
		observe::fd_path(fd).display()
	);
	if !anon {
		let path = observe::fd_path(fd);
		assert!(d.file_fds.contains(&fd), "mmap of an unobserved guest descriptor {fd}");
		assert!(!observe::pseudo(&path), "unpinned guest mmap of {}", path.display());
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
	let replace = fixed && flags & libc::MAP_FIXED_NOREPLACE == 0 && d.mem.covers(at, at + len);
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
	d.mem.insert(at, at + len, prot, file.clone());
	d.drop_translations();
	if let Some((path, off)) = &file {
		if prot & libc::PROT_EXEC != 0 {
			d.observe.library(
				std::path::Path::new(path),
				std::path::Path::new(&format!("/proc/self/fd/{fd}")),
			);
		}
		d.syms.note_map(path, at, *off);
		if *off == 0 {
			d.heap.note_map(path, at);
			d.observe.note_map(path, at);
		}
	}
	at as i64
}

fn mremap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [old, old_len, new_len, flags, _] = [a[0], mem::up(a[1]), mem::up(a[2]), a[3], a[4]];
	let Some((start, map)) = d.mem.find(old).map(|(s, m)| (s, m.clone())) else {
		return -(libc::EFAULT as i64);
	};
	assert_eq!(start, old, "mremap of part of a mapping");
	assert_eq!(map.end, old + old_len, "mremap across guest mapping boundaries");
	assert!(map.prot & libc::PROT_EXEC == 0, "mremap of guest code is unsupported");
	assert!(flags & !(libc::MREMAP_MAYMOVE as u64) == 0, "unsupported mremap flags");
	let grow_in_place = new_len <= old_len
		|| d.mem.find(old + old_len).is_none() && d.mem.gap(old + old_len, old + new_len, new_len - old_len).is_some();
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
		if mem::map_new(old, new - old, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).is_err() {
			return m.brk as i64;
		}
		// Coalesce with the heap so far.
		let start = m
			.find(old.saturating_sub(1))
			.filter(|(s, _)| *s >= m.brk_start)
			.map_or(old, |(s, _)| s);
		m.insert(start, new, rw, None);
	} else if new < old {
		// SAFETY: the guest's own heap pages.
		unsafe { libc::munmap(new as *mut _, (old - new) as usize) };
		m.remove(new, old);
	}
	m.brk = want;
	want as i64
}
