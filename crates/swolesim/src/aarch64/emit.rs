//! AArch64 encoders and the x28 state-register emitter.

use super::{DecodedInstruction, GuestState, RegisterClass};

/// State shared by translated code and its dispatcher. x28 points at this value while guest code runs.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct ThreadState {
	pub guest: GuestState,
	pub host_sp: *mut u8,
	pub exit_trampoline: *const u8,
	pub next_code: *const u8,
	pub exit_id: u32,
	pub _padding: u32,
	pub trace_ptr: *mut u64,
	pub trace_end: *mut u64,
	pub indirect_target: u64,
	pub scratch: [u64; 4],
	pub deferred: [u64; 2],
}

impl Default for ThreadState {
	fn default() -> Self {
		Self {
			guest: GuestState::default(),
			host_sp: std::ptr::null_mut(),
			exit_trampoline: std::ptr::null(),
			next_code: std::ptr::null(),
			exit_id: 0,
			_padding: 0,
			trace_ptr: std::ptr::null_mut(),
			trace_end: std::ptr::null_mut(),
			indirect_target: 0,
			scratch: [0; 4],
			deferred: [0; 2],
		}
	}
}

pub const GUEST_X28: u16 = 28 * 8;
pub const GUEST_X30: u16 = 30 * 8;
pub const EXIT_TRAMPOLINE: u16 = 808;
pub const EXIT_ID: u16 = 824;
pub const TRACE_PTR: u16 = 832;
pub const TRACE_END: u16 = 840;
pub const SCRATCH0: u16 = 856;
pub const SCRATCH1: u16 = 864;
pub const SCRATCH2: u16 = 872;
pub const SCRATCH3: u16 = 880;
pub const DEFERRED0: u16 = 888;
pub const DEFERRED1: u16 = 896;

const _: () = {
	assert!(std::mem::offset_of!(ThreadState, scratch) == SCRATCH0 as usize);
	assert!(std::mem::offset_of!(ThreadState, deferred) == DEFERRED0 as usize);
	assert!(std::mem::offset_of!(ThreadState, deferred) + std::mem::size_of::<u64>() == DEFERRED1 as usize);
	assert!(std::mem::size_of::<ThreadState>() >= DEFERRED1 as usize + std::mem::size_of::<u64>());
};

#[allow(dead_code, reason = "encoder helpers are exercised by architecture-specific tests")]
pub fn stp_gpr(rt: u8, rt2: u8, offset: impl Into<i32>) -> u32 {
	encode_pair(0xa900_0000, rt, rt2, offset.into(), 8)
}
#[allow(dead_code, reason = "encoder helpers are exercised by architecture-specific tests")]
pub fn ldp_gpr(rt: u8, rt2: u8, offset: impl Into<i32>) -> u32 {
	encode_pair(0xa940_0000, rt, rt2, offset.into(), 8)
}
#[allow(dead_code, reason = "encoder helpers are exercised by architecture-specific tests")]
pub fn stp_q(rt: u8, rt2: u8, offset: impl Into<i32>) -> u32 {
	encode_pair(0xad00_0000, rt, rt2, offset.into(), 16)
}
#[allow(dead_code, reason = "encoder helpers are exercised by architecture-specific tests")]
pub fn ldp_q(rt: u8, rt2: u8, offset: impl Into<i32>) -> u32 {
	encode_pair(0xad40_0000, rt, rt2, offset.into(), 16)
}
fn encode_pair(base: u32, rt: u8, rt2: u8, offset: i32, scale: i32) -> u32 {
	assert!(offset % scale == 0, "pair offset must be aligned");
	let imm = offset / scale;
	assert!((-64..=63).contains(&imm), "pair offset is outside signed imm7");
	base | (31 << 5) | (((imm as u32) & 0x7f) << 15) | (u32::from(rt2) << 10) | u32::from(rt)
}
pub fn str_x(rt: u8, rn: u8, offset: u16) -> u32 {
	assert!(offset.is_multiple_of(8) && offset / 8 < 4096);
	0xf900_0000 | (u32::from(offset / 8) << 10) | (u32::from(rn) << 5) | u32::from(rt)
}
pub fn ldr_x(rt: u8, rn: u8, offset: u16) -> u32 {
	assert!(offset.is_multiple_of(8) && offset / 8 < 4096);
	0xf940_0000 | (u32::from(offset / 8) << 10) | (u32::from(rn) << 5) | u32::from(rt)
}
pub fn str_w(rt: u8, rn: u8, offset: u16) -> u32 {
	assert!(offset.is_multiple_of(4) && offset / 4 < 4096);
	0xb900_0000 | (u32::from(offset / 4) << 10) | (u32::from(rn) << 5) | u32::from(rt)
}
#[allow(dead_code, reason = "encoder helpers are exercised by architecture-specific tests")]
pub fn ldr_w(rt: u8, rn: u8, offset: u16) -> u32 {
	assert!(offset.is_multiple_of(4) && offset / 4 < 4096);
	0xb940_0000 | (u32::from(offset / 4) << 10) | (u32::from(rn) << 5) | u32::from(rt)
}
pub fn add_imm(rd: u8, rn: u8, immediate: u16) -> u32 {
	assert!(immediate < 4096);
	0x9100_0000 | (u32::from(immediate) << 10) | (u32::from(rn) << 5) | u32::from(rd)
}
pub fn sub_imm(rd: u8, rn: u8, immediate: u16) -> u32 {
	assert!(immediate < 4096);
	0xd100_0000 | (u32::from(immediate) << 10) | (u32::from(rn) << 5) | u32::from(rd)
}
pub fn add_reg(rd: u8, rn: u8, rm: u8) -> u32 {
	0x8b00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
}
pub fn add_reg_extended(rd: u8, rn: u8, rm: u8, option: u8, shift: u8) -> u32 {
	// A scaled register offset may use the log2 of a Q register's sixteen-byte
	// width.  The architectural shift field is five bits wide.
	assert!(option < 8 && shift < 5);
	0x8b20_0000
		| (u32::from(rm) << 16)
		| (u32::from(option) << 13)
		| (u32::from(shift) << 10)
		| (u32::from(rn) << 5)
		| u32::from(rd)
}
pub fn cmp_reg(rn: u8, rm: u8) -> u32 {
	0xeb00_001f | (u32::from(rm) << 16) | (u32::from(rn) << 5)
}
pub fn mov_reg(rd: u8, rn: u8) -> u32 {
	0xaa00_03e0 | (u32::from(rn) << 16) | u32::from(rd)
}
pub fn branch_reg(rn: u8) -> u32 {
	0xd61f_0000 | (u32::from(rn) << 5)
}
pub fn mov_imm(rd: u8, value: u64) -> Vec<u32> {
	(0..64)
		.step_by(16)
		.map(|shift| {
			let op = if shift == 0 { 0xd280_0000 } else { 0xf280_0000 };
			op | (u32::from((shift / 16) as u8) << 21) | ((((value >> shift) & 0xffff) as u32) << 5) | u32::from(rd)
		})
		.collect()
}
pub fn mrs(rt: u8, base: u32) -> u32 {
	base | u32::from(rt)
}
pub fn msr(rt: u8, base: u32) -> u32 {
	base | u32::from(rt)
}

/// Pick a GPR that is not touched by the guest instruction and never aliases x18, x28 or SP.
pub fn free_gpr(instruction: &DecodedInstruction, extra: &[u8]) -> Option<u8> {
	(0..31).map(|r| r as u8).find(|r| {
		*r != 18
			&& *r != 28
			&& *r != 30
			&& *r != 31
			&& !extra.contains(r)
			&& !instruction
				.uses
				.iter()
				.any(|u| u.class == RegisterClass::General && u.number == *r)
	})
}

/// Rewrite every general-register field naming x28 to `temp`.
#[allow(dead_code, reason = "legacy field-rewrite helper is retained for encoder tests")]
pub fn remap_x28(word: u32, instruction: &DecodedInstruction, temp: u8) -> (u32, bool) {
	let mut mapped = word;
	let mut written = false;
	for usage in &instruction.uses {
		if usage.class == RegisterClass::General && usage.number == 28 {
			mapped = (mapped & !(31 << usage.shift)) | (u32::from(temp) << usage.shift);
			written |= usage.write;
		}
	}
	(mapped, written)
}
/// A placeholder exit sequence used only while a dispatcher assigns the final exit id.
/// It writes no guest stack and branches through the state-owned trampoline.
pub fn exit_stub(id: u32) -> Vec<u32> {
	let mut out = vec![str_x(16, 28, SCRATCH0), str_x(17, 28, SCRATCH1)];
	out.extend(mov_imm(16, u64::from(id)));
	out.push(str_w(16, 28, EXIT_ID));
	out.push(ldr_x(16, 28, EXIT_TRAMPOLINE));
	out.push(branch_reg(16));
	out
}

/// Emit a block-entry marker and a fail-closed MAX_ENTRIES capacity gate. The
/// returned offsets name the typed Flush stub and the marker immediate inside
/// the sequence. Keeping the marker offset with the emitter makes every
/// out-of-line block entry rebasing-safe.
pub fn trace_prefix(event: u32, entries: usize, flush_id: u32) -> (Vec<u32>, usize, usize) {
	assert!(entries <= 64);
	let mut out = vec![
		str_x(16, 28, SCRATCH0),
		str_x(17, 28, SCRATCH1),
		mrs(16, 0xd53b_4200), // NZCV
		str_x(16, 28, SCRATCH2),
		ldr_x(16, 28, TRACE_PTR),
		ldr_x(17, 28, TRACE_END),
		add_imm(16, 16, ((entries + 1) * 8) as u16),
		cmp_reg(16, 17),
	];
	// B.LS skips the flush path when the complete block fits.  Compute the target from
	// the emitted instruction count so this remains correct if the typed stub grows.
	let branch_index = out.len();
	out.push(0);
	out.push(ldr_x(17, 28, SCRATCH1));
	out.push(ldr_x(16, 28, SCRATCH0));
	out.push(ldr_x(17, 28, SCRATCH2));
	out.push(msr(17, 0xd51b_4200)); // NZCV
	out.push(ldr_x(17, 28, SCRATCH1));
	let flush_offset = out.len();
	out.extend(exit_stub(flush_id));
	let normal_index = out.len();
	out.push(ldr_x(17, 28, TRACE_PTR));
	let marker_offset = out.len();
	out.extend(mov_imm(16, u64::from(event)));
	out.push(str_x(16, 17, 0));
	out.push(add_imm(17, 17, 8));
	out.push(str_x(17, 28, TRACE_PTR));
	out.push(ldr_x(17, 28, SCRATCH2));
	out.push(msr(17, 0xd51b_4200)); // NZCV
	out.push(ldr_x(17, 28, SCRATCH1));
	out.push(ldr_x(16, 28, SCRATCH0));
	let delta = (normal_index as i64 - branch_index as i64) * 4;
	out[branch_index] = 0x5400_0000 | ((((delta / 4) as u32) & 0x7ffff) << 5) | 9; // B.LS
	(out, flush_offset, marker_offset)
}

/// Emit a block marker after a monitor window has already reserved trace
/// capacity.  This preserves NZCV and guest temporaries without creating a
/// second flush point after the store-exclusive instruction.
pub fn trace_marker(event: u32) -> (Vec<u32>, usize) {
	let mut out = vec![
		str_x(16, 28, SCRATCH0),
		str_x(17, 28, SCRATCH1),
		mrs(16, 0xd53b_4200),
		str_x(16, 28, SCRATCH2),
		ldr_x(17, 28, TRACE_PTR),
	];
	let marker_offset = out.len();
	out.extend(mov_imm(16, u64::from(event)));
	out.push(str_x(16, 17, 0));
	out.push(add_imm(17, 17, 8));
	out.push(str_x(17, 28, TRACE_PTR));
	out.push(ldr_x(17, 28, SCRATCH2));
	out.push(msr(17, 0xd51b_4200));
	out.push(ldr_x(17, 28, SCRATCH1));
	out.push(ldr_x(16, 28, SCRATCH0));
	(out, marker_offset)
}
/// Rewrite x28 and x30 operands to state-backed temporaries. x30 remains the trampoline link.
pub fn remap_state_regs(word: u32, instruction: &DecodedInstruction, temps: [u8; 2]) -> (u32, [bool; 2]) {
	let mut mapped = word;
	let mut written = [false; 2];
	for usage in &instruction.uses {
		if usage.class != RegisterClass::General {
			continue;
		}
		let slot = match usage.number {
			28 => Some(0),
			30 => Some(1),
			_ => None,
		};
		if let Some(slot) = slot {
			mapped = (mapped & !(31 << usage.shift)) | (u32::from(temps[slot]) << usage.shift);
			written[slot] |= usage.write;
		}
	}
	(mapped, written)
}
