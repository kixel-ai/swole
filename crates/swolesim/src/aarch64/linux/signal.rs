use super::super::GuestState;
use super::GuestMemory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aarch64SigContext {
	pub fault_address: u64,
	pub regs: [u64; 31],
	pub sp: u64,
	pub pc: u64,
	pub pstate: u64,
}
impl Aarch64SigContext {
	pub fn from_guest(guest: &GuestState, fault_address: u64) -> Self {
		Self {
			fault_address,
			regs: guest.x,
			sp: guest.sp,
			pc: 0,
			pstate: (guest.pstate & !0xf000_0000) | u64::from(guest.nzcv),
		}
	}
	pub fn restore(self, guest: &mut GuestState, pc: &mut u64) -> Result<(), String> {
		if self.sp & 15 != 0 || self.pc & 3 != 0 || self.pstate & !0xf000_03ff != 0 || self.pstate & 0x1f != 0 {
			return Err("invalid AArch64 signal context".into());
		}
		guest.x = self.regs;
		guest.sp = self.sp;
		guest.pstate = self.pstate;
		guest.nzcv = self.pstate as u32 & 0xf000_0000;
		*pc = self.pc;
		Ok(())
	}
}

// Linux arm64 UAPI: siginfo, then ucontext with 16-byte-aligned
// uc_mcontext. The 4096-byte __reserved area *follows* the scalar fields
// of struct sigcontext. Its first record is struct fpsimd_context.
const MCONTEXT: usize = 128 + (8 + 8 + 24 + 128 + 8);
const RESERVED: usize = MCONTEXT + 288;
const FPSIMD_MAGIC: u32 = 0x4650_8001;
const FPSIMD_SIZE: usize = 16 + 32 * 16;
pub const SIGFRAME_SIZE: usize = RESERVED + 4096;

/// Build a baseline AArch64 synchronous SIGSEGV frame. The zeroed record
/// after FPSIMD terminates the context list.
pub fn write_signal_frame(
	memory: &mut GuestMemory,
	address: u64,
	guest: &GuestState,
	pc: u64,
	fault_address: u64,
) -> Result<(), i64> {
	if !address.is_multiple_of(16) {
		return Err(-(libc::EFAULT as i64));
	}
	let context = Aarch64SigContext {
		pc,
		..Aarch64SigContext::from_guest(guest, fault_address)
	};
	let mut frame = [0u8; SIGFRAME_SIZE];
	frame[..4].copy_from_slice(&libc::SIGSEGV.to_le_bytes());
	frame[16..24].copy_from_slice(&fault_address.to_le_bytes());
	let words =
		std::iter::once(context.fault_address)
			.chain(context.regs)
			.chain([context.sp, context.pc, context.pstate]);
	for (dst, word) in frame[MCONTEXT..RESERVED].as_chunks_mut::<8>().0.iter_mut().zip(words) {
		dst.copy_from_slice(&word.to_le_bytes());
	}
	let fpsimd = &mut frame[RESERVED..RESERVED + FPSIMD_SIZE];
	fpsimd[..4].copy_from_slice(&FPSIMD_MAGIC.to_le_bytes());
	fpsimd[4..8].copy_from_slice(&(FPSIMD_SIZE as u32).to_le_bytes());
	fpsimd[8..12].copy_from_slice(&guest.fpsr.to_le_bytes());
	fpsimd[12..16].copy_from_slice(&guest.fpcr.to_le_bytes());
	for (dst, v) in fpsimd[16..].as_chunks_mut::<16>().0.iter_mut().zip(guest.v) {
		dst.copy_from_slice(&v.to_le_bytes());
	}
	memory.write(address, &frame)
}

pub fn recover_signal_frame(bytes: &[u8], guest: &mut GuestState, pc: &mut u64) -> Result<(), String> {
	let frame = bytes.get(..SIGFRAME_SIZE).ok_or("truncated AArch64 signal frame")?;
	let fpsimd = &frame[RESERVED..RESERVED + FPSIMD_SIZE];
	if fpsimd[..4] != FPSIMD_MAGIC.to_le_bytes() || fpsimd[4..8] != (FPSIMD_SIZE as u32).to_le_bytes() {
		return Err("AArch64 signal frame has no valid FPSIMD context".into());
	}
	if frame[RESERVED + FPSIMD_SIZE..RESERVED + FPSIMD_SIZE + 8] != [0; 8] {
		return Err("unsupported additional AArch64 signal context".into());
	}
	let word = |i: usize| {
		let at = MCONTEXT + i * 8;
		u64::from_le_bytes(frame[at..at + 8].try_into().unwrap())
	};
	// Validate all fallible fields before changing any part of the guest.
	Aarch64SigContext {
		fault_address: word(0),
		regs: std::array::from_fn(|i| word(i + 1)),
		sp: word(32),
		pc: word(33),
		pstate: word(34),
	}
	.restore(guest, pc)?;
	guest.fpsr = u32::from_le_bytes(fpsimd[8..12].try_into().unwrap());
	guest.fpcr = u32::from_le_bytes(fpsimd[12..16].try_into().unwrap());
	for (v, src) in guest.v.iter_mut().zip(fpsimd[16..].as_chunks::<16>().0) {
		*v = u128::from_le_bytes(*src);
	}
	Ok(())
}
