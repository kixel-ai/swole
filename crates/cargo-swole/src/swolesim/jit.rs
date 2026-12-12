//! The copy-through translator: guest blocks copied into a code cache, control flow redirected
//! through linkable exit stubs and an indirect branch lookup, and, in the instrumented cache,
//! each block, data access and branch outcome appended to the trace buffer, flag-free.

use std::collections::{BTreeMap, HashMap};

use iced_x86::{
	Code, ConditionCode, Decoder, DecoderOptions, Encoder, FlowControl, Instruction, InstructionInfoFactory,
	MemoryOperand, Mnemonic, OpAccess, OpKind, Register,
};

use super::state::{self, slot};

/// Instructions in a block at most.
const MAX_INSTRS: usize = 48;
/// Trace entries one block may write at most, which sizes the flush budget.
pub const MAX_ENTRIES: u64 = 64;

#[derive(Clone, Copy, Debug)]
pub enum Special {
	Syscall,
	Cpuid,
	Xgetbv,
	Rdtsc,
	Rdtscp,
	/// The destination register's number and width in bytes.
	Rdrand(usize, u32),
	Rdseed(usize, u32),
	Client,
	/// An instruction that raises `signal` natively, as a fault at `rip` would.
	Trap {
		signal: i32,
		rip: u64,
	},
	/// A transactional memory instruction.
	Transaction,
	/// An allocator entry point, before its first instruction.
	Heap(super::heap::Fn),
	Environment(super::observe::EnvCall),
}

/// Marks a guest address as the body of a hooked entry point, past its hook.
pub const BODY: u64 = 1 << 63;

pub enum Exit {
	IblMiss,
	/// A fault in translated code, which [`super::state::State::fault`] describes.
	Fault,
	Direct {
		target: u64,
		stub: u64,
		mode: usize,
	},
	Special {
		kind: Special,
		next: u64,
		mode: usize,
	},
	/// The trace is full at the entry of the block translated for `key`, before it ran.
	Flush {
		resume: u64,
		key: u64,
	},
}

/// The exit id of [`Exit::Fault`].
pub const FAULT: u32 = 1;

/// How to recover the guest's registers at a fault in one translated guest instruction: undo
/// the translation's push, and reload what it spilled.
#[derive(Clone, Copy, Default)]
pub struct Undo {
	pub rsp: u64,
	/// Each register to reload, with the slot holding its guest value.
	pub regs: [Option<(usize, u64)>; 2],
}

/// The guest instruction that translated code from one address on runs.
#[derive(Clone, Copy)]
pub struct Point {
	pub rip: u64,
	pub undo: Undo,
	/// The trace entries its block wrote by the time this instruction can fault.
	pub entries: u64,
}

/// What a translated block records, in order: an entry naming the block's BLOCK event, then one
/// for each of its later events (two for a range: address, then element count). The events of a
/// block are contiguous, so the simulator walks them without ids in the trace.
#[derive(Clone, Copy)]
pub struct Event {
	pub kind: u8,
	pub size: u32,
	pub block: u32,
	/// The instruction of the block it belongs to, by index.
	pub instr: u16,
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
	/// The guest's stack pointer after a call, return, or indirect jump; the entry is its value.
	pub const STACK: u8 = 7;
}

/// How a block leaves, which the simulator's shadow call stack follows. Calls, returns, and
/// indirect jumps end with a [`kind::STACK`] event in the instrumented cache.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Flow {
	/// A direct or indirect call.
	Call,
	Return,
	/// An indirect jump, as a `longjmp` or a tail call through a pointer.
	IndirectJump,
	/// A direct jump, conditional branch, fall-through, or exit to the dispatcher.
	Other,
}

pub struct BlockInfo {
	pub addr: u64,
	pub instrs: u32,
	/// Each instruction's address.
	pub pcs: Vec<u64>,
	pub flow: Flow,
	/// The instruction-cache lines each instruction touches first, in order.
	pub lines: Vec<(u16, u64)>,
	pub last: u64,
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
	writable: u64,
	start: u64,
	cursor: u64,
	end: u64,
	ibl: u64,
	ibl_record: u64,
}

pub struct Jit {
	caches: [Cache; 2],
	pub blocks: [HashMap<u64, u64>; 2],
	/// Each translated guest instruction's code address, for mapping a fault back to the guest.
	points: BTreeMap<u64, Point>,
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
		e.encode(&i, self.ip())
			.unwrap_or_else(|err| panic!("cannot encode {:?} at {:#x}: {err}", i.code(), self.ip()));
		self.buf.extend(e.take_buffer());
	}

	/// Places a guest memory operand at its original address, even far from this code cache,
	/// returning the register it borrowed, whose guest value [`Emit::store`] kept in S0 + 4.
	fn relocated(&mut self, mut i: Instruction, used: &[iced_x86::UsedRegister]) -> Option<usize> {
		if !i.is_ip_rel_memory_operand() {
			self.ins(i);
			return None;
		}
		let address = i.ip_rel_memory_address();
		if i.memory_base() == Register::EIP || i32::try_from(address as i64 - (self.ip() as i64 + 15)).is_ok() {
			self.ins(i);
			return None;
		}
		// Keep the original operand's segment and flags. These choices need no extended
		// register prefix, even for a guest instruction using a high 8-bit register.
		let reg = [
			Register::RAX,
			Register::RCX,
			Register::RDX,
			Register::RBX,
			Register::RSI,
			Register::RDI,
		]
		.into_iter()
		.find(|reg| {
			(0..i.op_count()).all(|op| i.op_register(op).full_register() != *reg)
				&& used.iter().all(|r| r.register().full_register() != *reg)
		})
		.unwrap_or_else(|| panic!("no register to relocate {:?} at {:#x}", i.code(), i.ip()));
		let saved = slot::S0 + 4;
		self.store(saved, reg_num(reg));
		self.ins(Instruction::with2(Code::Mov_r64_imm64, reg, address).unwrap());
		i.set_memory_base(reg);
		i.set_memory_displacement64(0);
		i.set_memory_displ_size(0);
		self.ins(i);
		self.load(reg_num(reg), saved);
		Some(reg_num(reg))
	}

	fn rex(reg: usize) -> u8 {
		0x48 | (((reg >> 3) & 1) << 2) as u8
	}

	fn store(&mut self, slot: u64, reg: usize) {
		self.buf
			.extend([0x65, Self::rex(reg), 0x89, (((reg & 7) << 3) | 4) as u8, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn load(&mut self, reg: usize, slot: u64) {
		self.buf
			.extend([0x65, Self::rex(reg), 0x8b, (((reg & 7) << 3) | 4) as u8, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn store_imm(&mut self, slot: u64, imm: u32) -> usize {
		assert!(imm < 0x8000_0000);
		self.buf.extend([0x65, 0x48, 0xc7, 0x04, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
		let at = self.buf.len();
		self.buf.extend(imm.to_le_bytes());
		at
	}

	fn jmp_slot(&mut self, slot: u64) {
		self.buf.extend([0x65, 0xff, 0x24, 0x25]);
		self.buf.extend((state::at(slot) as u32).to_le_bytes());
	}

	fn jmp(&mut self, target: u64) {
		let rel = target as i64 - (self.ip() as i64 + 5);
		self.buf.push(0xe9);
		self.buf
			.extend((i32::try_from(rel).expect("jump out of rel32 reach")).to_le_bytes());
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
				Instruction::with2(
					Code::Mov_rm64_r64,
					MemoryOperand::with_base(Register::RAX),
					Register::RCX,
				)
				.unwrap(),
			),
		}
		let mut len = 8;
		if let Some(slot) = count_from {
			self.load(state::reg::RCX, slot);
			self.ins(
				Instruction::with2(
					Code::Mov_rm64_r64,
					MemoryOperand::with_base_displ(Register::RAX, 8),
					Register::RCX,
				)
				.unwrap(),
			);
			len = 16;
		}
		self.ins(
			Instruction::with2(
				Code::Lea_r64_m,
				Register::RAX,
				MemoryOperand::with_base_displ(Register::RAX, len),
			)
			.unwrap(),
		);
		self.store(slot::TRACE_PTR, state::reg::RAX);
		self.load(state::reg::RAX, slot::S0 + 1);
	}
}

fn reg_num(r: Register) -> usize {
	r.full_register().number() - Register::RAX.number()
}

impl Jit {
	pub fn new(writable: u64) -> Jit {
		let half = state::CODE_SIZE / 2;
		let mut caches = [0, 1].map(|m| {
			let start = state::CODE + m as u64 * half;
			Cache {
				writable: writable + m as u64 * half,
				start,
				cursor: start,
				end: start + half,
				ibl: 0,
				ibl_record: 0,
			}
		});
		for (m, c) in caches.iter_mut().enumerate() {
			Self::emit_ibl(c, m);
		}
		Jit {
			caches,
			blocks: [HashMap::new(), HashMap::new()],
			points: BTreeMap::new(),
			exits: vec![Exit::IblMiss, Exit::Fault],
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
		let mut e = Emit {
			buf: Vec::new(),
			base: c.cursor,
		};
		let s1 = slot::S0 + 1;
		let s2 = slot::S0 + 2;
		let s3 = slot::S0 + 3;
		c.ibl_record = e.ip();
		if mode == 1 {
			e.store(s1, RCX);
			e.load(RCX, slot::TRACE_PTR);
			e.ins(
				Instruction::with2(
					Code::Mov_rm64_r64,
					MemoryOperand::with_base(Register::RCX),
					Register::RAX,
				)
				.unwrap(),
			);
			e.ins(
				Instruction::with2(
					Code::Lea_r64_m,
					Register::RCX,
					MemoryOperand::with_base_displ(Register::RCX, 8),
				)
				.unwrap(),
			);
			e.store(slot::TRACE_PTR, RCX);
			e.load(RCX, s1);
		}
		c.ibl = e.ip();
		e.store(s1, RCX);
		e.store(s2, RDX);
		e.ins(Instruction::with2(Code::Movzx_r32_rm16, Register::EDX, Register::AX).unwrap());
		let mut tags = MemoryOperand::with_index_scale_displ_size(Register::RDX, 8, state::ibl_tags(mode) as i64, 4);
		tags.segment_prefix = Register::GS;
		e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RCX, tags).unwrap());
		e.ins(
			Instruction::with2(
				Code::Lea_r64_m,
				Register::RCX,
				MemoryOperand::with_base_index(Register::RCX, Register::RAX),
			)
			.unwrap(),
		);
		// jrcxz over the miss path to the hit path.
		let mut miss = Emit {
			buf: Vec::new(),
			base: 0,
		};
		miss.load(RCX, s1);
		miss.load(RDX, s2);
		miss.store(slot::IBL_TARGET, RAX);
		miss.load(RAX, slot::S0);
		miss.store_imm(slot::EXIT, 0);
		miss.jmp_slot(slot::ENTER);
		e.buf.extend([0xe3, miss.buf.len() as u8]);
		e.buf.extend(&miss.buf);
		let mut codes = MemoryOperand::with_index_scale_displ_size(Register::RDX, 8, state::ibl_codes(mode) as i64, 4);
		codes.segment_prefix = Register::GS;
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
		let write_at = c.writable + (c.cursor - c.start);
		// SAFETY: the write view covers the unused space reserved above.
		unsafe { std::ptr::copy_nonoverlapping(e.buf.as_ptr(), write_at as *mut u8, len as usize) };
		let at = c.cursor;
		c.cursor = (c.cursor + len + 15) & !15;
		at
	}

	/// Drops every translation, after the guest unmapped code, and the indirect branch tables of
	/// every guest thread's scratch at `bases`, none of which runs translated code meanwhile.
	pub fn flush(&mut self, bases: impl Iterator<Item = u64> + Clone) {
		for (m, c) in self.caches.iter_mut().enumerate() {
			c.cursor = c.start;
			Self::emit_ibl(c, m);
			for base in bases.clone() {
				// SAFETY: the IBL tables are in each thread's scratch.
				unsafe { std::ptr::write_bytes((base + state::ibl_tags(m)) as *mut u8, 0, 8 << state::IBL_BITS) };
			}
			self.blocks[m].clear();
		}
		self.points.clear();
	}

	/// The guest instruction whose translation runs at `code`, if any. Called from a signal
	/// handler, so it must not allocate or panic.
	pub fn point(&self, code: u64) -> Option<Point> {
		let (_, point) = self.points.range(..=code).next_back()?;
		Some(*point)
	}

	/// In a forked child, whose code cache would otherwise share its parent's file: moves the
	/// translations so far to a file of its own.
	pub fn unshare(&self) {
		let used = self
			.caches
			.each_ref()
			.map(|c| (c.start - state::CODE, c.cursor - c.start));
		super::mem::unshare_code(self.caches[0].writable, &used).unwrap_or_else(|err| panic!("{err}"));
	}

	pub fn link(&mut self, stub: u64, target_code: u64) {
		let rel = i32::try_from(target_code as i64 - (stub as i64 + 5)).unwrap();
		let c = &self.caches[usize::from(stub >= self.caches[1].start)];
		// SAFETY: the write view aliases the direct exit's rel32 operand.
		unsafe { std::ptr::write_unaligned((c.writable + stub - c.start + 1) as *mut i32, rel) };
	}

	fn new_exit(&mut self, exit: Exit) -> u32 {
		self.exits.push(exit);
		(self.exits.len() - 1) as u32
	}

	fn new_event(&mut self, ev: Event) -> u32 {
		self.events.push(ev);
		(self.events.len() - 1) as u32
	}

	/// Translates the block at `rip`, which `key` names, into the `mode` cache, returning its
	/// code address.
	pub fn translate(&mut self, key: u64, rip: u64, mode: usize, bytes: &[u8]) -> u64 {
		self.translated += 1;
		let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
		let mut instrs: Vec<Instruction> = Vec::new();
		let mut entries = 2u64;
		while decoder.can_decode() {
			let i = decoder.decode();
			if i.is_invalid() {
				panic!("invalid instruction at {:#x}", i.ip());
			}
			// Both modes trace accesses, including setup reads of the environment.
			let info = self.info.info(&i);
			let reason =
				if info.used_memory().iter().any(|op| op.vsib_size() != 0) {
					"gather or scatter"
				} else if !info.used_memory().is_empty()
					&& (i.has_op_mask()
						|| matches!(
							i.mnemonic(),
							Mnemonic::Maskmovdqu
								| Mnemonic::Maskmovq | Mnemonic::Vmaskmovdqu
								| Mnemonic::Vmaskmovpd | Mnemonic::Vmaskmovps
								| Mnemonic::Vpmaskmovd | Mnemonic::Vpmaskmovq
						)) {
					"masked memory access"
				} else if i.segment_prefix() == Register::GS
					|| info.used_registers().iter().any(|r| r.register() == Register::GS)
					|| matches!(
						i.mnemonic(),
						Mnemonic::Rdgsbase
							| Mnemonic::Wrgsbase | Mnemonic::Swapgs
							| Mnemonic::Wrfsbase | Mnemonic::Lfs
							| Mnemonic::Lgs
					) {
					"guest segment register access"
				} else if i.mnemonic() == Mnemonic::Std {
					"DF=1 string operations"
				} else if i.has_repne_prefix() && is_string(&i)
					|| i.has_rep_prefix()
						&& matches!(
							i.mnemonic(),
							Mnemonic::Cmpsb
								| Mnemonic::Cmpsw | Mnemonic::Cmpsd
								| Mnemonic::Cmpsq | Mnemonic::Scasb
								| Mnemonic::Scasw | Mnemonic::Scasd
								| Mnemonic::Scasq
						) && is_string(&i)
				{
					"early-exit REP string operation"
				} else if i.is_privileged()
					|| matches!(
						i.mnemonic(),
						Mnemonic::Rdpmc
							| Mnemonic::Rdpid | Mnemonic::Xsetbv
							| Mnemonic::Xsave | Mnemonic::Xsave64
							| Mnemonic::Fxsave | Mnemonic::Fxsave64
							| Mnemonic::Fnstenv | Mnemonic::Fnsave
					) {
					"unvirtualized processor state"
				} else {
					""
				};
			if !reason.is_empty() {
				panic!("unsupported instruction {:?} at {:#x}: {reason}", i.code(), i.ip());
			}
			let accesses = info.used_memory().len() as u64;
			if !instrs.is_empty() && (instrs.len() >= MAX_INSTRS || entries + 2 * accesses + 3 > MAX_ENTRIES) {
				break;
			}
			entries += 2 * accesses;
			instrs.push(i);
			if ends_block(&i) {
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
		let last_i = instrs.last().unwrap();
		let last = last_i.ip();
		let flow = if !ends_block(last_i) || special(last_i).is_some() {
			Flow::Other
		} else {
			match last_i.flow_control() {
				FlowControl::Call | FlowControl::IndirectCall => Flow::Call,
				FlowControl::Return => Flow::Return,
				FlowControl::IndirectBranch => Flow::IndirectJump,
				_ => Flow::Other,
			}
		};
		self.infos.push(BlockInfo {
			addr: rip,
			instrs: instrs.len() as u32,
			pcs: instrs.iter().map(Instruction::ip).collect(),
			flow,
			lines,
			last,
			reads: 0,
			writes: 0,
			conds: 0,
			indirects: 0,
			events: 0,
			first_event: self.events.len() as u32,
		});

		let c = &self.caches[mode];
		let mut e = Emit {
			buf: Vec::new(),
			base: c.cursor,
		};
		self.emit_entry(&mut e, block, key);
		let n = instrs.len();
		let mut entries = 1;
		for (k, i) in instrs.iter().enumerate() {
			let terminal = k == n - 1 && ends_block(i);
			let at = e.ip();
			if special(i).is_none() {
				entries += self.emit_accesses(&mut e, i, block, k as u16);
			}
			let mut point = Point {
				rip: i.ip(),
				undo: Undo::default(),
				entries,
			};
			if terminal {
				self.points.insert(at, point);
				self.emit_terminal(&mut e, i, mode, block, k as u16, point);
			} else {
				if i.is_ip_rel_memory_operand() {
					let saved = e.relocated(*i, self.info.info(i).used_registers());
					point.undo.regs[0] = saved.map(|reg| (reg, slot::S0 + 4));
				} else {
					// SAFETY: the decoder just read these bytes from the mapped guest code.
					e.buf
						.extend(unsafe { std::slice::from_raw_parts(i.ip() as *const u8, i.len()) });
				}
				self.points.insert(at, point);
			}
		}
		if !ends_block(last_i) {
			let target = last_i.next_ip();
			let id = self.exits.len() as u32;
			let stub = e.exit(id, true);
			self.new_exit(Exit::Direct { target, stub, mode });
		}
		let first = self.infos[block as usize].first_event;
		self.infos[block as usize].events = (self.events.len() - first as usize - 1) as u32;
		Self::commit(&mut self.caches[mode], e)
	}

	/// A block that only exits to the dispatcher to run `f`'s hook, then continues at the body.
	pub fn translate_hook(&mut self, rip: u64, mode: usize, kind: Special) -> u64 {
		let c = &self.caches[mode];
		let mut e = Emit {
			buf: Vec::new(),
			base: c.cursor,
		};
		let id = self.exits.len() as u32;
		e.exit(id, false);
		self.new_exit(Exit::Special {
			kind,
			next: rip | BODY,
			mode,
		});
		Self::commit(&mut self.caches[mode], e)
	}

	/// Records the guest's stack pointer as a [`kind::STACK`] event, leaving registers and flags.
	fn stack_event(&mut self, e: &mut Emit, block: u32, instr: u16) {
		self.new_event(Event {
			kind: kind::STACK,
			size: 0,
			block,
			instr,
		});
		e.store(slot::S0 + 2, state::reg::RCX);
		e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RCX, Register::RSP).unwrap());
		e.record(None, None);
		e.load(state::reg::RCX, slot::S0 + 2);
	}

	/// The instrumented block's prologue: flush the trace when its budget runs out, then record
	/// the block.
	fn emit_entry(&mut self, e: &mut Emit, block: u32, key: u64) {
		use state::reg::*;
		e.store(slot::S0, RCX);
		e.load(RCX, slot::BLOCKS_LEFT);
		e.ins(
			Instruction::with2(
				Code::Lea_r64_m,
				Register::RCX,
				MemoryOperand::with_base_displ(Register::RCX, -1),
			)
			.unwrap(),
		);
		e.store(slot::BLOCKS_LEFT, RCX);
		let mut flush = Emit {
			buf: Vec::new(),
			base: 0,
		};
		flush.load(RCX, slot::S0);
		let imm = flush.store_imm(slot::EXIT, 0);
		flush.jmp_slot(slot::ENTER);
		e.buf.extend([0xe3, 2, 0xeb, flush.buf.len() as u8]);
		let flush_at = e.buf.len();
		let resume = e.ip() + flush.buf.len() as u64;
		let id = self.new_exit(Exit::Flush { resume, key });
		e.buf.extend(&flush.buf);
		// Patch the exit id into the store's imm32.
		let imm = flush_at + imm;
		e.buf[imm..imm + 4].copy_from_slice(&id.to_le_bytes());
		e.load(RCX, slot::S0);
		let ev = self.new_event(Event {
			kind: kind::BLOCK,
			size: 0,
			block,
			instr: 0,
		});
		e.record(Some(ev), None);
	}

	/// Records `i`'s accesses, returning how many trace entries they write.
	fn emit_accesses(&mut self, e: &mut Emit, i: &Instruction, block: u32, instr: u16) -> u64 {
		use state::reg::*;
		let rep = (i.has_rep_prefix() || i.has_repne_prefix()) && is_string(i);
		let used: Vec<_> = self.info.info(i).used_memory().to_vec();
		let mut entries = 0;
		for m in used {
			let write = match m.access() {
				OpAccess::Read | OpAccess::CondRead => false,
				OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite => true,
				_ => continue,
			};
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
			self.new_event(Event {
				kind,
				size,
				block,
				instr,
			});
			e.store(slot::S0, RCX);
			if matches!(m.base(), Register::RIP | Register::EIP) {
				e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.ip_rel_memory_address()).unwrap());
			} else if m.base() == Register::None && m.index() == Register::None {
				e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, m.displacement()).unwrap());
			} else {
				let mut op = MemoryOperand::with_base_index_scale_displ_size(
					m.base(),
					m.index(),
					m.scale(),
					m.displacement() as i64,
					if m.base() == Register::None {
						4
					} else if m.displacement() == 0 {
						0
					} else {
						1
					},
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
					Instruction::with2(
						Code::Lea_r64_m,
						Register::RCX,
						MemoryOperand::with_base_index(Register::RCX, Register::RAX),
					)
					.unwrap(),
				);
				e.load(RAX, slot::S0 + 1);
			}
			e.record(None, rep.then_some(slot::S0));
			e.load(RCX, slot::S0);
			entries += 1 + u64::from(rep);
		}
		entries
	}

	/// `point` is the guest instruction's, which a push or a load that can fault refines.
	fn emit_terminal(&mut self, e: &mut Emit, i: &Instruction, mode: usize, block: u32, instr: u16, point: Point) {
		use state::reg::*;
		let instrumented = mode == 1;
		if let Some(kind) = special(i) {
			let id = self.exits.len() as u32;
			e.exit(id, false);
			self.new_exit(Exit::Special {
				kind,
				next: i.next_ip(),
				mode,
			});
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
				if i.code().is_loopcc() || matches!(i.condition_code(), ConditionCode::None) {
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
					self.new_event(Event {
						kind: kind::COND,
						size: 0,
						block,
						instr,
					});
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
					self.new_exit(Exit::Direct {
						target: dest,
						stub,
						mode,
					});
				}
			}
			FlowControl::Call => {
				let target = i.near_branch_target();
				self.points.insert(
					e.ip(),
					Point {
						undo: Undo {
							rsp: 8,
							regs: [Some((RAX, slot::S0)), None],
						},
						..point
					},
				);
				push_return(e, i.next_ip());
				if instrumented {
					self.stack_event(e, block, instr);
				}
				let id = self.exits.len() as u32;
				let stub = e.exit(id, true);
				self.new_exit(Exit::Direct { target, stub, mode });
			}
			FlowControl::IndirectBranch | FlowControl::IndirectCall => {
				let start = e.ip();
				let mut load = point;
				load.undo.regs[0] = Some((RAX, slot::S0));
				self.points.insert(start, load);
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
						if let Some(reg) = e.relocated(m, self.info.info(&m).used_registers()) {
							load.undo.regs[1] = Some((reg, slot::S0 + 4));
							self.points.insert(start, load);
						}
					}
					k => panic!("indirect branch operand {k:?} at {:#x}", i.ip()),
				}
				if i.flow_control() == FlowControl::IndirectCall {
					self.points.insert(
						e.ip(),
						Point {
							undo: Undo {
								rsp: 8,
								regs: [Some((RAX, slot::S0)), Some((RCX, slot::S0 + 1))],
							},
							..point
						},
					);
					e.ins(
						Instruction::with2(
							Code::Lea_r64_m,
							Register::RSP,
							MemoryOperand::with_base_displ(Register::RSP, -8),
						)
						.unwrap(),
					);
					e.store(slot::S0 + 1, RCX);
					e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.next_ip()).unwrap());
					e.ins(
						Instruction::with2(
							Code::Mov_rm64_r64,
							MemoryOperand::with_base(Register::RSP),
							Register::RCX,
						)
						.unwrap(),
					);
					e.load(RCX, slot::S0 + 1);
				}
				if instrumented {
					// Recorded here, before the indirect branch lookup records the target.
					self.stack_event(e, block, instr);
					self.infos[block as usize].indirects += 1;
					self.new_event(Event {
						kind: kind::INDIRECT,
						size: 0,
						block,
						instr,
					});
					e.jmp(ibl_record);
				} else {
					e.jmp(ibl);
				}
			}
			FlowControl::Return => {
				let mut load = point;
				load.undo.regs[0] = Some((RAX, slot::S0));
				self.points.insert(e.ip(), load);
				e.store(slot::S0, RAX);
				e.ins(
					Instruction::with2(
						Code::Mov_r64_rm64,
						Register::RAX,
						MemoryOperand::with_base(Register::RSP),
					)
					.unwrap(),
				);
				let pop = 8 + if i.op_count() == 1 { i.immediate16() as i64 } else { 0 };
				e.ins(
					Instruction::with2(
						Code::Lea_r64_m,
						Register::RSP,
						MemoryOperand::with_base_displ(Register::RSP, pop),
					)
					.unwrap(),
				);
				if instrumented {
					self.stack_event(e, block, instr);
				}
				e.jmp(ibl);
			}
			f => panic!("cannot translate {:?} ({f:?}) at {:#x}", i.code(), i.ip()),
		}
	}
}

/// `call`'s push of the guest return address, without touching the flags.
fn push_return(e: &mut Emit, ret: u64) {
	use state::reg::*;
	e.ins(
		Instruction::with2(
			Code::Lea_r64_m,
			Register::RSP,
			MemoryOperand::with_base_displ(Register::RSP, -8),
		)
		.unwrap(),
	);
	e.store(slot::S0, RAX);
	e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RAX, ret).unwrap());
	e.ins(
		Instruction::with2(
			Code::Mov_rm64_r64,
			MemoryOperand::with_base(Register::RSP),
			Register::RAX,
		)
		.unwrap(),
	);
	e.load(RAX, slot::S0);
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
		Mnemonic::Xgetbv => Special::Xgetbv,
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
		Mnemonic::Xchg
			if i.op0_kind() == OpKind::Register
				&& i.op1_kind() == OpKind::Register
				&& i.op0_register() == Register::RBX
				&& i.op1_register() == Register::RBX =>
		{
			Special::Client
		}
		// As Linux reports them: a breakpoint after it, any other trap at the instruction.
		Mnemonic::Int3 | Mnemonic::Int1 => Special::Trap {
			signal: libc::SIGTRAP,
			rip: i.next_ip(),
		},
		Mnemonic::Ud0 | Mnemonic::Ud1 | Mnemonic::Ud2 => Special::Trap {
			signal: libc::SIGILL,
			rip: i.ip(),
		},
		_ if i.flow_control() == FlowControl::XbeginXabortXend => Special::Transaction,
		_ if matches!(i.flow_control(), FlowControl::Interrupt | FlowControl::Exception) => Special::Trap {
			signal: libc::SIGSEGV,
			rip: i.ip(),
		},
		_ => return None,
	})
}

fn ends_block(i: &Instruction) -> bool {
	special(i).is_some() || i.flow_control() != FlowControl::Next
}
