//! Fixed guest address layout and architecture-specific thread context.
pub const MAP32: u64 = 0x1_0000;
pub const MAP32_END: u64 = 0x8000_0000;
/// Entries of 8 bytes, see [`super::trace::Event`].
pub const TRACE_ENTRIES: u64 = 0x10_0000 / 8;

pub const CODE_SIZE: u64 = 0x1000_0000;
/// Executable, interpreter and every file-backed guest mmap.
pub const FILES: u64 = 0x1000_2000_0000;
pub const FILES_END: u64 = 0x1000_6000_0000;
/// Anonymous guest mmaps.
pub const ANON: u64 = 0x2000_0000_0000;
pub const ANON_END: u64 = 0x2800_0000_0000;
pub const BRK: u64 = 0x3000_0000_0000;
pub const ENV: u64 = 0x3800_0000_0000;
#[cfg(target_arch = "x86_64")]
/// The canonical lower half accepted for user TLS and guest pointers on x86-64.
pub const TASK_SIZE_MAX: u64 = 0x0000_7fff_ffff_f000;
pub const ENV_STRIDE: u64 = 32 * 4096; // Linux's per-string exec argument limit.
pub const STACK_TOP: u64 = 0x4000_0000_0000;
pub const STACK_SIZE: u64 = 0x0400_0000;

/// A hardware fault in translated code, with the guest's registers already in [`State`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Fault {
	pub signal: u64,
	pub code: u64,
	pub addr: u64,
	/// The guest instruction that faulted, which the signal frame resumes at.
	pub rip: u64,
	pub trapno: u64,
	pub err: u64,
}

pub struct Call {
	pub args: [u64; 3],
	pub ret: u64,
	/// Stack pointer after the matching return.
	pub sp: u64,
}

#[cfg(target_arch = "x86_64")]
include!("x86_state.rs");

#[cfg(target_arch = "aarch64")]
include!("aarch64/linux/state.rs");
