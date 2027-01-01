//! OS-independent AArch64 translation primitives.

mod cache;
mod decode;
mod emit;
#[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
pub(crate) mod linux;
#[cfg(all(test, target_arch = "aarch64", target_os = "linux"))]
mod native_test;
#[cfg(test)]
mod test;
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
#[allow(
	dead_code,
	reason = "the trampoline is called by AArch64 OS adapters and native tests"
)]
pub(crate) mod trampoline;

pub use cache::{CodeCache, flush_icache};
pub use decode::{decode_client_request, decode_function, decode_one};
pub use emit::ThreadState;
use emit::*;

use super::trace::{BlockInfo, Event, Flow, Kind};
use std::fmt;

const WORD_SIZE: u64 = 4;
const MAX_FUNCTION_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_INSTRS: usize = 48;
pub(crate) const MAX_ENTRIES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegisterUse {
	pub number: u8,
	pub class: RegisterClass,
	pub write: bool,
	pub shift: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterClass {
	General,
	Vector,
}

impl RegisterUse {
	fn general(number: u8, write: bool, shift: u8) -> Self {
		Self {
			number,
			class: RegisterClass::General,
			write,
			shift,
		}
	}
	fn vector(number: u8, write: bool, shift: u8) -> Self {
		Self {
			number,
			class: RegisterClass::Vector,
			write,
			shift,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryAccess {
	None,
	Read,
	Write,
	ReadWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstructionKind {
	Branch {
		link: bool,
		target: u64,
	},
	ConditionalBranch {
		condition: u8,
		target: u64,
	},
	CompareBranch {
		nonzero: bool,
		register: u8,
		width: u8,
		target: u64,
	},
	TestBranch {
		nonzero: bool,
		register: u8,
		bit: u8,
		width: u8,
		target: u64,
	},
	IndirectBranch {
		link: bool,
		return_: bool,
		register: u8,
	},
	Adr {
		page: bool,
		target: u64,
	},
	LiteralLoad {
		vector: bool,
		signed: bool,
		target: u64,
	},
	IntegerLoadStore,
	NeonLoadStore,
	OrderedLoadStore {
		load: bool,
	},
	Exclusive {
		load: bool,
		acquire: bool,
		release: bool,
	},
	LseAtomic {
		operation: LseOperation,
	},
	Alu,
	FpNeon {
		scalar: bool,
	},
	System {
		write: bool,
		register: SystemRegister,
	},
	Svc {
		immediate: u16,
	},
	Undefined,
	Break {
		immediate: u16,
	},
	Barrier,
	Clrex,
	Prefetch,
	Nop,
	ClientRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LseOperation {
	Cas,
	Swp,
	Ldadd,
	Ldclr,
	Ldeor,
	Ldset,
	Ldsmax,
	Ldsmin,
	Ldumax,
	Ldumin,
	Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemRegister {
	TpidrEl0,
	CntvctEl0,
	Rndr,
	Rndrrs,
	CtrEl0,
	DczidEl0,
	Fpcr,
	Fpsr,
	Nzcv,
	CntfrqEl0,
	TpidrroEl0,
	DcZva,
	Other(u16),
}

impl SystemRegister {
	pub fn from_encoding(encoding: u16) -> Self {
		match encoding {
			0xde82 => Self::TpidrEl0,
			0xdf02 => Self::CntvctEl0,
			0xd920 => Self::Rndr,
			0xd921 => Self::Rndrrs,
			0xd801 => Self::CtrEl0,
			0xd807 => Self::DczidEl0,
			0xda20 => Self::Fpcr,
			0xda21 => Self::Fpsr,
			0xda10 => Self::Nzcv,
			0xdf00 => Self::CntfrqEl0,
			0xde83 => Self::TpidrroEl0,
			other => Self::Other(other),
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedInstruction {
	pub pc: u64,
	pub word: u32,
	pub kind: InstructionKind,
	pub uses: Vec<RegisterUse>,
	pub memory: MemoryAccess,
	pub memory_size: u8,
	/// Number of guest instructions represented by this decoded item. Client requests are
	/// folded into one typed exit while retaining the five instructions they replace.
	pub instruction_count: u8,
}

impl DecodedInstruction {
	pub fn is_exclusive(&self) -> bool {
		matches!(self.kind, InstructionKind::Exclusive { .. })
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError {
	pub function: String,
	pub pc: u64,
	pub reason: String,
}
impl DecodeError {
	fn new(function: &str, pc: u64, reason: impl Into<String>) -> Self {
		Self {
			function: function.to_owned(),
			pc,
			reason: reason.into(),
		}
	}
}
impl fmt::Display for DecodeError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"unsupported AArch64 instruction in {} at {:#x}: {}",
			self.function, self.pc, self.reason
		)
	}
}
impl std::error::Error for DecodeError {}

/// A complete architectural state used by OS adapters and differential tests.
#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestState {
	pub x: [u64; 31],
	pub sp: u64,
	pub nzcv: u32,
	pub fpcr: u32,
	pub fpsr: u32,
	pub v: [u128; 32],
	pub tpidr_el0: u64,
	/// User-mode PSTATE bits restored by an AArch64 Linux signal frame.  NZCV remains separately
	/// available to the translator emitter for its fast flag path.
	pub pstate: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatcherExit {
	Svc {
		immediate: u16,
	},
	System {
		write: bool,
		register: SystemRegister,
		operand: u8,
	},
	Undefined,
	Break {
		immediate: u16,
	},
	Branch {
		link: bool,
		target: u64,
	},
	Conditional {
		condition: u8,
		taken_target: u64,
		fallthrough: u64,
	},
	Compare {
		nonzero: bool,
		register: u8,
		width: u8,
		taken_target: u64,
		fallthrough: u64,
	},
	Test {
		nonzero: bool,
		register: u8,
		bit: u8,
		width: u8,
		taken_target: u64,
		fallthrough: u64,
	},
	Indirect {
		link: bool,
		return_: bool,
		register: u8,
		return_address: Option<u64>,
	},
	ClientRequest,
	Flush {
		resume: u64,
	},
	Fallthrough {
		target: u64,
	},
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitSite {
	pub id: u32,
	pub cache_offset: usize,
	pub guest_pc: u64,
	pub next_pc: u64,
	pub block: u32,
	pub kind: DispatcherExit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Undo {
	/// Saved scratch slots for materialized x28, x30 and a far literal address.
	pub regs: [Option<u8>; 4],
	pub swap: Option<u8>,
	pub deferred: Option<(u8, u8)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
	pub cache_offset: usize,
	pub guest_pc: u64,
	pub trace_entries: u64,
	pub undo: Undo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translation {
	pub function: String,
	pub guest_pc: u64,
	pub code: Vec<u32>,
	pub instructions: Vec<DecodedInstruction>,
	pub blocks: Vec<BlockInfo>,
	pub events: Vec<Event>,
	pub block_offsets: Vec<usize>,
	pub exits: Vec<ExitSite>,
	pub points: Vec<Point>,
	marker_offsets: Vec<Option<usize>>,
	pub exit: Option<DispatcherExit>,
	block_base: u32,
	event_base: u32,
}
impl Translation {
	pub fn bytes(&self) -> Vec<u8> {
		self.code.iter().flat_map(|word| word.to_le_bytes()).collect()
	}
	pub fn emit(&self, cache: &mut CodeCache) -> Result<*const u8, String> {
		cache.write(&self.bytes())
	}
	pub fn rebase_metadata(&mut self, block_base: u32, event_base: u32) {
		assert_eq!(
			self.marker_offsets.len(),
			self.blocks.len(),
			"every translated block must have a recorded marker"
		);
		let block_delta = block_base.wrapping_sub(self.block_base);
		let event_delta = event_base.wrapping_sub(self.event_base);
		for event in &mut self.events {
			event.block = event.block.wrapping_add(block_delta);
		}
		for (block, info) in self.blocks.iter_mut().enumerate() {
			let rebased = info.first_event.wrapping_add(event_delta);
			let offset = self
				.marker_offsets
				.get(block)
				.and_then(|offset| *offset)
				.expect("every translated block must have a recorded marker");
			let marker = mov_imm(16, u64::from(rebased));
			assert!(
				offset + marker.len() <= self.code.len(),
				"recorded block marker is outside emitted code"
			);
			self.code[offset..offset + marker.len()].copy_from_slice(&marker);
			info.first_event = rebased;
		}
		for exit in &mut self.exits {
			exit.block = exit.block.wrapping_add(block_delta);
		}
		self.block_base = block_base;
		self.event_base = event_base;
	}
}

fn is_internal(instruction: &DecodedInstruction, instructions: &[DecodedInstruction]) -> bool {
	let target = match instruction.kind {
		InstructionKind::Branch { target, .. }
		| InstructionKind::ConditionalBranch { target, .. }
		| InstructionKind::CompareBranch { target, .. }
		| InstructionKind::TestBranch { target, .. } => target,
		_ => return false,
	};
	instructions.iter().any(|candidate| candidate.pc == target)
}
fn terminal_exit(instruction: &DecodedInstruction, internal: bool) -> Option<DispatcherExit> {
	if internal {
		return None;
	}
	let next = instruction.pc + WORD_SIZE;
	match instruction.kind {
		InstructionKind::Svc { immediate } => Some(DispatcherExit::Svc { immediate }),
		InstructionKind::System { write, register } => Some(DispatcherExit::System {
			write,
			register,
			operand: (instruction.word & 31) as u8,
		}),
		InstructionKind::Undefined => Some(DispatcherExit::Undefined),
		InstructionKind::Break { immediate } => Some(DispatcherExit::Break { immediate }),
		InstructionKind::Branch { link, target } => Some(DispatcherExit::Branch { link, target }),
		InstructionKind::ConditionalBranch { condition, target } => {
			if condition >= 14 {
				Some(DispatcherExit::Branch { link: false, target })
			} else {
				Some(DispatcherExit::Conditional {
					condition,
					taken_target: target,
					fallthrough: next,
				})
			}
		}
		InstructionKind::CompareBranch {
			nonzero,
			register,
			width,
			target,
		} => Some(DispatcherExit::Compare {
			nonzero,
			register,
			width,
			taken_target: target,
			fallthrough: next,
		}),
		InstructionKind::TestBranch {
			nonzero,
			register,
			bit,
			width,
			target,
		} => Some(DispatcherExit::Test {
			nonzero,
			register,
			bit,
			width,
			taken_target: target,
			fallthrough: next,
		}),
		InstructionKind::IndirectBranch {
			link,
			return_,
			register,
		} => Some(DispatcherExit::Indirect {
			link,
			return_,
			register,
			return_address: link.then_some(next),
		}),
		InstructionKind::ClientRequest => Some(DispatcherExit::ClientRequest),
		_ => None,
	}
}
fn block_info(instructions: &[DecodedInstruction], first_event: u32) -> BlockInfo {
	let last = instructions.last().expect("decoded functions are non-empty");
	let flow = match last.kind {
		InstructionKind::Branch { link: true, .. } | InstructionKind::IndirectBranch { link: true, .. } => Flow::Call,
		InstructionKind::IndirectBranch { return_: true, .. } => Flow::Return,
		InstructionKind::IndirectBranch { .. } => Flow::IndirectJump,
		_ => Flow::Other,
	};
	let mut lines = Vec::new();
	let mut previous = None;
	let mut guest_index = 0u16;
	for instruction in instructions {
		for offset in 0..instruction.instruction_count {
			let pc = instruction.pc + u64::from(offset) * WORD_SIZE;
			let line = pc >> 6;
			if previous != Some(line) {
				lines.push((guest_index, line));
				previous = Some(line);
			}
			guest_index = guest_index.saturating_add(1);
		}
	}
	BlockInfo {
		addr: instructions[0].pc,
		instrs: instructions
			.iter()
			.map(|instruction| u32::from(instruction.instruction_count))
			.sum(),
		reps: 0,
		pcs: instructions
			.iter()
			.flat_map(|instruction| {
				(0..u64::from(instruction.instruction_count)).map(move |offset| instruction.pc + offset * WORD_SIZE)
			})
			.collect(),
		flow,
		lines,
		last: last.pc + (u64::from(last.instruction_count) - 1) * WORD_SIZE,
		reads: instructions
			.iter()
			.filter(|i| matches!(i.memory, MemoryAccess::Read | MemoryAccess::ReadWrite))
			.count() as u32,
		writes: instructions
			.iter()
			.filter(|i| matches!(i.memory, MemoryAccess::Write | MemoryAccess::ReadWrite))
			.count() as u32,
		conds: instructions
			.iter()
			.filter(|i| {
				matches!(
					i.kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				)
			})
			.count() as u32,
		indirects: instructions
			.iter()
			.filter(|i| matches!(i.kind, InstructionKind::IndirectBranch { .. }))
			.count() as u32,
		events: 0,
		first_event,
	}
}
fn is_block_end(kind: InstructionKind) -> bool {
	matches!(
		kind,
		InstructionKind::Branch { .. }
			| InstructionKind::ConditionalBranch { .. }
			| InstructionKind::CompareBranch { .. }
			| InstructionKind::TestBranch { .. }
			| InstructionKind::IndirectBranch { .. }
			| InstructionKind::Svc { .. }
			| InstructionKind::System { .. }
			| InstructionKind::Undefined
			| InstructionKind::Break { .. }
			| InstructionKind::ClientRequest
	)
}

fn needs_fallthrough_exit(instructions: &[DecodedInstruction], local: bool) -> bool {
	let Some(last) = instructions.last() else {
		return false;
	};
	if terminal_exit(last, local && is_internal(last, instructions)).is_some() {
		return false;
	}
	matches!(
		last.kind,
		InstructionKind::ConditionalBranch { .. }
			| InstructionKind::CompareBranch { .. }
			| InstructionKind::TestBranch { .. }
			| InstructionKind::Branch { link: true, .. }
	) || !is_block_end(last.kind)
}

fn blocks_and_events(
	instructions: &[DecodedInstruction],
	monitor: &[bool],
	monitor_end: &[bool],
) -> (Vec<BlockInfo>, Vec<Event>) {
	let mut starts = vec![false; instructions.len() + 1];
	starts[0] = true;
	for (index, instruction) in instructions.iter().enumerate() {
		if matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. }) {
			// The load-exclusive opens a trace-reserved monitor window.  Keep it
			// at a block entry so the capacity gate runs before any window code.
			starts[index] = true;
		}
		if is_block_end(instruction.kind) && !(monitor[index] && !monitor_end[index]) {
			starts[index + 1] = true;
		}
		let target = match instruction.kind {
			InstructionKind::Branch { target, .. }
			| InstructionKind::ConditionalBranch { target, .. }
			| InstructionKind::CompareBranch { target, .. }
			| InstructionKind::TestBranch { target, .. } => Some(target),
			_ => None,
		};
		if let Some(target) = target
			&& let Some(target_index) = instructions.iter().position(|candidate| candidate.pc == target)
			&& !monitor[target_index]
		{
			starts[target_index] = true;
		}
	}
	let mut blocks = Vec::new();
	let mut events = Vec::new();
	let mut start = 0;
	while start < instructions.len() {
		let natural_end = (start + 1..=instructions.len())
			.find(|&index| starts[index])
			.unwrap_or(instructions.len());
		let mut end = natural_end.min(start + MAX_INSTRS);
		let mut entries = 0usize;
		for item in &instructions[start..end] {
			entries += match item.memory {
				MemoryAccess::ReadWrite => 2,
				MemoryAccess::None => 0,
				_ => 1,
			};
			entries += match item.kind {
				InstructionKind::ConditionalBranch { .. }
				| InstructionKind::CompareBranch { .. }
				| InstructionKind::TestBranch { .. }
				| InstructionKind::IndirectBranch { .. } => 1,
				_ => 0,
			};
			if matches!(
				item.kind,
				InstructionKind::Branch { link: true, .. } | InstructionKind::IndirectBranch { link: true, .. }
			) {
				entries += 1;
			}
		}
		while end > start + 1 && entries > MAX_ENTRIES {
			end -= 1;
			entries = 0;
			for item in &instructions[start..end] {
				entries += match item.memory {
					MemoryAccess::ReadWrite => 2,
					MemoryAccess::None => 0,
					_ => 1,
				};
				entries += match item.kind {
					InstructionKind::ConditionalBranch { .. }
					| InstructionKind::CompareBranch { .. }
					| InstructionKind::TestBranch { .. }
					| InstructionKind::IndirectBranch { .. } => 1,
					_ => 0,
				};
				if matches!(
					item.kind,
					InstructionKind::Branch { link: true, .. } | InstructionKind::IndirectBranch { link: true, .. }
				) {
					entries += 1;
				}
			}
		}
		let block_id = blocks.len() as u32;
		let first_event = events.len() as u32;
		events.push(Event {
			kind: Kind::Block,
			block: block_id,
			instr: 0,
		});
		let mut guest_index = 0u16;
		for instruction in &instructions[start..end] {
			let index = instructions
				.iter()
				.position(|candidate| candidate.pc == instruction.pc)
				.unwrap();
			let suppressed = monitor[index]
				&& !matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. })
				&& !monitor_end[index];
			let index = guest_index;
			let memory = if suppressed {
				None
			} else {
				match instruction.memory {
					MemoryAccess::Read => Some(Kind::Read(u32::from(instruction.memory_size))),
					MemoryAccess::Write => Some(Kind::Write(u32::from(instruction.memory_size))),
					MemoryAccess::ReadWrite => Some(Kind::Read(u32::from(instruction.memory_size))),
					MemoryAccess::None => None,
				}
			};
			if let Some(kind) = memory {
				events.push(Event {
					kind,
					block: block_id,
					instr: index,
				});
				if instruction.memory == MemoryAccess::ReadWrite {
					events.push(Event {
						kind: Kind::Write(u32::from(instruction.memory_size)),
						block: block_id,
						instr: index,
					});
				}
			}
			let flow = if suppressed {
				None
			} else {
				match instruction.kind {
					InstructionKind::ConditionalBranch { .. }
					| InstructionKind::CompareBranch { .. }
					| InstructionKind::TestBranch { .. } => Some(Kind::Cond),
					InstructionKind::IndirectBranch { .. } => Some(Kind::Indirect),
					_ => None,
				}
			};
			if let Some(kind) = flow {
				if matches!(
					instruction.kind,
					InstructionKind::Branch { link: true, .. }
						| InstructionKind::IndirectBranch { link: true, .. }
						| InstructionKind::IndirectBranch { return_: true, .. }
				) {
					events.push(Event {
						kind: Kind::StackLink,
						block: block_id,
						instr: index,
					});
				}
				events.push(Event {
					kind,
					block: block_id,
					instr: index,
				});
			}
			if matches!(instruction.kind, InstructionKind::Branch { link: true, .. }) {
				events.push(Event {
					kind: Kind::StackLink,
					block: block_id,
					instr: index,
				});
			}
			guest_index = guest_index.saturating_add(u16::from(instruction.instruction_count));
		}
		let mut info = block_info(&instructions[start..end], first_event);
		// `events` includes the block marker. `trace::walk` starts after that marker and
		// consumes exactly this many following event descriptors.
		info.events = events.len() as u32 - first_event - 1;
		blocks.push(info);
		start = end;
	}
	(blocks, events)
}

fn block_starts_inside_monitor(
	block: usize,
	blocks: &[BlockInfo],
	instructions: &[DecodedInstruction],
	monitor: &[bool],
) -> bool {
	instructions
		.iter()
		.position(|instruction| instruction.pc == blocks[block].addr)
		.is_some_and(|index| monitor[index])
}

/// Relocates and instruments one decoded function. Layout iteration is monotone and refuses to
/// emit when the chosen expansion lengths fail to converge.
fn remapped_instruction(instruction: &DecodedInstruction, temps: [u8; 2]) -> (DecodedInstruction, [bool; 2]) {
	let (word, written) = remap_state_regs(instruction.word, instruction, temps);
	let mut out = instruction.clone();
	out.word = word;
	for usage in &mut out.uses {
		if usage.class == RegisterClass::General {
			usage.number = match usage.number {
				28 => temps[0],
				30 => temps[1],
				number => number,
			};
		}
	}
	(out, written)
}

fn temps(instruction: &DecodedInstruction, function: &str) -> Result<([bool; 2], [u8; 2]), DecodeError> {
	let needs = [
		instruction
			.uses
			.iter()
			.any(|u| u.class == RegisterClass::General && u.number == 28),
		instruction
			.uses
			.iter()
			.any(|u| u.class == RegisterClass::General && u.number == 30),
	];
	let mut extra = Vec::new();
	let t0 = if needs[0] {
		free_gpr(instruction, &extra)
			.ok_or_else(|| DecodeError::new(function, instruction.pc, "no free GPR for x28 remapping"))?
	} else {
		0
	};
	if needs[0] {
		extra.push(t0);
	}
	let t1 = if needs[1] {
		free_gpr(instruction, &extra)
			.ok_or_else(|| DecodeError::new(function, instruction.pc, "no free GPR for x30 remapping"))?
	} else {
		0
	};
	Ok((needs, [t0, t1]))
}

fn emit_instruction(
	instruction: &DecodedInstruction,
	new_pc: u64,
	cache_pc: u64,
	offsets: &[usize],
	instructions: &[DecodedInstruction],
	function: &str,
) -> Result<Vec<u32>, DecodeError> {
	let (needs, [t0, t1]) = temps(instruction, function)?;
	if !needs[0] && !needs[1] {
		return relocate_word(instruction, new_pc, cache_pc, offsets, instructions, function);
	}
	let (mapped, written) = remapped_instruction(instruction, [t0, t1]);
	let mut out = Vec::new();
	if needs[0] {
		out.push(str_x(t0, 28, SCRATCH0));
		out.push(ldr_x(t0, 28, GUEST_X28));
	}
	if needs[1] {
		out.push(str_x(t1, 28, SCRATCH1));
		out.push(ldr_x(t1, 28, GUEST_X30));
	}
	let body_pc = new_pc + out.len() as u64 * WORD_SIZE;
	let body = relocate_word(&mapped, body_pc, cache_pc, offsets, instructions, function)?;
	if matches!(
		instruction.kind,
		InstructionKind::CompareBranch { .. } | InstructionKind::TestBranch { .. }
	) && is_internal(instruction, instructions)
	{
		let mut restore = Vec::new();
		if needs[1] {
			restore.push(ldr_x(t1, 28, SCRATCH1));
		}
		if needs[0] {
			restore.push(ldr_x(t0, 28, SCRATCH0));
		}
		let target = match instruction.kind {
			InstructionKind::CompareBranch { target, .. } | InstructionKind::TestBranch { target, .. } => target,
			_ => unreachable!(),
		};
		let jump_instruction = DecodedInstruction {
			pc: instruction.pc,
			word: 0x1400_0000,
			kind: InstructionKind::Branch { link: false, target },
			uses: Vec::new(),
			memory: MemoryAccess::None,
			memory_size: 0,
			instruction_count: 1,
		};
		let jump_pc = body_pc + WORD_SIZE + restore.len() as u64 * WORD_SIZE;
		let jump = relocate_word(&jump_instruction, jump_pc, cache_pc, offsets, instructions, function)?;
		let skip_words = 1 + restore.len() + jump.len();
		let mask = if matches!(instruction.kind, InstructionKind::CompareBranch { .. }) {
			0x7ffff
		} else {
			0x3fff
		};
		let inverted = ((mapped.word ^ (1 << 24)) & !(mask << 5)) | ((skip_words as u32) << 5);
		out.push(inverted);
		out.extend(&restore);
		out.extend(jump);
		out.extend(restore);
		return Ok(out);
	}
	out.extend(body);
	if written[0] {
		out.push(str_x(t0, 28, GUEST_X28));
	}
	if written[1] {
		out.push(str_x(t1, 28, GUEST_X30));
	}
	if needs[1] {
		out.push(ldr_x(t1, 28, SCRATCH1));
	}
	if needs[0] {
		out.push(ldr_x(t0, 28, SCRATCH0));
	}
	Ok(out)
}

fn next_pc(kind: DispatcherExit, guest_pc: u64, instruction_count: u8) -> u64 {
	match kind {
		DispatcherExit::Conditional { fallthrough, .. }
		| DispatcherExit::Compare { fallthrough, .. }
		| DispatcherExit::Test { fallthrough, .. } => fallthrough,
		DispatcherExit::Fallthrough { target } => target,
		DispatcherExit::ClientRequest => guest_pc + u64::from(instruction_count) * WORD_SIZE,
		_ => guest_pc + WORD_SIZE,
	}
}

fn block_trace_entries(info: &BlockInfo, events: &[Event]) -> usize {
	let first = info.first_event as usize;
	1 + events[first + 1..first + 1 + info.events as usize]
		.iter()
		.map(|event| event.kind.entries())
		.sum::<usize>()
}

fn trace_temps(instruction: &DecodedInstruction, function: &str) -> Result<(u8, u8), DecodeError> {
	let mut chosen = [None, None];
	for index in 0..chosen.len() {
		chosen[index] = (0..31).map(|r| r as u8).find(|r| {
			*r != 18
				&& *r != 28 && *r != 30
				&& *r != 31 && !chosen[..index].iter().flatten().any(|used| used == r)
				&& !instruction
					.uses
					.iter()
					.any(|usage| usage.class == RegisterClass::General && usage.number == *r)
		});
	}
	match (chosen[0], chosen[1]) {
		(Some(a), Some(b)) => Ok((a, b)),
		_ => Err(DecodeError::new(
			function,
			instruction.pc,
			"no free GPRs for inline trace emission",
		)),
	}
}

fn trace_begin(a: u8, b: u8) -> Vec<u32> {
	vec![str_x(a, 28, SCRATCH0), str_x(b, 28, SCRATCH1)]
}

fn trace_end(a: u8, b: u8) -> Vec<u32> {
	vec![ldr_x(b, 28, SCRATCH1), ldr_x(a, 28, SCRATCH0)]
}

fn trace_write(a: u8, b: u8) -> Vec<u32> {
	vec![
		ldr_x(b, 28, TRACE_PTR),
		str_x(a, b, 0),
		add_imm(b, b, 8),
		str_x(b, 28, TRACE_PTR),
	]
}

fn trace_guest_register(out: &mut Vec<u32>, dst: u8, register: u8) {
	match register {
		28 => out.push(ldr_x(dst, 28, GUEST_X28)),
		30 => out.push(ldr_x(dst, 28, GUEST_X30)),
		31 => out.push(mov_reg(dst, 31)),
		_ if dst != register => out.push(mov_reg(dst, register)),
		_ => {}
	}
}

fn memory_effective_address(out: &mut Vec<u32>, instruction: &DecodedInstruction, address: u8, other: u8, size: u32) {
	if let InstructionKind::LiteralLoad { target, .. } = instruction.kind {
		out.extend(mov_imm(address, target));
		return;
	}
	let base = ((instruction.word >> 5) & 31) as u8;
	if base == 31 {
		out.push(add_imm(address, 31, 0));
	} else {
		trace_guest_register(out, address, base);
	}

	let pair = is_pair_word(instruction.word);
	let register_offset = matches!(
		instruction.kind,
		InstructionKind::IntegerLoadStore | InstructionKind::NeonLoadStore
	) && !pair
		&& !is_structure_word(instruction.word)
		&& instruction.word & (1 << 24) == 0
		&& instruction.word & (1 << 21) != 0
		&& instruction.word & (1 << 11) != 0
		&& instruction.word & (1 << 10) == 0;
	if register_offset {
		let index = ((instruction.word >> 16) & 31) as u8;
		trace_guest_register(out, other, index);
		let option = ((instruction.word >> 13) & 7) as u8;
		let shift = if instruction.word & (1 << 12) != 0 {
			size.trailing_zeros() as u8
		} else {
			0
		};
		out.push(add_reg_extended(address, address, other, option, shift));
		return;
	}
	if is_structure_word(instruction.word) {
		return;
	}
	if !matches!(
		instruction.kind,
		InstructionKind::IntegerLoadStore | InstructionKind::NeonLoadStore
	) {
		return;
	}

	let (offset, signed) = if pair {
		let mode = (instruction.word >> 23) & 3;
		let offset = sign_extend_word((instruction.word >> 15) & 0x7f, 7) * i64::from(size / 2);
		// Pair encodings with bits 24:23 == 01 are post-indexed.  The
		// effective address event observes the address before writeback.
		(if mode == 1 { 0 } else { offset }, true)
	} else if matches!(
		instruction.kind,
		InstructionKind::IntegerLoadStore | InstructionKind::NeonLoadStore
	) && instruction.word & (1 << 24) == 0
	{
		(sign_extend_word((instruction.word >> 12) & 0x1ff, 9), true)
	} else {
		(i64::from((instruction.word >> 10) & 0xfff) * i64::from(size), false)
	};
	let post_index = !pair && instruction.word & (1 << 24) == 0 && matches!((instruction.word >> 10) & 3, 1);
	if offset == 0 || post_index {
		return;
	}
	if signed && offset < 0 {
		out.push(sub_imm(address, address, (-offset) as u16));
	} else if offset < 4096 {
		out.push(add_imm(address, address, offset as u16));
	} else {
		out.extend(mov_imm(other, offset as u64));
		out.push(add_reg(address, address, other));
	}
}

fn sign_extend_word(value: u32, bits: u32) -> i64 {
	let sign = 1u32 << (bits - 1);
	i64::from((value ^ sign) as i32) - i64::from(sign as i32)
}

fn is_pair_word(word: u32) -> bool {
	(word & 0x3a00_0000) == 0x2800_0000
}

fn is_structure_word(word: u32) -> bool {
	matches!(word & 0x3f00_0000, 0x0c00_0000 | 0x0d00_0000)
}

fn trace_conditional_value(out: &mut Vec<u32>, instruction: &DecodedInstruction, a: u8, b: u8) {
	match instruction.kind {
		InstructionKind::ConditionalBranch { condition, .. } => {
			// CSET Wd, cond is CSINC Wd, WZR, WZR, invert(cond).
			out.push(0x1a9f_07e0 | (u32::from(condition ^ 1) << 12) | u32::from(a));
		}
		InstructionKind::CompareBranch { register, .. } => {
			trace_guest_register(out, b, register);
			out.extend(mov_imm(a, 1));
			let skip = 4 * mov_imm(a, 0).len() as u32;
			let mut branch = instruction.word & !31;
			branch |= u32::from(b);
			branch = (branch & !(0x7ffff << 5)) | ((skip / 4) << 5);
			out.push(branch);
			out.extend(mov_imm(a, 0));
		}
		InstructionKind::TestBranch { register, bit, .. } => {
			trace_guest_register(out, b, register);
			out.extend(mov_imm(a, 1));
			let skip = 4 * mov_imm(a, 0).len() as u32;
			let mut branch = instruction.word & !31;
			branch |= u32::from(b);
			branch = (branch & !(0x3fff << 5)) | ((skip / 4) << 5);
			branch = (branch & !(0x1f << 19)) | (u32::from(bit & 31) << 19);
			out.push(branch);
			out.extend(mov_imm(a, 0));
		}
		_ => unreachable!(),
	}
}

fn trace_event_code(instruction: &DecodedInstruction, kind: Kind, a: u8, b: u8) -> Vec<u32> {
	let mut out = trace_begin(a, b);
	match kind {
		Kind::Read(size) | Kind::Write(size) => {
			memory_effective_address(&mut out, instruction, a, b, size);
			out.extend(trace_write(a, b));
		}
		Kind::Cond => {
			trace_conditional_value(&mut out, instruction, a, b);
			out.extend(trace_write(a, b));
		}
		Kind::Indirect => {
			let register = match instruction.kind {
				InstructionKind::IndirectBranch { register, .. } => register,
				_ => unreachable!(),
			};
			trace_guest_register(&mut out, a, register);
			out.extend(trace_write(a, b));
		}
		Kind::StackLink => {
			out.push(add_imm(a, 31, 0));
			out.extend(trace_write(a, b));
			let link = match instruction.kind {
				InstructionKind::Branch { link: true, .. } | InstructionKind::IndirectBranch { link: true, .. } => {
					instruction.pc + WORD_SIZE
				}
				_ => 0,
			};
			if link != 0 {
				out.extend(mov_imm(a, link));
			} else if let InstructionKind::IndirectBranch { register, .. } = instruction.kind {
				trace_guest_register(&mut out, a, register);
			}
			out.extend(trace_write(a, b));
		}
		_ => {}
	}
	out.extend(trace_end(a, b));
	out
}

fn inline_trace_code(
	instruction: &DecodedInstruction,
	block: usize,
	blocks: &[BlockInfo],
	events: &[Event],
	function: &str,
) -> Result<Vec<u32>, DecodeError> {
	let local = blocks[block]
		.pcs
		.iter()
		.position(|pc| *pc == instruction.pc)
		.unwrap_or(0) as u16;
	let kinds: Vec<_> = events
		.iter()
		.skip(blocks[block].first_event as usize + 1)
		.take(blocks[block].events as usize)
		.filter(|event| event.instr == local)
		.map(|event| event.kind)
		.collect();
	if kinds.is_empty() {
		return Ok(Vec::new());
	}
	let (a, b) = trace_temps(instruction, function)?;
	let mut out = Vec::new();
	for kind in kinds {
		out.extend(trace_event_code(instruction, kind, a, b));
	}
	Ok(out)
}

fn inline_trace_entries(
	instruction: &DecodedInstruction,
	block: usize,
	blocks: &[BlockInfo],
	events: &[Event],
) -> usize {
	let local = blocks[block]
		.pcs
		.iter()
		.position(|pc| *pc == instruction.pc)
		.unwrap_or(0) as u16;
	events
		.iter()
		.skip(blocks[block].first_event as usize + 1)
		.take(blocks[block].events as usize)
		.filter(|event| event.instr == local)
		.map(|event| event.kind.entries())
		.sum()
}

fn monitor_literal_is_far(instruction: &DecodedInstruction, new_pc: u64) -> bool {
	match instruction.kind {
		InstructionKind::LiteralLoad { target, .. } => !in_signed_range(target as i128 - new_pc as i128, 19),
		_ => false,
	}
}

fn monitor_exit_targets(
	instruction: &DecodedInstruction,
	index: usize,
	instructions: &[DecodedInstruction],
	monitor: &[bool],
) -> (Option<u64>, Option<u64>) {
	let target = match instruction.kind {
		InstructionKind::ConditionalBranch { target, .. }
		| InstructionKind::CompareBranch { target, .. }
		| InstructionKind::TestBranch { target, .. } => target,
		_ => return (None, None),
	};
	let target_exit = instructions
		.iter()
		.position(|candidate| candidate.pc == target)
		.filter(|&target_index| !monitor[target_index])
		.map(|_| target);
	let fallthrough = (index + 1 < instructions.len()).then_some(instruction.pc + WORD_SIZE);
	let fallthrough_exit = fallthrough.filter(|pc| {
		instructions
			.iter()
			.position(|candidate| candidate.pc == *pc)
			.is_some_and(|target_index| !monitor[target_index])
	});
	(target_exit, fallthrough_exit)
}

fn monitor_conditional_to(
	instruction: &DecodedInstruction,
	new_pc: u64,
	target: u64,
	function: &str,
) -> Result<Vec<u32>, DecodeError> {
	match instruction.kind {
		InstructionKind::ConditionalBranch { condition, .. } => {
			relocate_conditional(instruction.word, new_pc, target, condition)
		}
		InstructionKind::CompareBranch { .. } => relocate_compare_branch(instruction.word, new_pc, target),
		InstructionKind::TestBranch { .. } => relocate_test_branch(instruction.word, new_pc, target),
		_ => Err(DecodeError::new(
			function,
			instruction.pc,
			"monitor exit is not conditional",
		)),
	}
}

fn deferred_conditional_value(instruction: &DecodedInstruction, a: u8, b: u8, swapped: bool) -> Vec<u32> {
	match instruction.kind {
		InstructionKind::ConditionalBranch { condition, .. } => {
			// CSET is an alias of CSINC and does not modify NZCV, so the
			// original B.cond still observes the guest flags.
			vec![0x1a9f_07e0 | (u32::from(condition ^ 1) << 12) | u32::from(a)]
		}
		InstructionKind::CompareBranch { register, .. } => {
			let mut out = Vec::new();
			if swapped && register == 28 {
				out.push(mov_reg(b, 28));
			} else {
				trace_guest_register(&mut out, b, register);
			}
			out.extend(mov_imm(a, 1));
			let skip = 4 * mov_imm(a, 0).len() as u32;
			let mut branch = instruction.word & !31;
			branch |= u32::from(b);
			branch = (branch & !(0x7ffff << 5)) | ((skip / 4) << 5);
			out.push(branch);
			out.extend(mov_imm(a, 0));
			out
		}
		InstructionKind::TestBranch { register, bit, .. } => {
			let mut out = Vec::new();
			if swapped && register == 28 {
				out.push(mov_reg(b, 28));
			} else {
				trace_guest_register(&mut out, b, register);
			}
			out.extend(mov_imm(a, 1));
			let skip = 4 * mov_imm(a, 0).len() as u32;
			let mut branch = instruction.word & !31;
			branch |= u32::from(b);
			branch = (branch & !(0x3fff << 5)) | ((skip / 4) << 5);
			branch = (branch & !(0x1f << 19)) | (u32::from(bit & 31) << 19);
			out.push(branch);
			out.extend(mov_imm(a, 0));
			out
		}
		_ => unreachable!(),
	}
}

fn deferred_conditional_trace(value: u8, scratch: u8) -> Vec<u32> {
	let mut out = trace_begin(value, scratch);
	out.extend(trace_write(value, scratch));
	out.extend(trace_end(value, scratch));
	out
}

fn deferred_register_save(a: u8, b: u8) -> Vec<u32> {
	vec![str_x(a, 28, DEFERRED0), str_x(b, 28, DEFERRED1)]
}

fn deferred_register_restore(a: u8, b: u8) -> Vec<u32> {
	vec![ldr_x(a, 28, DEFERRED0), ldr_x(b, 28, DEFERRED1)]
}

fn monitor_jump_to(
	instruction: &DecodedInstruction,
	new_pc: u64,
	target: u64,
	cache_pc: u64,
	offsets: &[usize],
	instructions: &[DecodedInstruction],
	function: &str,
) -> Result<Vec<u32>, DecodeError> {
	let jump = DecodedInstruction {
		pc: instruction.pc,
		word: 0x1400_0000,
		kind: InstructionKind::Branch { link: false, target },
		uses: Vec::new(),
		memory: MemoryAccess::None,
		memory_size: 0,
		instruction_count: 1,
	};
	relocate_word(&jump, new_pc, cache_pc, offsets, instructions, function)
}

/// Emit a conditional monitor edge without writing the trace while the local
/// exclusive monitor is active.  The condition executes in the window, and
/// each edge that leaves it restores x28, records the deferred condition, and
/// then transfers to the original guest target.
struct MonitorExitContext<'a> {
	cache_pc: u64,
	offsets: &'a [usize],
	instructions: &'a [DecodedInstruction],
	monitor: &'a [bool],
	function: &'a str,
}

fn monitor_exit_branch_code(
	instruction: &DecodedInstruction,
	index: usize,
	new_pc: u64,
	context: MonitorExitContext<'_>,
	swap: Option<u8>,
	deferred: (u8, u8),
) -> Result<Vec<u32>, DecodeError> {
	let MonitorExitContext {
		cache_pc,
		offsets,
		instructions,
		monitor,
		function,
	} = context;
	let (target_exit, fallthrough_exit) = monitor_exit_targets(instruction, index, instructions, monitor);
	let restore = swap
		.map(|register| {
			vec![
				str_x(28, register, GUEST_X28),
				mov_reg(28, register),
				ldr_x(register, 28, SCRATCH2),
			]
		})
		.unwrap_or_default();
	let trace = deferred_conditional_trace(deferred.0, deferred.1);
	let saved = deferred_register_restore(deferred.0, deferred.1);
	let stub_len = |jump_len: usize| restore.len() + trace.len() + saved.len() + jump_len;
	let mut out = Vec::new();
	match (target_exit, fallthrough_exit) {
		(Some(target), Some(fallthrough)) => {
			let target_jump_pc = new_pc + (2 + restore.len() + trace.len() + saved.len()) as u64 * WORD_SIZE;
			let target_jump = monitor_jump_to(
				instruction,
				target_jump_pc,
				target,
				cache_pc,
				offsets,
				instructions,
				function,
			)?;
			let target_len = stub_len(target_jump.len());
			let fall_jump_pc = new_pc + (2 + target_len + restore.len() + trace.len() + saved.len()) as u64 * WORD_SIZE;
			let fall_jump = monitor_jump_to(
				instruction,
				fall_jump_pc,
				fallthrough,
				cache_pc,
				offsets,
				instructions,
				function,
			)?;
			let target_len = stub_len(target_jump.len());
			let fall_offset = 2 + target_len;
			out.extend(monitor_conditional_to(instruction, new_pc, new_pc + 8, function)?);
			out.extend(monitor_jump_to(
				instruction,
				new_pc + 4,
				new_pc + (fall_offset as u64) * WORD_SIZE,
				cache_pc,
				offsets,
				instructions,
				function,
			)?);
			out.extend(&restore);
			out.extend(&trace);
			out.extend(&saved);
			out.extend(target_jump);
			out.extend(&restore);
			out.extend(&trace);
			out.extend(&saved);
			out.extend(fall_jump);
		}
		(Some(target), None) => {
			let jump_pc = new_pc + (2 + restore.len() + trace.len() + saved.len()) as u64 * WORD_SIZE;
			let jump = monitor_jump_to(instruction, jump_pc, target, cache_pc, offsets, instructions, function)?;
			let total = 2 + stub_len(jump.len());
			out.extend(monitor_conditional_to(instruction, new_pc, new_pc + 8, function)?);
			out.extend(monitor_jump_to(
				instruction,
				new_pc + 4,
				new_pc + total as u64 * WORD_SIZE,
				cache_pc,
				offsets,
				instructions,
				function,
			)?);
			out.extend(&restore);
			out.extend(&trace);
			out.extend(&saved);
			out.extend(jump);
		}
		(None, Some(fallthrough)) => {
			let target = match instruction.kind {
				InstructionKind::ConditionalBranch { target, .. }
				| InstructionKind::CompareBranch { target, .. }
				| InstructionKind::TestBranch { target, .. } => target,
				_ => unreachable!(),
			};
			let internal_target = instructions
				.iter()
				.position(|candidate| candidate.pc == target)
				.map(|target_index| cache_pc + offsets[target_index] as u64 * WORD_SIZE)
				.expect("monitor branch target must be in the decoded function");
			let condition = monitor_conditional_to(instruction, new_pc, internal_target, function)?;
			let jump_pc = new_pc + (condition.len() + restore.len() + trace.len() + saved.len()) as u64 * WORD_SIZE;
			let jump = monitor_jump_to(
				instruction,
				jump_pc,
				fallthrough,
				cache_pc,
				offsets,
				instructions,
				function,
			)?;
			out.extend(condition);
			out.extend(&restore);
			out.extend(&trace);
			out.extend(&saved);
			out.extend(jump);
		}
		(None, None) => {
			return relocate_word(instruction, new_pc, cache_pc, offsets, instructions, function);
		}
	}
	Ok(out)
}

/// Relocate a decoded function into a code cache using x28 as the state register.
pub fn translate_function(
	bytes: &[u8],
	guest_pc: u64,
	cache_pc: u64,
	function: &str,
) -> Result<Translation, DecodeError> {
	let instructions = decode_function(bytes, guest_pc, function)?;
	translate(instructions, guest_pc, cache_pc, function, true, None)
}

#[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
pub(crate) fn starts_request(bytes: &[u8]) -> bool {
	bytes.len() >= 20
		&& decode_client_request(&std::array::from_fn::<_, 5, _>(|i| {
			u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
		}))
		.is_some()
}

/// Translate just the next straight-line region. Back edges return to the
/// dispatcher too, so a loop cannot bypass hooks, signals or invalidation.
#[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
pub(crate) fn translate_block(
	bytes: &[u8],
	guest_pc: u64,
	cache_pc: u64,
	function: &str,
) -> Result<Translation, DecodeError> {
	if !bytes.len().is_multiple_of(4) {
		return Err(DecodeError::new(function, guest_pc, "truncated instruction"));
	}
	let mut len = 0;
	let mut exclusive = false;
	let mut forward_exit = None;
	let mut closed = false;
	for word in bytes.as_chunks::<4>().0 {
		let pc = guest_pc + len as u64;
		if starts_request(&bytes[len..]) {
			len += 20;
			break;
		}
		if len != 0 && !exclusive && bytes.len() - len < 20 && u32::from_le_bytes(*word) == decode::CLIENT_ROTATES[0] {
			break;
		}
		let i = decode_one(u32::from_le_bytes(*word), pc, function)?;
		if matches!(i.kind, InstructionKind::Exclusive { load: true, .. }) {
			if len != 0 {
				break;
			}
			exclusive = true;
		}
		len += 4;
		if exclusive {
			// A failed compare can branch over STXR and its retry. Include
			// that exit instruction so the monitor planner can route both
			// edges without any trampoline call between LDXR and STXR.
			if !closed
				&& let InstructionKind::ConditionalBranch { target, .. }
				| InstructionKind::CompareBranch { target, .. }
				| InstructionKind::TestBranch { target, .. } = i.kind
			{
				forward_exit = Some(target);
			}
			if matches!(
				i.kind,
				InstructionKind::Exclusive { load: false, .. } | InstructionKind::Clrex
			) {
				closed = true;
			}
			if closed && forward_exit.is_none_or(|target| pc >= target) {
				break;
			}
		} else if is_block_end(i.kind) {
			break;
		}
	}
	let instructions = decode_function(&bytes[..len], guest_pc, function)?;
	let store = linux::exclusive_store(&instructions, function)?;
	translate(instructions, guest_pc, cache_pc, function, exclusive, store)
}

fn translate(
	instructions: Vec<DecodedInstruction>,
	guest_pc: u64,
	cache_pc: u64,
	function: &str,
	local: bool,
	store: Option<(usize, [u32; 5])>,
) -> Result<Translation, DecodeError> {
	let (monitor, monitor_swap, monitor_end, deferred_temps, deferred_before_end, deferred_save_at) =
		monitor_plan(&instructions, function)?;
	let (blocks, events) = blocks_and_events(&instructions, &monitor, &monitor_end);
	let flush_base = instructions
		.iter()
		.filter(|instruction| terminal_exit(instruction, local && is_internal(instruction, &instructions)).is_some())
		.count()
		+ usize::from(needs_fallthrough_exit(&instructions, local));
	let mut body_offsets = vec![0usize; instructions.len()];
	let mut target_offsets = vec![0usize; instructions.len()];
	let mut converged = false;
	for _ in 0..64 {
		let mut next_body = Vec::with_capacity(instructions.len());
		let mut next_target = vec![0usize; instructions.len()];
		let mut offset = 0usize;
		for (index, instruction) in instructions.iter().enumerate() {
			next_target[index] = offset;
			let block = blocks.iter().rposition(|b| b.addr <= instruction.pc).unwrap_or(0);
			let block_start = blocks[block].addr == instruction.pc;
			let monitor_swap_start =
				monitor_swap[index].is_some() && (index == 0 || monitor_swap[index - 1] != monitor_swap[index]);
			let monitor_window_start = matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. });
			if block_start && (!monitor[index] || monitor_swap_start || monitor_window_start) {
				// A monitor window can emit a deferred marker after the
				// store-exclusive or CLREX.  Reserve the complete trace
				// window before executing its load-exclusive instruction so
				// that the post-window marker never writes past TRACE_END.
				let reserved_entries = if monitor_window_start {
					MAX_ENTRIES - 1
				} else {
					block_trace_entries(&blocks[block], &events).saturating_sub(1)
				};
				let (prefix, _, _) =
					trace_prefix(blocks[block].first_event, reserved_entries, (flush_base + block) as u32);
				offset += prefix.len();
			}
			next_body.push(offset);
			if !monitor[index] || matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. }) {
				offset += inline_trace_code(instruction, block, &blocks, &events, function)?.len();
			}
			let internal = local && is_internal(instruction, &instructions);
			let this_exit = terminal_exit(instruction, internal);
			let monitor_prefix = usize::from(
				monitor_swap[index].is_some() && (index == 0 || monitor_swap[index - 1] != monitor_swap[index]),
			) * 3;
			let deferred_monitor_exit = monitor_end[index]
				&& matches!(
					instruction.kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				);
			let monitor_suffix =
				usize::from(monitor_swap[index].is_some() && monitor_end[index] && !deferred_monitor_exit) * 3;
			let deferred_save = deferred_save_at[index]
				.map(|(a, b)| deferred_register_save(a, b).len())
				.unwrap_or(0);
			let deferred_len = deferred_temps[index]
				.map(|(a, b)| deferred_conditional_value(instruction, a, b, monitor_swap[index].is_some()).len())
				.unwrap_or(0)
				+ deferred_save;
			let monitor_marker_len = if monitor_end[index]
				&& matches!(
					instruction.kind,
					InstructionKind::Exclusive { load: false, .. } | InstructionKind::Clrex
				) && block_starts_inside_monitor(block, &blocks, &instructions, &monitor)
			{
				trace_marker(blocks[block].first_event).0.len()
			} else {
				0
			};
			let len = if let Some((_, words)) = store.filter(|(i, _)| *i == index) {
				words.len()
			} else if let Some(exit) = this_exit {
				let link = matches!(exit, DispatcherExit::Branch { link: true, .. })
					|| matches!(exit, DispatcherExit::Indirect { link: true, register, .. } if register != 30);
				usize::from(link) * 7 + exit_stub(0).len()
			} else if deferred_monitor_exit {
				monitor_exit_branch_code(
					instruction,
					index,
					cache_pc + (offset + monitor_prefix + deferred_len) as u64 * WORD_SIZE,
					MonitorExitContext {
						cache_pc,
						offsets: &target_offsets,
						instructions: &instructions,
						monitor: &monitor,
						function,
					},
					monitor_swap[index],
					deferred_temps[index].expect("monitor branch has deferred condition registers"),
				)?
				.len()
			} else {
				if monitor[index] && monitor_literal_is_far(instruction, cache_pc + offset as u64 * WORD_SIZE) {
					return Err(DecodeError::new(
						function,
						instruction.pc,
						"far literal cannot be materialized inside an exclusive monitor window",
					));
				}
				if monitor_swap[index].is_some() {
					relocate_word(
						instruction,
						cache_pc + offset as u64 * WORD_SIZE,
						cache_pc,
						&target_offsets,
						&instructions,
						function,
					)?
				} else {
					emit_instruction(
						instruction,
						cache_pc + offset as u64 * WORD_SIZE,
						cache_pc,
						&target_offsets,
						&instructions,
						function,
					)?
				}
				.len()
			};
			offset += monitor_prefix + deferred_len + len + monitor_suffix;
			if monitor_end[index]
				&& matches!(
					instruction.kind,
					InstructionKind::Exclusive { load: false, .. } | InstructionKind::Clrex
				) {
				for &branch in &deferred_before_end[index] {
					let (a, b) = deferred_temps[branch].expect("deferred monitor branch has registers");
					offset += deferred_conditional_trace(a, b).len();
				}
				if let Some(&(a, b)) = deferred_before_end[index]
					.first()
					.and_then(|branch| deferred_temps[*branch].as_ref())
				{
					offset += deferred_register_restore(a, b).len();
				}
				offset += inline_trace_code(instruction, block, &blocks, &events, function)?.len();
			}
			offset += monitor_marker_len;
		}
		if next_body == body_offsets && next_target == target_offsets {
			converged = true;
			break;
		}
		body_offsets = next_body;
		target_offsets = next_target;
	}
	if !converged {
		return Err(DecodeError::new(
			function,
			guest_pc,
			"AArch64 relocation layout did not converge",
		));
	}

	let mut block_offsets = vec![0usize; blocks.len()];
	let mut code = Vec::new();
	let mut exits = Vec::new();
	let mut marker_offsets = vec![None; blocks.len()];
	let mut emitted_offsets = vec![0usize; instructions.len()];
	let mut points = Vec::with_capacity(instructions.len());
	let mut trace_entries = 0u64;
	let mut last_exit = None;
	let mut deferred = None;
	for (index, instruction) in instructions.iter().enumerate() {
		emitted_offsets[index] = code.len();
		let block = blocks
			.iter()
			.position(|b| b.addr == instruction.pc)
			.unwrap_or_else(|| blocks.iter().rposition(|b| b.addr < instruction.pc).unwrap_or(0));
		let monitor_swap_start =
			monitor_swap[index].is_some() && (index == 0 || monitor_swap[index - 1] != monitor_swap[index]);
		let monitor_window_start = matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. });
		if blocks.get(block).is_some_and(|b| b.addr == instruction.pc) {
			block_offsets[block] = code.len();
			if !monitor[index] || monitor_swap_start || monitor_window_start {
				let reserved_entries = if monitor_window_start {
					MAX_ENTRIES - 1
				} else {
					block_trace_entries(&blocks[block], &events).saturating_sub(1)
				};
				let flush_id = flush_base + block;
				let (prefix, flush_offset, marker_offset) =
					trace_prefix(blocks[block].first_event, reserved_entries, flush_id as u32);
				marker_offsets[block] = Some(code.len() + marker_offset);
				let cache_offset = code.len() + flush_offset;
				code.extend(prefix);
				exits.push(ExitSite {
					id: flush_id as u32,
					cache_offset,
					guest_pc: instruction.pc,
					next_pc: instruction.pc,
					block: block as u32,
					kind: DispatcherExit::Flush { resume: instruction.pc },
				});
				trace_entries += 1;
			}
		}
		if !monitor[index] || matches!(instruction.kind, InstructionKind::Exclusive { load: true, .. }) {
			code.extend(inline_trace_code(instruction, block, &blocks, &events, function)?);
			trace_entries += inline_trace_entries(instruction, block, &blocks, &events) as u64;
		}
		let monitor_swap_start =
			monitor_swap[index].is_some() && (index == 0 || monitor_swap[index - 1] != monitor_swap[index]);
		if let Some((a, b)) = deferred_save_at[index] {
			code.extend(deferred_register_save(a, b));
		}
		if monitor_swap_start {
			let swap = monitor_swap[index].unwrap();
			code.extend([str_x(swap, 28, SCRATCH2), mov_reg(swap, 28), ldr_x(28, swap, GUEST_X28)]);
		}
		if let Some((a, b)) = deferred_temps[index] {
			code.extend(deferred_conditional_value(
				instruction,
				a,
				b,
				monitor_swap[index].is_some(),
			));
		}
		let internal = local && is_internal(instruction, &instructions);
		let dispatch = terminal_exit(instruction, internal);
		let cache_offset = code.len();
		let restore_before_exit = dispatch.is_some() && monitor_swap[index].is_some() && monitor_end[index];
		let deferred_monitor_exit = monitor_end[index]
			&& matches!(
				instruction.kind,
				InstructionKind::ConditionalBranch { .. }
					| InstructionKind::CompareBranch { .. }
					| InstructionKind::TestBranch { .. }
			);
		if restore_before_exit {
			let swap = monitor_swap[index].unwrap();
			code.extend([str_x(28, swap, GUEST_X28), mov_reg(28, swap), ldr_x(swap, 28, SCRATCH2)]);
		}
		if let Some((_, words)) = store.filter(|(i, _)| *i == index) {
			code.extend(words);
		} else if let Some(kind) = dispatch {
			if matches!(kind, DispatcherExit::Branch { link: true, .. })
				|| matches!(kind, DispatcherExit::Indirect { link: true, register, .. } if register != 30)
			{
				code.push(str_x(16, 28, SCRATCH0));
				code.extend(mov_imm(16, instruction.pc + WORD_SIZE));
				code.push(str_x(16, 28, GUEST_X30));
				code.push(ldr_x(16, 28, SCRATCH0));
			}
			let id = exits
				.iter()
				.filter(|site| !matches!(site.kind, DispatcherExit::Flush { .. }))
				.count() as u32;
			code.extend(exit_stub(id));
			let site = ExitSite {
				id,
				cache_offset,
				guest_pc: instruction.pc,
				next_pc: next_pc(kind, instruction.pc, instruction.instruction_count),
				block: block as u32,
				kind,
			};
			exits.push(site);
			last_exit = Some(kind);
		} else if deferred_monitor_exit {
			let new_pc = cache_pc + code.len() as u64 * WORD_SIZE;
			code.extend(monitor_exit_branch_code(
				instruction,
				index,
				new_pc,
				MonitorExitContext {
					cache_pc,
					offsets: &target_offsets,
					instructions: &instructions,
					monitor: &monitor,
					function,
				},
				monitor_swap[index],
				deferred_temps[index].expect("monitor branch has deferred condition registers"),
			)?);
		} else {
			let new_pc = cache_pc + code.len() as u64 * WORD_SIZE;
			if monitor[index] && monitor_literal_is_far(instruction, new_pc) {
				return Err(DecodeError::new(
					function,
					instruction.pc,
					"far literal cannot be materialized inside an exclusive monitor window",
				));
			}
			if monitor_swap[index].is_some() {
				if instruction
					.uses
					.iter()
					.any(|u| u.class == RegisterClass::General && u.number == 30)
				{
					return Err(DecodeError::new(
						function,
						instruction.pc,
						"x30 use is unmaterializable inside an exclusive monitor window",
					));
				}
				code.extend(relocate_word(
					instruction,
					new_pc,
					cache_pc,
					&target_offsets,
					&instructions,
					function,
				)?);
			} else {
				code.extend(emit_instruction(
					instruction,
					new_pc,
					cache_pc,
					&target_offsets,
					&instructions,
					function,
				)?);
			}
		}
		if monitor_swap[index].is_some() && monitor_end[index] && !restore_before_exit && !deferred_monitor_exit {
			let swap = monitor_swap[index].unwrap();
			code.extend([str_x(28, swap, GUEST_X28), mov_reg(28, swap), ldr_x(swap, 28, SCRATCH2)]);
		}
		if monitor_end[index]
			&& matches!(
				instruction.kind,
				InstructionKind::Exclusive { load: false, .. } | InstructionKind::Clrex
			) {
			for &branch in &deferred_before_end[index] {
				let (a, b) = deferred_temps[branch].expect("deferred monitor branch has registers");
				code.extend(deferred_conditional_trace(a, b));
				trace_entries += 1;
			}
			if let Some(&(a, b)) = deferred_before_end[index]
				.first()
				.and_then(|branch| deferred_temps[*branch].as_ref())
			{
				code.extend(deferred_register_restore(a, b));
			}
			if block_starts_inside_monitor(block, &blocks, &instructions, &monitor) {
				let (marker, marker_offset) = trace_marker(blocks[block].first_event);
				marker_offsets[block] = Some(code.len() + marker_offset);
				code.extend(marker);
				trace_entries += 1;
			}
			code.extend(inline_trace_code(instruction, block, &blocks, &events, function)?);
			trace_entries += inline_trace_entries(instruction, block, &blocks, &events) as u64;
		}
		let mut undo = Undo {
			swap: monitor_swap[index],
			deferred,
			..Default::default()
		};
		if monitor_swap[index].is_none() && dispatch.is_none() {
			let (needed, registers) = temps(instruction, function)?;
			for k in 0..2 {
				undo.regs[k] = needed[k].then_some(registers[k]);
			}
			if matches!(instruction.kind, InstructionKind::LiteralLoad { .. }) {
				let at = cache_offset + 2 * needed.into_iter().filter(|&v| v).count();
				if monitor_literal_is_far(instruction, cache_pc + at as u64 * WORD_SIZE) {
					// The first word of the literal expansion saves its address register.
					undo.regs[3] = Some((code[at] & 31) as u8);
				}
			}
		}
		if deferred_temps[index].is_some() {
			deferred = deferred_temps[index];
		}
		if !deferred_before_end[index].is_empty() {
			deferred = None;
		}
		points.push(Point {
			cache_offset,
			guest_pc: instruction.pc,
			trace_entries,
			undo,
		});
	}
	for (index, expected) in target_offsets.iter().copied().enumerate() {
		assert_eq!(
			emitted_offsets[index], expected,
			"AArch64 layout drift at guest instruction {:#x}",
			instructions[index].pc
		);
	}
	for (block, offset) in block_offsets.iter().copied().enumerate() {
		let index = instructions
			.iter()
			.position(|instruction| instruction.pc == blocks[block].addr)
			.expect("every block has a guest entry");
		assert_eq!(
			offset, emitted_offsets[index],
			"block entry layout drift for block {block}"
		);
	}
	if needs_fallthrough_exit(&instructions, local) {
		let instruction = instructions.last().unwrap();
		let kind = DispatcherExit::Fallthrough {
			target: instruction.pc + u64::from(instruction.instruction_count) * WORD_SIZE,
		};
		let id = exits
			.iter()
			.filter(|site| !matches!(site.kind, DispatcherExit::Flush { .. }))
			.count() as u32;
		let cache_offset = code.len();
		code.extend(exit_stub(id));
		let block = blocks.len().saturating_sub(1) as u32;
		exits.push(ExitSite {
			id,
			cache_offset,
			guest_pc: instruction.pc,
			next_pc: instruction.pc + u64::from(instruction.instruction_count) * WORD_SIZE,
			block,
			kind,
		});
		last_exit = Some(kind);
	}
	Ok(Translation {
		function: function.to_owned(),
		guest_pc,
		code,
		instructions,
		blocks,
		events,
		block_offsets,
		exits,
		points,
		marker_offsets,
		exit: last_exit,
		block_base: 0,
		event_base: 0,
	})
}

type MonitorPlan = (
	Vec<bool>,
	Vec<Option<u8>>,
	Vec<bool>,
	Vec<Option<(u8, u8)>>,
	Vec<Vec<usize>>,
	Vec<Option<(u8, u8)>>,
);

fn monitor_plan(instructions: &[DecodedInstruction], function: &str) -> Result<MonitorPlan, DecodeError> {
	let mut successors = vec![Vec::new(); instructions.len()];
	for (index, instruction) in instructions.iter().enumerate() {
		let fallthrough = (index + 1 < instructions.len()).then_some(index + 1);
		match instruction.kind {
			InstructionKind::Branch { target, .. }
			| InstructionKind::ConditionalBranch { target, .. }
			| InstructionKind::CompareBranch { target, .. }
			| InstructionKind::TestBranch { target, .. } => {
				if let Some(target) = instructions.iter().position(|candidate| candidate.pc == target) {
					successors[index].push(target);
				}
				if matches!(
					instruction.kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				) && let Some(next) = fallthrough
				{
					successors[index].push(next);
				}
			}
			InstructionKind::IndirectBranch { .. }
			| InstructionKind::Svc { .. }
			| InstructionKind::System { .. }
			| InstructionKind::Undefined
			| InstructionKind::Break { .. }
			| InstructionKind::ClientRequest => {}
			_ => {
				if let Some(next) = fallthrough {
					successors[index].push(next);
				}
			}
		}
	}

	let mut active = vec![false; instructions.len()];
	let mut swap = vec![None; instructions.len()];
	let mut end = vec![false; instructions.len()];
	let mut deferred_temps = vec![None; instructions.len()];
	let mut deferred_before_end = vec![Vec::new(); instructions.len()];
	let mut deferred_save_at = vec![None; instructions.len()];
	// Whether a CFG node can reach the terminating STLXR/CLREX of this
	// particular monitor window.  A conditional edge that cannot reach such a
	// terminator leaves the window and is handled by a deferred exit stub.
	fn reaches_terminator(
		index: usize,
		load_index: usize,
		instructions: &[DecodedInstruction],
		successors: &[Vec<usize>],
		seen: &mut [bool],
	) -> bool {
		if seen[index] {
			return false;
		}
		seen[index] = true;
		if index == load_index
			|| matches!(
				instructions[index].kind,
				InstructionKind::Exclusive { load: true, .. } | InstructionKind::Clrex
			) {
			return false;
		}
		if matches!(instructions[index].kind, InstructionKind::Exclusive { load: false, .. }) {
			return true;
		}
		if successors[index].is_empty() {
			return false;
		}
		successors[index]
			.iter()
			.any(|&next| reaches_terminator(next, load_index, instructions, successors, seen))
	}
	fn collect_terminators(
		index: usize,
		instructions: &[DecodedInstruction],
		successors: &[Vec<usize>],
		seen: &mut [bool],
		out: &mut Vec<usize>,
	) {
		if seen[index] {
			return;
		}
		seen[index] = true;
		if matches!(
			instructions[index].kind,
			InstructionKind::Exclusive { load: true, .. } | InstructionKind::Clrex
		) {
			return;
		}
		if matches!(instructions[index].kind, InstructionKind::Exclusive { load: false, .. }) {
			out.push(index);
			return;
		}
		for &next in &successors[index] {
			collect_terminators(next, instructions, successors, seen, out);
		}
	}

	for (load_index, load) in instructions.iter().enumerate() {
		if !matches!(load.kind, InstructionKind::Exclusive { load: true, .. }) {
			continue;
		}
		let mut region = vec![load_index];
		let mut stack = successors[load_index].clone();
		let mut seen = vec![false; instructions.len()];
		seen[load_index] = true;
		let mut terminated = false;
		while let Some(index) = stack.pop() {
			if seen[index] {
				continue;
			}
			seen[index] = true;
			let instruction = &instructions[index];
			region.push(index);
			match instruction.kind {
				InstructionKind::Exclusive { load: false, .. } | InstructionKind::Clrex => {
					end[index] = true;
					terminated = true;
					continue;
				}
				_ => {}
			}
			if matches!(instruction.memory, MemoryAccess::Write | MemoryAccess::ReadWrite) {
				return Err(DecodeError::new(
					function,
					instruction.pc,
					"store inside an exclusive monitor window",
				));
			}
			if successors[index].is_empty() {
				if terminal_exit(instruction, false).is_some() {
					end[index] = true;
					terminated = true;
					continue;
				}
				return Err(DecodeError::new(
					function,
					instruction.pc,
					"exclusive monitor reaches function exit",
				));
			}
			let mut leaves_window = false;
			if matches!(
				instruction.kind,
				InstructionKind::ConditionalBranch { .. }
					| InstructionKind::CompareBranch { .. }
					| InstructionKind::TestBranch { .. }
			) {
				let target = match instruction.kind {
					InstructionKind::ConditionalBranch { target, .. }
					| InstructionKind::CompareBranch { target, .. }
					| InstructionKind::TestBranch { target, .. } => target,
					_ => unreachable!(),
				};
				if !instructions.iter().any(|candidate| candidate.pc == target) {
					return Err(DecodeError::new(
						function,
						instruction.pc,
						"external conditional exit inside an exclusive monitor window",
					));
				}
			}
			let mut terminators = Vec::new();
			for &successor in &successors[index] {
				collect_terminators(
					successor,
					instructions,
					&successors,
					&mut vec![false; instructions.len()],
					&mut terminators,
				);
			}
			terminators.sort_unstable();
			terminators.dedup();
			if matches!(
				instruction.kind,
				InstructionKind::ConditionalBranch { .. }
					| InstructionKind::CompareBranch { .. }
					| InstructionKind::TestBranch { .. }
			) && terminators.len() > 1
			{
				return Err(DecodeError::new(
					function,
					instruction.pc,
					"multiple monitor terminators reachable from conditional branch",
				));
			}
			if let Some(target_index) = match instruction.kind {
				InstructionKind::ConditionalBranch { target, .. }
				| InstructionKind::CompareBranch { target, .. }
				| InstructionKind::TestBranch { target, .. } => instructions.iter().position(|candidate| candidate.pc == target),
				_ => None,
			} && (terminators.contains(&target_index)
				|| reaches_terminator(
					target_index,
					load_index,
					instructions,
					&successors,
					&mut vec![false; instructions.len()],
				)) {
				return Err(DecodeError::new(
					function,
					instruction.pc,
					"conditional branch targets inside an exclusive monitor window",
				));
			}
			for &successor in &successors[index] {
				let mut path_seen = vec![false; instructions.len()];
				if reaches_terminator(successor, load_index, instructions, &successors, &mut path_seen) {
					stack.push(successor);
				} else {
					leaves_window = true;
				}
			}
			if leaves_window
				|| (matches!(
					instruction.kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				) && !terminators.is_empty())
			{
				end[index] = true;
				terminated = true;
			}
		}
		if !terminated {
			return Err(DecodeError::new(
				function,
				load.pc,
				"exclusive monitor reaches function exit",
			));
		}
		let conditional_count = region
			.iter()
			.filter(|&&index| {
				matches!(
					instructions[index].kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				)
			})
			.count();
		if conditional_count > 1 {
			return Err(DecodeError::new(
				function,
				load.pc,
				"multiple conditional branches inside an exclusive monitor window",
			));
		}
		let needs_swap = region.iter().any(|index| {
			instructions[*index]
				.uses
				.iter()
				.any(|usage| usage.class == RegisterClass::General && usage.number == 28)
		});
		if needs_swap {
			let chosen = (0..31)
				.map(|r| r as u8)
				.find(|r| {
					*r != 18
						&& *r != 28 && *r != 30
						&& *r != 31 && region.iter().all(|index| {
						!instructions[*index]
							.uses
							.iter()
							.any(|usage| usage.class == RegisterClass::General && usage.number == *r)
					})
				})
				.ok_or_else(|| DecodeError::new(function, load.pc, "no free GPR for exclusive x28 swap"))?;
			for &index in &region {
				swap[index] = Some(chosen);
			}
		}
		let free: Vec<u8> = (0..31)
			.map(|r| r as u8)
			.filter(|r| {
				*r != 18
					&& *r != 28 && *r != 30
					&& *r != 31 && swap[load_index] != Some(*r)
					&& seen.iter().enumerate().all(|(index, used)| {
						!(*used
							&& instructions[index]
								.uses
								.iter()
								.any(|usage| usage.class == RegisterClass::General && usage.number == *r))
					})
			})
			.collect();
		for &index in &region {
			if !end[index]
				|| !matches!(
					instructions[index].kind,
					InstructionKind::ConditionalBranch { .. }
						| InstructionKind::CompareBranch { .. }
						| InstructionKind::TestBranch { .. }
				) {
				continue;
			}
			let temps = match (free.first(), free.get(1)) {
				(Some(&a), Some(&b)) => (a, b),
				_ => {
					return Err(DecodeError::new(
						function,
						instructions[index].pc,
						"no free GPRs for deferred monitor branch",
					));
				}
			};
			deferred_temps[index] = Some(temps);
			deferred_save_at[load_index] = Some(temps);
			let mut terminators = Vec::new();
			for &successor in &successors[index] {
				collect_terminators(
					successor,
					instructions,
					&successors,
					&mut vec![false; instructions.len()],
					&mut terminators,
				);
			}
			terminators.sort_unstable();
			terminators.dedup();
			if let Some(&end_index) = terminators.first() {
				deferred_before_end[end_index].push(index);
			}
		}
		for index in successors[load_index].iter().copied() {
			active[index] = true;
		}
		for index in 0..instructions.len() {
			if seen[index] && index != load_index {
				active[index] = true;
			}
		}
	}
	Ok((active, swap, end, deferred_temps, deferred_before_end, deferred_save_at))
}

fn relocate_word(
	instruction: &DecodedInstruction,
	new_pc: u64,
	cache_pc: u64,
	offsets: &[usize],
	instructions: &[DecodedInstruction],
	function: &str,
) -> Result<Vec<u32>, DecodeError> {
	let mapped = |target| {
		instructions
			.iter()
			.position(|candidate| candidate.pc == target)
			.map(|index| cache_pc + offsets[index] as u64 * WORD_SIZE)
			.unwrap_or(target)
	};
	match instruction.kind {
		InstructionKind::Branch { link, target } => {
			let target = mapped(target);
			let mut prefix = Vec::new();
			if link {
				prefix.push(str_x(16, 28, SCRATCH0));
				prefix.extend(mov_imm(16, instruction.pc + WORD_SIZE));
				prefix.push(str_x(16, 28, GUEST_X30));
				prefix.push(ldr_x(16, 28, SCRATCH0));
			}
			let branch_pc = new_pc + prefix.len() as u64 * WORD_SIZE;
			let delta = target as i128 - branch_pc as i128;
			if !link && in_signed_range(delta, 26) {
				Ok(vec![0x1400_0000 | (((delta / 4) as i64 as u32) & 0x03ff_ffff)])
			} else if link && in_signed_range(delta, 26) {
				prefix.push(0x1400_0000 | (((delta / 4) as i64 as u32) & 0x03ff_ffff));
				let out = prefix;
				Ok(out)
			} else {
				absolute_branch(target, link, new_pc, function, instruction.pc)
			}
		}
		InstructionKind::ConditionalBranch { condition, target } => {
			let target = mapped(target);
			if condition >= 14 {
				let delta = target as i128 - new_pc as i128;
				if in_signed_range(delta, 26) {
					Ok(vec![0x1400_0000 | (((delta / 4) as i64 as u32) & 0x03ff_ffff)])
				} else {
					absolute_branch(target, false, new_pc, function, instruction.pc)
				}
			} else {
				relocate_conditional(instruction.word, new_pc, target, condition)
			}
		}
		InstructionKind::CompareBranch { target, .. } => {
			relocate_compare_branch(instruction.word, new_pc, mapped(target))
		}
		InstructionKind::TestBranch { target, .. } => relocate_test_branch(instruction.word, new_pc, mapped(target)),
		InstructionKind::Adr { page, target } => relocate_adr(instruction.word, new_pc, target, page),
		InstructionKind::LiteralLoad { vector, signed, target } => relocate_literal(
			instruction.word,
			new_pc,
			target,
			vector,
			signed,
			function,
			instruction.pc,
		),
		// The baseline guest has no pointer authentication or BTI. Executing
		// hints like PACIASP on capable hosts would sign the trampoline link.
		InstructionKind::Nop => Ok(vec![0xd503_201f]),
		_ => Ok(vec![instruction.word]),
	}
}
fn in_signed_range(value: i128, bits: u32) -> bool {
	let limit = 1i128 << (bits - 1);
	value % 4 == 0 && value / 4 >= -limit && value / 4 < limit
}
fn encode_bcond(condition: u8, delta: i64, original: u32) -> u32 {
	(original & !((0x7ffff << 5) | 0xf)) | ((((delta / 4) as i32 as u32) & 0x7ffff) << 5) | u32::from(condition)
}
fn relocate_conditional(word: u32, old_pc: u64, target: u64, condition: u8) -> Result<Vec<u32>, DecodeError> {
	let delta = target as i128 - old_pc as i128;
	if in_signed_range(delta, 19) {
		return Ok(vec![encode_bcond(condition, delta as i64, word)]);
	}
	let sequence = absolute_branch(target, false, old_pc + 4, "conditional", old_pc)?;
	let skip = (sequence.len() as i64 + 1) * 4;
	Ok(std::iter::once(encode_bcond(condition ^ 1, skip, word))
		.chain(sequence)
		.collect())
}
fn relocate_compare_branch(word: u32, old_pc: u64, target: u64) -> Result<Vec<u32>, DecodeError> {
	let delta = target as i128 - old_pc as i128;
	if in_signed_range(delta, 19) {
		return Ok(vec![
			(word & !(0x7ffff << 5)) | ((((delta / 4) as i64 as u32) & 0x7ffff) << 5),
		]);
	}
	let sequence = absolute_branch(target, false, old_pc + 4, "compare", old_pc)?;
	let skip = (sequence.len() as i64 + 1) * 4;
	let first = ((word ^ (1 << 24)) & !(0x7ffff << 5)) | (((skip as u32 / 4) & 0x7ffff) << 5);
	Ok(std::iter::once(first).chain(sequence).collect())
}
fn relocate_test_branch(word: u32, old_pc: u64, target: u64) -> Result<Vec<u32>, DecodeError> {
	let delta = target as i128 - old_pc as i128;
	if in_signed_range(delta, 14) {
		return Ok(vec![
			(word & !(0x3fff << 5)) | ((((delta / 4) as i64 as u32) & 0x3fff) << 5),
		]);
	}
	let sequence = absolute_branch(target, false, old_pc + 4, "test", old_pc)?;
	let skip = (sequence.len() as i64 + 1) * 4;
	let first = ((word ^ (1 << 24)) & !(0x3fff << 5)) | (((skip as u32 / 4) & 0x3fff) << 5);
	Ok(std::iter::once(first).chain(sequence).collect())
}
fn relocate_adr(word: u32, new_pc: u64, target: u64, page: bool) -> Result<Vec<u32>, DecodeError> {
	let base = if page { new_pc & !0xfff } else { new_pc };
	let delta = if page {
		(target & !0xfff) as i128 - base as i128
	} else {
		target as i128 - base as i128
	};
	let scaled = if page { delta / 4096 } else { delta };
	if (-(1 << 20)..(1 << 20)).contains(&scaled) {
		let value = scaled as i64 as u32 & 0x1f_ffff;
		return Ok(vec![
			(word & !((3 << 29) | (0x7ffff << 5))) | ((value & 3) << 29) | ((value >> 2) << 5),
		]);
	}
	Ok(mov_imm((word & 31) as u8, target))
}
fn relocate_literal(
	word: u32,
	new_pc: u64,
	target: u64,
	vector: bool,
	signed: bool,
	function: &str,
	pc: u64,
) -> Result<Vec<u32>, DecodeError> {
	let delta = target as i128 - new_pc as i128;
	if in_signed_range(delta, 19) {
		return Ok(vec![
			(word & !(0x7ffff << 5)) | ((((delta / 4) as i64 as u32) & 0x7ffff) << 5),
		]);
	}
	let rt = (word & 31) as u8;
	let scratch = [16u8, 17, 15, 14, 13]
		.into_iter()
		.find(|r| *r != rt && *r != 18 && *r != 28)
		.ok_or_else(|| DecodeError::new(function, pc, "no scratch GPR for far literal"))?;
	// SCRATCH0 is used by emit_instruction while remapping x28.  A far literal
	// expansion can itself be emitted for an x28 destination, so keep its
	// temporary in the independent fourth slot.
	let mut out = vec![str_x(scratch, 28, SCRATCH3)];
	out.extend(mov_imm(scratch, target));
	let load = if vector {
		if word & (1 << 31) != 0 {
			0x3dc0_0000
		} else if word & (1 << 30) != 0 {
			0xfd40_0000
		} else {
			0xbd40_0000
		}
	} else if signed {
		0xb980_0000
	} else if word & (1 << 30) != 0 {
		0xf940_0000
	} else {
		0xb940_0000
	};
	out.push(load | (u32::from(scratch) << 5) | u32::from(rt));
	out.push(ldr_x(scratch, 28, SCRATCH3));
	Ok(out)
}

fn absolute_branch(target: u64, link: bool, pc: u64, function: &str, error_pc: u64) -> Result<Vec<u32>, DecodeError> {
	let delta = target as i128 - pc as i128;
	if in_signed_range(delta, 26) {
		return Ok(vec![
			(if link { 0x9400_0000 } else { 0x1400_0000 }) | (((delta / 4) as i64 as u32) & 0x03ff_ffff),
		]);
	}
	Err(DecodeError::new(
		function,
		error_pc,
		"external branch is outside direct range and requires a dispatcher exit",
	))
}
