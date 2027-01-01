//! The copy-through translator: guest blocks copied into a code cache, control flow redirected
//! through linkable exit stubs and an indirect branch lookup, and, in the instrumented cache,
//! each block, data access and branch outcome appended to the trace buffer, flag-free.

use std::collections::{BTreeMap, HashMap};

use iced_x86::{
	Code, CodeSize, ConditionCode, Decoder, DecoderOptions, Encoder, EncodingKind, FlowControl, Instruction,
	InstructionInfo, InstructionInfoFactory, MemoryOperand, Mnemonic, OpAccess, OpKind, Register, UsedMemory,
};

use super::state::{self, slot};
use super::trace::{Event, Kind, Layout, RepKind, Rw};

// Keep the historical `jit::BlockInfo` and `jit::Flow` paths available while making the
// metadata canonical for AArch64 and x86-64 alike.
pub use super::trace::{BlockInfo, Flow};

/// Instructions in a block at most.
const MAX_INSTRS: usize = 48;
/// Trace entries one block may write at most, which sizes the flush budget.
pub const MAX_ENTRIES: u64 = 64;

// Scratch slots used while translating one guest instruction. Keeping names for these offsets
// makes the emitter and fault-recovery metadata agree when a path borrows a register.
const SCRATCH_S0: u64 = slot::S0;
const SCRATCH_S1: u64 = slot::S0 + 1;
const SCRATCH_S2: u64 = slot::S0 + 2;
const SCRATCH_S3: u64 = slot::S0 + 3;
const SCRATCH_S4: u64 = slot::S0 + 4;
const SCRATCH_S5: u64 = slot::S0 + 5;
const SCRATCH_S7: u64 = slot::S0 + 7;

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
	pub generation: u64,
}

/// The bytes being emitted into a cache at a known final address.
struct Emit {
	/// Trace words already emitted before a possible fault, including vector data.
	entries: u64,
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
		let ip = self.ip() as i128;
		let address = address as i128;
		let in_rel32 = |offset: i128| (i32::MIN as i128..=i32::MAX as i128).contains(&offset);
		if i.memory_base() == Register::EIP || (in_rel32(address - ip) && in_rel32(address - (ip + 15))) {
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
		let saved = SCRATCH_S4;
		self.store(saved, reg_num(reg));
		self.ins(Instruction::with2(Code::Mov_r64_imm64, reg, address as i64).unwrap());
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

	/// Appends one trace entry for each of `srcs` (or a vector register's bytes, 8 to an entry).
	/// A slot is copied through rcx, so it follows any rcx source. Uses rax, spilled to S1; flags
	/// untouched.
	fn record(&mut self, srcs: &[Src]) {
		self.store(SCRATCH_S1, state::reg::RAX);
		self.load(state::reg::RAX, slot::TRACE_PTR);
		let mut at = 0;
		let mut rcx_clobbered = false;
		for &src in srcs {
			let to = MemoryOperand::with_base_displ(Register::RAX, at);
			match src {
				Src::Imm(v) => self.ins(Instruction::with2(Code::Mov_rm64_imm32, to, v as i32).unwrap()),
				Src::Rcx => {
					assert!(!rcx_clobbered, "rcx recorded after a slot");
					self.ins(Instruction::with2(Code::Mov_rm64_r64, to, Register::RCX).unwrap());
				}
				Src::Mask(r) => {
					self.ins(Instruction::with2(Code::VEX_Kmovq_r64_kr, Register::RCX, r).unwrap());
					rcx_clobbered = true;
					self.ins(Instruction::with2(Code::Mov_rm64_r64, to, Register::RCX).unwrap());
				}
				Src::Slot(slot) => {
					self.load(state::reg::RCX, slot);
					rcx_clobbered = true;
					self.ins(Instruction::with2(Code::Mov_rm64_r64, to, Register::RCX).unwrap());
				}
				Src::Vector(r) => {
					// A high YMM can index a 512-bit gather even without AVX512VL.
					let store = match (r.size(), r.number() >= 16) {
						(16, false) => Instruction::with2(Code::VEX_Vmovdqu_xmmm128_xmm, to, r),
						(32, false) => Instruction::with2(Code::VEX_Vmovdqu_ymmm256_ymm, to, r),
						(16, true) => {
							Instruction::with3(Code::EVEX_Vextracti32x4_xmmm128_k1z_zmm_imm8, to, r.full_register(), 0)
						}
						(32, true) => {
							Instruction::with3(Code::EVEX_Vextracti64x4_ymmm256_k1z_zmm_imm8, to, r.full_register(), 0)
						}
						(64, _) => Instruction::with2(Code::EVEX_Vmovdqu64_zmmm512_k1z_zmm, to, r),
						_ => unreachable!("non-vector source {r:?}"),
					};
					self.ins(store.unwrap());
					at += r.size() as i64 - 8;
				}
			}
			at += 8;
		}
		self.ins(
			Instruction::with2(
				Code::Lea_r64_m,
				Register::RAX,
				MemoryOperand::with_base_displ(Register::RAX, at),
			)
			.unwrap(),
		);
		self.entries += at as u64 / 8;
		self.store(slot::TRACE_PTR, state::reg::RAX);
		self.load(state::reg::RAX, SCRATCH_S1);
	}

	/// Leaves `m`'s effective address in rcx (a gather's vector index left out), with the guest's
	/// rcx saved in S0 and every other register the guest's. Uses rax, spilled to S1.
	fn address(&mut self, i: &Instruction, m: &UsedMemory) {
		use state::reg::*;
		let index = if m.vsib_size() != 0 { Register::None } else { m.index() };
		if matches!(m.base(), Register::RIP | Register::EIP) {
			self.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.ip_rel_memory_address()).unwrap());
		} else if m.base() == Register::None && index == Register::None {
			self.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, m.displacement()).unwrap());
		} else {
			let mut op = MemoryOperand::with_base_index_scale_displ_size(
				m.base(),
				index,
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
			self.ins(Instruction::with2(Code::Lea_r64_m, Register::RCX, op).unwrap());
		}
		if matches!(m.segment(), Register::FS | Register::GS) {
			assert_eq!(m.segment(), Register::FS, "gs-relative guest access");
			self.store(SCRATCH_S1, RAX);
			self.load(RAX, slot::FS);
			self.ins(
				Instruction::with2(
					Code::Lea_r64_m,
					Register::RCX,
					MemoryOperand::with_base_index(Register::RCX, Register::RAX),
				)
				.unwrap(),
			);
			self.load(RAX, SCRATCH_S1);
		}
	}
}

/// What one trace entry, or a vector register's several, is copied from.
#[derive(Clone, Copy)]
enum Src {
	Imm(u32),
	Rcx,
	Mask(Register),
	Slot(u64),
	Vector(Register),
}

/// One recorded event of an instruction's memory accesses, with the operands it is computed from
/// and the vector registers whose bytes it records.
#[derive(Clone, Debug)]
pub struct Planned {
	pub kind: Kind,
	pub mem: Vec<UsedMemory>,
	pub regs: Vec<Register>,
}

fn rw(m: &UsedMemory) -> Option<Rw> {
	match m.access() {
		OpAccess::Read | OpAccess::CondRead => Some(Rw::Read),
		OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite => Some(Rw::Write),
		_ => None,
	}
}

/// EVEX memory forms whose mask bit n selects memory element n. Keep this as an allowlist so a
/// newly added instruction fails closed until its lane mapping is reviewed.
fn evex_elementwise(m: Mnemonic) -> bool {
	use Mnemonic::*;
	matches!(
		m,
		Vaddpd | Vaddps | Vaddsd | Vaddss | Vaddph | Vaddsh | Vandnpd | Vandnps | Vandpd | Vandps
			| Vsubpd | Vsubps | Vsubsd | Vsubss | Vsubph | Vsubsh | Vorpd | Vorps | Vxorpd | Vxorps
			| Vdivpd | Vdivps | Vdivsd | Vdivss | Vdivph | Vdivsh | Vmulpd | Vmulps | Vmulsd | Vmulss
			| Vmulph | Vmulsh | Vmaxpd | Vmaxps | Vmaxsd | Vmaxss | Vmaxph | Vmaxsh | Vminpd | Vminps
			| Vminsd | Vminss | Vminph | Vminsh | Vsqrtpd | Vsqrtps | Vsqrtsd | Vsqrtss | Vsqrtph | Vsqrtsh
			| Vrcp14pd | Vrcp14ps | Vrcp14sd | Vrcp14ss | Vrsqrt14pd | Vrsqrt14ps | Vrsqrt14sd | Vrsqrt14ss
			| Vscalefpd | Vscalefps | Vscalefsd | Vscalefss | Vscalefph | Vscalefsh
			| Vroundpd | Vroundps | Vroundsd | Vroundss | Vrndscalepd | Vrndscaleps | Vrndscalesd | Vrndscaless
			| Vreducepd | Vreduceps | Vreducesd | Vreducess | Vreduceph | Vreducesh
			| Vgetexppd | Vgetexpps | Vgetexpsd | Vgetexpss | Vgetexpph | Vgetexpsh
			| Vgetmantpd | Vgetmantps | Vgetmantsd | Vgetmantss | Vgetmantph | Vgetmantsh
			| Vexp2pd | Vexp2ps | Vfmadd132pd | Vfmadd132ps | Vfmadd132sd | Vfmadd132ss
			| Vfmadd213pd | Vfmadd213ps | Vfmadd213sd | Vfmadd213ss | Vfmadd231pd | Vfmadd231ps
			| Vfmadd231sd | Vfmadd231ss | Vfmaddpd | Vfmaddps | Vfmaddsd | Vfmaddss
			| Vfmadd132ph | Vfmadd213ph | Vfmadd231ph | Vfmadd132sh | Vfmadd213sh | Vfmadd231sh
			| Vfmaddsub132pd | Vfmaddsub132ps | Vfmaddsub213pd | Vfmaddsub213ps | Vfmaddsub231pd
			| Vfmaddsub231ps | Vfmaddsubpd | Vfmaddsubps | Vfmaddsub132ph | Vfmaddsub213ph | Vfmaddsub231ph
			| Vfmsubadd132ph | Vfmsubadd213ph | Vfmsubadd231ph
			| Vfmsub132pd | Vfmsub132ps | Vfmsub132sd
			| Vfmsub132ss | Vfmsub213pd | Vfmsub213ps | Vfmsub213sd | Vfmsub213ss | Vfmsub231pd
			| Vfmsub231ps | Vfmsub231sd | Vfmsub231ss | Vfmsubpd | Vfmsubps | Vfmsubsd | Vfmsubss
			| Vfmsub132ph | Vfmsub213ph | Vfmsub231ph | Vfmsub132sh | Vfmsub213sh | Vfmsub231sh
			| Vfnmadd132pd | Vfnmadd132ps | Vfnmadd132sd | Vfnmadd132ss | Vfnmadd213pd | Vfnmadd213ps
			| Vfnmadd213sd | Vfnmadd213ss | Vfnmadd231pd | Vfnmadd231ps | Vfnmadd231sd | Vfnmadd231ss
			| Vfnmaddpd | Vfnmaddps | Vfnmaddsd | Vfnmaddss
			| Vfnmadd132ph | Vfnmadd213ph | Vfnmadd231ph | Vfnmadd132sh | Vfnmadd213sh | Vfnmadd231sh
			| Vfnmsub132ph | Vfnmsub213ph | Vfnmsub231ph | Vfnmsub132sh | Vfnmsub213sh | Vfnmsub231sh
			| Vfnmsub132pd | Vfnmsub132ps | Vfnmsub132sd | Vfnmsub132ss
			| Vfnmsub213pd | Vfnmsub213ps | Vfnmsub213sd | Vfnmsub213ss
			| Vfnmsub231pd | Vfnmsub231ps | Vfnmsub231sd | Vfnmsub231ss | Vfnmsubpd | Vfnmsubps
			| Vfnmsubsd | Vfnmsubss
			| Vmovapd | Vmovaps | Vmovd | Vmovdqa | Vmovdqa32 | Vmovdqa64 | Vmovdqu | Vmovdqu8
			| Vmovdqu16 | Vmovdqu32 | Vmovdqu64 | Vmovq | Vmovsd | Vmovss | Vmovupd | Vmovups
			| Vpaddb | Vpaddd | Vpaddq | Vpaddsb | Vpaddsw | Vpaddusb | Vpaddusw | Vpaddw
			| Vpsubb | Vpsubd | Vpsubq | Vpsubsb | Vpsubsw | Vpsubusb | Vpsubusw | Vpsubw
			| Vpmulld | Vpmullq | Vpmullw | Vpmuldq | Vpmuludq | Vpmulhrsw | Vpmulhuw | Vpmulhw
			| Vpmovdb | Vpmovdw | Vpmovqb | Vpmovqd | Vpmovqw | Vpmovwb | Vpmovsdb | Vpmovsdw | Vpmovsqb
			| Vpmovsqd | Vpmovsqw | Vpmovswb | Vpmovusdb | Vpmovusdw | Vpmovusqb | Vpmovusqd | Vpmovusqw
			| Vpmovuswb | Vpmovzxbd | Vpmovzxbq | Vpmovzxbw | Vpmovzxdq | Vpmovzxwd | Vpmovzxwq
			| Vpmaxsb | Vpmaxsd | Vpmaxsq | Vpmaxsw | Vpmaxub | Vpmaxud | Vpmaxuq | Vpmaxuw
			| Vpminsb | Vpminsd | Vpminsq | Vpminsw | Vpminub | Vpminud | Vpminuq | Vpminuw
			| Vpand | Vpandd | Vpandn | Vpandnd | Vpandnq | Vpandq | Vpor | Vpord | Vporq
			| Vpxor | Vpxord | Vpxorq | Vpabsb | Vpabsd | Vpabsq | Vpabsw | Vpopcntb | Vpopcntd | Vpopcntq | Vpopcntw
			| Vplzcntd | Vplzcntq | Vpsignb | Vpsignd | Vpsignw | Vpternlogd | Vpternlogq | Vpavgb | Vpavgw
			| Vpmadd52luq | Vpmadd52huq
			| Vprold | Vprolq | Vprolvd | Vprolvq | Vprord | Vprorq | Vprorvd | Vprorvq
			| Vpshld | Vpshldd | Vpshldq | Vpshldvd | Vpshldvq | Vpshldvw | Vpshldw
			| Vpshrdd | Vpshrdq | Vpshrdvd | Vpshrdvq | Vpshrdvw | Vpshrdw
			| Vptestmb | Vptestmd | Vptestmq | Vptestmw | Vptestnmb | Vptestnmd | Vptestnmq | Vptestnmw
			| Vpblendmb | Vpblendmd | Vpblendmq | Vpblendmw | Vblendmps | Vblendmpd
			| Vpsllw | Vpslld | Vpsllq | Vpsllvw | Vpsllvd | Vpsllvq | Vpsrlw | Vpsrld | Vpsrlq
			| Vpsrlvw | Vpsrlvd | Vpsrlvq | Vpsraw | Vpsrad | Vpsraq | Vpsravw | Vpsravd | Vpsravq
			| Vcmppd | Vcmpps | Vcmpsd | Vcmpss | Vpcmpeqb | Vpcmpeqd | Vpcmpeqq | Vpcmpeqw
			| Vpcmpb | Vpcmpd | Vpcmpq | Vpcmpub | Vpcmpud | Vpcmpuq | Vpcmpuw | Vpcmpw
			| Vpcmpgtb | Vpcmpgtd | Vpcmpgtq | Vpcmpgtw | Vfpclasspd | Vfpclassps | Vfpclasssd | Vfpclassss
			| Vcvtdq2pd | Vcvtdq2ps | Vcvtpd2dq | Vcvtpd2ps | Vcvtpd2qq | Vcvtpd2udq | Vcvtpd2uqq
			| Vcvtps2dq | Vcvtps2pd | Vcvtps2qq | Vcvtps2udq | Vcvtps2uqq | Vcvtqq2pd | Vcvtqq2ps
			| Vcvttpd2dq | Vcvttpd2qq | Vcvttpd2udq | Vcvttpd2uqq
			| Vcvttps2dq | Vcvttps2qq | Vcvttps2udq | Vcvttps2uqq | Vcvtudq2pd | Vcvtudq2ps | Vcvtuqq2pd | Vcvtuqq2ps
			| Vcvtph2ps | Vrangeps | Vrangesd | Vrangess | Vrangepd | Vfixupimmpd | Vfixupimmps | Vfixupimmsd | Vfixupimmss
			| Vdpbf16ps
			| Vpmovsxbw | Vpmovsxbq | Vpmovsxbd | Vpmovsxdq | Vpmovsxwd | Vpmovsxwq
			| Vcompressps | Vcompresspd | Vpcompressb | Vpcompressw | Vpcompressd | Vpcompressq
			| Vexpandps | Vexpandpd | Vpexpandb | Vpexpandw | Vpexpandd | Vpexpandq
			| Vbroadcastf32x2 | Vbroadcastf32x4 | Vbroadcastf32x8 | Vbroadcastf64x2 | Vbroadcastf64x4
			| Vbroadcasti32x2 | Vbroadcasti32x4 | Vbroadcasti32x8 | Vbroadcasti64x2 | Vbroadcasti64x4
			| Vbroadcastsd | Vbroadcastss | Vpbroadcastb | Vpbroadcastw | Vpbroadcastd | Vpbroadcastq
			| Vpmaddwd | Vpmaddubsw | Vpdpbusd | Vpdpbusds | Vpdpwssd | Vpdpwssds
	)
}

/// iced has already scaled disp8 by the EVEX tuple size. The *unbroadcast* memory
/// operand gives the lane count even for a narrowing store or a comparison into kN.
fn evex_masked(i: &Instruction, rw: Rw) -> Result<Kind, &'static str> {
	use Mnemonic::*;
	let mut full = *i;
	full.set_is_broadcast(false);
	let mem = full.memory_size();
	let width = mem.size();
	let mut size = mem.element_size();
	let mut layout = Layout::Lanes;
	let mut bytes = width;
	match i.mnemonic() {
		Vcompressps | Vcompresspd | Vpcompressb | Vpcompressw | Vpcompressd | Vpcompressq | Vexpandps | Vexpandpd
		| Vpexpandb | Vpexpandw | Vpexpandd | Vpexpandq => layout = Layout::Compact,
		Vpbroadcastb | Vpbroadcastw | Vpbroadcastd | Vpbroadcastq | Vbroadcastss | Vbroadcastsd | Vbroadcastf32x2
		| Vbroadcastf32x4 | Vbroadcastf32x8 | Vbroadcastf64x2 | Vbroadcastf64x4 | Vbroadcasti32x2 | Vbroadcasti32x4
		| Vbroadcasti32x8 | Vbroadcasti64x2 | Vbroadcasti64x4 => {
			bytes = i.op0_register().size();
			layout = Layout::Broadcast;
		}
		// These instructions use one mask bit per group of input elements.
		Vpmaddwd | Vpdpbusd | Vpdpbusds | Vpdpwssd | Vpdpwssds | Vdpbf16ps => size = 4,
		Vpmaddubsw => size = 2,
		Vpmuldq | Vpmuludq => size = 8,
		_ => {}
	}
	if i.is_broadcast() {
		size = i.memory_size().size();
		layout = Layout::Broadcast;
	}
	if size == 0 || bytes == 0 {
		return Err("unknown EVEX memory width");
	}
	Ok(Kind::EvexMasked {
		size: if layout == Layout::Broadcast {
			i.memory_size().size() as u8
		} else {
			size as u8
		},
		rw,
		lanes: (bytes / size) as u8,
		layout,
	})
}

/// The single fail-closed legality gate for guest instructions. Translation and the mechanical
/// planner tests call this before emitting or interpreting any instruction-specific metadata.
pub(crate) fn validate_instruction(
	i: &Instruction,
	info: &InstructionInfo,
	avx512f: bool,
	avx512bw: bool,
) -> Result<(), &'static str> {
	validate_instruction_with_prefix(i, info, avx512f, avx512bw, false)
}

fn validate_instruction_with_prefix(
	i: &Instruction,
	info: &InstructionInfo,
	avx512f: bool,
	avx512bw: bool,
	operand_size_16: bool,
) -> Result<(), &'static str> {
	if i.code().is_jmp_far()
		|| i.code().is_call_far()
		|| matches!(
			i.code(),
			Code::Call_m1616
				| Code::Call_m1632
				| Code::Call_m1664
				| Code::Jmp_m1616
				| Code::Jmp_m1632
				| Code::Jmp_m1664
				| Code::Retfw_imm16
				| Code::Retfd_imm16
				| Code::Retfq_imm16
				| Code::Retfw
				| Code::Retfd
				| Code::Retfq
		)
	{
		return Err("far control flow");
	}
	if i.op0_kind() == OpKind::NearBranch16 {
		return Err("16-bit near control flow");
	}
	if operand_size_16 && matches!(i.code(), Code::Call_rm64 | Code::Jmp_rm64 | Code::Retnq | Code::Retnq_imm16) {
		return Err("16-bit near control flow");
	}
	if matches!(
		i.code(),
		Code::Call_rel16
			| Code::Jmp_rel16
			| Code::Call_rm16
			| Code::Jmp_rm16
			| Code::Retnw_imm16
			| Code::Retnw
			| Code::Jo_rel16
			| Code::Jno_rel16
			| Code::Jb_rel16
			| Code::Jae_rel16
			| Code::Je_rel16
			| Code::Jne_rel16
			| Code::Jbe_rel16
			| Code::Ja_rel16
			| Code::Js_rel16
			| Code::Jns_rel16
			| Code::Jp_rel16
			| Code::Jnp_rel16
			| Code::Jl_rel16
			| Code::Jge_rel16
			| Code::Jle_rel16
			| Code::Jg_rel16
	) {
		return Err("16-bit near control flow");
	}
	if i.segment_prefix() == Register::GS
		|| info.used_registers().iter().any(|r| r.register() == Register::GS)
		|| matches!(
			i.mnemonic(),
			Mnemonic::Rdgsbase
				| Mnemonic::Wrgsbase
				| Mnemonic::Swapgs
				| Mnemonic::Wrfsbase
				| Mnemonic::Lfs
				| Mnemonic::Lgs
		) {
		return Err("guest segment register access");
	}
	if i.is_privileged()
		|| matches!(
			i.mnemonic(),
			Mnemonic::Rdpmc
				| Mnemonic::Rdpid
				| Mnemonic::Xsetbv
				| Mnemonic::Xsave
				| Mnemonic::Xsave64
				| Mnemonic::Fxsave
				| Mnemonic::Fxsave64
				| Mnemonic::Fnstenv
				| Mnemonic::Fnsave
				| Mnemonic::Fstenv
				| Mnemonic::Fsave
				| Mnemonic::Xsaveopt
				| Mnemonic::Xsaveopt64
				| Mnemonic::Xsavec
				| Mnemonic::Xsavec64
		) {
		return Err("unvirtualized processor state");
	}
	if i.mnemonic() == Mnemonic::Enter && i.immediate8_2nd() & 0x1f == 31 {
		return Err("ENTER nesting depth exceeds trace budget");
	}
	if i.mnemonic() == Mnemonic::Xlatb {
		return Err("XLAT with an 8-bit index is not traceable");
	}
	if (i.encoding() == EncodingKind::EVEX && !(avx512f && avx512bw))
		|| (i.mnemonic() == Mnemonic::Kmovq && !avx512bw)
	{
		return Err("AVX-512 requires a host with AVX-512F and AVX-512BW");
	}
	if matches!(
		i.mnemonic(),
		Mnemonic::Ldtilecfg | Mnemonic::Sttilecfg | Mnemonic::Tilerelease
	) || info.used_registers().iter().any(|r| r.register().is_tmm())
	{
		return Err("AMX tile state");
	}
	if info
		.used_memory()
		.iter()
		.any(|m| m.vsib_size() != 0 && m.address_size() != CodeSize::Code64)
	{
		return Err("gather or scatter with a 32-bit address size");
	}
	if i.encoding() == EncodingKind::EVEX
		&& i.has_op_mask()
		&& info.used_memory().iter().any(|m| rw(m).is_some() && m.vsib_size() == 0)
	{
		if !evex_elementwise(i.mnemonic()) {
			return Err("EVEX masked non-elementwise memory form");
		}
		if matches!(
			i.mnemonic(),
			Mnemonic::Vpsllw | Mnemonic::Vpslld | Mnemonic::Vpsllq | Mnemonic::Vpsrlw | Mnemonic::Vpsrld | Mnemonic::Vpsrlq
				| Mnemonic::Vpsraw | Mnemonic::Vpsrad | Mnemonic::Vpsraq
		) && i.op2_kind() == OpKind::Memory
		{
			return Err("EVEX masked vector shift count");
		}
	}
	Ok(())
}

pub(crate) fn plan_with_features(
	i: &Instruction,
	info: &InstructionInfo,
	avx512f: bool,
	avx512bw: bool,
) -> Result<Vec<Planned>, &'static str> {
	plan_with_features_and_prefix(i, info, avx512f, avx512bw, false)
}

pub(crate) fn plan_with_features_and_prefix(
	i: &Instruction,
	info: &InstructionInfo,
	avx512f: bool,
	avx512bw: bool,
	operand_size_16: bool,
) -> Result<Vec<Planned>, &'static str> {
	if operand_size_16 {
		validate_instruction_with_prefix(i, info, avx512f, avx512bw, true)?;
	} else {
		validate_instruction(i, info, avx512f, avx512bw)?;
	}
	let used: Vec<UsedMemory> = info.used_memory().iter().filter(|m| rw(m).is_some()).copied().collect();
	let byte = |n: usize| u8::try_from(n).unwrap();
	if let [m] = used.as_slice() {
		if m.vsib_size() != 0 {
			let index = m.index();
			let size = m.memory_size().size();
			let index_size = m.vsib_size() as usize;
			let (kind, mask) = if i.encoding() == EncodingKind::EVEX {
				let mask = i.op_mask();
				// The narrower vector can have unused elements (e.g. VPGATHERDQ xmm).
				let data = if i.op0_kind() == OpKind::Memory {
					i.op1_register()
				} else {
					i.op0_register()
				};
				(
					Kind::EvexGather {
					size: byte(size),
					rw: rw(m).unwrap(),
					index: byte(index_size),
					scale: byte(m.scale() as usize),
					index_bytes: byte(index.size()),
					lanes: byte((index.size() / index_size).min(data.size() / size)),
					},
					mask,
				)
			} else {
				let mask = i.op2_register();
				(
					Kind::Gather {
					size: byte(size),
					index: byte(index_size),
					scale: byte(m.scale() as usize),
					index_bytes: byte(index.size()),
					mask_bytes: byte(mask.size()),
					},
					mask,
				)
			};
			return Ok(vec![Planned {
				kind,
				mem: used,
				regs: vec![index, mask],
			}]);
		}
		if i.has_op_mask() {
			return Ok(vec![Planned {
				kind: evex_masked(i, rw(m).unwrap())?,
				mem: used,
				regs: vec![i.op_mask()],
			}]);
		}
	}
	let masked = match i.mnemonic() {
		Mnemonic::Maskmovq => return Err("MMX masked store"),
		Mnemonic::Maskmovdqu | Mnemonic::Vmaskmovdqu => Some((1, i.op_register(i.op_count() - 1))),
		Mnemonic::Vmaskmovps | Mnemonic::Vpmaskmovd => Some((4, i.op1_register())),
		Mnemonic::Vmaskmovpd | Mnemonic::Vpmaskmovq => Some((8, i.op1_register())),
		_ => None,
	};
	if let Some((size, mask)) = masked {
		let [m] = used.as_slice() else {
			return Err("masked access with several memory operands");
		};
		return Ok(vec![Planned {
			kind: Kind::Masked {
				size,
				rw: rw(m).unwrap(),
				mask_bytes: byte(mask.size()),
			},
			mem: used.clone(),
			regs: vec![mask],
		}]);
	}
	if (i.has_rep_prefix() || i.has_repne_prefix()) && is_string(i) {
		if used.iter().any(|m| m.address_size() != CodeSize::Code64) {
			return Err("REP string operation with a 32-bit address size");
		}
		// iced leaves a REP operand's size open, and lists the destination first; each iteration
		// reads before it writes.
		let size = byte(i.memory_size().size());
		assert!(size > 0, "REP string operation of unknown size at {:#x}", i.ip());
		let mut used = used;
		used.sort_by_key(|m| rw(m) == Some(Rw::Write));
		let (first, second) = match used.as_slice() {
			[a] => (rw(a).unwrap(), None),
			[a, b] => (rw(a).unwrap(), Some(rw(b).unwrap())),
			_ => return Err("REP string operation's operands"),
		};
		return Ok(vec![Planned {
			kind: Kind::Rep {
				kind: match i.mnemonic() {
					Mnemonic::Movsb | Mnemonic::Movsw | Mnemonic::Movsd | Mnemonic::Movsq => RepKind::Movs,
					Mnemonic::Stosb | Mnemonic::Stosw | Mnemonic::Stosd | Mnemonic::Stosq => RepKind::Stos,
					Mnemonic::Lodsb | Mnemonic::Lodsw | Mnemonic::Lodsd | Mnemonic::Lodsq => RepKind::Lods,
					Mnemonic::Cmpsb | Mnemonic::Cmpsw | Mnemonic::Cmpsd | Mnemonic::Cmpsq => RepKind::Cmps,
					Mnemonic::Scasb | Mnemonic::Scasw | Mnemonic::Scasd | Mnemonic::Scasq => RepKind::Scas,
					_ => unreachable!("is_string checked the mnemonic"),
				},
				size,
				first,
				second,
			},
			mem: used,
			regs: Vec::new(),
		}]);
	}
	Ok(used
		.into_iter()
		.map(|m| {
			// An access whose size iced leaves open counts its first byte.
			let size = (m.memory_size().size() as u32).max(1);
			Planned {
				kind: match rw(&m).unwrap() {
					Rw::Read => Kind::Read(size),
					Rw::Write => Kind::Write(size),
				},
				mem: vec![m],
				regs: Vec::new(),
			}
		})
		.collect())
}

fn reg_num(r: Register) -> usize {
	r.full_register().number() - Register::RAX.number()
}

pub(crate) fn has_effective_operand_size_16(bytes: &[u8]) -> bool {
	let mut operand_size = false;
	let mut rex_w = false;
	for &byte in bytes {
		match byte {
			0x66 => operand_size = true,
			0x40..=0x4f => rex_w |= byte & 8 != 0,
			0xf0 | 0xf2 | 0xf3 | 0x2e | 0x36 | 0x3e | 0x26 | 0x64 | 0x65 | 0x67 => {}
			_ => break,
		}
	}
	operand_size && !rex_w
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
			generation: 0,
		}
	}

	/// The indirect branch lookup, rax holding the guest target and S0 the guest's rax: a
	/// direct-mapped table on the target's low 16 bits whose tags are negated, so `lea` and
	/// `jrcxz` compare without touching the flags.
	fn emit_ibl(c: &mut Cache, mode: usize) {
		use state::reg::*;
		let mut e = Emit {
			entries: 0,
			buf: Vec::new(),
			base: c.cursor,
		};
		let s1 = SCRATCH_S1;
		let s2 = SCRATCH_S2;
		let s3 = SCRATCH_S3;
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
			entries: 0,
			buf: Vec::new(),
			base: 0,
		};
		miss.load(RCX, s1);
		miss.load(RDX, s2);
		miss.store(slot::IBL_TARGET, RAX);
		miss.load(RAX, SCRATCH_S0);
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
		e.load(RAX, SCRATCH_S0);
		e.jmp_slot(s3);
		Self::commit(c, e).expect("an empty cache fits its indirect branch lookup");
	}

	// The emitter encodes PC-relative instructions and exit stubs for this exact cursor.
	// On exhaustion the dispatcher must invalidate all links and emit again at the new base.
	fn commit(c: &mut Cache, e: Emit) -> Option<u64> {
		assert_eq!(e.base, c.cursor);
		let len = e.buf.len() as u64;
		let next = e.ip().next_multiple_of(16);
		if next > c.end {
			return None;
		}
		let write_at = c.writable + (c.cursor - c.start);
		// SAFETY: the write view covers the unused space reserved above.
		unsafe { std::ptr::copy_nonoverlapping(e.buf.as_ptr(), write_at as *mut u8, len as usize) };
		let at = c.cursor;
		c.cursor = next;
		Some(at)
	}

	/// Drops every translation, after the guest unmapped code, and the indirect branch tables of
	/// every guest thread's scratch at `bases`, none of which runs translated code meanwhile.
	pub fn flush(&mut self, bases: impl Iterator<Item = u64>) {
		self.generation += 1;
		for (m, c) in self.caches.iter_mut().enumerate() {
			c.cursor = c.start;
			Self::emit_ibl(c, m);
			self.blocks[m].clear();
		}
		for base in bases {
			Self::clear_ibl(base);
		}
		self.points.clear();
	}

	/// Force indirect transfers back through the dispatcher in both modes.
	pub fn clear_ibl(base: u64) {
		for mode in 0..2 {
			// SAFETY: the IBL tables are in this thread's scratch.
			unsafe {
				for (slot, tag) in std::slice::from_raw_parts_mut(
					(base + state::ibl_tags(mode)) as *mut u64,
					1 << state::IBL_BITS,
				)
				.iter_mut()
				.enumerate()
				{
					*tag = state::ibl_empty(slot);
				}
			}
		}
	}

	/// The guest instruction whose translation runs at `code`, if any. Called from a signal
	/// handler, so it must not allocate or panic.
	pub fn point(&self, code: u64) -> Option<Point> {
		let (_, point) = self.points.range(..=code).next_back()?;
		Some(*point)
	}

	#[cfg(test)]
	pub(crate) fn test_points(&self) -> impl Iterator<Item = &Point> {
		self.points.values()
	}

	#[cfg(test)]
	pub(crate) fn test_code_end(&self, mode: usize) -> u64 {
		self.caches[mode].cursor
	}

	/// Start a forked child in a private, empty cache, including its indirect lookups.
	pub fn unshare(&mut self, base: u64) {
		super::mem::unshare_code(self.caches[0].writable).unwrap_or_else(|err| panic!("{err}"));
		self.flush(std::iter::once(base));
	}

	/// Give a forked zygote child private aliases containing all translations made at the barrier.
	pub fn isolate(&mut self) {
		let used = self.caches.each_ref().map(|cache| (cache.cursor - cache.start) as usize);
		super::mem::snapshot(self.caches[0].writable, used).unwrap_or_else(|err| panic!("{err}"));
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
	/// code address and the guest address past its last instruction. An instruction reaching
	/// `writable` on, memory the guest can write, ends the block before it, or after it when it
	/// comes first: a store there then ends its block with the block's trace whole, before any
	/// instruction translated from what it rewrote runs.
	pub fn translate(
		&mut self,
		key: u64,
		rip: u64,
		mode: usize,
		bytes: &[u8],
		writable: Option<u64>,
	) -> Result<Option<(u64, u64)>, (u64, String)> {
		let exits = self.exits.len();
		let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
		let mut instrs: Vec<Instruction> = Vec::new();
		let mut plans: Vec<Vec<Planned>> = Vec::new();
		// The BLOCK entry, and a terminal branch's with the stack pointer a call, return, or
		// indirect jump records.
		let mut entries = 3u64;
		while decoder.can_decode() {
			let i = decoder.decode();
			if i.is_invalid() {
				return Err((i.ip(), format!("invalid instruction at {:#x}", i.ip())));
			}
			// Both modes trace accesses, including setup reads of the environment.
			let info = self.info.info(&i);
			let offset = usize::try_from(i.ip() - rip).expect("decoded instruction before block");
			let plan = if has_effective_operand_size_16(&bytes[offset..]) {
				plan_with_features_and_prefix(
					&i,
					info,
					std::is_x86_feature_detected!("avx512f"),
					std::is_x86_feature_detected!("avx512bw"),
					true,
				)
			} else {
				plan_with_features(
					&i,
					info,
					std::is_x86_feature_detected!("avx512f"),
					std::is_x86_feature_detected!("avx512bw"),
				)
			}
			.map_err(|reason| {
				(
					i.ip(),
					format!("unsupported instruction {:?} at {:#x}: {reason}", i.code(), i.ip()),
				)
			})?;
			let needed: u64 = plan.iter().map(|p| p.kind.entries() as u64).sum();
			let rewritable = writable.is_some_and(|at| i.next_ip() > at);
			if !instrs.is_empty() && (instrs.len() >= MAX_INSTRS || entries + needed > MAX_ENTRIES || rewritable) {
				break;
			}
			entries += needed;
			debug_assert!(entries <= MAX_ENTRIES);
			instrs.push(i);
			plans.push(plan);
			if ends_block(&i) || rewritable {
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
			reps: 0,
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
			entries: 0,
			buf: Vec::new(),
			base: c.cursor,
		};
		self.emit_entry(&mut e, block, key);
		let n = instrs.len();
		for (k, (i, plan)) in instrs.iter().zip(&plans).enumerate() {
			let terminal = k == n - 1 && ends_block(i);
			let at = e.ip();
			if special(i).is_none() {
				self.emit_accesses(&mut e, i, plan, block, k as u16);
			}
			let mut point = Point {
				rip: i.ip(),
				undo: Undo::default(),
				entries: e.entries,
			};
			if terminal {
				self.points.insert(at, point);
				self.emit_terminal(&mut e, i, mode, block, k as u16, point);
			} else {
				if i.is_ip_rel_memory_operand() {
					let saved = e.relocated(*i, self.info.info(i).used_registers());
					point.undo.regs[0] = saved.map(|reg| (reg, SCRATCH_S4));
				} else {
					// SAFETY: the decoder just read these bytes from the mapped guest code.
					e.buf
						.extend(unsafe { std::slice::from_raw_parts(i.ip() as *const u8, i.len()) });
				}
				self.points.insert(at, point);
				Self::emit_rep_after(&mut e, i, plan);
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
		let Some(code) = Self::commit(&mut self.caches[mode], e) else {
			// Keep metadata for buffered traces and active calls, dropping only this
			// unpublished block. The ensuing flush clears the fault points.
			self.exits.truncate(exits);
			self.events.truncate(first as usize);
			self.infos.pop();
			return Ok(None);
		};
		self.translated += 1;
		Ok(Some((code, last_i.next_ip())))
	}

	/// A block that only exits to the dispatcher to run `f`'s hook, then continues at the body.
	pub fn translate_hook(&mut self, rip: u64, mode: usize, kind: Special) -> Option<u64> {
		let c = &self.caches[mode];
		let mut e = Emit {
			entries: 0,
			buf: Vec::new(),
			base: c.cursor,
		};
		let id = self.exits.len() as u32;
		e.exit(id, false);
		let code = Self::commit(&mut self.caches[mode], e)?;
		self.new_exit(Exit::Special {
			kind,
			next: rip | BODY,
			mode,
		});
		Some(code)
	}

	/// Records the guest's stack pointer as a [`Kind::Stack`] event, leaving registers and flags.
	fn stack_event(&mut self, e: &mut Emit, block: u32, instr: u16) {
		self.new_event(Event {
			kind: Kind::Stack,
			block,
			instr,
		});
		e.store(SCRATCH_S2, state::reg::RCX);
		e.ins(Instruction::with2(Code::Mov_r64_rm64, Register::RCX, Register::RSP).unwrap());
		e.record(&[Src::Rcx]);
		e.load(state::reg::RCX, SCRATCH_S2);
	}

	/// The instrumented block's prologue: flush the trace when its budget runs out, then record
	/// the block.
	fn emit_entry(&mut self, e: &mut Emit, block: u32, key: u64) {
		use state::reg::*;
		e.store(SCRATCH_S0, RCX);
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
			entries: 0,
			buf: Vec::new(),
			base: 0,
		};
		flush.load(RCX, SCRATCH_S0);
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
		e.load(RCX, SCRATCH_S0);
		let ev = self.new_event(Event {
			kind: Kind::Block,
			block,
			instr: 0,
		});
		e.record(&[Src::Imm(ev)]);
	}

	/// Records `i`'s accesses before it runs: each address, or a `REP` operand's starting one,
	/// which [`Self::emit_rep_after`] completes.
	fn emit_accesses(&mut self, e: &mut Emit, i: &Instruction, plan: &[Planned], block: u32, instr: u16) {
		use state::reg::*;
		for p in plan {
			let info = &mut self.infos[block as usize];
			match p.kind {
				Kind::Read(_) => info.reads += 1,
				Kind::Write(_) => info.writes += 1,
				Kind::Masked { rw: Rw::Read, .. } => info.reads += 1,
				Kind::Masked { rw: Rw::Write, .. } => info.writes += 1,
				Kind::Rep { .. } => info.reps += 1,
				Kind::Gather { .. } | Kind::EvexGather { .. } | Kind::EvexMasked { .. } => {}
				Kind::Block | Kind::Cond | Kind::Indirect | Kind::Stack | Kind::StackLink => unreachable!(),
			}
			self.new_event(Event {
				kind: p.kind,
				block,
				instr,
			});
			if let Kind::Rep { .. } = p.kind {
				for (k, m) in p.mem.iter().enumerate() {
					e.store(SCRATCH_S0, RCX);
					e.address(i, m);
					e.store(SCRATCH_S5 + k as u64, RCX);
					e.load(RCX, SCRATCH_S0);
				}
				continue;
			}
			e.store(SCRATCH_S0, RCX);
			e.address(i, &p.mem[0]);
			let srcs: Vec<Src> = std::iter::once(Src::Rcx)
				.chain(
					p.regs
						.iter()
						.map(|&r| if r.is_k() { Src::Mask(r) } else { Src::Vector(r) }),
				)
				.collect();
			let before = e.entries;
			e.record(&srcs);
			debug_assert_eq!(e.entries - before, p.kind.entries() as u64);
			e.load(RCX, SCRATCH_S0);
		}
	}

	/// Records each `REP` operand's starting address, saved before the instruction, and the
	/// address it stopped at.
	fn emit_rep_after(e: &mut Emit, i: &Instruction, plan: &[Planned]) {
		use state::reg::*;
		for p in plan.iter().filter(|p| matches!(p.kind, Kind::Rep { .. })) {
			for (k, m) in p.mem.iter().enumerate() {
				e.store(SCRATCH_S0, RCX);
				e.address(i, m);
				e.store(SCRATCH_S7, RCX);
				e.record(&[Src::Slot(SCRATCH_S5 + k as u64), Src::Slot(SCRATCH_S7)]);
				e.load(RCX, SCRATCH_S0);
			}
		}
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
					let start = e.ip();
					// The encoder is allowed to discard redundant prefixes. Encode first, then
					// patch the rel8 from the actual end of the emitted instruction.
					j.set_near_branch64(start + 2);
					e.ins(j);
					let encoded_len = e.ip() - start;
					assert!((2..=127).contains(&encoded_len));
					let displacement = e.buf.len() - 1;
					e.buf[displacement] = 2;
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
						kind: Kind::Cond,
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
						e.record(&[Src::Imm(taken as u32)]);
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
							regs: [Some((RAX, SCRATCH_S0)), None],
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
				load.undo.regs[0] = Some((RAX, SCRATCH_S0));
				self.points.insert(start, load);
				e.store(SCRATCH_S0, RAX);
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
							load.undo.regs[1] = Some((reg, SCRATCH_S4));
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
								regs: [Some((RAX, SCRATCH_S0)), Some((RCX, SCRATCH_S1))],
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
					e.store(SCRATCH_S1, RCX);
					e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, i.next_ip()).unwrap());
					e.ins(
						Instruction::with2(
							Code::Mov_rm64_r64,
							MemoryOperand::with_base(Register::RSP),
							Register::RCX,
						)
						.unwrap(),
					);
					e.load(RCX, SCRATCH_S1);
				}
				if instrumented {
					// Recorded here, before the indirect branch lookup records the target.
					self.stack_event(e, block, instr);
					self.infos[block as usize].indirects += 1;
					self.new_event(Event {
						kind: Kind::Indirect,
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
				load.undo.regs[0] = Some((RAX, SCRATCH_S0));
				self.points.insert(e.ip(), load);
				e.store(SCRATCH_S0, RAX);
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
	e.store(SCRATCH_S0, RAX);
	e.ins(Instruction::with2(Code::Mov_r64_imm64, Register::RAX, ret).unwrap());
	e.ins(
		Instruction::with2(
			Code::Mov_rm64_r64,
			MemoryOperand::with_base(Register::RSP),
			Register::RAX,
		)
		.unwrap(),
	);
	e.load(RAX, SCRATCH_S0);
}

fn is_string(i: &Instruction) -> bool {
	matches!(
		i.code(),
		Code::Movsb_m8_m8
			| Code::Movsw_m16_m16
			| Code::Movsd_m32_m32
			| Code::Movsq_m64_m64
			| Code::Stosb_m8_AL
			| Code::Stosw_m16_AX
			| Code::Stosd_m32_EAX
			| Code::Stosq_m64_RAX
			| Code::Lodsb_AL_m8
			| Code::Lodsw_AX_m16
			| Code::Lodsd_EAX_m32
			| Code::Lodsq_RAX_m64
			| Code::Cmpsb_m8_m8
			| Code::Cmpsw_m16_m16
			| Code::Cmpsd_m32_m32
			| Code::Cmpsq_m64_m64
			| Code::Scasb_AL_m8
			| Code::Scasw_AX_m16
			| Code::Scasd_EAX_m32
			| Code::Scasq_RAX_m64
	)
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

#[cfg(test)]
mod test;
