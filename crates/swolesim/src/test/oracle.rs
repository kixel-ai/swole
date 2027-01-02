//! Seeded differential checks for translator planning and native x86-64 execution.
//!
//! The corpus is local and deterministic. `SWOLESIM_ORACLE_SEED` and
//! `SWOLESIM_ORACLE_ITERS` extend a run without introducing a runtime fuzzing dependency or a
//! configuration key for consumers of `swolesim`.

use std::arch::asm;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;

use iced_x86::{Code, Decoder, DecoderOptions, Encoder, EncodingKind, Instruction, MemoryOperand, Register};

use super::super::{
	Cpuid,
	dispatch::Dbt,
	jit::{Flow, Jit},
	mem,
	process::Launch,
	signal, state, thread,
	sim,
};

const FLAGS: u64 = 0x8d5; // CF, PF, AF, ZF, SF and OF.
const ARCH_FLAGS: u64 = FLAGS | 0x400; // Include DF when comparing full guest state.
const GUEST: u64 = state::FILES + 0x20_0000;
const SHARED: u64 = state::FILES + 0x40_0000;
const SNAPSHOT_GPRS: u64 = 0;
const SNAPSHOT_FLAGS: u64 = 16 * 8;
const SNAPSHOT_VECTORS: u64 = SNAPSHOT_FLAGS + 8;
const SNAPSHOT_ZMMS: u64 = SNAPSHOT_VECTORS + 16 * 32;
const SNAPSHOT_MASKS: u64 = SNAPSHOT_ZMMS + 32 * 64;
const SNAPSHOT_MXCSR: u64 = SNAPSHOT_MASKS + 8 * 8;
const SNAPSHOT_IR: u64 = SNAPSHOT_MXCSR + 8;
const SNAPSHOT_TRACE_HASH: u64 = SNAPSHOT_IR + 8;
const SNAPSHOT_COSTS: u64 = SNAPSHOT_TRACE_HASH + 8;
const MEMORY_BUFFER: u64 = 0xc00;
pub(crate) const TEST_MEMORY_BASE: u64 = SHARED + MEMORY_BUFFER;
pub(crate) const TEST_GUEST_BASE: u64 = GUEST;
const SHARED_BYTES: usize = 0x2000;
/// Everything after the snapshot itself, so no block's store escapes the comparison.
const MEMORY_BYTES: usize = SHARED_BYTES - MEMORY_BUFFER as usize;
const FAR_TARGET: u64 = GUEST + 0x7fff_ff00;
const FAR_PAGE: u64 = FAR_TARGET & !(mem::PAGE - 1);
const FAR_VALUE: u64 = 0xd00d_cafe_0123_4567;
const ADDR32_TARGET: u64 = state::MAP32 + 0x100;
type Registers = [u64; 16];
type Vectors = [[u8; 32]; 16];
type Zmms = [[u8; 64]; 32];
type Masks = [u64; 8];
const DEFAULT_MXCSR: u32 = 0x1f80;

#[derive(Clone, Debug, PartialEq, Eq)]
struct X87 {
	fcw: u16,
	fsw: u16,
	/// Abridged physical tag word. Each non-empty register's payload determines its class.
	ftw: u8,
	st: [[u8; 10]; 8],
}

impl X87 {
	const INITIAL: Self = Self { fcw: 0x037f, fsw: 0, ftw: 0, st: [[0; 10]; 8] };

	// FXSAVE and the legacy XSAVE region store logical ST(i) in 16-byte slots. Ignore
	// padding and the last instruction/data pointers, which differ after relocation.
	fn decode(fx: &[u8]) -> Self {
		Self {
			fcw: u16::from_le_bytes(fx[..2].try_into().unwrap()),
			fsw: u16::from_le_bytes(fx[2..4].try_into().unwrap()),
			ftw: fx[4],
			st: std::array::from_fn(|i| fx[32 + 16 * i..][..10].try_into().unwrap()),
		}
	}
}

/// The whole architectural state a block leaves. Compare two with [`assert_snapshot_eq`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
	/// RSP counts from where the block's terminal return leaves a balanced stack, as the guest's
	/// stack and the host's live at different addresses.
	pub(super) gprs: Registers,
	/// Masked to [`ARCH_FLAGS`].
	pub(super) flags: u64,
	ymms: Vectors,
	/// Zero, as the masks are, on a host without AVX-512F and BW, whose guest sees neither.
	zmms: Zmms,
	masks: Masks,
	mxcsr: u32,
	x87: X87,
	memory: Vec<u8>,
}

/// A block's run through the real dispatcher.
pub(super) struct Execution {
	pub(super) state: Snapshot,
	pub(super) ir: u64,
	/// The instructions the block encodes.
	pub(super) expected_ir: u64,
	trace_hash: u64,
	/// Reads, writes, conditional branches, and indirect branches.
	counts: [u64; 4],
}

/// Requires `translated` to match all of `native`: every GPR, flag, vector, mask and FP state, and
/// the whole guest buffer.
pub(super) fn assert_snapshot_eq(translated: &Snapshot, native: &Snapshot, context: impl std::fmt::Display) {
	// Exhaustive, so a new field cannot go uncompared.
	let Snapshot {
		gprs,
		flags,
		ymms,
		zmms,
		masks,
		mxcsr,
		x87: X87 { fcw, fsw, ftw, st },
		memory,
	} = translated;
	for (register, (translated, native)) in gprs.iter().zip(&native.gprs).enumerate() {
		assert_eq!(translated, native, "{context}: GPR {register} ({translated:#x} versus native {native:#x})");
	}
	assert_eq!(*flags, native.flags, "{context}: RFLAGS ({flags:#x} versus native {:#x})", native.flags);
	for (register, (translated, native)) in ymms.iter().zip(&native.ymms).enumerate() {
		assert_eq!(translated, native, "{context}: YMM{register}");
	}
	for (register, (translated, native)) in zmms.iter().zip(&native.zmms).enumerate() {
		assert_eq!(translated, native, "{context}: ZMM{register}");
	}
	for (register, (translated, native)) in masks.iter().zip(&native.masks).enumerate() {
		assert_eq!(translated, native, "{context}: K{register}");
	}
	assert_eq!(*mxcsr, native.mxcsr, "{context}: MXCSR");
	assert_eq!(*fcw, native.x87.fcw, "{context}: FCW");
	assert_eq!(*fsw, native.x87.fsw, "{context}: FSW");
	assert_eq!(*ftw, native.x87.ftw, "{context}: FTW");
	for (register, (translated, native)) in st.iter().zip(&native.x87.st).enumerate() {
		assert_eq!(translated, native, "{context}: ST{register}");
	}
	assert_eq!(memory.len(), native.memory.len(), "{context}: memory length");
	for (offset, (translated, native)) in memory.iter().zip(&native.memory).enumerate() {
		assert_eq!(translated, native, "{context}: memory byte {offset:#x}");
	}
}

/// What every block starts from, natively and translated: a distinct value in each GPR but RSP,
/// so one that either side clobbers shows, and zeroed vector and mask registers.
fn entry_gprs(input: u64) -> Registers {
	let mut gprs = std::array::from_fn(|register| 0xa5a5_0000_5a5a_0000 | (register as u64 * 0x1111));
	gprs[state::reg::RAX] = input;
	gprs
}

fn has_avx512() -> bool {
	std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")
}

type FaultState = [u64; 18];
const FAULT_GREG_INDICES: [usize; 16] = [13, 14, 12, 11, 15, 10, 9, 8, 0, 1, 2, 3, 4, 5, 6, 7];

mod pmu;
use crate::test_support::isolated;

#[derive(Clone, Copy)]
pub(super) struct Rng(pub(super) u64);

impl Rng {
	pub(super) fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	pub(super) fn range(&mut self, n: usize) -> usize {
		(self.next() as usize) % n
	}

	pub(super) fn byte(&mut self) -> u8 {
		self.next() as u8
	}
}

fn seed() -> u64 {
	match std::env::var("SWOLESIM_ORACLE_SEED") {
		Ok(value) => value.parse().unwrap_or_else(|err| panic!("SWOLESIM_ORACLE_SEED must be an unsigned integer: {err}")),
		Err(std::env::VarError::NotPresent) => 0x5357_4f4c_4553_494d,
		Err(err) => panic!("cannot read SWOLESIM_ORACLE_SEED: {err}"),
	}
}

fn iterations() -> usize {
	match std::env::var("SWOLESIM_ORACLE_ITERS") {
		Ok(value) => value
			.parse::<usize>()
			.unwrap_or_else(|err| panic!("SWOLESIM_ORACLE_ITERS must be an unsigned integer: {err}"))
			.clamp(1, 4096),
		Err(std::env::VarError::NotPresent) => 64,
		Err(err) => panic!("cannot read SWOLESIM_ORACLE_ITERS: {err}"),
	}
}

fn parity(value: u32) -> bool {
	value.count_ones().is_multiple_of(2)
}

fn logic_flags(result: u32) -> u64 {
	let mut flags = 0;
	if result == 0 {
		flags |= 0x40;
	}
	if result & (1 << 31) != 0 {
		flags |= 0x80;
	}
	if parity(result & 0xff) {
		flags |= 0x4;
	}
	flags
}

fn add32(a: u32, b: u32) -> (u32, u64) {
	let result = a.wrapping_add(b);
	let mut flags = logic_flags(result);
	if u64::from(a) + u64::from(b) > u64::from(u32::MAX) {
		flags |= 1;
	}
	if ((a ^ b ^ result) & 0x10) != 0 {
		flags |= 0x10;
	}
	if (!(a ^ b) & (a ^ result) & (1 << 31)) != 0 {
		flags |= 0x800;
	}
	(result, flags)
}

fn sub32(a: u32, b: u32) -> (u32, u64) {
	let result = a.wrapping_sub(b);
	let mut flags = logic_flags(result);
	if a < b {
		flags |= 1;
	}
	if ((a ^ b ^ result) & 0x10) != 0 {
		flags |= 0x10;
	}
	if ((a ^ b) & (a ^ result) & (1 << 31)) != 0 {
		flags |= 0x800;
	}
	(result, flags)
}

/// Generate a short valid block and its independent architectural model. The block only uses
/// RAX/EAX, which makes the native call safe while still exercising arithmetic, flags and flag
/// readers in the translator's actual decoder.
fn corpus(rng: &mut Rng) -> (Vec<u8>, u64, u64, u64, u64, u64) {
	let initial = rng.next();
	let initial_flags = 0x202 | (rng.next() & FLAGS);
	let mut value = initial;
	let mut flags = initial_flags;
	let mut known_flags = ARCH_FLAGS;
	let mut bytes = Vec::new();
	let mut cmp = false;
	for _ in 0..(2 + rng.range(7)) {
		let imm = rng.next() as u32;
		match rng.range(8) {
			0 => {
				bytes.extend([0xb8]);
				bytes.extend(imm.to_le_bytes());
				value = u64::from(imm);
				cmp = false;
			}
			1 => {
				bytes.extend([0x05]);
				bytes.extend(imm.to_le_bytes());
				let (result, next) = add32(value as u32, imm);
				value = u64::from(result);
				flags = (flags & !FLAGS) | next;
				known_flags = FLAGS;
				cmp = false;
			}
			2 => {
				bytes.extend([0x2d]);
				bytes.extend(imm.to_le_bytes());
				let (result, next) = sub32(value as u32, imm);
				value = u64::from(result);
				flags = (flags & !FLAGS) | next;
				known_flags = FLAGS;
				cmp = false;
			}
			3 => {
				bytes.extend([0x35]);
				bytes.extend(imm.to_le_bytes());
				let result = value as u32 ^ imm;
				value = u64::from(result);
				flags = (flags & !FLAGS) | logic_flags(result);
				// XOR leaves AF undefined. Keep it in the model for later arithmetic, but do not
				// claim that this instruction produced a portable value for it.
				known_flags &= !0x10;
				cmp = false;
			}
			4 => {
				bytes.extend([0x3d]);
				bytes.extend(imm.to_le_bytes());
				let (_, next) = sub32(value as u32, imm);
				flags = (flags & !FLAGS) | next;
				known_flags = FLAGS;
				cmp = true;
			}
			5 if cmp => {
				bytes.extend([0x0f, 0x94, 0xc0]); // sete al
				value = (value & !0xff) | u64::from((flags & 0x40 != 0) as u8);
				cmp = false;
			}
			6 if cmp => {
				bytes.extend([0x0f, 0x95, 0xc0]); // setne al
				value = (value & !0xff) | u64::from((flags & 0x40 == 0) as u8);
				cmp = false;
			}
			_ => {
				bytes.extend([0x0f, 0xb6, 0xc0]); // movzx eax, al
				value &= 0xff;
				cmp = false;
			}
		}
	}
	bytes.push(0xc3);
	(bytes, initial, initial_flags, value, flags, known_flags)
}

/// What the native shim pushes before the block runs, its return address included.
const NATIVE_GUEST_ENTRY_OFFSET: u64 = 72;

/// What a block starts from natively, prepared before any measured interval.
struct Entry {
	gprs: Registers,
	flags: u64,
	avx512: bool,
}

impl Entry {
	fn new(input: u64, flags: u64) -> Self {
		Self {
			gprs: entry_gprs(input),
			flags,
			avx512: has_avx512(),
		}
	}
}

#[repr(align(16))]
struct FxSave([u8; 512]);

impl FxSave {
	// FXRSTOR seeds even empty x87 payloads, which FNINIT alone would leave stale.
	fn initial() -> Self {
		let mut bytes = [0; 512];
		bytes[..2].copy_from_slice(&X87::INITIAL.fcw.to_le_bytes());
		bytes[24..28].copy_from_slice(&DEFAULT_MXCSR.to_le_bytes());
		Self(bytes)
	}
}

/// Runs a block natively from `entry` and zeroed vectors, returning its entry RSP.
/// The shim exchanges fx[0] with the guest and preserves the caller's FP environment in fx[1].
///
/// # Safety
///
/// `code` must be executable, end in `ret`, and touch only memory the test owns.
unsafe fn native_enter(code: *const u8, entry: &Entry, fx: &mut [FxSave; 2]) -> u64 {
	let rsp: u64;
	// SAFETY: the caller vouches for the block. The shim saves the registers LLVM reserves, and
	// the ABI clobbers cover the rest. state::install already requires AVX of every host.
	unsafe {
		asm!(
			"push rbx",
			"push rbp",
			"push r12",
			"push r13",
			"push r14",
			"push r15",
			"push rcx",
			"push rdx",
			"fxsave64 [rcx + 512]",
			"fxrstor64 [rcx]",
			"vzeroall",
			"test r8d, r8d",
			"jz 2f",
			".irp n, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31",
			"vpxord zmm\\n, zmm\\n, zmm\\n",
			".endr",
			".irp n, 0, 1, 2, 3, 4, 5, 6, 7",
			"kxorq k\\n, k\\n, k\\n",
			".endr",
			"2:",
			"push rdi",
			"popfq",
			"mov rax, rsi",
			"mov rcx, [rax + 8]",
			"mov rdx, [rax + 16]",
			"mov rbx, [rax + 24]",
			"mov rbp, [rax + 40]",
			"mov rsi, [rax + 48]",
			"mov rdi, [rax + 56]",
			"mov r8, [rax + 64]",
			"mov r9, [rax + 72]",
			"mov r10, [rax + 80]",
			"mov r11, [rax + 88]",
			"mov r12, [rax + 96]",
			"mov r13, [rax + 104]",
			"mov r14, [rax + 112]",
			"mov r15, [rax + 120]",
			"mov rax, [rax]",
			"call [rsp]",
			"mov rcx, [rsp + 8]",
			"fxsave64 [rcx]",
			"fxrstor64 [rcx + 512]",
			"cld",
			"vzeroupper",
			"add rsp, 16",
			"pop r15",
			"pop r14",
			"pop r13",
			"pop r12",
			"pop rbp",
			"pop rbx",
			"mov rax, rsp",
			in("rdi") entry.flags,
			in("rsi") entry.gprs.as_ptr(),
			in("rdx") code,
			in("rcx") fx.as_mut_ptr(),
			in("r8d") u32::from(entry.avx512),
			lateout("rax") rsp,
			clobber_abi("C"),
		);
	}
	rsp - NATIVE_GUEST_ENTRY_OFFSET
}

fn rip_qword_load_reg(register: u8, target: u64, rip: u64) -> [u8; 7] {
	let displacement = i64::try_from(target).unwrap() - i64::try_from(rip + 7).unwrap();
	let displacement = i32::try_from(displacement).expect("RIP target is within rel32 reach");
	[
		0x48 | (((register >> 3) & 1) << 2),
		0x8b,
		0x05 | ((register & 7) << 3),
		displacement as u8,
		(displacement >> 8) as u8,
		(displacement >> 16) as u8,
		(displacement >> 24) as u8,
	]
}

fn rip_qword_load(target: u64, rip: u64) -> [u8; 7] {
	rip_qword_load_reg(0, target, rip)
}

fn fault_block(signal: i32) -> (Vec<u8>, u64, u64) {
	let mut bytes = deterministic_prefix();
	let rax = 0x1122_3344_5566_7788;
	let rbx = 0x8877_6655_4433_2211;
	bytes.extend(seed_register(0, rax));
	bytes.extend(seed_register(3, rbx));
	let fault_rip = GUEST + bytes.len() as u64 + u64::from(signal == libc::SIGFPE) * 4;
	match signal {
		libc::SIGSEGV => bytes.extend(rip_qword_load(FAR_TARGET, fault_rip)),
		libc::SIGFPE => bytes.extend([0x31, 0xc9, 0x31, 0xd2, 0xf7, 0xf1]), // xor ecx,edx; div ecx (zero)
		libc::SIGILL => bytes.extend([0x0f, 0x0b]), // ud2
		_ => unreachable!("fault fixture signal {signal}"),
	}
	finish_fault_block(bytes, fault_rip)
}

fn finish_fault_block(mut bytes: Vec<u8>, fault_rip: u64) -> (Vec<u8>, u64, u64) {
	let handler = GUEST + bytes.len() as u64;
	let mut frame_slots = vec![16]; // RIP
	frame_slots.extend(FAULT_GREG_INDICES);
	frame_slots.push(17); // RFLAGS
	for (slot, frame_index) in frame_slots.into_iter().enumerate() {
		// mov rax,[rdx+offset], then save the recovered frame value.
		bytes.extend([0x48, 0x8b, 0x82]);
		bytes.extend(((40 + frame_index * 8) as u32).to_le_bytes());
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, SHARED + slot as u64 * 8, rip));
	}
	bytes.extend([0xb8, libc::SYS_exit as u8, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
	(bytes, fault_rip, handler)
}

#[derive(Clone, Copy, Debug)]
enum FaultPath {
	Call,
	IndirectCall,
	Return,
	IndirectJump,
	Rep,
}

fn control_flow_fault_block(path: FaultPath) -> (Vec<u8>, u64, u64) {
	let mut bytes = deterministic_prefix();
	bytes.extend(seed_register(0, 0x1122_3344_5566_7788));
	bytes.extend(seed_register(3, 0x8877_6655_4433_2211));
	let fault_rip;
	match path {
		FaultPath::Call => {
			bytes.extend(seed_register(4, state::STACK_TOP - state::STACK_SIZE));
			let call = bytes.len();
			bytes.extend([0xe8, 0, 0, 0, 0]);
			fault_rip = GUEST + call as u64;
			let displacement = i32::try_from(FAR_TARGET as i128 - (GUEST + call as u64 + 5) as i128).unwrap();
			bytes[call + 1..call + 5].copy_from_slice(&displacement.to_le_bytes());
		}
		FaultPath::IndirectCall => {
			bytes.extend(seed_register(4, state::STACK_TOP - state::STACK_SIZE));
			bytes.extend(seed_register(0, FAR_TARGET));
			fault_rip = GUEST + bytes.len() as u64;
			bytes.extend([0xff, 0xd0]);
		}
		FaultPath::Return => {
			bytes.extend(seed_register(4, state::STACK_TOP - 4));
			fault_rip = GUEST + bytes.len() as u64;
			bytes.push(0xc3);
		}
		FaultPath::IndirectJump => {
			let jump = bytes.len();
			bytes.extend([0xff, 0x25, 0, 0, 0, 0]);
			fault_rip = GUEST + jump as u64;
			let displacement = i32::try_from(FAR_TARGET as i128 - (GUEST + jump as u64 + 6) as i128).unwrap();
			bytes[jump + 2..jump + 6].copy_from_slice(&displacement.to_le_bytes());
		}
		FaultPath::Rep => {
			bytes.extend(seed_register(1, 4));
			bytes.extend(seed_register(6, state::STACK_TOP - 2));
			bytes.extend(seed_register(7, state::STACK_TOP - state::STACK_SIZE + mem::PAGE));
			fault_rip = GUEST + bytes.len() as u64;
			bytes.extend([0xf3, 0xa4]);
		}
	}
	finish_fault_block(bytes, fault_rip)
}

fn translated_fault_execution_on(translator: &mut Translator, signal: i32, block: (Vec<u8>, u64, u64)) -> FaultState {
	let (guest, fault_rip, handler) = block;
	let [setup, counted] = [0, 1].map(|mode| translator.fault(&guest, signal, handler, mode));
	assert_eq!(setup, counted, "recovered state in setup versus counted mode");
	assert_eq!(counted[0], fault_rip, "recovered guest RIP for signal {signal}");
	counted
}

fn native_fault_execution_with_block(signal: i32, block: (Vec<u8>, u64, u64)) -> FaultState {
	native_fault_child(&block.0, signal)
}

extern "C" fn native_fault_capture(_signal: i32, _info: *mut libc::siginfo_t, context: *mut libc::c_void) {
	// SAFETY: the kernel supplies this ucontext to the SA_SIGINFO handler.
	let g = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
	let mut frame = [0u64; 18];
	frame[0] = g[libc::REG_RIP as usize] as u64;
	for (slot, register) in FAULT_GREG_INDICES.into_iter().enumerate() {
		frame[slot + 1] = g[register] as u64;
	}
	frame[17] = g[libc::REG_EFL as usize] as u64;
	let mut sent = 0;
	while sent < size_of::<FaultState>() {
		// SAFETY: the frame is contiguous and initialized. Only use async-signal-safe
		// operations from here until exit, even for interrupted or short writes.
		unsafe {
			let n = libc::write(libc::STDOUT_FILENO, frame.as_ptr().byte_add(sent).cast(), size_of::<FaultState>() - sent);
			if n > 0 {
				sent += n as usize;
			} else if n == 0 || *libc::__errno_location() != libc::EINTR {
				libc::_exit(126);
			}
		}
	}
	// SAFETY: the complete frame is on the response pipe. Never resume the fault.
	unsafe { libc::_exit(0) };
}

fn run_native_fault(signal: i32, stack: u64, output: i32, altstack: &mut [u8]) -> ! {
	let alternate = libc::stack_t {
		ss_sp: altstack.as_mut_ptr().cast(),
		ss_flags: 0,
		ss_size: altstack.len(),
	};
	// SAFETY: the child inherited both mappings and a writable pipe. Do not unwind,
	// allocate or call libtest after fork, even when setting up the handler fails.
	unsafe {
		let mut action: libc::sigaction = std::mem::zeroed();
		action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
		action.sa_sigaction = native_fault_capture as *const () as usize;
		if libc::dup2(output, libc::STDOUT_FILENO) < 0
			|| libc::sigaltstack(&alternate, std::ptr::null_mut()) != 0
			|| libc::sigemptyset(&mut action.sa_mask) != 0
			|| libc::sigaction(signal, &action, std::ptr::null_mut()) != 0
		{
			libc::_exit(125);
		}
	}
	// SAFETY: the mapped stack and guest entry remain live, and the handler exits the child
	// instead of returning to this no-longer-needed Rust stack.
	unsafe {
		asm!(
			"push 0x202",
			"popfq",
			"mov rsp, {stack}",
			"jmp {entry}",
			stack = in(reg) stack + state::STACK_SIZE - 8,
			entry = in(reg) GUEST,
			options(noreturn),
		)
	}
}

fn native_fault_child(guest: &[u8], signal: i32) -> FaultState {
	let (mut reader, writer) = std::io::pipe().expect("create native fault pipe");
	let mut altstack = memmap2::MmapMut::map_anon(64 * 1024).expect("map native fault alternate stack");
	let code_len = map_code(guest, RX);
	map(STACK, state::STACK_SIZE);
	// SAFETY: the child runs only the prepared fault block and exits via _exit.
	let pid = unsafe { libc::fork() };
	if pid == 0 {
		run_native_fault(signal, STACK, writer.as_raw_fd(), &mut altstack);
	}
	let error = std::io::Error::last_os_error();
	unmap(STACK, state::STACK_SIZE);
	unmap(GUEST, code_len);
	assert!(pid > 0, "fork native fault child: {error}");
	drop(writer);
	let mut frame = [0u8; size_of::<FaultState>()];
	let read = reader.read_exact(&mut frame);
	let mut status = 0;
	loop {
		// SAFETY: `pid` is the child returned by fork and `status` is valid storage.
		let result = unsafe { libc::waitpid(pid, &mut status, 0) };
		if result == pid {
			break;
		}
		assert_eq!(result, -1, "wait native fault child");
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINTR));
	}
	let status = std::process::ExitStatus::from_raw(status);
	assert!(status.success(), "native fault child: {status}");
	read.expect("read native fault frame");
	std::array::from_fn(|i| u64::from_ne_bytes(frame[i * 8..][..8].try_into().unwrap()))
}

fn executable(bytes: &[u8]) -> memmap2::MmapMut {
	let mut map = memmap2::MmapMut::map_anon(4096).expect("map executable corpus");
	map[..bytes.len()].copy_from_slice(bytes);
	// SAFETY: this mapping is owned by this test and contains only the generated block.
	let result = unsafe { libc::mprotect(map.as_mut_ptr().cast(), map.len(), libc::PROT_READ | libc::PROT_EXEC) };
	assert_eq!(result, 0, "mprotect executable corpus");
	map
}

/// One code cache for every block a test translates, as mapping 256 MiB for each costs more than
/// translating it.
pub(super) struct CodeCache {
	map: memmap2::MmapMut,
	/// The bytes the last block left in each mode's half.
	used: [std::ops::Range<usize>; 2],
}

pub(super) type Translated = Result<Option<(u64, u64)>, (u64, String)>;

impl CodeCache {
	pub(super) fn new() -> Self {
		Self {
			map: memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).expect("map translation cache"),
			used: [0..0, 0..0],
		}
	}

	/// Translates the block alone in the cache.
	pub(super) fn translate(&mut self, rip: u64, mode: usize, bytes: &[u8]) -> (Jit, Translated) {
		for used in &mut self.used {
			self.map[std::mem::take(used)].fill(0);
		}
		let mut jit = Jit::new(self.map.as_mut_ptr() as u64);
		let translated = jit.translate(rip, rip, mode, bytes, None);
		self.used = std::array::from_fn(|mode| {
			let start = mode * state::CODE_SIZE as usize / 2;
			start..(jit.test_code_end(mode) - state::CODE) as usize
		});
		(jit, translated)
	}

	/// The cache from `code` on. Zeros follow what the last block left.
	pub(super) fn emitted(&self, code: u64) -> &[u8] {
		&self.map[(code - state::CODE) as usize..]
	}
}

fn translate_metadata(cache: &mut CodeCache, bytes: &[u8], rip: u64) -> Jit {
	let (jit, translated) = cache.translate(rip, 1, bytes);
	assert!(translated.expect("translate generated block").is_some());
	jit
}

fn store_rip(register: u8, target: u64, rip: u64) -> [u8; 7] {
	let displacement = i64::try_from(target).unwrap() - i64::try_from(rip + 7).unwrap();
	let displacement = i32::try_from(displacement).expect("oracle snapshot is within rel32 reach");
	[
		0x48 | ((register >> 3) & 1) << 2,
		0x89,
		0x05 | ((register & 7) << 3),
		displacement as u8,
		(displacement >> 8) as u8,
		(displacement >> 16) as u8,
		(displacement >> 24) as u8,
	]
}

fn encode_at(instruction: Instruction, rip: u64) -> Vec<u8> {
	let mut encoder = Encoder::new(64);
	encoder
		.encode(&instruction, rip)
		.unwrap_or_else(|err| panic!("cannot encode {:?} at {rip:#x}: {err}", instruction.code()));
	encoder.take_buffer()
}

/// Encodes a VEX store whose RIP-relative target is known before the instruction's final
/// location. The translator's relocation path sees this as a real RIP-relative guest access.
fn store_vector_rip(vector: u8, target: u64, rip: u64) -> Vec<u8> {
	let register = Register::YMM0 + vector as u32;
	let mut instruction = Instruction::with2(
		Code::VEX_Vmovdqu_ymmm256_ymm,
		MemoryOperand::with_base(Register::RIP),
		register,
	)
	.unwrap();
	// For an IP-relative operand iced stores the resolved target address and computes the
	// displacement after the encoder has selected the fixed-width form.
	instruction.set_memory_displacement64(target);
	instruction.set_memory_displ_size(4);
	instruction.set_ip(rip);
	encode_at(instruction, rip)
}

fn store_zmm_rip(vector: u8, target: u64, rip: u64) -> Vec<u8> {
	let register = Register::ZMM0 + vector as u32;
	let mut instruction = Instruction::with2(
		Code::EVEX_Vmovdqu64_zmmm512_k1z_zmm,
		MemoryOperand::with_base(Register::RIP),
		register,
	)
	.unwrap();
	instruction.set_memory_displacement64(target);
	instruction.set_memory_displ_size(4);
	instruction.set_ip(rip);
	encode_at(instruction, rip)
}

fn seed_register(register: u8, value: u64) -> Vec<u8> {
	let register = Register::RAX + register as u32;
	encode_at(Instruction::with2(Code::Mov_r64_imm64, register, value).unwrap(), 0)
}

fn snapshot_suffix(start: u64) -> Vec<u8> {
	let mut bytes = Vec::new();
	for register in 0..16 {
		let rip = start + bytes.len() as u64;
		bytes.extend(store_rip(register, SHARED + SNAPSHOT_GPRS + register as u64 * 8, rip));
	}
	bytes.extend([0x9c, 0x58]); // pushfq; pop rax
	let rip = start + bytes.len() as u64;
	bytes.extend(store_rip(0, SHARED + SNAPSHOT_FLAGS, rip));
	for vector in 0..16 {
		let rip = start + bytes.len() as u64;
		bytes.extend(store_vector_rip(vector, SHARED + SNAPSHOT_VECTORS + vector as u64 * 32, rip));
	}
	let mut save = Instruction::with1(Code::Stmxcsr_m32, MemoryOperand::with_base(Register::RIP)).unwrap();
	save.set_memory_displacement64(SHARED + SNAPSHOT_MXCSR);
	bytes.extend(encode_at(save, start + bytes.len() as u64));
	if has_avx512() {
		for mask in 0..8 {
			bytes.extend(encode_at(
				Instruction::with2(Code::VEX_Kmovq_r64_kr, Register::RAX, Register::K0 + mask).unwrap(),
				start + bytes.len() as u64,
			));
			let rip = start + bytes.len() as u64;
			bytes.extend(store_rip(0, SHARED + SNAPSHOT_MASKS + mask as u64 * 8, rip));
		}
		for vector in 0..32 {
			let rip = start + bytes.len() as u64;
			bytes.extend(store_zmm_rip(vector, SHARED + SNAPSHOT_ZMMS + vector as u64 * 64, rip));
		}
	}
	bytes
}

fn terminal_return_start(bytes: &[u8], rip: u64) -> usize {
	let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
	let mut last = None;
	while decoder.can_decode() {
		let instruction = decoder.decode();
		last = Some((instruction.ip() as usize - rip as usize, instruction.mnemonic()));
	}
	let Some((offset, mnemonic)) = last else {
		panic!("generated corpus has no terminal instruction");
	};
	assert_eq!(mnemonic, iced_x86::Mnemonic::Ret, "generated corpus must end with ret");
	offset
}

fn decoded_instruction_count(bytes: &[u8], rip: u64) -> u64 {
	let mut decoder = Decoder::with_ip(64, bytes, rip, DecoderOptions::NONE);
	let mut count = 0;
	while decoder.can_decode() {
		let instruction = decoder.decode();
		assert!(!instruction.is_invalid(), "invalid oracle instruction at {rip:#x}");
		count += 1;
	}
	count
}

fn deterministic_prefix_ir() -> u64 {
	decoded_instruction_count(&deterministic_prefix(), GUEST)
}

fn control_flow_expected_ir(kind: u8) -> u64 {
	deterministic_prefix_ir()
		+ match kind {
			0 => 7, // seed, call, helper mov/ret, continuation jump/mov/ret
			1 | 2 => 6, // seed, indirect jump, helper mov/jump, continuation mov/ret
			3 => 6, // seed, push, ret imm16, stack adjust, mov, ret
			_ => unreachable!("control-flow fixture {kind}"),
		}
}

fn prefixed_counter_branch_block(kind: u8) -> (Vec<u8>, u32) {
	let (counter, opcode, address_size, expected, set_zero) = match kind {
		0 => (0, 0xe3, false, 2, false), // prefixed jrcxz, taken
		1 => (1, 0xe3, false, 1, false), // prefixed jrcxz, not taken
		2 => (0, 0xe3, true, 2, false),  // prefixed jecxz, taken
		3 => (2, 0xe2, false, 2, false), // prefixed loop, taken
		4 => (2, 0xe1, false, 2, true),  // prefixed loope, taken with ZF set
		5 => (2, 0xe0, false, 2, false), // prefixed loopne, taken with ZF clear
		_ => unreachable!(),
	};
	let mut bytes = vec![0xb9, counter as u8, 0, 0, 0]; // ECX/RCX counter.
	if set_zero {
		bytes.extend([0x31, 0xc0]); // xor eax,eax sets ZF without changing the counter.
	}
	bytes.push(0x2e); // ignored segment prefix retained by the guest.
	if address_size {
		bytes.push(0x67);
	}
	bytes.extend([opcode, 7]);
	bytes.extend([0xb8, 1, 0, 0, 0]);
	bytes.extend([0xeb, 5]);
	bytes.extend([0xb8, 2, 0, 0, 0, 0xc3]);
	(bytes, expected)
}

/// A translator thread owns the GS scratch and code cache for a whole isolated test process.
/// Keeping both alive amortizes the fixed mappings across a corpus without sharing them with
/// libtest or another test process.
pub(super) struct Translator {
	scratch: memmap2::MmapMut,
	_altstack: signal::AltStack,
	code: memmap2::MmapMut,
}

impl Drop for Translator {
	fn drop(&mut self) {
		// `mem::code` owns the writable view. The fixed executable alias is deliberately kept
		// separate so it can be reused between cases, and must be released when the thread ends.
		// SAFETY: this translator owns the fixed alias and has stopped entering guest code.
		assert_eq!(unsafe { libc::munmap(state::CODE as *mut _, state::CODE_SIZE as usize) }, 0);
	}
}

impl Translator {
	fn new() -> Self {
		Self {
			scratch: state::install().expect("install translator scratch"),
			_altstack: signal::install(),
			code: mem::code().expect("map translator code cache"),
		}
	}

	pub(super) fn execution(&mut self, bytes: &[u8], input: u64, flags: u64) -> Execution {
		self.execution_with_protection(bytes, input, flags, RX)
	}

	fn execution_with_protection(&mut self, bytes: &[u8], input: u64, flags: u64, protection: i32) -> Execution {
		let body_len = terminal_return_start(bytes, GUEST);
		let mut return_decoder = Decoder::with_ip(64, &bytes[body_len..], GUEST + body_len as u64, DecoderOptions::NONE);
		let return_len = return_decoder.decode().len();
		assert!(return_len != 0, "generated corpus has an empty terminal return");
		let body_end = body_len + return_len;
		let mut guest = bytes[..body_end].to_vec();
		guest.extend(snapshot_suffix(GUEST + guest.len() as u64));
		guest.extend([0xb8, libc::SYS_exit as u8, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
		let snapshot_rip = GUEST + body_end as u64;

		let [(setup, setup_fp), (frame, fp)] = [0, 1].map(|mode| self.snapshot(&guest, mode, input, flags, protection, snapshot_rip));
		let state = decode_snapshot(&frame, TRANSLATED_RSP, fp);
		assert_snapshot_eq(&decode_snapshot(&setup, TRANSLATED_RSP, setup_fp), &state, "setup versus counted mode");
		Execution {
			state,
			ir: word(&frame, SNAPSHOT_IR),
			expected_ir: decoded_instruction_count(&bytes[..body_end], GUEST),
			trace_hash: word(&frame, SNAPSHOT_TRACE_HASH),
			counts: std::array::from_fn(|i| word(&frame, SNAPSHOT_COSTS + i as u64 * 8)),
		}
	}

	fn snapshot(&mut self, guest: &[u8], mode: usize, input: u64, flags: u64, protection: i32, target: u64) -> (Vec<u8>, X87) {
		let frame = run_translated(&mut self.code, guest, mode, input, flags, protection, target, None);
		// The exit trampoline saved the guest before restoring the host. With XSTATE_BV[0]
		// clear the architectural state is initial, regardless of stale legacy bytes.
		let xs = &self.scratch[state::XSAVE as usize..];
		let x87 = if xs[512] & 1 == 0 {
			X87::INITIAL
		} else {
			X87::decode(xs)
		};
		(frame, x87)
	}

	fn fault(&mut self, guest: &[u8], signal: i32, handler: u64, mode: usize) -> FaultState {
		let frame = run_translated(&mut self.code, guest, mode, 0, 0x202, RX, handler, Some(signal));
		std::array::from_fn(|i| word(&frame, i as u64 * 8))
	}
}

/// Execute through the real dispatcher on a non-leader thread, without a worker process.
fn with_translator<T: Send>(f: impl FnOnce(&mut Translator) -> T + Send) -> T {
	std::thread::scope(|scope| scope.spawn(|| f(&mut Translator::new())).join().unwrap())
}

fn translated_execution(bytes: &[u8], input: u64, flags: u64) -> Execution {
	with_translator(|translator| translator.execution(bytes, input, flags))
}

fn translated_execution_on(translator: &mut Translator, bytes: &[u8], input: u64, flags: u64) -> Execution {
	translator.execution(bytes, input, flags)
}

/// Compare a block's whole state natively and translated, returning the translated run.
fn assert_matches_native_on(
	translator: &mut Translator, bytes: &[u8], input: u64, flags: u64, context: &str,
) -> Execution {
	assert_matches_native_on_with_protection(translator, bytes, input, flags, RX, context)
}

fn assert_matches_native_on_with_protection(
	translator: &mut Translator, bytes: &[u8], input: u64, flags: u64, protection: i32, context: &str,
) -> Execution {
	let native = native_snapshot_with_protection(bytes, input, flags, protection);
	let translated = translator.execution_with_protection(bytes, input, flags, protection);
	assert_snapshot_eq(&translated.state, &native, context);
	translated
}

const RESPONSE_BYTES: usize = MEMORY_BUFFER as usize + MEMORY_BYTES;

/// Run a corpus in one isolated process and one translator thread.
pub(super) fn translated_cases(iters: usize, mut check: impl FnMut(usize, &mut Translator) + Send) {
	isolated(|| {
		with_translator(|translator| {
			for n in 0..iters {
				check(n, translator);
			}
		})
	});
}

fn word(frame: &[u8], at: u64) -> u64 {
	u64::from_ne_bytes(frame[at as usize..][..8].try_into().unwrap())
}

// Both paths use snapshot_suffix's exact byte layout. `rsp` is the balanced stack pointer there.
fn decode_snapshot(frame: &[u8], rsp: u64, x87: X87) -> Snapshot {
	let mut gprs: Registers = std::array::from_fn(|i| word(frame, SNAPSHOT_GPRS + i as u64 * 8));
	gprs[state::reg::RSP] = gprs[state::reg::RSP].wrapping_sub(rsp);
	Snapshot {
		gprs,
		flags: word(frame, SNAPSHOT_FLAGS) & ARCH_FLAGS,
		ymms: std::array::from_fn(|i| frame[SNAPSHOT_VECTORS as usize + i * 32..][..32].try_into().unwrap()),
		zmms: std::array::from_fn(|i| frame[SNAPSHOT_ZMMS as usize + i * 64..][..64].try_into().unwrap()),
		masks: std::array::from_fn(|i| word(frame, SNAPSHOT_MASKS + i as u64 * 8)),
		mxcsr: word(frame, SNAPSHOT_MXCSR) as u32,
		x87,
		memory: frame[MEMORY_BUFFER as usize..].to_vec(),
	}
}

const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const RX: i32 = libc::PROT_READ | libc::PROT_EXEC;
const STACK: u64 = state::STACK_TOP - state::STACK_SIZE;
/// The guest's RSP once its terminal return popped the snapshot's address.
const TRANSLATED_RSP: u64 = STACK + mem::PAGE - 8;

fn map(at: u64, len: u64) {
	mem::map_new(at, len, RW, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
}

fn unmap(at: u64, len: u64) {
	// SAFETY: each caller owns this entire mapping and has finished using it.
	assert_eq!(unsafe { libc::munmap(at as *mut _, len as usize) }, 0);
}

fn map_code(bytes: &[u8], protection: i32) -> u64 {
	let len = mem::try_up(bytes.len() as u64).unwrap();
	map(GUEST, len);
	// SAFETY: this private mapping covers all generated bytes, and belongs only to this run.
	unsafe {
		std::ptr::copy_nonoverlapping(bytes.as_ptr(), GUEST as *mut u8, bytes.len());
		assert_eq!(libc::mprotect(GUEST as *mut _, len as usize, protection), 0);
	}
	len
}

fn map_snapshot() {
	map(SHARED, SHARED_BYTES as u64);
	map(FAR_PAGE, mem::PAGE);
	map(state::MAP32, mem::PAGE);
	// SAFETY: the relocation target lies in the writable far page.
	unsafe { (FAR_TARGET as *mut u64).write(FAR_VALUE) };
}

fn unmap_snapshot() {
	unmap(SHARED, SHARED_BYTES as u64);
	unmap(FAR_PAGE, mem::PAGE);
	unmap(state::MAP32, mem::PAGE);
}

#[allow(clippy::too_many_arguments, reason = "the isolated oracle run carries the guest execution parameters")]
fn run_translated(
	code: &mut memmap2::MmapMut,
	guest: &[u8], mode: usize, input: u64, flags: u64, protection: i32, target: u64, signal: Option<i32>,
) -> Vec<u8> {
	// `SYS_exit` retires the guest thread with all host signals blocked. The isolated translator
	// thread is reused for a corpus, so restore its empty host mask before the next guest.
	let empty = 0u64;
	// SAFETY: the kernel reads one initialized x86-64 signal mask.
	assert_eq!(unsafe { libc::syscall(libc::SYS_rt_sigprocmask, libc::SIG_SETMASK, &empty, std::ptr::null_mut::<u64>(), 8) }, 0);
	let code_len = map_code(guest, protection);
	let mut d = Box::new(Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), true),
		code.as_mut_ptr() as u64,
	));
	d.mode = mode;
	d.sim.detail = Some(Default::default());
	d.mem.insert(GUEST, GUEST + code_len, protection, None);
	// SAFETY: the translator thread installed its scratch as GS.
	let s = unsafe { &mut *state::state() };
	// Each guest retires its state and blocks host signals. Reusing the scratch mapping is safe
	// only after clearing every guest-owned field, including the signal mask and pending bits.
	// SAFETY: `State` contains only integer, pointer and fixed-size array fields, all valid at zero.
	unsafe {
		std::ptr::write(s, std::mem::zeroed());
		// `xrstor64` restores this area on every guest entry. Native entry starts with
		// initial x87, vector and mask state (XSTATE_BV zero). MXCSR is always loaded.
		std::ptr::write_bytes((s.base() + state::XSAVE) as *mut u8, 0, state::XSAVE_SIZE as usize);
		*((s.base() + state::XSAVE + 24) as *mut u32) = DEFAULT_MXCSR;
	};
	for mode in 0..2 {
		// SAFETY: `state::install` allocated both IBL tables in this scratch mapping.
		unsafe {
			for slot in 0..(1 << state::IBL_BITS) {
				*((s.base() + state::ibl_tags(mode) + slot as u64 * 8) as *mut u64) = state::ibl_empty(slot);
			}
		}
	}
	s.gpr = entry_gprs(input);
	let (stack_len, shared_len, reply_len) = if let Some(signal) = signal {
		map(SHARED, mem::PAGE);
		d.sigactions[signal as usize - 1] = [target, libc::SA_ONSTACK as u64, 0, 0];
		s.gpr[state::reg::RSP] = state::STACK_TOP - 8;
		s.altstack = [STACK, 0, mem::PAGE];
		(state::STACK_SIZE, mem::PAGE, size_of::<FaultState>())
	} else {
		map_snapshot();
		d.mem.insert(FAR_PAGE, FAR_PAGE + mem::PAGE, RW, None);
		d.mem.insert(state::MAP32, state::MAP32 + mem::PAGE, RW, None);
		s.gpr[state::reg::RSP] = TRANSLATED_RSP - 8;
		(mem::PAGE, SHARED_BYTES as u64, RESPONSE_BYTES)
	};
	map(STACK, stack_len);
	if signal.is_none() {
		// SAFETY: the return slot lies in the guest stack page mapped above.
		unsafe { (s.gpr[state::reg::RSP] as *mut u64).write(target) };
	}
	d.mem.insert(STACK, STACK + stack_len, RW, None);
	d.mem.insert(SHARED, SHARED + shared_len, RW, None);
	s.rflags = flags;
	s.enter = state::swolesim_enter as *const () as u64;
	s.tid = 4242;
	Dbt::reset_trace(s);
	d.threads.insert(s.tid, thread::Thread::new(s, 0));
	// Keep a second guest registered so SYS_exit returns to this translator via Step::Stop.
	d.threads.insert(s.tid + 1, thread::Thread::new(s, 0));
	let dbt = Box::into_raw(d);
	s.dbt = dbt;
	thread::acquire();
	// SAFETY: this translator thread has the guest turn, and the dispatcher, scratch and code cache
	// outlive guest entry. Step::Stop releases the turn before returning.
	unsafe {
		(*dbt).unpark(s);
		(*dbt).go(s, GUEST);
		state::swolesim_run();
	}
	// SAFETY: the guest has stopped, returning sole ownership to this translator.
	let d = unsafe { Box::from_raw(dbt) };
	// SAFETY: the zero-initialized guest output mapping covers the whole response.
	let mut reply = unsafe { std::slice::from_raw_parts(SHARED as *const u8, reply_len) }.to_vec();
	if signal.is_none() {
		let mut counts = [0u64; 5];
		for (index, costs) in d.sim.block_costs(&d.jit.infos) {
			if d.jit.infos[index].pcs.iter().any(|&pc| (GUEST..target).contains(&pc)) {
				for (value, at) in counts.iter_mut().zip([sim::IR, sim::DR, sim::DW, sim::BC, sim::BI]) {
					*value += costs.events[at];
				}
			}
		}
		let [ir, dr, dw, bc, bi] = counts;
		let (slots, _) = reply[SNAPSHOT_IR as usize..].as_chunks_mut::<8>();
		for (slot, value) in slots.iter_mut().zip([ir, d.trace_hash, dr, dw, bc, bi]) {
			*slot = value.to_ne_bytes();
		}
		unmap_snapshot();
	} else {
		unmap(SHARED, shared_len);
	}
	unmap(STACK, stack_len);
	unmap(GUEST, code_len);
	reply
}

pub(super) fn native_snapshot(bytes: &[u8], input: u64, flags: u64) -> Snapshot {
	native_snapshot_with_protection(bytes, input, flags, RX)
}

fn native_snapshot_with_protection(bytes: &[u8], input: u64, flags: u64, protection: i32) -> Snapshot {
	map_snapshot();
	let body_len = terminal_return_start(bytes, GUEST);
	let mut code = bytes[..body_len].to_vec();
	code.extend(snapshot_suffix(GUEST + code.len() as u64));
	code.push(0xc3);
	let code_len = map_code(&code, protection);
	let mut fx = [FxSave::initial(), FxSave([0; 512])];
	// SAFETY: the mapping contains a ret-terminated generated block and the snapshot page is live.
	let rsp = unsafe { native_enter(GUEST as *const u8, &Entry::new(input, flags), &mut fx) };
	// SAFETY: the snapshot mapping is initialized and live until decode_snapshot returns.
	let frame = unsafe { std::slice::from_raw_parts(SHARED as *const u8, RESPONSE_BYTES) };
	// The snapshot runs in place of the terminal return, so a balanced block is at its entry RSP.
	let snapshot = decode_snapshot(frame, rsp, X87::decode(&fx[0].0));
	unmap(GUEST, code_len);
	unmap_snapshot();
	snapshot
}

fn all_gpr_seeded_block(rng: &mut Rng) -> Vec<u8> {
	let mut bytes = Vec::new();
	for register in 0..16u8 {
		if register != 4 {
			bytes.extend(seed_register(register, rng.next()));
		}
	}
	let vector_memory = SHARED + MEMORY_BUFFER + 192;
	for vector in 0..16u8 {
		for lane in 0..4u64 {
			bytes.extend(seed_register(0, rng.next()));
			let rip = GUEST + bytes.len() as u64;
			bytes.extend(store_rip(0, vector_memory + u64::from(vector) * 32 + lane * 8, rip));
		}
		bytes.extend(seed_register(0, vector_memory));
		let register = Register::YMM0 + vector as u32;
		bytes.extend(encode_at(
			Instruction::with2(
				Code::VEX_Vmovdqu_ymm_ymmm256,
				register,
				MemoryOperand::with_base_displ(Register::RAX, i64::from(vector) * 32),
			)
			.unwrap(),
			0,
		));
	}
	let (body, ..) = corpus(rng);
	bytes.extend(body);
	bytes
}

fn deterministic_prefix() -> Vec<u8> {
	let mut bytes = Vec::new();
	for register in 0..16u8 {
		if register != 4 {
			bytes.extend(seed_register(register, 0x1111_0000_0000_0000u64.wrapping_add(u64::from(register) * 0x0101_0101_0101_0101)));
		}
	}
	for vector in 0..16u8 {
		let register = Register::YMM0 + vector as u32;
		bytes.extend(encode_at(
			Instruction::with3(Code::VEX_Vxorps_ymm_ymm_ymmm256, register, register, register).unwrap(),
			0,
		));
	}
	bytes
}

fn rep_block(instruction: [u8; 2], direction: i8, count: u64, early_exit: bool) -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	let source = SHARED + MEMORY_BUFFER;
	let destination = source + 64;
	bytes.extend(seed_register(0, 0x0807_0605_0403_0201));
	for offset in [0, 8] {
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + offset, rip));
	}
	bytes.extend(seed_register(1, count)); // RCX
	bytes.extend(seed_register(6, source + if direction < 0 { 7 } else { 0 })); // RSI
	bytes.extend(seed_register(7, destination + if direction < 0 { 7 } else { 0 })); // RDI
	if instruction[1] == 0xae {
		bytes.extend(seed_register(0, 0x00)); // AL matches the zeroed destination on the first iteration.
	}
	if direction < 0 {
		bytes.push(0xfd); // std
	}
	if early_exit {
		bytes.extend([0xf2, instruction[1]]);
	} else {
		bytes.extend([instruction[0], instruction[1]]);
	}
	bytes.push(0xc3);
	bytes
}

fn expected_rep_ir(bytes: &[u8], count: u64, early_exit: bool) -> u64 {
	let body_len = terminal_return_start(bytes, GUEST);
	let mut decoder = Decoder::with_ip(64, &bytes[..body_len], GUEST, DecoderOptions::NONE);
	let mut static_without_rep = 0;
	let mut found_rep = false;
	let mut found_cmps = false;
	while decoder.can_decode() {
		let instruction = decoder.decode();
		if matches!(
			instruction.mnemonic(),
			iced_x86::Mnemonic::Cmpsb
				| iced_x86::Mnemonic::Cmpsd
				| iced_x86::Mnemonic::Cmpsq
				| iced_x86::Mnemonic::Cmpsw
				| iced_x86::Mnemonic::Movsb
				| iced_x86::Mnemonic::Movsd
				| iced_x86::Mnemonic::Movsq
				| iced_x86::Mnemonic::Movsw
				| iced_x86::Mnemonic::Scasb
				| iced_x86::Mnemonic::Scasd
				| iced_x86::Mnemonic::Scasq
				| iced_x86::Mnemonic::Scasw
				| iced_x86::Mnemonic::Stosb
				| iced_x86::Mnemonic::Stosd
				| iced_x86::Mnemonic::Stosq
				| iced_x86::Mnemonic::Stosw
		) {
			assert!(!found_rep, "REP corpus contains multiple string instructions");
			found_rep = true;
			found_cmps = matches!(
				instruction.mnemonic(),
				iced_x86::Mnemonic::Cmpsb
					| iced_x86::Mnemonic::Cmpsd
					| iced_x86::Mnemonic::Cmpsq
					| iced_x86::Mnemonic::Cmpsw
			);
		} else {
			static_without_rep += 1;
		}
	}
	assert!(found_rep, "REP corpus did not decode a string instruction");
	// The translated fixture executes the terminal `ret` before entering its snapshot suffix.
	static_without_rep + if early_exit || found_cmps { 1 } else { count.max(1) } + 1
}

fn vector_family_block(family: u8, rng: &mut Rng) -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	let source = SHARED + MEMORY_BUFFER;
	for offset in (0..64u64).step_by(8) {
		bytes.extend(seed_register(0, rng.next()));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + offset, rip));
	}
	for (offset, value) in [
		(64u64, 0x0000_0001_0000_0000),
		(72, 0x0000_0003_0000_0002),
		(80, 0xffff_fffe_ffff_ffff),
		(88, 0x0000_0005_0000_0004),
		(96, 0xffff_ffff_0000_0000),
		(104, 0x7fff_ffff_8000_0000),
		(112, 0xffff_ffff_ffff_ffff),
		(120, 0x8000_0000_0000_0000),
	] {
		bytes.extend(seed_register(0, value));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + offset, rip));
	}
	bytes.extend(seed_register(0, source));
	let ymm0 = Register::YMM0;
	let ymm1 = Register::YMM1;
	let ymm2 = Register::YMM2;
	let ymm3 = Register::YMM3;
	match family {
		0 => {
			bytes.extend(encode_at(
				Instruction::with2(
					Code::VEX_Vmovdqu_ymm_ymmm256,
					ymm1,
					MemoryOperand::with_base_displ(Register::RAX, 64),
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with2(
					Code::VEX_Vmovdqu_ymm_ymmm256,
					ymm2,
					MemoryOperand::with_base_displ(Register::RAX, 96),
				)
				.unwrap(),
				0,
			));
			bytes.extend(seed_register(0, source));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vpgatherdd_ymm_vm32y_ymm,
					ymm0,
					MemoryOperand::with_base_index_scale(Register::RAX, ymm1, 4),
					ymm2,
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with2(
					Code::VEX_Vmovdqu_ymm_ymmm256,
					ymm2,
					MemoryOperand::with_base_displ(Register::RAX, 96),
				)
				.unwrap(),
				0,
			));
			bytes.extend(seed_register(0, source));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vgatherdps_ymm_vm32y_ymm,
					ymm3,
					MemoryOperand::with_base_index_scale(Register::RAX, ymm1, 4),
					ymm2,
				)
				.unwrap(),
				0,
			));
		}
		1 => {
			bytes.extend(encode_at(
				Instruction::with2(
					Code::VEX_Vmovdqu_ymm_ymmm256,
					ymm2,
					MemoryOperand::with_base_displ(Register::RAX, 96),
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vpmaskmovd_ymm_ymm_m256,
					ymm0,
					ymm2,
					MemoryOperand::with_base(Register::RAX),
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vmaskmovps_ymm_ymm_m256,
					ymm3,
					ymm2,
					MemoryOperand::with_base_displ(Register::RAX, 32),
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vpmaskmovd_m256_ymm_ymm,
					MemoryOperand::with_base_displ(Register::RAX, 64),
					ymm0,
					ymm2,
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with3(
					Code::VEX_Vmaskmovps_m256_ymm_ymm,
					MemoryOperand::with_base_displ(Register::RAX, 96),
					ymm3,
					ymm2,
				)
				.unwrap(),
				0,
			));
		}
		_ => {
			bytes.extend(encode_at(
				Instruction::with2(
					Code::Movdqu_xmm_xmmm128,
					Register::XMM0,
					MemoryOperand::with_base(Register::RAX),
				)
				.unwrap(),
				0,
			));
			bytes.extend(encode_at(
				Instruction::with2(
					Code::Movdqu_xmm_xmmm128,
					Register::XMM1,
					MemoryOperand::with_base_displ(Register::RAX, 96),
				)
				.unwrap(),
				0,
			));
			bytes.extend(seed_register(7, source + 64));
			bytes.extend([0x66, 0x0f, 0xf7, 0xc1]); // maskmovdqu xmm0,xmm1,[rdi]
		}
	}
	bytes.push(0xc3);
	bytes
}

fn avx512_vector_family_block(rng: &mut Rng, rcx: u64) -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	let source = SHARED + MEMORY_BUFFER;
	let load_mask = rng.next() & 0xffff;
	let gather_mask = rng.next() & 0xffff;
	let scatter_mask = rng.next() & 0xffff;
	let broadcast_mask = rng.next() & 0xffff;
	let load_disp = (rng.range(4) as i64) * 64;
	let mut indices = [0u32; 16];
	for index in &mut indices {
		*index = (rng.range(16) as u32) * 4;
	}
	bytes.extend(seed_register(1, rcx));
	// K0 is a real destination even though EVEX mask selector zero means unmasked.
	bytes.extend(encode_at(
		Instruction::with3(Code::EVEX_Vpcmpeqd_kr_k1_zmm_zmmm512b32, Register::K0, Register::ZMM0, Register::ZMM0).unwrap(),
		0,
	));
	for vector in 0..32 {
		let register = Register::ZMM0 + vector as u32;
		bytes.extend(encode_at(
			Instruction::with3(
				Code::EVEX_Vpxord_zmm_k1z_zmm_zmmm512b32,
				register,
				register,
				register,
			)
			.unwrap(),
			0,
		));
	}
	for (lane, &index) in indices.iter().enumerate() {
		bytes.extend(seed_register(0, u64::from(index)));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + lane as u64 * 4, rip));
		bytes.extend(seed_register(0, 0x1000 + lane as u64));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + 64 + lane as u64 * 4, rip));
		bytes.extend(seed_register(0, 0x2000 + lane as u64));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + 128 + lane as u64 * 4, rip));
		bytes.extend(seed_register(0, 0x3000 + lane as u64));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + 192 + lane as u64 * 4, rip));
	}
	bytes.extend(seed_register(0, source));
	bytes.extend(seed_register(0, u64::MAX));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut load = Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM1,
			MemoryOperand::with_base(Register::RAX),
		)
	.unwrap();
	load.set_op_mask(Register::K1);
	bytes.extend(encode_at(load, 0));
	bytes.extend(seed_register(0, u64::MAX));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source + 128));
	let mut load = Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM2,
			MemoryOperand::with_base(Register::RAX),
		)
	.unwrap();
	load.set_op_mask(Register::K1);
	bytes.extend(encode_at(load, 0));
	bytes.extend(seed_register(0, broadcast_mask));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source + 192));
	let mut broadcast = Instruction::with3(
		Code::EVEX_Vaddps_zmm_k1z_zmm_zmmm512b32_er,
		Register::ZMM3,
		Register::ZMM3,
		MemoryOperand::with_base_displ(Register::RAX, 192),
	)
	.unwrap();
	broadcast.set_is_broadcast(true);
	broadcast.set_op_mask(Register::K1);
	bytes.extend(encode_at(broadcast, 0));
	bytes.extend(seed_register(0, 0));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source + 192));
	let mut zero_load = Instruction::with2(
		Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
		Register::ZMM4,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	zero_load.set_op_mask(Register::K1);
	bytes.extend(encode_at(zero_load, 0));
	bytes.extend(seed_register(0, load_mask));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut load = Instruction::with2(
			Code::EVEX_Vmovdqu32_zmm_k1z_zmmm512,
			Register::ZMM0,
			MemoryOperand::with_base_displ(Register::RAX, load_disp),
		)
	.unwrap();
	load.set_op_mask(Register::K1);
	bytes.extend(encode_at(load, 0));
	bytes.extend(seed_register(0, gather_mask));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut gather = Instruction::with2(
		Code::EVEX_Vpgatherdd_zmm_k1_vm32z,
		Register::ZMM2,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::ZMM1, 1),
	)
	.unwrap();
	gather.set_op_mask(Register::K1);
	bytes.extend(encode_at(gather, 0));
	bytes.extend(seed_register(0, scatter_mask));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K3, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut scatter = Instruction::with2(
		Code::EVEX_Vpscatterdd_vm32z_k1_zmm,
		MemoryOperand::with_base_index_scale_displ_size(Register::RAX, Register::ZMM1, 1, 64, 1),
		Register::ZMM2,
	)
	.unwrap();
	scatter.set_op_mask(Register::K3);
	bytes.extend(encode_at(scatter, 0));
	bytes.extend(seed_register(0, u64::MAX));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut store = Instruction::with2(
			Code::EVEX_Vmovdqu32_zmmm512_k1z_zmm,
			MemoryOperand::with_base(Register::RAX),
			Register::ZMM0,
		)
	.unwrap();
	store.set_op_mask(Register::K1);
	bytes.extend(encode_at(store, 0));
	bytes.push(0xc3);
	bytes
}

fn avx512_layout_family_block() -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	let source = SHARED + MEMORY_BUFFER;
	for vector in 16..32u32 {
		let register = Register::ZMM0 + vector;
		bytes.extend(encode_at(
			Instruction::with3(
				Code::EVEX_Vpxord_zmm_k1z_zmm_zmmm512b32,
				register,
				register,
				register,
			)
			.unwrap(),
			0,
		));
	}
	// Four packed index pairs are enough for the narrow XMM and YMM index forms. The values
	// address distinct dwords in the source page and keep the native and translated gathers
	// independent of any host register state.
	for lane in 0..4u64 {
		let pair = (lane * 4) | (((lane + 4) * 4) << 32);
		bytes.extend(seed_register(0, pair));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + 512 + lane * 8, rip));
	}
	for lane in 0..16u64 {
		bytes.extend(seed_register(0, 0x9000 + lane));
		let rip = GUEST + bytes.len() as u64;
		bytes.extend(store_rip(0, source + 1024 + lane * 4, rip));
	}
	bytes.extend(seed_register(0, u64::MAX));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	for mask in 2..=7 {
		bytes.extend(seed_register(0, 0));
		bytes.extend(encode_at(
			Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1 + mask - 1, Register::RAX).unwrap(),
			0,
		));
	}
	bytes.extend(seed_register(0, source + 512));
	let mut high_ymm_load = Instruction::with2(
		Code::EVEX_Vmovdqu32_ymm_k1z_ymmm256,
		Register::YMM17,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	high_ymm_load.set_op_mask(Register::K1);
	bytes.extend(encode_at(high_ymm_load, 0));
	bytes.extend(seed_register(0, source + 512));
	let mut high_xmm_load = Instruction::with2(
		Code::EVEX_Vmovdqu32_xmm_k1z_xmmm128,
		Register::XMM17,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	high_xmm_load.set_op_mask(Register::K1);
	bytes.extend(encode_at(high_xmm_load, 0));
	bytes.extend(seed_register(0, source));
	let mut wide_gather = Instruction::with2(
		Code::EVEX_Vpgatherdq_zmm_k1_vm32y,
		Register::ZMM16,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::YMM17, 4),
	)
	.unwrap();
	wide_gather.set_op_mask(Register::K1);
	bytes.extend(encode_at(wide_gather, 0));
	bytes.extend(seed_register(0, u64::MAX));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source));
	let mut narrow_gather = Instruction::with2(
		Code::EVEX_Vpgatherdq_xmm_k1_vm32x,
		Register::XMM16,
		MemoryOperand::with_base_index_scale(Register::RAX, Register::XMM17, 4),
	)
	.unwrap();
	narrow_gather.set_op_mask(Register::K1);
	bytes.extend(encode_at(narrow_gather, 0));
	bytes.extend(seed_register(0, 0x5));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source + 1024));
	let mut compress = Instruction::with2(
		Code::EVEX_Vcompressps_zmmm512_k1z_zmm,
		MemoryOperand::with_base(Register::RAX),
		Register::ZMM16,
	)
	.unwrap();
	compress.set_op_mask(Register::K1);
	bytes.extend(encode_at(compress, 0));
	bytes.extend(seed_register(0, 0x5));
	bytes.extend(encode_at(
		Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
		0,
	));
	bytes.extend(seed_register(0, source + 1024));
	let mut expand = Instruction::with2(
		Code::EVEX_Vexpandps_zmm_k1z_zmmm512,
		Register::ZMM18,
		MemoryOperand::with_base(Register::RAX),
	)
	.unwrap();
	expand.set_op_mask(Register::K1);
	bytes.extend(encode_at(expand, 0));
	bytes.push(0xc3);
	bytes
}

fn rip_byte(opcode: u8, target: u64, rip: u64) -> [u8; 6] {
	let displacement = i64::try_from(target).unwrap() - i64::try_from(rip + 6).unwrap();
	let displacement = i32::try_from(displacement).expect("RIP byte fixture is within rel32 reach");
	[
		opcode,
		0x25,
		displacement as u8,
		(displacement >> 8) as u8,
		(displacement >> 16) as u8,
		(displacement >> 24) as u8,
	]
}

fn flag_and_high8_block() -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	bytes.extend(seed_register(0, 0x1122_3344_5566_7788));
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(store_rip(0, SHARED + MEMORY_BUFFER, rip));
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(rip_byte(0x8a, SHARED + MEMORY_BUFFER, rip)); // mov ah,[rip+mem]
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(rip_byte(0x88, SHARED + MEMORY_BUFFER + 8, rip)); // mov [rip+mem],ah
	bytes.extend([0xb8, 7, 0, 0, 0]); // mov eax,7
	bytes.extend([0xb9, 1, 0, 0, 0]); // mov ecx,1
	bytes.extend([0x83, 0xd1, 2]); // adc ecx,2, preserving the incoming CF
	bytes.extend([0x83, 0xd9, 1]); // sbb ecx,1, immediately reading ADC's CF
	bytes.extend([0x89, 0xca]); // mov edx,ecx, retaining the carry-dependent result
	bytes.extend([0x01, 0xc8]); // add eax,ecx
	bytes.extend([0x3d, 9, 0, 0, 0]); // cmp eax,9
	bytes.extend([0x0f, 0x44, 0xc1]); // cmove eax,ecx
	bytes.extend([0x0f, 0x95, 0xc0]); // setne al
	bytes.extend([0x74, 1, 0x90]); // jz over the nop
	bytes.push(0xc3);
	bytes
}

fn control_flow_block(kind: u8) -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	match kind {
		0..=2 => {
			// Keep the indirect target separate from the fall-through continuation. The call form
			// returns to the jump at L+12, while the jump forms enter the same helper without a
			// return address. Both paths then reach the terminal continuation.
			let helper = GUEST + bytes.len() as u64 + 17;
			bytes.extend(seed_register(0, helper));
			if kind == 0 {
				bytes.extend([0xff, 0xd0]); // call rax
			} else {
				bytes.extend([0xff, 0xe0]); // indirect jump and tail call
			}
			let continuation_offset = if kind == 0 { 23 } else { 27 };
			let continuation = GUEST + bytes.len() as u64 + 5 + (continuation_offset - 17) as u64;
			let displacement = i32::try_from(i64::try_from(continuation).unwrap() - i64::try_from(GUEST + bytes.len() as u64 + 5).unwrap()).unwrap();
			bytes.push(0xe9); // fall-through jump to continuation
			bytes.extend(displacement.to_le_bytes());
			assert_eq!(bytes.len() as u64, helper - GUEST);
			bytes.extend([0xb8, 0x5a, 0, 0, 0]); // helper: mov eax,90
			if kind == 0 {
				bytes.push(0xc3); // helper return to the fall-through jump
			} else {
				bytes.extend([0xe9, 0, 0, 0, 0]); // helper: jump to continuation
			}
			bytes.extend([0xb8, 0x5a, 0, 0, 0, 0xc3]); // continuation and terminal ret
		}
		3 => {
			// Exercise `ret imm16` while keeping the native shim's reserved stack slot balanced.
			// The pushed continuation is consumed by ret 8, which then enters a sub/add-adjusted
			// normal return path.
			let continuation = GUEST + bytes.len() as u64 + 15;
			bytes.extend(seed_register(0, continuation));
			bytes.extend([0xff, 0xf0, 0xc2, 8, 0]); // push rax; ret 8
			bytes.extend([0x48, 0x8d, 0x64, 0x24, 0xf8]);
			bytes.extend([0xb8, 0x5a, 0, 0, 0, 0xc3]);
		}
		_ => unreachable!(),
	}
	bytes
}

fn far_rip_block() -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	bytes.extend(seed_register(3, 0xfeed_face_dead_beef));
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(rip_qword_load_reg(3, FAR_TARGET, rip)); // mov rbx,[far]
	bytes.push(0xc3);
	bytes
}

fn address_size_32_block() -> Vec<u8> {
	let mut bytes = deterministic_prefix();
	bytes.extend(seed_register(3, ADDR32_TARGET));
	bytes.extend([0x48, 0x89, 0x03]); // initialize the low mapped page through RBX
	bytes.extend(seed_register(0, ADDR32_TARGET));
	bytes.extend([0x67, 0x48, 0x8b, 0x00]); // mov rax, qword ptr [eax]
	bytes.push(0xc3);
	bytes
}

fn fs_relative_block() -> Vec<u8> {
	const ARCH_SET_FS: u64 = 0x1002;
	const ARCH_GET_FS: u64 = 0x1003;
	const ARCH_PRCTL: u64 = 158;
	let mut bytes = deterministic_prefix();
	let base = SHARED + MEMORY_BUFFER;
	let source = base + 0x10;
	let old_fs = base + 0x20;
	bytes.extend(seed_register(0, FAR_VALUE));
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(store_rip(0, source, rip));
	bytes.extend(seed_register(6, old_fs));
	bytes.extend(seed_register(7, ARCH_GET_FS));
	bytes.extend(seed_register(0, ARCH_PRCTL));
	bytes.extend([0x0f, 0x05]);
	bytes.extend(seed_register(6, base));
	bytes.extend(seed_register(7, ARCH_SET_FS));
	bytes.extend(seed_register(0, ARCH_PRCTL));
	bytes.extend([0x0f, 0x05]);
	bytes.extend([0x64, 0x48, 0x8b, 0x04, 0x25, 0x10, 0, 0, 0]); // mov rax, fs:[0x10]
	bytes.extend([0x48, 0x89, 0xc3]); // keep the loaded value for the snapshot
	bytes.extend([0x64, 0x48, 0x89, 0x04, 0x25, 0x18, 0, 0, 0]); // mov fs:[0x18], rax
	bytes.extend(seed_register(6, old_fs));
	bytes.extend([0x48, 0x8b, 0x36]);
	bytes.extend(seed_register(7, ARCH_SET_FS));
	bytes.extend(seed_register(0, ARCH_PRCTL));
	bytes.extend([0x0f, 0x05]);
	// The saved FS base is the one value here that legitimately differs between the two runs.
	bytes.extend(seed_register(6, old_fs));
	bytes.extend([0x48, 0xc7, 0x06, 0, 0, 0, 0]); // mov qword ptr [rsi], 0
	bytes.push(0xc3);
	bytes
}

fn independent_count_block() -> Vec<u8> {
	let mut bytes = Vec::new();
	let source = SHARED + MEMORY_BUFFER + 0x300;
	let destination = source + 8;
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(rip_qword_load(source, rip)); // one data read
	let rip = GUEST + bytes.len() as u64;
	bytes.extend(store_rip(0, destination, rip)); // one data write
	bytes.extend([0x83, 0xf8, 0]); // cmp eax, 0
	bytes.extend([0x75, 0]); // a not-taken conditional branch
	let helper = GUEST + bytes.len() as u64 + 10 + 3;
	bytes.extend(seed_register(3, helper));
	bytes.extend([0xff, 0xd3, 0xc3]); // one indirect call, then the normal return
	bytes.extend([0xb8, 7, 0, 0, 0, 0xc3]); // helper
	bytes
}

fn smc_block() -> Vec<u8> {
	// Translate the target once, rewrite its immediate, then call it again. A stale translation
	// returns 1 on the second call, while the W^X invalidation path must produce 2.
	let mut bytes = deterministic_prefix();
	let target = GUEST + bytes.len() as u64 + 5;
	let main = GUEST + bytes.len() as u64 + 11;
	let displacement = i32::try_from(main as i64 - (GUEST + bytes.len() as u64 + 5) as i64).unwrap();
	bytes.push(0xe9);
	bytes.extend(displacement.to_le_bytes()); // jmp main
	bytes.extend([0xb8, 1, 0, 0, 0, 0xc3]); // target: mov eax,1; ret
	bytes.extend(seed_register(3, target)); // RBX keeps the target address across EAX results.
	bytes.extend([0xff, 0xd3]); // call target, translating it before the write
	let rip = GUEST + bytes.len() as u64;
	let displacement = i32::try_from(i64::try_from(target + 1).unwrap() - i64::try_from(rip + 7).unwrap()).unwrap();
	bytes.extend([0xc6, 0x05]);
	bytes.extend(displacement.to_le_bytes());
	bytes.push(2); // mov byte ptr [target+1],2
	bytes.extend([0xff, 0xd3]); // call target again after W^X invalidation
	bytes.push(0xc3);
	bytes
}

#[test]
fn floating_point_state_survives_dispatch_and_resets_between_blocks() {
	translated_cases(1, |_, translator| {
		let mut bytes = seed_register(0, TEST_MEMORY_BASE);
		bytes.extend([
			0xc7, 0x00, 0x80, 0x3f, 0, 0, // mov dword [rax],0x3f80
			0x0f, 0xae, 0x10, // ldmxcsr [rax] (round down)
			0xf3, 0x0f, 0x5e, 0xc0, // divss xmm0,xmm0 (0/0 sets invalid)
			0x66, 0xc7, 0x40, 4, 0x7f, 0x07, // mov word [rax+4],0x077f
			0xd9, 0x68, 4, // fldcw [rax+4]
			0xd9, 0x78, 6, // fnstcw [rax+6]
			0xd9, 0xe8, // fld1
			0xeb, 0, // cross a block boundary with live FP state
			0xd9, 0xc0, // fld st(0)
			0xd8, 0xc1, // fadd st(0),st(1)
			0xdd, 0x58, 8, // fstp qword [rax+8]
			0xc3,
		]);
		let state = assert_matches_native_on(translator, &bytes, 0, 0x202, "round down and add").state;
		assert_eq!(state.mxcsr, 0x3f81);
		assert_eq!(state.x87.fcw, 0x077f);
		assert_eq!(state.x87.fsw, 7 << 11);
		assert_eq!(state.x87.ftw, 0x80);
		assert_eq!(state.x87.st[0], [0, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f]);
		assert_eq!(state.memory[6..8], 0x077fu16.to_le_bytes());
		assert_eq!(state.memory[8..16], 2f64.to_le_bytes());

		// Fill every logical slot with a distinct normal extended-precision value.
		// Low significand bits would disappear in a conversion through f64.
		let mut full = seed_register(0, TEST_MEMORY_BASE);
		let mut expected = [[0; 10]; 8];
		for (i, st) in expected.iter_mut().rev().enumerate() {
			let mantissa = (1u64 << 63) | (i as u64 + 1);
			st[..8].copy_from_slice(&mantissa.to_le_bytes());
			st[8..].copy_from_slice(&0x3fffu16.to_le_bytes());
			full.extend(seed_register(1, mantissa));
			full.extend([0x48, 0x89, 8]); // mov [rax],rcx
			full.extend([0x66, 0xc7, 0x40, 8, 0xff, 0x3f]); // mov word [rax+8],0x3fff
			full.extend([0xdb, 0x28]); // fld tbyte [rax]
		}
		full.push(0xc3);
		let state = assert_matches_native_on(translator, &full, 0, 0x202, "full x87 stack").state;
		assert_eq!(state.x87.ftw, 0xff);
		assert_eq!(state.x87.st, expected);

		let reset = assert_matches_native_on(translator, &[0xc3], 0, 0x202, "reset FP state").state;
		assert_eq!(reset.mxcsr, DEFAULT_MXCSR);
		assert_eq!(reset.x87, X87::INITIAL);
	});
}

#[test]
fn snapshot_comparison_covers_all_state() {
	isolated(|| {
	let same = native_snapshot(&[0xc3], 0, 0x202);
	assert_snapshot_eq(&same, &same, "itself");
	let mut differences = Vec::new();
	let mut change = |label: String, f: &dyn Fn(&mut Snapshot)| {
		let mut other = same.clone();
		f(&mut other);
		differences.push((label, other));
	};
	for register in 0..16 {
		change(format!("GPR {register}"), &|s| s.gprs[register] ^= 1 << 63);
		change(format!("YMM{register}"), &|s| s.ymms[register][31] ^= 1);
	}
	for bit in (0..12).filter(|bit| ARCH_FLAGS >> bit & 1 != 0) {
		change("RFLAGS".to_owned(), &|s| s.flags ^= 1 << bit);
	}
	for register in 0..32 {
		change(format!("ZMM{register}"), &|s| s.zmms[register][63] ^= 1);
	}
	for register in 0..8 {
		change(format!("K{register}"), &|s| s.masks[register] ^= 1 << 63);
		change(format!("ST{register}"), &|s| s.x87.st[register][9] ^= 1);
	}
	change("MXCSR".to_owned(), &|s| s.mxcsr ^= 1);
	change("FCW".to_owned(), &|s| s.x87.fcw ^= 1);
	change("FSW".to_owned(), &|s| s.x87.fsw ^= 1);
	change("FTW".to_owned(), &|s| s.x87.ftw ^= 1);
	for offset in [0, MEMORY_BYTES - 1] {
		change(format!("memory byte {offset:#x}"), &|s| s.memory[offset] ^= 1);
	}
	for (label, other) in differences {
		let error = std::panic::catch_unwind(|| assert_snapshot_eq(&other, &same, "case")).expect_err(&label);
		let message = error.downcast_ref::<String>().unwrap();
		assert!(message.contains(&format!("case: {label}")), "{label}: {message}");
	}
	});
}

/// Every VEX mask instruction iced knows, once per operand form: `k2` and `rdx` are destinations,
/// `k1`, `k3`, `rcx` and `[rax]` sources.
pub(super) fn vex_mask_encodings() -> Vec<Instruction> {
	let mut found = std::collections::BTreeMap::new();
	for prefix in 0..32u8 {
		let [w, l, pp] = [prefix >> 4 & 1, prefix >> 3 & 1, prefix >> 1 & 3];
		let map = [0xe1, 0xe3][usize::from(prefix & 1)]; // 0F, 0F3A
		for vvvv in [0x60, 0x78] {
			for opcode in 0..=u8::MAX {
				for modrm in [0xd1, 0x10] {
					let bytes = [0xc4, map, w << 7 | vvvv | l << 2 | pp, opcode, modrm, 3];
					let i = Decoder::with_ip(64, &bytes, GUEST, DecoderOptions::NONE).decode();
					if !i.is_invalid() && is_vex_mask(i.code()) {
						found.entry(i.code() as usize).or_insert(i);
					}
				}
			}
		}
	}
	let known: Vec<_> = Code::values().filter(|&code| is_vex_mask(code)).map(|code| code as usize).collect();
	assert!(!known.is_empty());
	assert_eq!(found.keys().copied().collect::<Vec<_>>(), known, "VEX mask instructions");
	found.into_values().collect()
}

fn is_vex_mask(code: Code) -> bool {
	use iced_x86::CpuidFeature::{AVX512BW, AVX512DQ, AVX512F};
	code.encoding() == EncodingKind::VEX
		&& code.cpuid_features().iter().any(|f| matches!(f, AVX512F | AVX512BW | AVX512DQ))
}

#[test]
fn every_vex_mask_instruction_matches_native() {
	if !(has_avx512() && std::arch::is_x86_feature_detected!("avx512dq")) {
		eprintln!("swole oracle: skipping mask instructions, host lacks avx512f, avx512bw or avx512dq");
		return;
	}
	let mut rng = Rng(seed().wrapping_add(0x6000));
	let encodings = vex_mask_encodings();
	translated_cases(encodings.len() * 4, |n, worker| {
		let mut instruction = encodings[n / 4];
		if n % 2 == 0 && instruction.op0_register() == Register::K2 {
			instruction.set_op0_register(Register::K0);
		}
		let mut bytes = deterministic_prefix();
		for mask in 0..8 {
			// Sparse, dense, empty and full masks, so kortest and ktest take each flag both ways.
			let value = [rng.next(), rng.next() & rng.next(), 0, u64::MAX][(n + mask) % 4];
			bytes.extend(seed_register(0, value));
			bytes.extend(encode_at(
				Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K0 + mask as u32, Register::RAX).unwrap(),
				0,
			));
		}
		bytes.extend(seed_register(0, rng.next()));
		bytes.extend(store_rip(0, TEST_MEMORY_BASE, GUEST + bytes.len() as u64));
		bytes.extend(seed_register(0, TEST_MEMORY_BASE));
		bytes.extend(encode_at(instruction, GUEST + bytes.len() as u64));
		bytes.push(0xc3);
		let native = native_snapshot(&bytes, 0, 0x202);
		let translated = worker.execution(&bytes, 0, 0x202);
		assert_snapshot_eq(&translated.state, &native, format_args!("{instruction:?} case {n}"));
		assert_eq!(translated.ir, translated.expected_ir, "{instruction:?} Ir");
	});
}

#[test]
fn seeded_native_state_matches_the_independent_model_and_translator_decode() {
	let corpus_seed = seed();
	let mut cache = CodeCache::new();
	translated_cases(iterations(), |n, worker| {
		let mut rng = Rng(corpus_seed.wrapping_add(n as u64));
		let (bytes, initial, initial_flags, model_value, expected_flags, known_flags) = corpus(&mut rng);
		let native = native_snapshot(&bytes, initial, initial_flags);
		assert_eq!(native.gprs[0], model_value, "native RAX seed {corpus_seed} iteration {n}");
		assert_eq!(native.flags & known_flags, expected_flags & known_flags, "RFLAGS seed {corpus_seed} iteration {n}");
		let translated = worker.execution(&bytes, initial, initial_flags);
		assert_snapshot_eq(&translated.state, &native, format_args!("seed {corpus_seed} iteration {n}"));

		let jit = translate_metadata(&mut cache, &bytes, GUEST);
		let info = &jit.infos[0];
		let mut decoder = Decoder::with_ip(64, &bytes, GUEST, DecoderOptions::NONE);
		let mut pcs = Vec::new();
		while decoder.can_decode() {
			let instruction = decoder.decode();
			assert!(!instruction.is_invalid(), "invalid generated instruction seed {n}");
			pcs.push(instruction.ip());
			if instruction.mnemonic() == iced_x86::Mnemonic::Ret {
				break;
			}
		}
		assert_eq!(info.pcs, pcs, "decoded PCs seed {n}");
		assert_eq!(info.instrs as usize, pcs.len(), "decoded instruction count seed {n}");
		assert_eq!(translated.ir, translated.expected_ir, "translated Ir seed {corpus_seed} iteration {n}");
		assert_eq!(info.flow, Flow::Return);
		assert!(info.events >= 1, "return stack event seed {n}");
	});
}

#[test]
fn seeded_full_architectural_state_matches_native_and_translated_execution() {
	isolated(|| {
	if !std::arch::is_x86_feature_detected!("avx2") {
		eprintln!("swole oracle: skipping AVX2 full-state corpus, host lacks avx2");
		return;
	}
	let corpus_seed = seed();
	with_translator(|translator| {
		for n in 0..iterations().min(8) {
			let mut rng = Rng(corpus_seed.wrapping_add(0x1000 + n as u64));
			let bytes = all_gpr_seeded_block(&mut rng);
			let label = format!("full-state corpus seed {corpus_seed} iteration {n}");
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, &label);
			assert_eq!(translated.ir, translated.expected_ir, "{label} simulated Ir");
			assert_hardware_ir(&bytes, 0x202, translated.ir, &label);
		}
	});
	});
}

#[test]
fn rep_string_families_match_native_memory_and_state() {
	isolated(|| {
	let cases = [
		("movs-forward", [0xf3, 0xa4], 1, 8, false),
		("movs-backward", [0xf3, 0xa4], -1, 8, false),
		("stos-zero", [0xf3, 0xaa], 1, 0, false),
		("scas-early-exit", [0xf3, 0xae], 1, 8, true),
		("cmps-forward", [0xf3, 0xa6], 1, 8, false),
	];
	with_translator(|translator| {
		for (name, instruction, direction, count, early_exit) in cases {
			let bytes = rep_block(instruction, direction, count, early_exit);
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, name);
			assert_eq!(translated.ir, expected_rep_ir(&bytes, count, early_exit), "{name} simulated Ir");
			assert_eq!(translated.state.flags & 0x400 != 0, direction < 0, "{name} leaves DF as it set it");
		}
	});
	});
}

#[test]
fn avx2_gather_and_masked_memory_families_match_native() {
	isolated(|| {
	if !std::arch::is_x86_feature_detected!("avx2") {
		eprintln!("swole oracle: skipping AVX2 gather/masked corpus, host lacks avx2");
		return;
	}
	let mut rng = Rng(seed().wrapping_add(0x3000));
	with_translator(|translator| {
		for family in 0..3 {
			let bytes = vector_family_block(family, &mut rng);
			let label = format!("vector family {family}");
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, &label);
			assert_hardware_ir(&bytes, 0x202, translated.ir, &label);
		}
	});
	});
}

#[test]
fn avx512_masked_gather_scatter_family_matches_native() {
	isolated(|| {
	if !has_avx512() {
		eprintln!("swole oracle: skipping AVX-512 family, host lacks avx512f or avx512bw");
		return;
	}
	let corpus_seed = seed().wrapping_add(0x5000);
	let bytes = avx512_vector_family_block(&mut Rng(corpus_seed), 0x1111_2222_3333_4444);
	with_translator(|translator| {
		let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, "AVX-512 vector family");
		assert_eq!(translated.state.masks[0], 0xffff);
		let alternate = avx512_vector_family_block(&mut Rng(corpus_seed), 0xaaaa_bbbb_cccc_dddd);
		let alternate = translated_execution_on(translator, &alternate, 0, 0x202);
		assert_ne!(translated.trace_hash, 0, "AVX-512 oracle must capture a non-empty translated trace");
		assert_eq!(
			translated.trace_hash, alternate.trace_hash,
			"AVX-512 trace addresses must not depend on guest rcx"
		);
		assert_hardware_ir(&bytes, 0x202, translated.ir, "AVX-512 vector family");
	});
	});
}

#[test]
fn avx512_narrow_high_register_and_compact_forms_match_native() {
	isolated(|| {
	if !has_avx512() {
		eprintln!("swole oracle: skipping AVX-512 narrow/compact corpus, host lacks avx512f or avx512bw");
		return;
	}
	with_translator(|translator| {
		let translated = assert_matches_native_on(translator, &avx512_layout_family_block(), 0, 0x202, "AVX-512 narrow/compact");
		assert_eq!(translated.ir, translated.expected_ir, "AVX-512 narrow/compact simulated Ir");
	});
	});
}

#[test]
fn flag_readers_writers_and_high8_rip_accesses_match_native() {
	isolated(|| {
	let bytes = flag_and_high8_block();
	with_translator(|translator| {
		for initial_flags in [0x202, 0x203] {
			let label = format!("flag/high8 flags {initial_flags:#x}");
			let translated = assert_matches_native_on(translator, &bytes, 0, initial_flags, &label);
			let skipped = u64::from(initial_flags == 0x202);
			assert_eq!(translated.ir + skipped, translated.expected_ir, "{label} executed Ir");
			assert_hardware_ir(&bytes, initial_flags, translated.ir, &label);
		}
	});
	});
}

#[test]
fn indirect_control_flow_and_ret_imm_match_native() {
	isolated(|| {
	with_translator(|translator| {
		for kind in 0..4 {
			let bytes = control_flow_block(kind);
			let label = format!("control flow {kind}");
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, &label);
			assert_eq!(translated.ir, control_flow_expected_ir(kind), "{label} executed Ir");
			assert_hardware_ir(&bytes, 0x202, translated.ir, &label);
		}
	});
	});
}

#[test]
fn prefixed_counter_branches_match_native_and_translated_state() {
	isolated(|| {
	with_translator(|translator| {
		for kind in 0..6 {
			let (bytes, expected) = prefixed_counter_branch_block(kind);
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, &format!("counter branch {kind}"));
			assert_eq!(translated.state.gprs[state::reg::RAX], u64::from(expected), "counter branch {kind} fixture");
		}
	});
	});
}

#[test]
fn address_size_and_fs_relative_memory_match_native_and_translated() {
	isolated(|| {
	with_translator(|translator| {
		for (name, bytes) in [("address-size-32", address_size_32_block()), ("fs-relative", fs_relative_block())] {
			let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, name);
			assert_eq!(translated.ir, translated.expected_ir, "{name} simulated Ir");
			if name == "address-size-32" {
				assert_hardware_ir(&bytes, 0x202, translated.ir, name);
			} else {
				assert_eq!(translated.state.gprs[state::reg::RBX], FAR_VALUE, "{name} loaded value");
				assert_eq!(word(&translated.state.memory, 0x18), FAR_VALUE, "{name} stored value");
			}
		}
	});
	});
}

#[test]
fn translated_counts_check_data_and_branch_dimensions_independently() {
	isolated(|| {
	with_translator(|translator| {
		let counts = translated_execution_on(translator, &independent_count_block(), 0, 0x202).counts;
		assert_eq!(counts, [3, 2, 1, 1], "read/write/conditional/indirect counts");
		let control_counts = translated_execution_on(translator, &control_flow_block(0), 0, 0x202).counts;
		assert_eq!(control_counts[0..3], [2, 1, 0], "indirect call stack read/write counts");
		assert_eq!(control_counts[3], 1, "indirect call count");
	});
	});
}

#[test]
fn translator_resets_guest_state_between_cases() {
	isolated(|| {
		with_translator(|translator| {
			let baseline = translator.execution(&[0xc3], 0, 0x202).state;
			let mut dirty = seed_register(3, 0xfeed);
			dirty.extend(store_rip(3, TEST_MEMORY_BASE, GUEST + dirty.len() as u64));
				dirty.extend([0xc5, 0xfc, 0xc2, 0xc0, 0x00, 0xc3]); // vcmpps ymm0,ymm0,ymm0,eq; ret
			let changed = translator.execution(&dirty, 0, 0x202).state;
			assert_eq!(changed.gprs[state::reg::RBX], 0xfeed);
			assert_ne!(changed.ymms[0], baseline.ymms[0]);
			assert_ne!(changed.memory, baseline.memory);
			assert_snapshot_eq(&translator.execution(&[0xc3], 0, 0x202).state, &baseline, "after dirty vector, register and memory");

			if has_avx512() {
				let mut dirty_mask = seed_register(0, u64::MAX);
				dirty_mask.extend(encode_at(
					Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K0, Register::RAX).unwrap(),
					0,
				));
				dirty_mask.push(0xc3);
				let changed = translator.execution(&dirty_mask, 0, 0x202).state;
				assert_ne!(changed.masks[0], baseline.masks[0]);
				assert_snapshot_eq(&translator.execution(&[0xc3], 0, 0x202).state, &baseline, "after dirty mask");
			}

			let (guest, rip, handler) = fault_block(libc::SIGSEGV);
			assert_eq!(translated_fault_execution_on(translator, libc::SIGSEGV, (guest, rip, handler))[0], rip);
				assert_snapshot_eq(
					&translator.execution(&[0xc3], 0, 0x202).state,
					&baseline,
					"after fault",
				);
		});
	});
}

#[test]
fn relocated_rip_access_executes_and_restores_borrowed_register() {
	isolated(|| {
	with_translator(|translator| {
		let bytes = far_rip_block();
		let translated = assert_matches_native_on(translator, &bytes, 0, 0x202, "far RIP");
		assert_eq!(translated.ir, translated.expected_ir, "far RIP simulated Ir");
		assert_hardware_ir(&bytes, 0x202, translated.ir, "far RIP");
		assert_eq!(translated.state.gprs[state::reg::RBX], FAR_VALUE, "far RIP loaded value");
	});
	});
}

#[test]
fn self_modifying_code_crosses_the_wx_transition() {
	isolated(|| {
	const RWX: i32 = RW | libc::PROT_EXEC;
	with_translator(|translator| {
		let bytes = smc_block();
		let translated = assert_matches_native_on_with_protection(translator, &bytes, 0, 0x202, RWX, "SMC");
		let expected = deterministic_prefix_ir() + 10;
		assert_eq!(translated.expected_ir + 2, expected, "SMC static body plus second target execution");
		assert_eq!(translated.ir, expected, "SMC executed Ir");
		assert_hardware_ir_with_protection(&bytes, 0x202, translated.ir, "SMC", RWX);
		assert_eq!(translated.state.gprs[state::reg::RAX], 2, "SMC retranslated result");
	});
	});
}

#[test]
fn relocated_rip_high8_and_control_flow_families_are_translated() {
	let mut cache = CodeCache::new();
	let rip = state::ANON + 0x100_000;
	let target = rip + 0x200_000;
	let mut relocated = Vec::from(rip_byte(0x8a, target, rip)); // mov ah,[rip+target]
	relocated.push(0xc3);
	let jit = translate_metadata(&mut cache, &relocated, rip);
	assert!(
		jit.test_points()
			.any(|(_, point)| point.undo.regs.iter().flatten().any(|&(_, slot)| slot == state::slot::S0 + 4))
	);
	assert_eq!(jit.infos[0].flow, Flow::Return);

	for (bytes, flow) in [
		(vec![0xc2, 8, 0], Flow::Return), // ret imm16
		(vec![0xff, 0xd0], Flow::Call),
		(vec![0xff, 0xe0], Flow::IndirectJump),
	] {
		let jit = translate_metadata(&mut cache, &bytes, GUEST);
		assert_eq!(jit.infos[0].flow, flow, "control flow bytes {bytes:02x?}");
	}
}

#[test]
fn native_fault_reports_child_failure_before_missing_frame() {
	isolated(|| {
		// SIGKILL cannot have a handler, so sigaction must fail before guest entry.
		let err = std::panic::catch_unwind(|| native_fault_child(&[0xcc], libc::SIGKILL)).unwrap_err();
		let message = err.downcast_ref::<String>().unwrap();
		assert!(message.contains("native fault child: exit status: 125"), "{message}");
	});
}

#[test]
fn translated_real_guest_faults_recover_architectural_state() {
	isolated(|| {
	let cases: Vec<_> = [libc::SIGSEGV, libc::SIGFPE, libc::SIGILL]
		.into_iter()
		.map(|signal| {
			let block = fault_block(signal);
			let native = native_fault_execution_with_block(signal, block.clone());
			(signal, block, native)
		})
		.collect();
	with_translator(|translator| {
		for (signal, block, native) in cases {
			let recovered = translated_fault_execution_on(translator, signal, block.clone());
			assert_eq!(&recovered[..17], &native[..17], "recovered guest GPRs for signal {signal}");
			assert_eq!(recovered[17] & ARCH_FLAGS, native[17] & ARCH_FLAGS, "recovered RFLAGS for signal {signal}");
			assert_eq!(recovered[0], block.1, "recovered guest RIP for signal {signal}");
			assert_eq!(recovered[1 + state::reg::RAX], 0x1122_3344_5566_7788, "recovered RAX for signal {signal}");
			assert_eq!(recovered[1 + state::reg::RBX], 0x8877_6655_4433_2211, "recovered RBX for signal {signal}");
		}
	});
	});
}

#[test]
fn translated_faults_recover_call_return_jump_and_rep_points() {
	isolated(|| {
	let cases: Vec<_> = [FaultPath::Call, FaultPath::IndirectCall, FaultPath::Return, FaultPath::IndirectJump, FaultPath::Rep]
		.into_iter()
		.map(|path| {
			let block = control_flow_fault_block(path);
			let native = native_fault_execution_with_block(libc::SIGSEGV, block.clone());
			(path, block, native)
		})
		.collect();
	with_translator(|translator| {
		for (path, block, native) in cases {
			let recovered = translated_fault_execution_on(translator, libc::SIGSEGV, block.clone());
			assert_eq!(&recovered[..17], &native[..17], "recovered GPRs for {path:?}");
			assert_eq!(recovered[17] & ARCH_FLAGS, native[17] & ARCH_FLAGS, "recovered RFLAGS for {path:?}");
			assert_eq!(recovered[0], block.1, "recovered RIP for {path:?}");
		}
	});
	});
}

fn assert_exact_ir(sample: &pmu::Measurement, expected_ir: u64, label: &str) {
	assert_eq!(
		sample.instructions(),
		expected_ir,
		"{label}: hardware instructions:u versus simulated Ir: {sample}"
	);
}

fn assert_hardware_ir(bytes: &[u8], flags: u64, expected_ir: u64, label: &str) {
	assert_hardware_ir_with_protection(bytes, flags, expected_ir, label, RX);
}

fn assert_hardware_ir_with_protection(bytes: &[u8], flags: u64, expected_ir: u64, label: &str, protection: i32) {
	match pmu::perf_instruction_delta_with_protection(bytes, flags, protection).expect("instructions:u measurement failed") {
		Some(sample) => assert_exact_ir(&sample, expected_ir, label),
		None => eprintln!("swole oracle: skipping instructions:u parity for {label}, perf_event_open unavailable"),
	}
}

#[test]
fn hardware_instructions_user_counter_matches_simulated_ir_when_available() {
	isolated(|| {
		let mut rng = Rng(seed());
		let (bytes, ..) = corpus(&mut rng);
		assert_hardware_ir(&bytes, 0x202, translated_execution(&bytes, 0, 0x202).ir, "arithmetic corpus");
	});
}

#[test]
fn translated_flag_readers_cover_equal_and_unequal_comparisons() {
	isolated(|| {
	let cases: [(&[u8], u64); 4] = [
		(&[0xb8, 42, 0, 0, 0, 0x3d, 42, 0, 0, 0, 0x0f, 0x94, 0xc0, 0xc3], 1),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 41, 0, 0, 0, 0x0f, 0x94, 0xc0, 0xc3], 0),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 41, 0, 0, 0, 0x0f, 0x95, 0xc0, 0xc3], 1),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 42, 0, 0, 0, 0x0f, 0x95, 0xc0, 0xc3], 0),
	];
	with_translator(|translator| {
		for (bytes, expected) in cases {
			let translated = assert_matches_native_on(translator, bytes, 0, 0x202, "flag reader");
			assert_eq!(translated.state.gprs[state::reg::RAX] & 0xff, expected);
		}
	});
	});
}

#[test]
fn translated_register_snapshot_covers_every_general_register() {
	isolated(|| {
	let mut bytes = Vec::new();
	let mut expected = [0; 16];
	for register in 0..16u8 {
		if register == 4 {
			continue;
		}
		let value = 0x1000_0000u32.wrapping_add(u32::from(register) * 0x0101_0101);
		let low = register & 7;
		if register >= 8 {
			bytes.push(0x41);
		}
		bytes.push(0xb8 + low);
		bytes.extend(value.to_le_bytes());
		expected[usize::from(register)] = u64::from(value);
	}
	bytes.push(0xc3);
	with_translator(|translator| {
		assert_eq!(assert_matches_native_on(translator, &bytes, 0, 0x202, "register snapshot").state.gprs, expected);
	});
	});
}

#[test]
fn translated_undo_points_are_bounded_for_faultable_corpus() {
	let corpus: [(&[u8], UndoExpectation); 5] = [
		(&[0x48, 0x8b, 0x00, 0xc3], UndoExpectation::Return), // mov rax,[rax]; ret
		(&[0x48, 0x89, 0x08, 0xc3], UndoExpectation::Return), // mov [rax],rcx; ret
		(&[0x50, 0x58, 0xc3], UndoExpectation::Return),       // push/pop; ret
		(&[0xff, 0xd0], UndoExpectation::Call),               // call rax
		(&[0xff, 0xe0], UndoExpectation::Jump),               // jmp rax
	];
	let mut cache = CodeCache::new();
	for (bytes, expectation) in corpus {
		let rip = GUEST;
		let jit = translate_metadata(&mut cache, bytes, rip);
		let points: Vec<_> = jit.test_points().map(|(_, &point)| point).collect();
		assert!(!points.is_empty());
		assert!(points.iter().all(|point| point.rip >= rip && point.rip < rip + bytes.len() as u64));
		assert!(points.iter().all(|point| point.undo.rsp <= 8));
		match expectation {
			UndoExpectation::Return => assert!(points.iter().any(|point| {
				point.undo.regs[0] == Some((state::reg::RAX, state::slot::S0))
			})),
			UndoExpectation::Call => assert!(points.iter().any(|point| {
				point.undo.rsp == 8
					&& point.undo.regs == [
						Some((state::reg::RAX, state::slot::S0)),
						Some((state::reg::RCX, state::slot::S0 + 1)),
					]
			})),
			UndoExpectation::Jump => assert!(points.iter().any(|point| {
				point.undo.regs[0] == Some((state::reg::RAX, state::slot::S0))
					&& point.undo.rsp == 0
			})),
		}
	}
}

#[derive(Clone, Copy)]
enum UndoExpectation {
	Return,
	Call,
	Jump,
}
