//! Guest registers and per-thread translator scratch, addressed through GS.
//! The FS base remains the guest's TLS while guest code runs.

/// Space for the register save area, indirect branch tables, and trace.
pub const REGION_SIZE: u64 = 0x0100_0000;
pub const XSAVE: u64 = 0x1000;
const MXCSR: u64 = XSAVE + 24;
const HOST_XSAVE: u64 = 0x1_0000;
/// The bytes of the guest's save area that a new thread or a signal frame copies.
pub const XSAVE_SIZE: u64 = HOST_XSAVE - XSAVE;
/// The guest's next rdtsc values, which translated code reads without leaving the cache.
pub const TSC: u64 = 0x2_0000;
pub const TSC_ENTRIES: u64 = 0x4000;
/// Per mode: negated guest targets, then translated code addresses, 2^16 entries each.
pub const IBL_BITS: u32 = 16;
pub const fn ibl_tags(mode: usize) -> u64 {
	0x10_0000 + mode as u64 * 0x20_0000
}
pub const fn ibl_codes(mode: usize) -> u64 {
	ibl_tags(mode) + 0x10_0000
}
/// An empty tag whose negation cannot be a canonical user target in this slot.
pub const fn ibl_empty(slot: usize) -> u64 {
	(slot as u64 + 1) << 16
}
pub const TRACE: u64 = 0x80_0000;
pub const MAP32: u64 = 0x1_0000;
pub const MAP32_END: u64 = 0x8000_0000;
/// Entries of 8 bytes, see [`super::trace::Event`].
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
pub const ENV: u64 = 0x3800_0000_0000;
/// The canonical lower half accepted for user TLS and guest pointers on x86-64.
pub const TASK_SIZE_MAX: u64 = 0x0000_7fff_ffff_f000;
pub const ENV_STRIDE: u64 = 32 * 4096; // Linux's per-string exec argument limit.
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
}

pub const fn at(slot: u64) -> u64 {
	slot * 8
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
	pub dbt: *mut super::dispatch::Dbt,
	pub scratch: [u64; 8],
	pub tsc_left: u64,
	pub tsc_ptr: u64,
	/// The guest thread's id, as the guest sees it.
	pub tid: u64,
	/// The guest thread's blocked signals, bit `n - 1` for signal `n`.
	pub sigmask: u64,
	/// Signals sent to this guest thread alone, not yet delivered.
	pub pending: u64,
	/// The guest's alternate signal stack: `ss_sp`, `ss_flags`, `ss_size`.
	pub altstack: [u64; 3],
	/// What the last fault in translated code was, for its [`super::jit::Exit::Fault`].
	pub fault: Fault,
	/// Translated PC of a store to a write-protected code page, or zero since the last exit.
	pub written: u64,
}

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

impl State {
	/// This thread's scratch base, which `State` starts.
	pub fn base(&self) -> u64 {
		std::ptr::from_ref(self).addr() as u64
	}
}

/// The calling translator thread's scratch base, installed before entering the guest.
pub fn base() -> u64 {
	let address;
	// SAFETY: setup checks kernel FSGSBASE support before installing GS.
	unsafe { std::arch::asm!("rdgsbase {}", out(reg) address, options(nomem, nostack, preserves_flags)) };
	address
}

/// Installs `fs` as the calling thread's FS base, returning the one it replaces.
pub fn swap_fs(fs: u64) -> u64 {
	let old;
	// SAFETY: setup checks kernel FSGSBASE support; the caller restores the FS base its code needs.
	unsafe {
		std::arch::asm!("rdfsbase {}", "wrfsbase {}", out(reg) old, in(reg) fs, options(nomem, nostack, preserves_flags))
	};
	old
}

pub fn state() -> *mut State {
	base() as *mut State
}

/// Owns the scratch for one guest thread and installs it as the calling thread's GS base.
pub fn install() -> Result<memmap2::MmapMut, String> {
	// SAFETY: getauxval reads the worker's auxiliary vector.
	let hwcap2 = unsafe { libc::getauxval(libc::AT_HWCAP2) };
	if hwcap2 & 2 == 0 || !std::arch::is_x86_feature_detected!("xsave") || !std::arch::is_x86_feature_detected!("avx") {
		return Err("SwoleSim requires Linux FSGSBASE, XSAVE, and AVX".to_owned());
	}
	if u64::from(std::arch::x86_64::__cpuid_count(0xd, 0).ebx) > HOST_XSAVE - XSAVE {
		return Err("enabled XSAVE state exceeds the translator's save areas".to_owned());
	}
	let scratch = memmap2::MmapMut::map_anon(REGION_SIZE as usize)
		.map_err(|e| format!("cannot allocate translator scratch: {e}"))?;
	// SAFETY: the thread owns GS, and holds the mapping until its guest thread ends.
	unsafe {
		std::arch::asm!("wrgsbase {}", in(reg) scratch.as_ptr().addr(), options(nomem, nostack, preserves_flags))
	};
	for mode in 0..2 {
		// SAFETY: the IBL table lies within the scratch mapping just allocated.
		unsafe {
			for (slot, tag) in std::slice::from_raw_parts_mut(
				(scratch.as_ptr().addr() as u64 + ibl_tags(mode)) as *mut u64,
				1 << IBL_BITS,
			)
			.iter_mut()
			.enumerate()
			{
				*tag = ibl_empty(slot);
			}
		}
	}
	// XRSTOR loads MXCSR from the legacy area even with the SSE state bit clear: the default,
	// until a parent's state replaces it.
	// SAFETY: the area lies within the scratch just mapped.
	unsafe { *((scratch.as_ptr().addr() as u64 + MXCSR) as *mut u32) = 0x1f80 };
	Ok(scratch)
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
	/// Where a fault in translated code resumes, with the guest's registers saved in [`State`].
	pub fn swolesim_fault();
	/// Runs this thread's guest thread from its [`State`] until it ends.
	pub fn swolesim_run();
}

macro_rules! gprs {
	($op:literal) => {
		concat!(
			$op,
			" rax, 0\n",
			$op,
			" rcx, 8\n",
			$op,
			" rdx, 16\n",
			$op,
			" rbx, 24\n",
			$op,
			" rbp, 40\n",
			$op,
			" rsi, 48\n",
			$op,
			" rdi, 56\n",
			$op,
			" r8, 64\n",
			$op,
			" r9, 72\n",
			$op,
			" r10, 80\n",
			$op,
			" r11, 88\n",
			$op,
			" r12, 96\n",
			$op,
			" r13, 104\n",
			$op,
			" r14, 112\n",
			$op,
			" r15, 120\n"
		)
	};
}

std::arch::global_asm!(
	".macro SAVE r, off",
	"mov qword ptr gs:[\\off], \\r",
	".endm",
	".macro LOAD r, off",
	"mov \\r, qword ptr gs:[\\off]",
	".endm",
	".globl swolesim_enter",
	"swolesim_enter:",
	"mov qword ptr gs:[32], rsp",
	"mov rsp, qword ptr gs:[{dbt_rsp}]",
	"pushfq",
	"pop qword ptr gs:[{rflags}]",
	gprs!("SAVE"),
	"rdfsbase rax",
	"mov qword ptr gs:[{fs}], rax",
	"swolesim_host:",
	"mov rax, qword ptr gs:[{dbt_fs}]",
	"wrfsbase rax",
	"mov eax, -1",
	"mov edx, -1",
	"xsave64 gs:[{xsave}]",
	"xrstor64 gs:[{host_xsave}]",
	"cld",
	"call {dispatch}",
	"test al, al",
	"jnz swolesim_stop",
	"swolesim_resume:",
	"mov eax, -1",
	"mov edx, -1",
	"xrstor64 gs:[{xsave}]",
	"mov rax, qword ptr gs:[{fs}]",
	"wrfsbase rax",
	"push qword ptr gs:[{rflags}]",
	"popfq",
	gprs!("LOAD"),
	"mov rsp, qword ptr gs:[32]",
	"jmp qword ptr gs:[{next}]",
	// The fault handler saved the guest's registers and flags; the kernel restored its FS base
	// and vector state.
	".globl swolesim_fault",
	"swolesim_fault:",
	"mov rsp, qword ptr gs:[{dbt_rsp}]",
	"rdfsbase rax",
	"mov qword ptr gs:[{fs}], rax",
	"jmp swolesim_host",
	".globl swolesim_run",
	"swolesim_run:",
	"push rbx",
	"push rbp",
	"push r12",
	"push r13",
	"push r14",
	"push r15",
	"sub rsp, 8",
	"mov qword ptr gs:[{dbt_rsp}], rsp",
	"rdfsbase rax",
	"mov qword ptr gs:[{dbt_fs}], rax",
	"mov eax, -1",
	"mov edx, -1",
	"xsave64 gs:[{host_xsave}]",
	"jmp swolesim_resume",
	// The dispatcher ended this guest thread: return from `swolesim_run` with the host's state.
	"swolesim_stop:",
	"mov rsp, qword ptr gs:[{dbt_rsp}]",
	"add rsp, 8",
	"pop r15",
	"pop r14",
	"pop r13",
	"pop r12",
	"pop rbp",
	"pop rbx",
	"ret",
	xsave = const XSAVE,
	host_xsave = const HOST_XSAVE,
	dbt_rsp = const slot::DBT_RSP * 8,
	dbt_fs = const slot::DBT_FS * 8,
	rflags = const slot::RFLAGS * 8,
	fs = const slot::FS * 8,
	next = const slot::NEXT * 8,
	dispatch = sym super::dispatch::dispatch,
);
