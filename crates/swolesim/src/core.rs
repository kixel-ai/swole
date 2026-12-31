//! SPIKE: a deterministic out-of-order reference core over the trace.
//!
//! The translator describes each guest instruction once, as an [`Op`], from `iced-x86`'s
//! `InstructionInfo`. When a block has replayed, [`Core::block`] schedules its instructions with
//! the cache and branch outcomes the simulator found for them. Everything is integer arithmetic on
//! the trace, so a count repeats wherever the trace does.
//!
//! The parameters come from published tables and are not fitted to hardware. Two omissions were
//! corrected after a first comparison showed them: vector loads had every load unit, and each
//! instruction line of straight-line code paid a whole miss, as if nothing prefetched it.

use iced_x86::{
	ConditionCode, FlowControl, Instruction, InstructionInfo, Mnemonic, OpAccess, OpKind, Register, RflagsBits,
};

use super::trace::Rw;

/// The reference core's fixed parameters.
struct Params {
	/// Fused uops dispatched per cycle.
	width: u32,
	/// Reorder buffer entries, in fused uops.
	rob: usize,
	/// Outstanding first-level misses.
	fills: usize,
	/// Store queue entries.
	stores: usize,
	/// Units per [`Port`] group.
	units: [u8; PORTS],
	/// Whether a 512-bit operation occupies its unit twice.
	split_512: bool,
}

/// `SWOLE_SPIKE_CORE=narrow` at build time selects the sensitivity check's 4-wide core.
const P: Params = if option_env!("SWOLE_SPIKE_CORE").is_some() {
	// Skylake-class.
	Params {
		width: 4,
		rob: 224,
		fills: 12,
		stores: 56,
		units: [0, 4, 1, 1, 2, 1, 3, 1, 2, 1, 1],
		split_512: false,
	}
} else {
	// Zen 5-class.
	Params {
		width: 8,
		rob: 448,
		fills: 16,
		stores: 64,
		units: [0, 6, 3, 1, 4, 2, 4, 2, 2, 1, 2],
		split_512: false,
	}
};

const L1_LATENCY: u64 = 4;
const VECTOR_LOAD: u64 = 3;
const FORWARD: u64 = 5;
/// Added to the first-level latency, as the flat formula's weights.
const L1_MISS: u64 = 10;
const LL_MISS: u64 = 100;
/// A sequential instruction line from the second level, at 32 bytes a cycle.
const STREAMED: u64 = 2;
/// From a mispredicted branch's resolution to its target's dispatch.
const REDIRECT: u64 = 13;

/// Port groups.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Port {
	/// Handled at rename: moves, zeroing idioms, no-ops.
	None,
	Alu,
	/// Integer multiply and other 3-cycle integer operations.
	Mul,
	/// The unpipelined integer divider.
	Div,
	Load,
	Store,
	/// Simple vector integer and logic.
	Vec,
	/// Vector shuffles and shifts.
	Shuffle,
	/// FP arithmetic, vector multiply, AES, and carry-less multiply.
	Fp,
	/// The unpipelined FP divider.
	FpDiv,
	/// Taken and not-taken branches.
	Branch,
}
const PORTS: usize = 11;

const FLAGS: u32 = 16;
const CF: u32 = 57;
const OF: u32 = 58;

/// One guest instruction as the core schedules it.
#[derive(Clone, Copy)]
pub struct Op {
	/// Registers its execution reads, writes, and forms addresses from, one bit each.
	reads: u64,
	writes: u64,
	addr: u64,
	latency: u8,
	/// Cycles it occupies its unit.
	busy: u8,
	port: Port,
	/// Uops it needs on `port`.
	uops: u8,
	/// Fused uops it dispatches.
	issue: u8,
	load: bool,
	/// A vector load, which takes longer to reach a register.
	vector: bool,
	/// Waits for everything before it and holds everything after it.
	serial: bool,
	/// An unconditional transfer.
	jump: bool,
}

/// One memory access or string operation of the block being replayed.
#[derive(Clone, Copy)]
struct Touch {
	instr: u16,
	rw: Rw,
	addr: u64,
	miss: u8,
}

fn bit(r: Register) -> u64 {
	let full = r.full_register();
	if full.is_gpr() {
		1 << (full.number() - Register::RAX.number())
	} else if r.is_vector_register() {
		1 << (17 + r.number())
	} else if r.is_k() {
		1 << (49 + r.number())
	} else if r.is_mm() || r.is_st() {
		1 << 59
	} else {
		0
	}
}

fn flags(bits: u32) -> u64 {
	let mut out = 0;
	if bits & RflagsBits::CF != 0 {
		out |= 1 << CF;
	}
	if bits & RflagsBits::OF != 0 {
		out |= 1 << OF;
	}
	if bits & (RflagsBits::SF | RflagsBits::ZF | RflagsBits::AF | RflagsBits::PF) != 0 {
		out |= 1 << FLAGS;
	}
	out
}

/// Port, latency, occupancy, and uops of `i`'s execution, without its memory accesses.
fn class(i: &Instruction, width: usize) -> (Port, u8, u8, u8) {
	use Mnemonic::*;
	let m = i.mnemonic();
	let name = format!("{m:?}").to_ascii_lowercase();
	let v = name.strip_prefix('v').unwrap_or(&name);
	let starts = |list: &[&str]| list.iter().any(|p| v.starts_with(p));
	let vector = (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n).is_vector_register());
	let mask = (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n).is_k());
	let shift_count = |n: u32| i.op_kind(n) == OpKind::Register;
	if !vector && !mask {
		return match m {
			Nop | Endbr64 | Endbr32 | Pause | Prefetchnta | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchw
			| Vzeroupper | Vzeroall | Leave | Push | Pop | Emms => (Port::None, 0, 0, 0),
			Imul | Mulx | Mul => (Port::Mul, if matches!(m, Imul) { 3 } else { 4 }, 1, if matches!(m, Imul) { 1 } else { 2 }),
			Pdep | Pext | Crc32 => (Port::Mul, 3, 1, 1),
			Div | Idiv => match i.op0_kind() {
				_ if width >= 8 => (Port::Div, 14, 7, 1),
				_ => (Port::Div, 12, 6, 1),
			},
			Lea => {
				let slow = i.memory_index() != Register::None
					&& (i.memory_index_scale() > 1 || i.memory_displacement64() != 0)
					&& i.memory_base() != Register::None;
				(Port::Alu, if slow { 2 } else { 1 }, 1, 1)
			}
			Shld | Shrd => (Port::Alu, 3, 1, 2),
			Rcl | Rcr => (Port::Alu, if shift_count(1) { 4 } else { 1 }, 1, 1),
			Bsf | Bsr => (Port::Alu, 3, 1, 1),
			Xchg | Xadd | Cmpxchg => (Port::Alu, 1, 1, 2),
			Cmpxchg8b | Cmpxchg16b => (Port::Alu, 3, 1, 8),
			_ if i.flow_control() != FlowControl::Next => (Port::Branch, 1, 1, 1),
			_ => (Port::Alu, 1, 1, 1),
		};
	}
	if !vector {
		return match m {
			Kortestb | Kortestw | Kortestd | Kortestq | Ktestb | Ktestw | Ktestd | Ktestq => (Port::Shuffle, 2, 1, 1),
			Kmovb | Kmovw | Kmovd | Kmovq => (Port::Vec, if gpr(i) { 3 } else { 1 }, 1, 1),
			Kaddb | Kaddw | Kaddd | Kaddq | Kunpckbw | Kunpckwd | Kunpckdq | Kshiftlb | Kshiftlw | Kshiftld
			| Kshiftlq | Kshiftrb | Kshiftrw | Kshiftrd | Kshiftrq => (Port::Shuffle, 3, 1, 1),
			_ => (Port::Vec, 1, 1, 1),
		};
	}
	// Moves to or from a general register cross register files.
	if gpr(i) {
		return match m {
			_ if starts(&["cvt"]) => (Port::Fp, 7, 1, 2),
			_ if starts(&["ucomis", "comis", "ptest", "test"]) => (Port::Fp, 5, 1, 1),
			_ if starts(&["pinsr", "pextr"]) => (Port::Shuffle, 4, 1, 2),
			_ if starts(&["pmovmsk", "movmsk"]) => (Port::Shuffle, 4, 1, 1),
			_ => (Port::Shuffle, 3, 1, 1),
		};
	}
	if starts(&["div"]) {
		let double = v.ends_with('d');
		return (Port::FpDiv, if double { 13 } else { 11 }, if double { 5 } else { 3 }, 1);
	}
	if starts(&["sqrt"]) {
		let double = v.ends_with('d');
		return (Port::FpDiv, if double { 21 } else { 15 }, if double { 9 } else { 5 }, 1);
	}
	if starts(&["aes"]) || starts(&["pclmul"]) || starts(&["pmadd52", "gf2p8mulb"]) {
		return (Port::Fp, 4, 1, 1);
	}
	if starts(&["sha256rnds2"]) {
		return (Port::Fp, 4, 4, 1);
	}
	if starts(&["sha256msg1", "sha1msg1", "sha1nexte", "sha1msg2"]) {
		return (Port::Fp, 2, 2, 1);
	}
	if starts(&["sha"]) && !starts(&["shuf"]) {
		return (Port::Fp, 4, 4, 1);
	}
	if starts(&["fmadd", "fmsub", "fnmadd", "fnmsub"]) {
		return (Port::Fp, 4, 1, 1);
	}
	if starts(&["pmul", "pmadd", "psadbw", "mpsadbw", "dbpsadbw", "pdp"]) {
		return (Port::Fp, 3, 1, 1);
	}
	if starts(&["mulp", "muls", "addp", "adds", "subp", "subs", "cvt", "round", "rndscale"]) {
		return (Port::Fp, 3, 1, 1);
	}
	if starts(&["hadd", "hsub", "phadd", "phsub", "dpp"]) {
		return (Port::Fp, 4, 1, 3);
	}
	if starts(&["ucomis", "comis", "ptest", "test"]) {
		return (Port::Fp, 5, 1, 1);
	}
	if starts(&["min", "max", "cmpp", "cmps"]) {
		return (Port::Fp, 2, 1, 1);
	}
	if starts(&["pcmpestr", "pcmpistr"]) {
		return (Port::Fp, 8, 3, 4);
	}
	if starts(&["pcompress", "compress", "pexpand", "expand", "pconflict"]) {
		return (Port::Shuffle, 4, 1, 2);
	}
	// Shuffles that cross 128-bit lanes.
	if starts(&["perm2", "permq", "permpd", "permd", "permps", "permb", "permw", "permi2", "permt2", "extracti", "extractf"])
		|| starts(&["inserti", "insertf1", "insertf3", "insertf6", "shufi", "shuff"])
		|| (starts(&["pbroadcast", "broadcast", "pmovzx", "pmovsx"]) && width >= 32)
	{
		return (Port::Shuffle, if width >= 32 { 3 } else { 1 }, 1, 1);
	}
	if starts(&[
		"psh", "pshuf", "shufp", "punpck", "unpck", "palign", "pack", "psl", "psr", "psll", "psrl", "psra", "pro",
		"insertps", "pblendvb", "pbroadcast", "broadcast", "pmovzx", "pmovsx", "pmov", "align", "permil", "movddup",
		"movshdup", "movsldup", "movhlps", "movlhps", "gf2p8", "pinsr", "pextr", "pmultishift", "popcnt",
	]) {
		return (Port::Shuffle, 1, 1, 1);
	}
	(Port::Vec, 1, 1, 1)
}

fn gpr(i: &Instruction) -> bool {
	(0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n).is_gpr())
}

/// Moves whose destination simply renames to their source.
fn eliminated(i: &Instruction) -> bool {
	use Mnemonic::*;
	let regs = i.op_count() == 2 && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register;
	let size = |r: Register| r.size() >= 4;
	regs && !i.has_op_mask()
		&& size(i.op0_register())
		&& match i.mnemonic() {
			Mov => true,
			Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Vmovaps | Vmovups | Vmovapd | Vmovupd | Vmovdqa
			| Vmovdqu | Vmovdqa32 | Vmovdqa64 | Vmovdqu8 | Vmovdqu16 | Vmovdqu32 | Vmovdqu64 => true,
			_ => false,
		}
}

/// Vector zeroing idioms, whose sources are no dependency.
fn zeroes(i: &Instruction) -> bool {
	use Mnemonic::*;
	let n = i.op_count();
	n >= 2
		&& i.op_kind(n - 1) == OpKind::Register
		&& i.op_kind(n - 2) == OpKind::Register
		&& i.op_register(n - 1) == i.op_register(n - 2)
		&& matches!(
			i.mnemonic(),
			Xor | Sub
				| Xorps | Xorpd | Pxor | Vxorps
				| Vxorpd | Vpxor | Vpxord
				| Vpxorq | Psubb | Psubw
				| Psubd | Psubq | Vpsubb
				| Vpsubw | Vpsubd | Vpsubq
		)
}

/// Describes `i`, which follows `previous` in its block.
pub fn describe(i: &Instruction, info: &InstructionInfo, previous: Option<&Instruction>) -> Op {
	let (mut reads, mut writes, mut addr) = (flags(i.rflags_read()), flags(i.rflags_modified()), 0);
	let mut width = 0;
	for n in 0..i.op_count() {
		if i.op_kind(n) == OpKind::Register {
			width = width.max(i.op_register(n).size());
		}
	}
	width = width.max(i.memory_size().size());
	let (mut load, mut store) = (false, false);
	for m in info.used_memory() {
		match m.access() {
			OpAccess::Read | OpAccess::CondRead => load = true,
			OpAccess::Write | OpAccess::CondWrite => store = true,
			OpAccess::ReadWrite | OpAccess::ReadCondWrite => (load, store) = (true, true),
			_ => continue,
		}
		addr |= bit(m.base()) | bit(m.index());
	}
	// The stack engine renames implicit stack pointer updates.
	let stack = i.is_stack_instruction();
	let mut data = 0;
	for n in 0..i.op_count() {
		if i.op_kind(n) == OpKind::Register {
			data |= bit(i.op_register(n));
		}
	}
	for used in info.used_registers() {
		let b = bit(used.register());
		let (r, w) = match used.access() {
			OpAccess::Read | OpAccess::CondRead => (true, false),
			OpAccess::Write => (false, true),
			// A write that can leave the old value merges it.
			OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite => (true, true),
			_ => (false, false),
		};
		if stack && b == bit(Register::RSP) {
			continue;
		}
		// A partial register write merges into the full one.
		let partial = w && used.register().is_gpr() && used.register().size() < 4;
		if (r && (addr & b == 0 || data & b != 0 || w)) || partial {
			reads |= b;
		}
		if w {
			writes |= b;
		}
	}
	let zero = zeroes(i);
	if zero {
		reads = 0;
	}
	let (mut port, mut latency, mut busy, mut uops) = class(i, width);
	if zero || eliminated(i) {
		(port, latency, busy, uops) = (Port::None, 0, 0, 0);
	}
	let vector = info.used_registers().iter().any(|r| r.register().is_vector_register());
	// A plain load or store only uses the load and store units.
	let plain = matches!(
		format!("{:?}", i.mnemonic()).to_ascii_lowercase().trim_start_matches('v'),
		"mov" | "movzx" | "movsx" | "movsxd" | "movaps" | "movups" | "movapd" | "movupd" | "movdqa" | "movdqu" | "lddqu"
			| "movdqa32" | "movdqa64" | "movdqu8" | "movdqu16" | "movdqu32" | "movdqu64"
			| "movd" | "movq" | "movss" | "movsd" | "movntdq" | "movntps" | "movnti" | "movbe"
			| "broadcastss" | "broadcastsd" | "broadcasti128" | "broadcastf128" | "pbroadcastd" | "pbroadcastq"
			| "broadcasti32x4" | "broadcasti64x2" | "broadcasti64x4"
	);
	if (load || store) && plain {
		(port, latency, busy, uops) = (Port::None, 0, 0, 0);
	}
	if width >= 64 && P.split_512 && port as u8 >= Port::Vec as u8 {
		busy *= 2;
	}
	let conditional = i.flow_control() == FlowControl::ConditionalBranch;
	// Compare and branch fuse.
	let fused = conditional
		&& i.condition_code() != ConditionCode::None
		&& previous.is_some_and(|p| {
			matches!(
				p.mnemonic(),
				Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Add | Mnemonic::Sub | Mnemonic::And | Mnemonic::Inc | Mnemonic::Dec
			)
		});
	let locked = i.has_lock_prefix() || (i.mnemonic() == Mnemonic::Xchg && store);
	let serial = locked
		|| matches!(
			i.mnemonic(),
			Mnemonic::Mfence | Mnemonic::Lfence | Mnemonic::Cpuid | Mnemonic::Syscall | Mnemonic::Rdtscp | Mnemonic::Xgetbv
		);
	if locked {
		latency = 18;
	}
	if fused {
		latency = 0;
	}
	Op {
		reads,
		writes,
		addr,
		latency,
		busy,
		port,
		uops,
		issue: if fused { 0 } else { uops.max(1) },
		load,
		vector,
		serial,
		jump: matches!(
			i.flow_control(),
			FlowControl::UnconditionalBranch
				| FlowControl::IndirectBranch
				| FlowControl::Return
				| FlowControl::Call
				| FlowControl::IndirectCall
		),
	}
}

const WINDOW: usize = 1 << 12;
const FORWARDS: usize = 1 << 10;

pub struct Core {
	/// When each register's value is ready.
	ready: [u64; 64],
	/// The cycle dispatching now, and how many fused uops it has taken.
	now: u64,
	slots: u32,
	/// When the newest instruction retired, which is the time so far.
	retired: u64,
	/// When each of the last `rob` fused uops retired.
	rob: Vec<u64>,
	head: usize,
	/// When each of the last `fills` misses, and `stores` stores, completed.
	fills: Vec<u64>,
	fill: usize,
	stores: Vec<u64>,
	store: usize,
	/// Per port group and cycle: the cycle and the units taken in it.
	taken: Vec<(u64, u8)>,
	/// The last store to each hashed 8-byte word, and when its data was ready.
	forwards: Vec<(u64, u64)>,
	touches: Vec<Touch>,
	reps: Vec<(u16, u64)>,
	/// Front-end stall the current block's instruction misses cost.
	stall: u64,
	/// The last instruction line that missed.
	fetched: u64,
	mispredicted: bool,
	branched: bool,
}

impl Core {
	pub fn new() -> Core {
		Core {
			ready: [0; 64],
			now: 0,
			slots: 0,
			retired: 0,
			rob: vec![0; P.rob],
			head: 0,
			fills: vec![0; P.fills],
			fill: 0,
			stores: vec![0; P.stores],
			store: 0,
			taken: vec![(0, 0); WINDOW * PORTS],
			forwards: vec![(0, 0); FORWARDS],
			touches: Vec::new(),
			reps: Vec::new(),
			stall: 0,
			fetched: 0,
			mispredicted: false,
			branched: false,
		}
	}

	/// Instruction `line` missed, in the last level too when `ll`. The line after the last to
	/// miss was already streaming in.
	pub fn fetch(&mut self, line: u64, ll: bool) {
		self.stall += if line == self.fetched.wrapping_add(1) { STREAMED } else { L1_MISS };
		self.stall += if ll { LL_MISS } else { 0 };
		self.fetched = line;
	}

	#[inline(always)]
	pub fn access(&mut self, instr: u16, addr: u64, rw: Rw, miss: u8) {
		self.touches.push(Touch { instr, rw, addr, miss });
	}

	/// A `REP` moved `bytes` in `count` iterations with these misses.
	pub fn rep(&mut self, instr: u16, scan: bool, count: u64, bytes: u64, l1: u64, ll: u64) {
		let work = if scan { count * 2 } else { bytes.div_ceil(32) };
		// The string engine streams its misses through the fill buffers.
		let misses = (l1 * L1_MISS + ll * LL_MISS) / P.fills as u64;
		self.reps.push((instr, 20 + work + misses));
	}

	pub fn mispredicted(&mut self) {
		self.mispredicted = true;
	}

	pub fn taken(&mut self) {
		self.branched = true;
	}

	/// The first cycle from `at` on with a free unit of `port`, reserved for `busy` cycles.
	#[inline(always)]
	fn reserve(&mut self, port: Port, at: u64, busy: u8) -> u64 {
		let units = P.units[port as usize];
		let mut at = at;
		loop {
			let slot = &mut self.taken[(at as usize & (WINDOW - 1)) * PORTS + port as usize];
			if slot.0 != at {
				// A later cycle's claim aliases this one, too far apart to contend.
				if slot.0 < at {
					*slot = (at, 1);
				}
				break;
			}
			if slot.1 < units {
				slot.1 += 1;
				break;
			}
			at += 1;
		}
		for k in 1..u64::from(busy) {
			let slot = &mut self.taken[((at + k) as usize & (WINDOW - 1)) * PORTS + port as usize];
			if slot.0 < at + k {
				*slot = (at + k, 1);
			} else if slot.0 == at + k {
				slot.1 = slot.1.saturating_add(1);
			}
		}
		at
	}

	#[inline(always)]
	fn after(&self, mut regs: u64, mut at: u64) -> u64 {
		while regs != 0 {
			at = at.max(self.ready[regs.trailing_zeros() as usize]);
			regs &= regs - 1;
		}
		at
	}

	/// When a miss from `at` completes, waiting for a free fill buffer.
	fn miss(&mut self, at: u64, level: u8) -> u64 {
		let done = at.max(self.fills[self.fill]) + L1_MISS + if level > 1 { LL_MISS } else { 0 };
		self.fills[self.fill] = done;
		self.fill = (self.fill + 1) % P.fills;
		done
	}

	/// Schedules the block that just replayed, returning the cycles it added.
	pub fn block(&mut self, ops: &[Op]) -> u64 {
		let before = self.retired;
		if self.stall > 0 {
			self.now += std::mem::take(&mut self.stall);
			self.slots = 0;
		}
		let touches = std::mem::take(&mut self.touches);
		let reps = std::mem::take(&mut self.reps);
		let mut touch = touches.iter().peekable();
		let mut rep = reps.iter().peekable();
		let mut resolved = 0;
		for (k, op) in ops.iter().enumerate() {
			for _ in 0..op.issue {
				if self.slots == P.width {
					self.now += 1;
					self.slots = 0;
				}
				let free = self.rob[self.head];
				if free > self.now {
					self.now = free;
					self.slots = 0;
				}
				self.slots += 1;
			}
			let mut start = self.now;
			if op.serial {
				start = start.max(self.retired);
			}
			let addressed = self.after(op.addr, start);
			let mut data = self.after(op.reads, start);
			let first = touch.clone();
			// Loads first, then execution, then stores.
			while let Some(t) = touch.next_if(|t| t.instr as usize == k) {
				if t.rw == Rw::Write || !op.load {
					continue;
				}
				let mut at = self.reserve(Port::Load, addressed, 1);
				// Vector loads have half the load units.
				if op.vector {
					at = self.reserve(Port::Load, at, 1);
				}
				let mut done = at + L1_LATENCY;
				if t.miss > 0 {
					done = self.miss(done, t.miss);
				}
				let (word, stored) = self.forwards[(t.addr >> 3) as usize & (FORWARDS - 1)];
				if word == t.addr >> 3 && stored + FORWARD > done {
					done = stored + FORWARD;
				}
				if op.vector {
					done += VECTOR_LOAD;
				}
				data = data.max(done);
			}
			let mut done = data;
			for _ in 0..op.uops {
				let mut at = data;
				// Shuffles and FP arithmetic run on a subset of the shared vector pipes.
				if matches!(op.port, Port::Shuffle | Port::Fp) {
					at = self.reserve(Port::Vec, at, 1);
				}
				let at = self.reserve(op.port, at, op.busy);
				done = done.max(at + u64::from(op.latency));
			}
			while let Some((_, cycles)) = rep.next_if(|r| r.0 as usize == k) {
				done += cycles;
				self.now = done;
				self.slots = 0;
			}
			for t in first.take_while(|t| t.instr as usize == k) {
				if t.rw != Rw::Write {
					continue;
				}
				// The store queue holds a store until its line is owned.
				let free = self.stores[self.store];
				let at = self.reserve(Port::Store, addressed.max(free), 1);
				let mut owned = at.max(done);
				if t.miss > 0 {
					owned = self.miss(owned, t.miss);
				}
				self.stores[self.store] = owned;
				self.store = (self.store + 1) % P.stores;
				self.forwards[(t.addr >> 3) as usize & (FORWARDS - 1)] = (t.addr >> 3, done);
				done = done.max(at + 1);
			}
			let mut writes = op.writes;
			while writes != 0 {
				self.ready[writes.trailing_zeros() as usize] = done;
				writes &= writes - 1;
			}
			self.retired = self.retired.max(done);
			for _ in 0..op.issue {
				self.rob[self.head] = self.retired;
				self.head = (self.head + 1) % P.rob;
			}
			if op.serial {
				self.now = done;
				self.slots = 0;
			}
			resolved = done;
		}
		if std::mem::take(&mut self.mispredicted) {
			self.now = self.now.max(resolved + REDIRECT);
			self.slots = 0;
		} else if self.branched || ops.last().is_some_and(|op| op.jump) {
			// One taken branch a cycle.
			self.now += 1;
			self.slots = 0;
		}
		self.branched = false;
		self.touches = touches;
		self.touches.clear();
		self.reps = reps;
		self.reps.clear();
		self.retired - before
	}
}

#[cfg(test)]
mod test;
