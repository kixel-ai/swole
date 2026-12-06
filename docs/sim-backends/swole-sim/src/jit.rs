//! The copy-through translator: guest blocks copied into a code cache, control flow redirected
//! through linkable exit stubs and an indirect branch lookup, and, in the instrumented cache,
//! each block, data access and branch outcome appended to the trace buffer, flag-free.

use std::collections::HashMap;

use iced_x86::{
	Code, ConditionCode, Decoder, DecoderOptions, Encoder, FlowControl, Instruction, InstructionInfoFactory,
	MemoryOperand, Mnemonic, OpAccess, OpKind, Register,
};

use crate::state::{self, slot};

/// Instructions in a block at most.
const MAX_INSTRS: usize = 48;
/// Trace entries one block may write at most, which sizes the flush budget.
pub const MAX_ENTRIES: u64 = 64;

#[derive(Clone, Copy, Debug)]
pub enum Special {
	Syscall,
	Cpuid,
	Rdtsc,
	Rdtscp,
	/// The destination register's number and width in bytes.
	Rdrand(usize, u32),
	Rdseed(usize, u32),
	Client,
	/// An instruction that faults or traps natively.
	Trap,
	/// An allocator entry point, before its first instruction.
	Heap(crate::heap::Fn),
}

/// Marks a guest address as the body of a hooked entry point, past its hook.
pub const BODY: u64 = 1 << 63;

pub enum Exit {
	IblMiss,
	Direct { target: u64, stub: u64, mode: usize },
	Special { kind: Special, next: u64, mode: usize },
	Flush { resume: u64 },
}

/// What a translated block records, in order: an entry naming the block's BLOCK event, then one
/// for each of its later events (two for a range: address, then element count). The events of a
/// block are contiguous, so the simulator walks them without ids in the trace.
#[derive(Clone, Copy)]
pub struct Event {
	pub kind: u8,
	pub size: u32,
	pub block: u32,
}

pub mod kind {
	pub const BLOCK: u8 = 0;
	pub const READ: u8 = 1;
	pub const WRITE: u8 = 2;
	/// A REP string operation's whole range, `size` per element.
	pub const RANGE_READ: u8 = 3;
	pub const RANGE_WRITE: u8 = 4;
	/// A conditional branch; its entry is 1 when taken.
	pub const COND: u8 = 5;
	/// An indirect jump or call; its entry is the target.
	pub const INDIRECT: u8 = 6;
}

pub struct BlockInfo {
	pub addr: u64,
	pub instrs: u32,
	/// The instruction-cache lines each instruction touches first, in order.
	pub lines: Vec<(u16, u64)>,
	pub last: u64,
	/// Data accesses no event records (VSIB gathers and scatters).
	pub unsimulated: u32,
	/// What each execution counts in the instrumented cache, the same every time.
	pub reads: u32,
	pub writes: u32,
	pub conds: u32,
	pub indirects: u32,
	/// Its events after the BLOCK one, which is `first_event`.
	pub events: u32,
	pub first_event: u32,
}

struct Cache {
	start: u64,
	cursor: u64,
	end: u64,
	ibl: u64,
	ibl_record: u64,
}

pub struct Jit {
	caches: [Cache; 2],
	pub blocks: [HashMap<u64, u64>; 2],
	pub exits: Vec<Exit>,
	pub events: Vec<Event>,
	pub infos: Vec<BlockInfo>,
	info: InstructionInfoFactory,
	pub translated: u64,
}

/// The bytes being emitted into a cache at a known final address.
struct Emit {
	buf: Vec<u8>,
	base: u64,
}

impl Emit {
	fn ip(&self) -> u64 {
		self.base + self.buf.len() as u64
	}

	fn ins(&mut self, i: Instruction) {
		let mut e = Encoder::new(64);
		e.encode(&i, self.ip()).unwrap_or_else(|err| panic!("cannot encode {:?} at {:#x}: {err}", i.code(), self.ip()));
		self.buf.extend(e.take_buffer());
	}

	fn rex(reg: usize) -> u8 {
		0x48 | (((reg >> 3) & 1) << 2) as u8
	}

	fn store(&mut self, slot: u64, reg: usize) {
		self.buf.extend([Self::rex(reg), 0x89, (((reg & 7) << 3) | 4) as u8, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn load(&mut self, reg: usize, slot: u64) {
		self.buf.extend([Self::rex(reg), 0x8b, (((reg & 7) << 3) | 4) as u8, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn store_imm(&mut self, slot: u64, imm: u32) {
		assert!(imm < 0x8000_0000);
		self.buf.extend([0x48, 0xc7, 0x04, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
		self.buf.extend(imm.to_le_bytes());
	}

	fn jmp_slot(&mut self, slot: u64) {
		self.buf.extend([0xff, 0x24, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn jmp(&mut self, target: u64) {
		let rel = target as i64 - (self.ip() as i64 + 5);
		self.buf.push(0xe9);
		self.buf.extend((i32::try_from(rel).expect("jump out of rel32 reach")).to_le_bytes());
	}

	/// An exit to the dispatcher naming `id`; a direct exit first jumps to the next byte, which
	/// linking repoints at the target's translation.
	fn exit(&mut self, id: u32, linkable: bool) -> u64 {
		let stub = self.ip();
		if linkable {
			self.buf.extend([0xe9, 0, 0, 0, 0]);
		}
		self.store_imm(slot::EXIT, id);
		self.jmp_slot(slot::ENTER);
		stub
	}

	/// Appends a trace entry whose id is `id` and whose address is in `addr_reg` (or none).
	/// Uses rax, spilled to S1.
	/// Appends one 8-byte trace entry: `imm`, or the address in rcx (then the guest rcx spilled to
	/// `count_from` as a second entry). Uses rax, spilled to S1; flags untouched.
	fn record(&mut self, imm: Option<u32>, count_from: Option<u64>) {
		self.store(slot::S0 + 1, state::reg::RAX);
		self.load(state::reg::RAX, slot::TRACE_PTR);
		match imm {
			Some(v) => self.ins(
				Instruction::with2(Code::Mov_rm64_imm32, MemoryOperand::with_base(Register::RAX), v as i32).unwrap(),
			),
			None => self.ins(
				Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base(Register::RAX), Register::RCX).unwrap(),
			),
		}
		let mut len = 8;
		if let Some(slot) = count_from {
			self.load(state::reg::RCX, slot);
			self.ins(
				Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base_displ(Register::RAX, 8), Register::RCX)
					.unwrap(),
			);
			len = 16;
		}
		self.ins(
			Instruction::with2(Code::Lea_r64_m, Register::RAX, MemoryOperand::with_base_displ(Register::RAX, len)).unwrap(),
		);
		self.store(slot::TRACE_PTR, state::reg::RAX);
		self.load(state::reg::RAX, slot::S0 + 1);
	}
}

fn reg_num(r: Register) -> usize {
	r.full_register().number() - Register::RAX.number()
}

impl Jit {
	pub fn new() -> Jit {
		let half = state::CODE_SIZE / 2;
		let mut caches = [0, 1].map(|m| {
			let start = state::CODE + m as u64 * half;
			Cache { start, cursor: start, end: start + half, ibl: 0, ibl_record: 0 }
		});
		for (m, c) in caches.iter_mut().enumerate() {
			Self::emit_ibl(c, m);
		}
		Jit {
			caches,
			blocks: [HashMap::new(), HashMap::new()],
			exits: vec![Exit::IblMiss],
			events: Vec::new(),
			infos: Vec::new(),
			info: InstructionInfoFactory::new(),
			translated: 0,
		}
	}

	/// The indirect branch lookup, rax holding the guest target and S0 the guest's rax: a
	/// direct-mapped table on the target's low 16 bits whose tags are negated, so `lea` and
	/// `jrcxz` compare without touching the flags.
	fn emit_ibl(c: &mut Cache, mode: usize) {
		use state::reg::*;
		let mut e = Emit { buf: Vec::new(), base: c.cursor };
		let s1 = slot::S0 + 1;
		let s2 = slot::S0 + 2;
		let s3 = slot::S0 + 3;
		c.ibl_record = e.ip();
		if mode == 1 {
			e.store(s1, RCX);
			e.load(RCX, slot::TRACE_PTR);
			e.ins(Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base(Register::RCX), Register::RAX).unwrap());
			e.ins(
				Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_displ(Register::RCX, 8))
					.unwrap(),
			);
			e.store(slot::TRACE_PTR, RCX);
			e.load(RCX, s1);
		}
		c.ibl = e.ip();
		e.store(s1, RCX);
		e.store(s2, RDX);
		e.ins(Instruction::with2(Code::Movzx_r32_rm16, Register::EDX, Register::AX).unwrap());
		let tags = MemoryOperand::with_index_scale_displ_size(Register::RDX, 8, state::ibl_tags(mode) as i64, 4);
		e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RCX, tags).unwrap());
		e.ins(
			Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_index(Register::RCX, Register::RAX))
				.unwrap(),
		);
		// jrcxz over the miss path to the hit path.
		let mut miss = Emit { buf: Vec::new(), base: 0 };
		miss.load(RCX, s1);
		miss.load(RDX, s2);
		miss.store(slot::IBL_TARGET, RAX);
		miss.load(RAX, slot::S0);
		miss.store_imm(slot::EXIT, 0);
		miss.jmp_slot(slot::ENTER);
		e.buf.extend([0xe3, miss.buf.len() as u8]);
		e.buf.extend(&miss.buf);
		let codes = MemoryOperand::with_index_scale_displ_size(Register::RDX, 8, state::ibl_codes(mode) as i64, 4);
		e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RCX, codes).unwrap());
		e.store(s3, RCX);
		e.load(RCX, s1);
		e.load(RDX, s2);
		e.load(RAX, slot::S0);
		e.jmp_slot(s3);
		Self::commit(c, e);
	}

	fn commit(c: &mut Cache, e: Emit) -> u64 {
		assert_eq!(e.base, c.cursor);
		let len = e.buf.len() as u64;
		assert!(c.cursor + len <= c.end, "code cache full");
		// SAFETY: the cache is mapped RWX and [cursor, cursor + len) is unused.
		unsafe { std::ptr::copy_nonoverlapping(e.buf.as_ptr(), c.cursor as *mut u8, len as usize) };
		let at = c.cursor;
		c.cursor = (c.cursor + len + 15) & !15;
		at
	}

	/// Drops every translation, after the guest unmapped code.
	pub fn flush(&mut self) {
		for (m, c) in self.caches.iter_mut().enumerate() {
			c.cursor = c.start;
			Self::emit_ibl(c, m);
			// SAFETY: the IBL tables are ours.
			unsafe {
				std::ptr::write_bytes(state::ibl_tags(m) as *mut u8, 0, 8 << state::IBL_BITS);
			}
			self.blocks[m].clear();
		}
	}

	pub fn link(&mut self, stub: u64, target_code: u64) {
		let rel = i32::try_from(target_code as i64 - (stub as i64 + 5)).unwrap();
		// SAFETY: `stub` is a linkable exit's leading jmp rel32 in the RWX cache.
		unsafe { std::ptr::write_unaligned((stub + 1) as *mut i32, rel) };
	}

	fn new_exit(&mut self, exit: Exit) -> u32 {
		self.exits.push(exit);
		(self.exits.len() - 1) as u32
	}

	fn new_event(&mut self, ev: Event) -> u32 {
		self.events.push(ev);
		(self.events.len() - 1) as u32
	}

	/// Translates the block at `rip` into the `mode` cache, returning its code address.
	pub fn translate(&mut self, rip: u64, mode: usize, bytes: &[u8]) -> u64 {
		self.translated += 1;
		let instrumented = mode == 1;
		let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
		let mut instrs: Vec<Instruction> = Vec::new();
		let mut entries = 2u64;
		while decoder.can_decode() {
			let i = decoder.decode();
			if i.is_invalid() {
				panic!("invalid instruction at {:#x}", i.ip());
			}
			// Only the instrumented cache records accesses, which its flush budget bounds.
			let accesses = if instrumented { self.info.info(&i).used_memory().len() as u64 } else { 0 };
			if !instrs.is_empty() && (instrs.len() >= MAX_INSTRS || entries + 2 * accesses + 2 > MAX_ENTRIES) {
				break;
			}
			entries += 2 * accesses;
			instrs.push(i);
			if ends_block(&i, instrumented) {
				break;
			}
		}
		assert!(!instrs.is_empty(), "nothing to decode at {rip:#x}");

		let block = self.infos.len() as u32;
		let mut lines = Vec::new();
		let mut last_line = u64::MAX;
		for (k, i) in instrs.iter().enumerate() {
			let (a, b) = (i.ip() >> 6, (i.ip() + i.len() as u64 - 1) >> 6);
			for l in a..=b {
				if l != last_line {
					lines.push((k as u16, l));
				}
			}
			last_line = b;
		}
		let last = instrs.last().unwrap().ip();
		self.infos.push(BlockInfo { addr: rip, instrs: instrs.len() as u32, lines, last, unsimulated: 0, reads: 0, writes: 0, conds: 0, indirects: 0, events: 0, first_event: self.events.len() as u32 });

		let c = &self.caches[mode];
		let mut e = Emit { buf: Vec::new(), base: c.cursor };
		if instrumented {
			self.emit_entry(&mut e, block);
		}
		let n = instrs.len();
		for (k, i) in instrs.iter().enumerate() {
			let terminal = k == n - 1 && ends_block(i, instrumented);
			if instrumented && !matches!(special(i), Some(_)) {
				self.emit_accesses(&mut e, i, block);
			}
			if terminal {
				self.emit_terminal(&mut e, i, mode, block);
			} else if i.mnemonic() == Mnemonic::Rdtsc {
				self.emit_rdtsc(&mut e, i, mode);
			} else {
				copy(&mut e, i);
			}
		}
		let last_i = instrs.last().unwrap();
		if !ends_block(last_i, instrumented) {
			let target = last_i.next_ip();
			let id = self.exits.len() as u32;
			let stub = e.exit(id, true);
			self.new_exit(Exit::Direct { target, stub, mode });
		}
		if instrumented {
			let first = self.infos[block as usize].first_event;
			self.infos[block as usize].events = (self.events.len() - first as usize - 1) as u32;
		}
		Self::commit(&mut self.caches[mode], e)
	}

	/// A block that only exits to the dispatcher to run `f`'s hook, then continues at the body.
	pub fn translate_hook(&mut self, rip: u64, mode: usize, f: crate::heap::Fn) -> u64 {
		let c = &self.caches[mode];
		let mut e = Emit { buf: Vec::new(), base: c.cursor };
		let id = self.exits.len() as u32;
		e.exit(id, false);
		self.new_exit(Exit::Special { kind: Special::Heap(f), next: rip | BODY, mode });
		Self::commit(&mut self.caches[mode], e)
	}

	/// rdtsc from the precomputed values, flag-free; once they run out, an exit refills them.
	/// Uninstrumented code only, where leaving mid-block costs nothing.
	fn emit_rdtsc(&mut self, e: &mut Emit, i: &Instruction, mode: usize) {
		use state::reg::*;
		e.store(slot::S0, RCX);
		e.load(RCX, slot::TSC_LEFT);
		let mut slow = Emit { buf: Vec::new(), base: 0 };
		slow.load(RCX, slot::S0);
		let id = self.new_exit(Exit::Special { kind: Special::Rdtsc, next: i.next_ip(), mode });
		slow.store_imm(slot::EXIT, id);
		slow.jmp_slot(slot::ENTER);
		e.buf.extend([0xe3, 2, 0xeb, slow.buf.len() as u8]);
		e.buf.extend(&slow.buf);
		e.ins(Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_displ(Register::RCX, -1)).unwrap());
		e.store(slot::TSC_LEFT, RCX);
		e.load(RCX, slot::TSC_PTR);
		e.ins(Instruction::with2(Code::Mov_r32_rm32, Register::EAX, MemoryOperand::with_base(Register::RCX)).unwrap());
		e.ins(Instruction::with2(Code::Mov_r32_rm32, Register::EDX, MemoryOperand::with_base_displ(Register::RCX, 4)).unwrap());
		e.ins(Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_displ(Register::RCX, 8)).unwrap());
		e.store(slot::TSC_PTR, RCX);
		e.load(RCX, slot::S0);
	}

	/// The instrumented block's prologue: flush the trace when its budget runs out, then record
	/// the block.
	fn emit_entry(&mut self, e: &mut Emit, block: u32) {
		use state::reg::*;
		e.store(slot::S0, RCX);
		e.load(RCX, slot::BLOCKS_LEFT);
		e.ins(Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_displ(Register::RCX, -1)).unwrap());
		e.store(slot::BLOCKS_LEFT, RCX);
		let mut flush = Emit { buf: Vec::new(), base: 0 };
		flush.load(RCX, slot::S0);
		flush.store_imm(slot::EXIT, 0);
		flush.jmp_slot(slot::ENTER);
		e.buf.extend([0xe3, 2, 0xeb, flush.buf.len() as u8]);
		let flush_at = e.buf.len();
		let resume = e.ip() + flush.buf.len() as u64;
		let id = self.new_exit(Exit::Flush { resume });
		e.buf.extend(&flush.buf);
		// Patch the exit id into the store's imm32.
		let imm = flush_at + 8 + 8;
		e.buf[imm..imm + 4].copy_from_slice(&id.to_le_bytes());
		e.load(RCX, slot::S0);
		let ev = self.new_event(Event { kind: kind::BLOCK, size: 0, block });
		e.record(Some(ev), None);
	}

	fn emit_accesses(&mut self, e: &mut Emit, i: &Instruction, block: u32) {
		use state::reg::*;
		let rep = (i.has_rep_prefix() || i.has_repne_prefix()) && is_string(i);
		let used: Vec<_> = self.info.info(i).used_memory().to_vec();
		for m in used {
			let write = match m.access() {
				OpAccess::Read | OpAccess::CondRead => false,
				OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite => true,
				_ => continue,
			};
			if m.vsib_size() != 0 {
				self.infos[block as usize].unsimulated += 1;
				continue;
			}
			let size = m.memory_size().size() as u32;
			let info = &mut self.infos[block as usize];
			if write {
				info.writes += 1;
			} else {
				info.reads += 1;
			}
			let kind = match (rep, write) {
				(false, false) => kind::READ,
				(false, true) => kind::WRITE,
				(true, false) => kind::RANGE_READ,
				(true, true) => kind::RANGE_WRITE,
			};
			self.new_event(Event { kind, size, block });
			e.store(slot::S0, RCX);
			if matches!(m.base(), Register::RIP | Register::EIP) {
				e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.ip_rel_memory_address()).unwrap());
			} else {
				let mut op = MemoryOperand::with_base_index_scale_displ_size(
					m.base(),
					m.index(),
					m.scale(),
					m.displacement() as i64,
					if m.base() == Register::None { 4 } else if m.displacement() == 0 { 0 } else { 1 },
				);
				if m.displacement() as i64 > i32::MAX as i64 || (m.displacement() as i64) < i32::MIN as i64 {
					// A 32-bit address size's displacement, already truncated.
					op.displacement = m.displacement() as u32 as i32 as i64;
				}
				let code = Code::Lea_r64_m;
				e.ins(Instruction::with2(code, Register::RCX, op).unwrap());
			}
			let fs = matches!(m.segment(), Register::FS | Register::GS);
			if fs {
				assert_eq!(m.segment(), Register::FS, "gs-relative guest access");
				e.store(slot::S0 + 1, RAX);
				e.load(RAX, slot::FS);
				e.ins(
					Instruction::with2(Code::Lea_r64_m, Register::RCX, MemoryOperand::with_base_index(Register::RCX, Register::RAX))
						.unwrap(),
				);
				e.load(RAX, slot::S0 + 1);
			}
			e.record(None, rep.then_some(slot::S0));
			e.load(RCX, slot::S0);
		}
	}

	fn emit_terminal(&mut self, e: &mut Emit, i: &Instruction, mode: usize, block: u32) {
		use state::reg::*;
		let instrumented = mode == 1;
		if let Some(kind) = special(i) {
			let id = self.exits.len() as u32;
			e.exit(id, false);
			self.new_exit(Exit::Special { kind, next: i.next_ip(), mode });
			return;
		}
		let ibl = self.caches[mode].ibl;
		let ibl_record = self.caches[mode].ibl_record;
		match i.flow_control() {
			FlowControl::UnconditionalBranch => {
				let target = i.near_branch_target();
				let id = self.exits.len() as u32;
				let stub = e.exit(id, true);
				self.new_exit(Exit::Direct { target, stub, mode });
			}
			FlowControl::ConditionalBranch => {
				let target = i.near_branch_target();
				let fall = i.next_ip();
				// The rel32 that reaches the taken path, patched once the fall-through path is out.
				let (patch, patch_end);
				if matches!(i.condition_code(), ConditionCode::None) {
					// jrcxz/jecxz/loop*: rel8 only, so hop to a jmp rel32 just past a short jmp.
					let mut j = *i;
					j.set_near_branch64(e.ip() + i.len() as u64 + 2);
					e.ins(j);
					e.buf.extend([0xeb, 5, 0xe9, 0, 0, 0, 0]);
				} else {
					let mut j = *i;
					j.as_near_branch();
					j.set_near_branch64(e.ip() + 6);
					e.ins(j);
				}
				patch = e.buf.len() - 4;
				patch_end = e.ip();
				if instrumented {
					self.infos[block as usize].conds += 1;
					self.new_event(Event { kind: kind::COND, size: 0, block });
				}
				for (taken, dest) in [(false, fall), (true, target)] {
					if taken {
						let rel = (e.ip() - patch_end) as i32;
						e.buf[patch..patch + 4].copy_from_slice(&rel.to_le_bytes());
					}
					if instrumented {
						e.record(Some(taken as u32), None);
					}
					let id = self.exits.len() as u32;
					let stub = e.exit(id, true);
					self.new_exit(Exit::Direct { target: dest, stub, mode });
				}
			}
			FlowControl::Call => {
				let target = i.near_branch_target();
				push_return(e, i.next_ip());
				let id = self.exits.len() as u32;
				let stub = e.exit(id, true);
				self.new_exit(Exit::Direct { target, stub, mode });
			}
			FlowControl::IndirectBranch | FlowControl::IndirectCall => {
				e.store(slot::S0, RAX);
				// mov rax, <operand>, evaluated before any push.
				let mut m = *i;
				match i.op0_kind() {
					OpKind::Register => {
						let r = i.op0_register();
						if r != Register::RAX {
							e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RAX, r).unwrap());
						}
					}
					OpKind::Memory => {
						m.set_code(Code::Mov_r64_rm64);
						m.set_op0_kind(OpKind::Register);
						m.set_op0_register(Register::RAX);
						m.set_op1_kind(OpKind::Memory);
						m.set_has_repne_prefix(false);
						let mut enc = Encoder::new(64);
						enc.encode(&m, e.ip()).unwrap_or_else(|err| panic!("cannot rewrite {:?}: {err}", i.code()));
						e.buf.extend(enc.take_buffer());
					}
					k => panic!("indirect branch operand {k:?} at {:#x}", i.ip()),
				}
				if i.flow_control() == FlowControl::IndirectCall {
					e.ins(
						Instruction::with2(Code::Lea_r64_m, Register::RSP, MemoryOperand::with_base_displ(Register::RSP, -8))
							.unwrap(),
					);
					e.store(slot::S0 + 1, RCX);
					e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.next_ip()).unwrap());
					e.ins(Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base(Register::RSP), Register::RCX).unwrap());
					e.load(RCX, slot::S0 + 1);
				}
				if instrumented {
					self.infos[block as usize].indirects += 1;
					self.new_event(Event { kind: kind::INDIRECT, size: 0, block });
					e.jmp(ibl_record);
				} else {
					e.jmp(ibl);
				}
			}
			FlowControl::Return => {
				e.store(slot::S0, RAX);
				e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RAX, MemoryOperand::with_base(Register::RSP)).unwrap());
				let pop = 8 + if i.op_count() == 1 { i.immediate16() as i64 } else { 0 };
				e.ins(
					Instruction::with2(Code::Lea_r64_m, Register::RSP, MemoryOperand::with_base_displ(Register::RSP, pop))
						.unwrap(),
				);
				e.jmp(ibl);
			}
			f => panic!("cannot translate {:?} ({f:?}) at {:#x}", i.code(), i.ip()),
		}
	}
}

/// `call`'s push of the guest return address, without touching the flags.
fn push_return(e: &mut Emit, ret: u64) {
	use state::reg::*;
	e.ins(Instruction::with2(Code::Lea_r64_m, Register::RSP, MemoryOperand::with_base_displ(Register::RSP, -8)).unwrap());
	e.store(slot::S0, RAX);
	e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RAX, ret).unwrap());
	e.ins(Instruction::with2(Code::Mov_rm64_r64, MemoryOperand::with_base(Register::RSP), Register::RAX).unwrap());
	e.load(RAX, slot::S0);
}

fn copy(e: &mut Emit, i: &Instruction) {
	if i.is_ip_rel_memory_operand() {
		e.ins(*i);
	} else {
		// SAFETY: the decoder just read these bytes from the guest's mapped code.
		let bytes = unsafe { std::slice::from_raw_parts(i.ip() as *const u8, i.len()) };
		e.buf.extend(bytes);
	}
}

fn is_string(i: &Instruction) -> bool {
	matches!(
		i.mnemonic(),
		Mnemonic::Movsb
			| Mnemonic::Movsw
			| Mnemonic::Movsd
			| Mnemonic::Movsq
			| Mnemonic::Stosb
			| Mnemonic::Stosw
			| Mnemonic::Stosd
			| Mnemonic::Stosq
			| Mnemonic::Lodsb
			| Mnemonic::Lodsw
			| Mnemonic::Lodsd
			| Mnemonic::Lodsq
			| Mnemonic::Cmpsb
			| Mnemonic::Cmpsw
			| Mnemonic::Cmpsd
			| Mnemonic::Cmpsq
			| Mnemonic::Scasb
			| Mnemonic::Scasw
			| Mnemonic::Scasd
			| Mnemonic::Scasq
	) && !(i.mnemonic() == Mnemonic::Movsd && i.op0_kind() == OpKind::Register)
		&& !(i.mnemonic() == Mnemonic::Cmpsd && i.op0_kind() == OpKind::Register)
}

pub fn special(i: &Instruction) -> Option<Special> {
	let dest = || (reg_num(i.op0_register()), i.op0_register().size() as u32);
	Some(match i.mnemonic() {
		Mnemonic::Syscall => Special::Syscall,
		Mnemonic::Cpuid => Special::Cpuid,
		Mnemonic::Rdtsc => Special::Rdtsc,
		Mnemonic::Rdtscp => Special::Rdtscp,
		Mnemonic::Rdrand => {
			let (r, s) = dest();
			Special::Rdrand(r, s)
		}
		Mnemonic::Rdseed => {
			let (r, s) = dest();
			Special::Rdseed(r, s)
		}
		Mnemonic::Xchg if i.op0_kind() == OpKind::Register
			&& i.op1_kind() == OpKind::Register
			&& i.op0_register() == Register::RBX
			&& i.op1_register() == Register::RBX =>
		{
			Special::Client
		}
		_ if matches!(
			i.flow_control(),
			FlowControl::Interrupt | FlowControl::Exception | FlowControl::XbeginXabortXend
		) =>
		{
			Special::Trap
		}
		_ => return None,
	})
}

fn ends_block(i: &Instruction, instrumented: bool) -> bool {
	if i.mnemonic() == Mnemonic::Rdtsc && !instrumented {
		return false;
	}
	if special(i).is_some() {
		return true;
	}
	match i.flow_control() {
		FlowControl::Next => false,
		_ => true,
	}
}
