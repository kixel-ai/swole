//! The fixed address map and the guest/DBT context switch.
//!
//! Everything the translated code touches lives below 2 GiB so it is addressed with an
//! absolute disp32 (`[abs]`), never through a register or a segment, and no translated
//! sequence ever pushes onto the guest stack (the red zone stays the guest's).

/// The DBT's own state, IBL tables and trace buffer.
pub const REGION: u64 = 0x6000_0000;
pub const REGION_SIZE: u64 = 0x0100_0000;
pub const XSAVE: u64 = REGION + 0x1000;
/// The guest's next rdtsc values, which translated code reads without leaving the cache.
pub const TSC: u64 = REGION + 0x2_0000;
pub const TSC_ENTRIES: u64 = 0x4000;
/// Per mode: negated guest targets, then translated code addresses, 2^16 entries each.
pub const IBL_BITS: u32 = 16;
pub const fn ibl_tags(mode: usize) -> u64 {
	REGION + 0x10_0000 + mode as u64 * 0x20_0000
}
pub const fn ibl_codes(mode: usize) -> u64 {
	ibl_tags(mode) + 0x10_0000
}
pub const TRACE: u64 = REGION + 0x80_0000;
/// Entries of 8 bytes, see [`crate::jit::Event`].
pub const TRACE_ENTRIES: u64 = 0x10_0000 / 8;

/// Code caches, one per mode, both within rel32 reach of every guest file mapping.
pub const CODE: u64 = 0x1000_0000_0000;
pub const CODE_SIZE: u64 = 0x1000_0000;
/// Executable, interpreter and every file-backed guest mmap.
pub const FILES: u64 = 0x1000_2000_0000;
pub const FILES_END: u64 = 0x1000_6000_0000;
/// Anonymous guest mmaps.
pub const ANON: u64 = 0x2000_0000_0000;
pub const ANON_END: u64 = 0x2800_0000_0000;
pub const BRK: u64 = 0x3000_0000_0000;
pub const STACK_TOP: u64 = 0x4000_0000_0000;
pub const STACK_SIZE: u64 = 0x0400_0000;

/// Slots of [`State`], in u64s, which the asm and the translator address by offset.
pub mod slot {
	pub const RFLAGS: u64 = 16;
	pub const FS: u64 = 17;
	pub const DBT_RSP: u64 = 18;
	pub const DBT_FS: u64 = 19;
	pub const EXIT: u64 = 20;
	pub const ENTER: u64 = 21;
	pub const NEXT: u64 = 22;
	pub const BLOCKS_LEFT: u64 = 23;
	pub const TRACE_PTR: u64 = 24;
	pub const IBL_TARGET: u64 = 25;
	pub const S0: u64 = 27;
	/// rdtsc values left in [`super::TSC`], and the next one.
	pub const TSC_LEFT: u64 = 35;
	pub const TSC_PTR: u64 = 36;
}

pub const fn at(slot: u64) -> u64 {
	REGION + slot * 8
}

#[repr(C)]
pub struct State {
	pub gpr: [u64; 16],
	pub rflags: u64,
	pub fs: u64,
	pub dbt_rsp: u64,
	pub dbt_fs: u64,
	pub exit: u64,
	pub enter: u64,
	pub next: u64,
	pub blocks_left: u64,
	pub trace_ptr: u64,
	pub ibl_target: u64,
	pub ibl_src: u64,
	pub scratch: [u64; 8],
	pub tsc_left: u64,
	pub tsc_ptr: u64,
}

pub fn state() -> &'static mut State {
	// SAFETY: mapped once at startup and only touched from the single DBT thread.
	unsafe { &mut *(REGION as *mut State) }
}

/// Register numbers in iced's order, which is also the hardware encoding.
pub mod reg {
	pub const RAX: usize = 0;
	pub const RCX: usize = 1;
	pub const RDX: usize = 2;
	pub const RBX: usize = 3;
	pub const RSP: usize = 4;
	pub const RSI: usize = 6;
	pub const RDI: usize = 7;
	pub const R11: usize = 11;
}

unsafe extern "C" {
	pub fn swolesim_enter();
	pub fn swolesim_start() -> !;
}

macro_rules! gprs {
	($op:literal) => {
		concat!(
			$op, " rax, 0\n", $op, " rcx, 8\n", $op, " rdx, 16\n", $op, " rbx, 24\n", $op, " rbp, 40\n", $op,
			" rsi, 48\n", $op, " rdi, 56\n", $op, " r8, 64\n", $op, " r9, 72\n", $op, " r10, 80\n", $op,
			" r11, 88\n", $op, " r12, 96\n", $op, " r13, 104\n", $op, " r14, 112\n", $op, " r15, 120\n"
		)
	};
}

std::arch::global_asm!(
	".macro SAVE r, off",
	"mov qword ptr [{region} + \\off], \\r",
	".endm",
	".macro LOAD r, off",
	"mov \\r, qword ptr [{region} + \\off]",
	".endm",
	".globl swolesim_enter",
	"swolesim_enter:",
	"mov qword ptr [{region} + 32], rsp",
	"mov rsp, qword ptr [{region} + {dbt_rsp}]",
	"pushfq",
	"pop qword ptr [{region} + {rflags}]",
	gprs!("SAVE"),
	"rdfsbase rax",
	"mov qword ptr [{region} + {fs}], rax",
	"mov rax, qword ptr [{region} + {dbt_fs}]",
	"wrfsbase rax",
	"mov eax, -1",
	"mov edx, -1",
	"xsave64 [{xsave}]",
	"vzeroupper",
	"cld",
	"call {dispatch}",
	"swolesim_resume:",
	"mov eax, -1",
	"mov edx, -1",
	"xrstor64 [{xsave}]",
	"mov rax, qword ptr [{region} + {fs}]",
	"wrfsbase rax",
	"push qword ptr [{region} + {rflags}]",
	"popfq",
	gprs!("LOAD"),
	"mov rsp, qword ptr [{region} + 32]",
	"jmp qword ptr [{region} + {next}]",
	".globl swolesim_start",
	"swolesim_start:",
	"and rsp, -16",
	"mov qword ptr [{region} + {dbt_rsp}], rsp",
	"rdfsbase rax",
	"mov qword ptr [{region} + {dbt_fs}], rax",
	"mov eax, -1",
	"mov edx, -1",
	"xsave64 [{xsave}]",
	"jmp swolesim_resume",
	region = const REGION,
	xsave = const XSAVE,
	dbt_rsp = const slot::DBT_RSP * 8,
	dbt_fs = const slot::DBT_FS * 8,
	rflags = const slot::RFLAGS * 8,
	fs = const slot::FS * 8,
	next = const slot::NEXT * 8,
	dispatch = sym crate::dispatch::dispatch,
);
