//! Seeded differential checks for translator planning and native x86-64 execution.
//!
//! The corpus is local and deterministic. `SWOLESIM_ORACLE_SEED` and
//! `SWOLESIM_ORACLE_ITERS` extend a run without introducing a runtime fuzzing dependency or a
//! configuration key for consumers of `swolesim`.

use std::arch::asm;

use iced_x86::{Code, Decoder, DecoderOptions, Encoder, Instruction, MemoryOperand, Register};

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
const SNAPSHOT_IR: u64 = SNAPSHOT_MASKS + 7 * 8;
const SNAPSHOT_TRACE_HASH: u64 = SNAPSHOT_IR + 8;
const SNAPSHOT_COSTS: u64 = SNAPSHOT_TRACE_HASH + 8;
const MEMORY_BUFFER: u64 = 0xc00;
pub(crate) const TEST_MEMORY_BASE: u64 = SHARED + MEMORY_BUFFER;
pub(crate) const TEST_GUEST_BASE: u64 = GUEST;
const SHARED_BYTES: usize = 0x2000;
const MEMORY_BYTES: usize = 128;
const FAR_TARGET: u64 = GUEST + 0x7fff_ff00;
const FAR_PAGE: u64 = FAR_TARGET & !(mem::PAGE - 1);
const FAR_VALUE: u64 = 0xd00d_cafe_0123_4567;
const ADDR32_TARGET: u64 = state::MAP32 + 0x100;
type Registers = [u64; 16];
type Vectors = [[u8; 32]; 16];
type Zmms = [[u8; 64]; 32];
type Masks = [u64; 7];
type Memory = [u8; MEMORY_BYTES];
type Snapshot = (Registers, u64, (Vectors, Zmms, Masks), Memory, u64, u64);
type FaultState = [u64; 18];
const FAULT_GREG_INDICES: [usize; 16] = [13, 14, 12, 11, 15, 10, 9, 8, 0, 1, 2, 3, 4, 5, 6, 7];

static TRANSLATED_EXECUTION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	fn range(&mut self, n: usize) -> usize {
		(self.next() as usize) % n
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

/// Run a generated block natively and capture the result and architectural flags. The generated
/// block ends in `ret` and never changes RSP, so the call shim has no guest stack assumptions.
unsafe fn native(code: *const u8, input: u64, flags: u64) -> (u64, u64) {
	let result: u64;
	let output_flags: u64;
	// SAFETY: `code` points at an owned mapping containing a generated `ret`-terminated block.
	unsafe {
		asm!(
			"push rdi",
			"popfq",
			"mov rax, rsi",
			"call rdx",
			"pushfq",
			"pop rcx",
			out("rax") result,
			in("rdi") flags,
			in("rsi") input,
			in("rdx") code,
			lateout("rcx") output_flags,
			clobber_abi("C"),
		);
	}
	(result, output_flags)
}

const NATIVE_GUEST_ENTRY_OFFSET: u64 = 72;

fn assert_rsp_delta(translated_rsp: u64, native_rsp: u64, native_stack_before: u64, context: &str) {
	let guest_rsp = state::STACK_TOP - state::STACK_SIZE + mem::PAGE - 8;
	let native_guest_rsp = native_stack_before.wrapping_sub(NATIVE_GUEST_ENTRY_OFFSET);
	assert_eq!(
		translated_rsp.wrapping_sub(guest_rsp),
		native_rsp.wrapping_sub(native_guest_rsp),
		"{context} RSP",
	);
}

unsafe fn native_with_rsp(code: *const u8, input: u64, flags: u64) -> (u64, u64, u64, u64) {
	let result: u64;
	let output_flags: u64;
	let rsp_before: u64;
	let rsp_after: u64;
	// SAFETY: `code` points at an owned mapping containing a generated `ret`-terminated block.
	unsafe {
		asm!(
			"mov r8, rsp",
			"push r8",
			"push rbx",
			"push rbp",
			"push r12",
			"push r13",
			"push r14",
			"push r15",
			"sub rsp, 8",
			"mov r8, rsp",
			"push rdi",
			"popfq",
			"mov rax, rsi",
			"call rdx",
			"add rsp, 8",
			"pop r15",
			"pop r14",
			"pop r13",
			"pop r12",
			"pop rbp",
			"pop rbx",
			"pop r8",
			"mov r9, rsp",
			"pushfq",
			"pop rcx",
			out("rax") result,
			out("r8") rsp_before,
			out("r9") rsp_after,
			in("rdi") flags,
			in("rsi") input,
			in("rdx") code,
			lateout("rcx") output_flags,
			clobber_abi("C"),
		);
	}
	(result, output_flags, rsp_before, rsp_after)
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct PerfEventAttr {
	type_: u32,
	size: u32,
	config: u64,
	sample_period: u64,
	sample_type: u64,
	read_format: u64,
	flags: u64,
	wakeup_events: u32,
	breakpoint: u32,
	config1: u64,
	config2: u64,
	branch_sample_type: u64,
	sample_regs_user: u64,
	sample_stack_user: u32,
	clockid: i32,
	sample_regs_intr: u64,
	aux_watermark: u32,
	sample_max_stack: u16,
	__reserved_2: u16,
	aux_sample_size: u32,
	__reserved_3: u32,
	__reserved_4: u64,
}

#[cfg(target_os = "linux")]
struct CpuAffinity {
	old: libc::cpu_set_t,
}

#[cfg(target_os = "linux")]
impl CpuAffinity {
	fn pin_current() -> std::io::Result<Self> {
		// SAFETY: `sched_getcpu` has no pointer arguments and returns this thread's CPU.
		let cpu = unsafe { libc::sched_getcpu() };
		if cpu < 0 {
			return Err(std::io::Error::last_os_error());
		}
		let size = std::mem::size_of::<libc::cpu_set_t>();
		// SAFETY: `cpu_set_t` is an integer bitset and zero is an empty set.
		let mut old = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
		// SAFETY: `old` is valid storage for the kernel's current-thread affinity mask.
		if unsafe { libc::sched_getaffinity(0, size, (&raw mut old).cast()) } != 0 {
			return Err(std::io::Error::last_os_error());
		}
		// SAFETY: `cpu_set_t` is an integer bitset whose bytes can be addressed for one bit.
		let mut selected = unsafe { std::mem::zeroed::<libc::cpu_set_t>() };
		// SAFETY: `selected` is a live bitset with exactly `size` bytes.
		let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut selected).cast::<u8>(), size) };
		let index = usize::try_from(cpu).expect("sched_getcpu returned a negative CPU") / 8;
		if index >= bytes.len() {
			return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "CPU affinity set is too small"));
		}
		bytes[index] |= 1 << (cpu as usize % 8);
		// SAFETY: `selected` is a valid single-CPU mask for this thread.
		if unsafe { libc::sched_setaffinity(0, size, (&raw const selected).cast()) } != 0 {
			return Err(std::io::Error::last_os_error());
		}
		Ok(Self { old })
	}
}

#[cfg(target_os = "linux")]
impl Drop for CpuAffinity {
	fn drop(&mut self) {
		// SAFETY: `old` was returned by sched_getaffinity for this thread.
		assert_eq!(unsafe { libc::sched_setaffinity(0, std::mem::size_of_val(&self.old), (&raw const self.old).cast()) }, 0);
	}
}

#[cfg(target_os = "linux")]
fn open_instructions_counter() -> std::io::Result<std::os::fd::RawFd> {
	const PERF_TYPE_HARDWARE: u32 = 0;
	const PERF_COUNT_HW_INSTRUCTIONS: u64 = 1;
	const DISABLED: u64 = 1 << 0;
	const EXCLUDE_KERNEL: u64 = 1 << 5;
	const EXCLUDE_HV: u64 = 1 << 6;
	let attr = PerfEventAttr {
		type_: PERF_TYPE_HARDWARE,
		size: std::mem::size_of::<PerfEventAttr>() as u32,
		config: PERF_COUNT_HW_INSTRUCTIONS,
		sample_period: 0,
		sample_type: 0,
		read_format: (1 << 0) | (1 << 1),
		flags: DISABLED | EXCLUDE_KERNEL | EXCLUDE_HV,
		wakeup_events: 0,
		breakpoint: 0,
		config1: 0,
		config2: 0,
		branch_sample_type: 0,
		sample_regs_user: 0,
		sample_stack_user: 0,
		clockid: 0,
		sample_regs_intr: 0,
		aux_watermark: 0,
		sample_max_stack: 0,
		__reserved_2: 0,
		aux_sample_size: 0,
		__reserved_3: 0,
		__reserved_4: 0,
	};
	// SAFETY: `sched_getcpu` has no pointer arguments and returns this thread's CPU.
	let cpu = unsafe { libc::sched_getcpu() };
	if cpu < 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: `gettid` has no pointer arguments and identifies this test thread.
	let tid = unsafe { libc::syscall(libc::SYS_gettid) };
	if tid < 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: the kernel reads the complete, initialized perf_event_attr during this syscall.
	let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr, tid, cpu, -1, 0) };
	if fd < 0 {
		Err(std::io::Error::last_os_error())
	} else {
		Ok(fd as std::os::fd::RawFd)
	}
}

#[cfg(target_os = "linux")]
fn read_instruction_counter(fd: std::os::fd::RawFd) -> std::io::Result<u64> {
	let mut values = [0u64; 3];
	// SAFETY: `fd` is an open perf event and `values` is writable storage for the configured read.
	let read = unsafe { libc::read(fd, values.as_mut_ptr().cast(), std::mem::size_of_val(&values)) };
	if read != std::mem::size_of_val(&values) as isize {
		return if read < 0 {
			Err(std::io::Error::last_os_error())
		} else {
			Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "short perf counter read"))
		};
	}
	if values[2] != values[1] {
		return Err(std::io::Error::other(format!("perf instructions:u counter was multiplexed ({}/{} ns)", values[2], values[1])));
	}
	Ok(values[0])
}

#[cfg(target_os = "linux")]
fn count_with_counter(fd: std::os::fd::RawFd, code: *const u8, flags: u64) -> std::io::Result<u64> {
	// SAFETY: the descriptor is an open perf event, and ioctl's argument is the documented zero.
	if unsafe { libc::ioctl(fd, 0x2400_u64, 0) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	// SAFETY: `code` points at an executable, ret-terminated block owned by this test.
	unsafe { native_with_rsp(code, 0, flags) };
	// SAFETY: as above, this stops the same counter before it is read.
	if unsafe { libc::ioctl(fd, 0x2401_u64, 0) } != 0 {
		return Err(std::io::Error::last_os_error());
	}
	read_instruction_counter(fd)
}

#[cfg(target_os = "linux")]
fn count_native_instructions(code: *const u8, flags: u64) -> std::io::Result<u64> {
	let fd = open_instructions_counter()?;
	let value = count_with_counter(fd, code, flags);
	// SAFETY: this test owns the descriptor returned above.
	unsafe { libc::close(fd) };
	value
}

#[cfg(target_os = "linux")]
fn perf_instruction_delta(bytes: &[u8], flags: u64) -> std::io::Result<Option<u64>> {
	perf_instruction_delta_with_protection(bytes, flags, libc::PROT_READ | libc::PROT_EXEC)
}

#[cfg(target_os = "linux")]
fn perf_instruction_delta_with_protection(bytes: &[u8], flags: u64, protection: i32) -> std::io::Result<Option<u64>> {
	let _lock = TRANSLATED_EXECUTION_LOCK.lock().unwrap();
	let _affinity = CpuAffinity::pin_current()?;
	let (block, block_len) = executable_at_guest(bytes, protection);
	let empty = executable(&[0xc3]);
	// The parity fixtures may use the shared guest buffer for RIP-relative and vector accesses.
	let shared = unsafe {
		// SAFETY: this serialized test owns the fixed page for the duration of the counter run.
		libc::mmap(
			SHARED as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(shared, libc::MAP_FAILED, "map shared perf state");
	// SAFETY: zeroes the mapped page before the measured block, avoiding a first-touch artifact.
	unsafe { std::ptr::write_bytes(shared.cast::<u8>(), 0, mem::PAGE as usize) };
	let far = unsafe {
		// SAFETY: this serialized test reserves the relocation target page for native parity runs.
		libc::mmap(
			FAR_PAGE as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(far, libc::MAP_FAILED, "map far perf state");
	// SAFETY: the far page is writable and contains the seeded relocation value.
	unsafe { (FAR_TARGET as *mut u64).write(FAR_VALUE) };
	let result = (|| {
		let fd = match open_instructions_counter() {
			Ok(fd) => fd,
			Err(_) => return Ok(None),
		};
		let measured = count_with_counter(fd, block.cast_const(), flags);
		// SAFETY: this test owns the descriptor returned above.
		unsafe { libc::close(fd) };
		let measured = measured?;
		let overhead = count_native_instructions(empty.as_ptr(), flags)?;
		Ok(Some(
			measured
				.checked_sub(overhead)
				.and_then(|value| value.checked_add(1))
				.ok_or_else(|| std::io::Error::other("perf shim exceeded block count"))?,
		))
	})();
	// SAFETY: this test owns the fixed executable page mapped above.
	assert_eq!(unsafe { libc::munmap(block.cast(), block_len) }, 0);
	// SAFETY: this test owns the shared page mapped above.
	assert_eq!(unsafe { libc::munmap(shared, mem::PAGE as usize) }, 0);
	// SAFETY: this test owns the far page mapped above.
	assert_eq!(unsafe { libc::munmap(far, mem::PAGE as usize) }, 0);
	result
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

fn translated_fault_execution(signal: i32) -> FaultState {
	translated_fault_execution_with_block(signal, fault_block(signal))
}

fn translated_fault_execution_with_block(signal: i32, block: (Vec<u8>, u64, u64)) -> FaultState {
	let _lock = TRANSLATED_EXECUTION_LOCK.lock().unwrap();
	let shared = unsafe {
		// SAFETY: this fixed page is reserved solely by this test and is unmapped before return.
		libc::mmap(
			SHARED as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(shared, libc::MAP_FAILED, "map shared fault state");
	// SAFETY: `shared` is the writable page mapped immediately above.
	unsafe { std::ptr::write_bytes(shared.cast::<u8>(), 0, mem::PAGE as usize) };
	let (guest, fault_rip, handler) = block;
	// SAFETY: this test forks before starting any child-only translator threads.
	let pid = unsafe { libc::fork() };
	assert!(pid >= 0, "fork fault corpus");
	if pid == 0 {
		thread::forked();
		let worker = std::thread::spawn(move || {
			let scratch = state::install().unwrap_or_else(|err| panic!("{err}"));
			let _altstack = signal::install();
			let mut code = mem::code().unwrap_or_else(|err| panic!("{err}"));
			let code_len = mem::try_up(guest.len() as u64).unwrap();
			mem::map_new(
				GUEST,
				code_len,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
			.unwrap();
			// SAFETY: the guest mapping is writable and has room for the generated block.
			unsafe { std::ptr::copy_nonoverlapping(guest.as_ptr(), GUEST as *mut u8, guest.len()) };
			assert_eq!(
				// SAFETY: only this child-owned mapping is made executable.
				unsafe { libc::mprotect(GUEST as *mut _, code_len as usize, libc::PROT_READ | libc::PROT_EXEC) },
				0
			);
			let stack = state::STACK_TOP - state::STACK_SIZE;
			mem::map_new(
				stack,
				state::STACK_SIZE,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
			.unwrap();
			let mut d = Dbt::new(
				Cpuid::default(),
				Launch::new(None, None, String::new(), true),
				code.as_mut_ptr() as u64,
			);
			d.mode = 1;
			d.sim.detail = Some(Default::default());
			d.sigactions[signal as usize - 1] = [handler, libc::SA_ONSTACK as u64, 0, 0];
			d.mem.insert(GUEST, GUEST + code_len, libc::PROT_READ | libc::PROT_EXEC, None);
			d.mem.insert(stack, stack + state::STACK_SIZE, libc::PROT_READ | libc::PROT_WRITE, None);
			d.mem.insert(SHARED, SHARED + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
			let dbt = Box::into_raw(Box::new(d));
			// SAFETY: `state::install` installed this worker's scratch as GS.
			let s = unsafe { &mut *state::state() };
			s.gpr[state::reg::RSP] = stack + state::STACK_SIZE - 8;
			s.altstack = [stack, 0, mem::PAGE];
			s.rflags = 0x202;
			s.enter = state::swolesim_enter as *const () as u64;
			s.tid = 4242;
			s.dbt = dbt;
			Dbt::reset_trace(s);
			// SAFETY: `dbt` remains owned by this worker until the guest exits.
			let d = unsafe { &mut *dbt };
			d.threads.insert(s.tid, thread::Thread::new(s, 0));
			d.threads.insert(s.tid + 1, thread::Thread::new(s, 0));
			d.unpark(s);
			d.go(s, GUEST);
			// SAFETY: the dispatcher owns the installed state for this run.
			unsafe { state::swolesim_run() };
			drop(scratch);
		});
		if let Err(payload) = worker.join() {
			if let Some(message) = payload.downcast_ref::<&str>() {
				eprintln!("fault oracle worker panicked: {message}");
			}
			// SAFETY: the child is terminating after its worker failed.
			unsafe { libc::_exit(125) };
		}
		// SAFETY: the child completed its isolated fault run.
		unsafe { libc::_exit(0) };
	}
	let mut status = 0;
	// SAFETY: `pid` is the child returned by `fork`, and `status` is valid storage.
	assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
	assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "fault child status {status}");
	let mut recovered = [0; 18];
	for (index, value) in recovered.iter_mut().enumerate() {
		// SAFETY: the guest handler wrote every recovered frame slot before exit.
		*value = unsafe { *((SHARED + index as u64 * 8) as *const u64) };
	}
	// SAFETY: this parent owns the shared page mapping.
	assert_eq!(unsafe { libc::munmap(shared, mem::PAGE as usize) }, 0);
	assert_eq!(recovered[0], fault_rip, "recovered guest RIP for signal {signal}");
	recovered
}

extern "C" fn native_fault_capture(_signal: i32, _info: *mut libc::siginfo_t, context: *mut libc::c_void) {
	// SAFETY: the kernel supplies a writable ucontext for this SA_SIGINFO handler, and the
	// shared page is mapped in the isolated child before the faulting block starts.
	let g = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
	for (slot, register) in FAULT_GREG_INDICES.into_iter().enumerate() {
		// SAFETY: the fixed shared page is writable in this child and each slot is eight bytes.
		unsafe { ((SHARED + (slot + 1) as u64 * 8) as *mut u64).write_volatile(g[register] as u64) };
	}
	// SAFETY: the kernel's RIP and RFLAGS entries are present in this ucontext frame.
	unsafe {
		((SHARED) as *mut u64).write_volatile(g[libc::REG_RIP as usize] as u64);
		((SHARED + 17 * 8) as *mut u64).write_volatile(g[libc::REG_EFL as usize] as u64);
	}
	// SAFETY: the handler has captured the complete native frame and the child has no work left.
	unsafe { libc::_exit(0) };
}

fn native_fault_execution(signal: i32) -> FaultState {
	native_fault_execution_with_block(signal, fault_block(signal))
}

fn native_fault_execution_with_block(signal: i32, block: (Vec<u8>, u64, u64)) -> FaultState {
	let _lock = TRANSLATED_EXECUTION_LOCK.lock().unwrap();
	let shared = unsafe {
		// SAFETY: this fixed page is reserved solely by this test and unmapped before return.
		libc::mmap(
			SHARED as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(shared, libc::MAP_FAILED, "map shared native fault state");
	// SAFETY: `shared` is the writable page mapped immediately above.
	unsafe { std::ptr::write_bytes(shared.cast::<u8>(), 0, mem::PAGE as usize) };
	let (guest, ..) = block;
	// SAFETY: this test forks before starting any child-only translator threads.
	let pid = unsafe { libc::fork() };
	assert!(pid >= 0, "fork native fault corpus");
	if pid == 0 {
		let code_len = mem::try_up(guest.len() as u64).unwrap();
		mem::map_new(
			GUEST,
			code_len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
			-1,
			0,
		)
		.unwrap();
		// SAFETY: the guest mapping is writable and has room for the generated block.
		unsafe { std::ptr::copy_nonoverlapping(guest.as_ptr(), GUEST as *mut u8, guest.len()) };
		assert_eq!(
			// SAFETY: only this child-owned mapping is made executable.
			unsafe { libc::mprotect(GUEST as *mut _, code_len as usize, libc::PROT_READ | libc::PROT_EXEC) },
			0
		);
		let stack = state::STACK_TOP - state::STACK_SIZE;
		mem::map_new(
			stack,
			state::STACK_SIZE,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
			-1,
			0,
		)
		.unwrap();
		let altstack = unsafe {
			// SAFETY: the child owns this private alternate signal stack until it exits.
			libc::mmap(
				std::ptr::null_mut(),
				64 * 1024,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
		};
		assert_ne!(altstack, libc::MAP_FAILED, "map native fault alternate stack");
		let alternate = libc::stack_t {
			ss_sp: altstack,
			ss_flags: 0,
			ss_size: 64 * 1024,
		};
		// SAFETY: `alternate` points at the private mapping owned by this child.
		assert_eq!(unsafe { libc::sigaltstack(&alternate, std::ptr::null_mut()) }, 0, "install native fault alternate stack");
		// SAFETY: a zeroed sigaction is the valid starting representation before setting its fields.
		let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
		action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
		action.sa_sigaction = native_fault_capture as *const () as usize;
		// SAFETY: `action` is initialized, and its mask is valid storage for libc to fill.
		assert_eq!(unsafe { libc::sigemptyset(&mut action.sa_mask) }, 0);
		// SAFETY: the child installs this handler only for its own faulting block.
		assert_eq!(unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) }, 0);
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
	let mut status = 0;
	// SAFETY: `pid` is the child returned by `fork`, and `status` is valid storage.
	assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
	assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, "native fault child status {status}");
	let mut recovered = [0; 18];
	for (index, value) in recovered.iter_mut().enumerate() {
		// SAFETY: the native handler wrote every recovered frame slot before exiting.
		*value = unsafe { *((SHARED + index as u64 * 8) as *const u64) };
	}
	// SAFETY: this parent owns the shared page mapping.
	assert_eq!(unsafe { libc::munmap(shared, mem::PAGE as usize) }, 0);
	recovered
}

fn executable_at_guest(bytes: &[u8], protection: i32) -> (*mut u8, usize) {
	let len = mem::PAGE as usize;
	let ptr = unsafe {
		// SAFETY: the serialized test reserves the fixed guest page for this mapping.
		libc::mmap(
			GUEST as *mut _,
			len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(ptr, libc::MAP_FAILED, "map fixed perf code");
	// SAFETY: the mapping is writable and has room for the generated block.
	unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len()) };
	assert_eq!(
		// SAFETY: only this test-owned page is made executable.
		unsafe { libc::mprotect(ptr, len, protection) },
		0,
		"mprotect fixed perf code",
	);
	(ptr.cast(), len)
}

fn executable(bytes: &[u8]) -> memmap2::MmapMut {
	let mut map = memmap2::MmapMut::map_anon(4096).expect("map executable corpus");
	map[..bytes.len()].copy_from_slice(bytes);
	// SAFETY: this mapping is owned by this test and contains only the generated block.
	let result = unsafe { libc::mprotect(map.as_mut_ptr().cast(), map.len(), libc::PROT_READ | libc::PROT_EXEC) };
	assert_eq!(result, 0, "mprotect executable corpus");
	map
}

fn translate_metadata(bytes: &[u8], rip: u64) -> Jit {
	let mut cache = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).expect("map translation cache");
	let mut jit = Jit::new(cache.as_mut_ptr() as u64);
	let translated = jit
		.translate(rip, rip, 1, bytes, None)
		.expect("translate generated block");
	assert!(translated.is_some());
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
	if std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw") {
		for mask in 1..=7 {
			bytes.extend(encode_at(
				Instruction::with2(Code::VEX_Kmovq_r64_kr, Register::RAX, Register::K1 + mask - 1).unwrap(),
				start + bytes.len() as u64,
			));
			let rip = start + bytes.len() as u64;
			bytes.extend(store_rip(0, SHARED + SNAPSHOT_MASKS + (mask - 1) as u64 * 8, rip));
		}
		// EVEX stores below use K1 as their explicit all-lanes mask. Save the guest value first.
		bytes.extend(seed_register(0, u64::MAX));
		bytes.extend(encode_at(
			Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
			start + bytes.len() as u64,
		));
		for vector in 0..32 {
			let rip = start + bytes.len() as u64;
			bytes.extend(store_zmm_rip(vector, SHARED + SNAPSHOT_ZMMS + vector as u64 * 64, rip));
		}
		let rip = start + bytes.len() as u64;
		bytes.extend(rip_qword_load_reg(0, SHARED + SNAPSHOT_MASKS, rip));
		bytes.extend(encode_at(
			Instruction::with2(Code::VEX_Kmovq_kr_r64, Register::K1, Register::RAX).unwrap(),
			start + bytes.len() as u64,
		));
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

/// Execute one arithmetic corpus through the real dispatcher in an isolated child. The child
/// stores the translated register state in a shared page before the isolated guest exits, so the parent can compare the
/// translated architectural result without allowing a guest exit to terminate the test runner.
pub(crate) fn translated_execution(bytes: &[u8], input: u64, flags: u64) -> Snapshot {
	translated_execution_with_protection(bytes, input, flags, libc::PROT_READ | libc::PROT_EXEC)
}

fn translated_execution_writable_code(bytes: &[u8], input: u64, flags: u64) -> Snapshot {
	translated_execution_with_protection(bytes, input, flags, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC)
}

fn translated_execution_with_protection(bytes: &[u8], input: u64, flags: u64, protection: i32) -> Snapshot {
	translated_execution_with_protection_and_trace(bytes, input, flags, protection).0
}

fn translated_execution_with_trace(bytes: &[u8], input: u64, flags: u64) -> (Snapshot, u64) {
	let (snapshot, trace_hash, _) = translated_execution_with_protection_and_trace(bytes, input, flags, libc::PROT_READ | libc::PROT_EXEC);
	(snapshot, trace_hash)
}

fn translated_execution_with_counts(bytes: &[u8], input: u64, flags: u64) -> (Snapshot, [u64; 4]) {
	let (snapshot, _, counts) = translated_execution_with_protection_and_trace(bytes, input, flags, libc::PROT_READ | libc::PROT_EXEC);
	(snapshot, counts)
}

fn translated_execution_with_protection_and_trace(
	bytes: &[u8], input: u64, flags: u64, protection: i32,
) -> (Snapshot, u64, [u64; 4]) {
	let _lock = TRANSLATED_EXECUTION_LOCK.lock().unwrap();
	let shared = unsafe {
		// SAFETY: this fixed page is reserved solely by this test and is unmapped before return.
		libc::mmap(
			SHARED as *mut _,
			SHARED_BYTES,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(shared, libc::MAP_FAILED, "map shared translated state");
	// SAFETY: `shared` is the writable page mapped immediately above.
	unsafe { std::ptr::write_bytes(shared.cast::<u8>(), 0, SHARED_BYTES) };
	let far = unsafe {
		// SAFETY: this serialized test reserves the far relocation target page.
		libc::mmap(
			FAR_PAGE as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(far, libc::MAP_FAILED, "map far relocation state");
	// SAFETY: the far page is writable and contains the seeded relocation value.
	unsafe { (FAR_TARGET as *mut u64).write(FAR_VALUE) };
	let addr32 = unsafe {
		// SAFETY: the low page is reserved solely by this serialized address-size oracle.
		libc::mmap(
			state::MAP32 as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(addr32, libc::MAP_FAILED, "map 32-bit address-size state");

	let body_len = terminal_return_start(bytes, GUEST);
	let mut return_decoder = Decoder::with_ip(64, &bytes[body_len..], GUEST + body_len as u64, DecoderOptions::NONE);
	let return_len = return_decoder.decode().len();
	assert!(return_len != 0, "generated corpus has an empty terminal return");
	let body_end = body_len + return_len;
	let mut guest = bytes[..body_end].to_vec();
	guest.extend(snapshot_suffix(GUEST + guest.len() as u64));
	guest.extend([0xb8, libc::SYS_exit as u8, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05]);
	let snapshot_rip = GUEST + body_end as u64;
	let mut decoder = Decoder::with_ip(64, &bytes[..body_end], GUEST, DecoderOptions::NONE);
	let mut expected_ir = 0;
	while decoder.can_decode() {
		let _ = decoder.decode();
		expected_ir += 1;
	}

	// SAFETY: the child owns the translator process from this point and exits through the guest
	// syscall. The shared page is inherited as MAP_SHARED and remains valid in the parent.
	let pid = unsafe { libc::fork() };
	assert!(pid >= 0, "fork translated corpus");
	if pid == 0 {
		thread::forked();
		let worker = std::thread::spawn(move || {
			let scratch = state::install().unwrap_or_else(|err| panic!("{err}"));
			let _altstack = signal::install();
			let mut code = mem::code().unwrap_or_else(|err| panic!("{err}"));
			let code_len = mem::try_up(guest.len() as u64).unwrap();
			mem::map_new(
				GUEST,
				code_len,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
			.unwrap();
			// SAFETY: the guest mapping is writable and has room for the generated block.
			unsafe { std::ptr::copy_nonoverlapping(guest.as_ptr(), GUEST as *mut u8, guest.len()) };
			assert_eq!(
				// SAFETY: the mapping is owned by this child and contains only the generated block.
				unsafe { libc::mprotect(GUEST as *mut _, code_len as usize, protection) },
				0
			);
			let stack = state::STACK_TOP - state::STACK_SIZE;
			mem::map_new(
				stack,
				mem::PAGE,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
			.unwrap();
			// SAFETY: the mapped guest stack is writable and the return slot is owned by this child.
			unsafe { ((stack + mem::PAGE - 16) as *mut u64).write(snapshot_rip) };
			let mut d = Dbt::new(
				Cpuid::default(),
				Launch::new(None, None, String::new(), true),
				code.as_mut_ptr() as u64,
			);
			d.mode = 1;
			d.sim.detail = Some(Default::default());
			d.mem.insert(GUEST, GUEST + code_len, protection, None);
			d.mem
				.insert(stack, stack + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
			d.mem
				.insert(SHARED, SHARED + SHARED_BYTES as u64, libc::PROT_READ | libc::PROT_WRITE, None);
			d.mem.insert(FAR_PAGE, FAR_PAGE + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
			d.mem.insert(state::MAP32, state::MAP32 + mem::PAGE, libc::PROT_READ | libc::PROT_WRITE, None);
			let dbt = Box::into_raw(Box::new(d));
			// SAFETY: `state::install` installed this worker's scratch as GS.
			let s = unsafe { &mut *state::state() };
			s.gpr[state::reg::RAX] = input;
			s.gpr[state::reg::RSP] = stack + mem::PAGE - 16;
			s.rflags = flags;
			s.enter = state::swolesim_enter as *const () as u64;
			s.tid = 4242;
			s.dbt = dbt;
			Dbt::reset_trace(s);
			// SAFETY: `dbt` remains owned by this worker until it exits.
			let d = unsafe { &mut *dbt };
			d.threads.insert(s.tid, thread::Thread::new(s, 0));
			d.threads.insert(s.tid + 1, thread::Thread::new(s, 0));
			d.unpark(s);
			d.go(s, GUEST);
			// SAFETY: the worker owns the state, code cache, and dispatcher for its full run.
			unsafe { state::swolesim_run() };
			// SAFETY: `dbt` remains owned by this worker after the dispatcher returns.
			let d = unsafe { &mut *dbt };
			// SAFETY: the child owns the shared page and the dispatcher until it exits.
			let ir: u64 = d.sim
				.block_costs(&d.jit.infos)
				.filter(|(index, _)| d.jit.infos[*index].pcs.iter().any(|&pc| (GUEST..snapshot_rip).contains(&pc)))
				.map(|(_, costs)| costs.0[sim::IR])
				.sum();
			let mut counts = [0; 4];
			for (_, costs) in d
				.sim
				.block_costs(&d.jit.infos)
				.filter(|(index, _)| d.jit.infos[*index].pcs.iter().any(|&pc| (GUEST..snapshot_rip).contains(&pc)))
			{
				for (value, at) in counts.iter_mut().zip([sim::DR, sim::DW, sim::BC, sim::BI]) {
					*value += costs.0[at];
				}
			}
			// SAFETY: the shared page is writable and inherited from the parent.
			unsafe { ((SHARED + SNAPSHOT_IR) as *mut u64).write(ir) };
			// SAFETY: the shared page is writable and inherited from the parent.
			unsafe { ((SHARED + SNAPSHOT_TRACE_HASH) as *mut u64).write(d.trace_hash) };
			for (index, value) in counts.into_iter().enumerate() {
				// SAFETY: the shared page contains four reserved count slots after the trace hash.
				unsafe { ((SHARED + SNAPSHOT_COSTS + index as u64 * 8) as *mut u64).write(value) };
			}
			drop(scratch);
		});
		if let Err(payload) = worker.join() {
			if let Some(message) = payload.downcast_ref::<&str>() {
				eprintln!("translated oracle worker panicked: {message}");
			} else if let Some(message) = payload.downcast_ref::<String>() {
				eprintln!("translated oracle worker panicked: {message}");
			} else {
				eprintln!("translated oracle worker panicked");
			}
			// SAFETY: the child is terminating after its worker failed.
			unsafe { libc::_exit(125) };
		}
		// SAFETY: the child completed its isolated translated run.
		unsafe { libc::_exit(0) };
	}

	let mut status = 0;
	// SAFETY: `pid` is the child returned by `fork`, and `status` is valid storage.
	assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
	assert!(
		libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
		"translated child status {status}"
	);
	let mut registers = [0; 16];
	for (index, register) in registers.iter_mut().enumerate() {
		// SAFETY: the child wrote every register slot before exiting.
		*register = unsafe { *((SHARED + index as u64 * 8) as *const u64) };
	}
	// SAFETY: the child wrote the flags slot before exiting.
	let flags = unsafe { *((SHARED + 16 * 8) as *const u64) };
	// SAFETY: the child wrote the Ir slot before exiting.
	let ir = unsafe { *((SHARED + SNAPSHOT_IR) as *const u64) };
	// SAFETY: the child wrote the trace hash slot before exiting.
	let trace_hash = unsafe { *((SHARED + SNAPSHOT_TRACE_HASH) as *const u64) };
	let mut counts = [0; 4];
	for (index, value) in counts.iter_mut().enumerate() {
		// SAFETY: the child wrote each requested simulated count before exiting.
		*value = unsafe { *((SHARED + SNAPSHOT_COSTS + index as u64 * 8) as *const u64) };
	}
	let mut vectors = [[0; 32]; 16];
	for (index, vector) in vectors.iter_mut().enumerate() {
		// SAFETY: the child wrote every vector slot before exiting.
		unsafe {
			std::ptr::copy_nonoverlapping(
				(SHARED + SNAPSHOT_VECTORS + index as u64 * 32) as *const u8,
				vector.as_mut_ptr(),
				vector.len(),
			)
		};
	}
	let mut zmms = [[0; 64]; 32];
	for (index, zmm) in zmms.iter_mut().enumerate() {
		// SAFETY: the child wrote each ZMM snapshot into the shared mapping before exiting.
		unsafe {
			std::ptr::copy_nonoverlapping(
				(SHARED + SNAPSHOT_ZMMS + index as u64 * 64) as *const u8,
				zmm.as_mut_ptr(),
				zmm.len(),
			)
		};
	}
	let mut masks = [0; 7];
	for (index, mask) in masks.iter_mut().enumerate() {
		// SAFETY: the child wrote each K-register snapshot into the shared mapping before exiting.
		*mask = unsafe { *((SHARED + SNAPSHOT_MASKS + index as u64 * 8) as *const u64) };
	}
	let mut memory = [0; MEMORY_BYTES];
	// SAFETY: the child shared the target guest buffer with this parent.
	unsafe {
		std::ptr::copy_nonoverlapping(
			(SHARED + MEMORY_BUFFER) as *const u8,
			memory.as_mut_ptr(),
			memory.len(),
		)
	};
	// SAFETY: `shared` is the page mapped at the start of this function.
	assert_eq!(unsafe { libc::munmap(shared, SHARED_BYTES) }, 0);
	// SAFETY: `far` is the relocation target page mapped above.
	assert_eq!(unsafe { libc::munmap(far, mem::PAGE as usize) }, 0);
	// SAFETY: `addr32` is the low page mapped above for this serialized run.
	assert_eq!(unsafe { libc::munmap(addr32, mem::PAGE as usize) }, 0);
	((registers, flags, (vectors, zmms, masks), memory, ir, expected_ir), trace_hash, counts)
}

pub(crate) fn native_snapshot(bytes: &[u8], input: u64, flags: u64) -> Snapshot {
	native_snapshot_with_protection(bytes, input, flags, libc::PROT_READ | libc::PROT_EXEC)
}

fn native_snapshot_writable_code(bytes: &[u8], input: u64, flags: u64) -> Snapshot {
	native_snapshot_with_protection(bytes, input, flags, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC)
}

fn native_snapshot_with_protection(bytes: &[u8], input: u64, flags: u64, protection: i32) -> Snapshot {
	let _lock = TRANSLATED_EXECUTION_LOCK.lock().unwrap();
	let shared = unsafe {
		// SAFETY: this fixed page is reserved solely by this test and is unmapped below.
		libc::mmap(
			SHARED as *mut _,
			SHARED_BYTES,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(shared, libc::MAP_FAILED, "map native snapshot state");
	// SAFETY: `shared` is the writable page mapped immediately above.
	unsafe { std::ptr::write_bytes(shared.cast::<u8>(), 0, SHARED_BYTES) };
	let far = unsafe {
		// SAFETY: this serialized test reserves the far relocation target page.
		libc::mmap(
			FAR_PAGE as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(far, libc::MAP_FAILED, "map far native state");
	// SAFETY: the far page is writable and contains the seeded relocation value.
	unsafe { (FAR_TARGET as *mut u64).write(FAR_VALUE) };
	let addr32 = unsafe {
		// SAFETY: the low page is reserved solely by this serialized address-size oracle.
		libc::mmap(
			state::MAP32 as *mut _,
			mem::PAGE as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(addr32, libc::MAP_FAILED, "map native 32-bit address-size state");

	let body_len = terminal_return_start(bytes, GUEST);
	let mut code = bytes[..body_len].to_vec();
	code.extend(snapshot_suffix(GUEST + code.len() as u64));
	code.push(0xc3);
	let code_len = mem::try_up(code.len() as u64).unwrap();
	let executable = unsafe {
		// SAFETY: the fixed address is private to this serialized native run.
		libc::mmap(
			GUEST as *mut _,
			code_len as usize,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
			-1,
			0,
		)
	};
	assert_ne!(executable, libc::MAP_FAILED, "map native executable corpus");
	// SAFETY: the private mapping has enough room for the generated bytes.
	unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), executable.cast(), code.len()) };
	assert_eq!(
		// SAFETY: only this test's private mapping is changed to executable.
		unsafe { libc::mprotect(executable, code_len as usize, protection) },
		0,
		"mprotect native executable corpus",
	);
	// SAFETY: the mapping contains a ret-terminated generated block and the snapshot page is live.
	let (_, _, rsp_before, rsp_after) = unsafe { native_with_rsp(executable.cast(), input, flags) };
	let mut registers = [0; 16];
	for (index, register) in registers.iter_mut().enumerate() {
		// SAFETY: the generated snapshot wrote every register slot.
		*register = unsafe { *((SHARED + SNAPSHOT_GPRS + index as u64 * 8) as *const u64) };
	}
	// SAFETY: the generated snapshot wrote the flags slot.
	let flags = unsafe { *((SHARED + SNAPSHOT_FLAGS) as *const u64) };
	let mut vectors = [[0; 32]; 16];
	for (index, vector) in vectors.iter_mut().enumerate() {
		// SAFETY: the generated snapshot wrote every vector slot.
		unsafe {
			std::ptr::copy_nonoverlapping(
				(SHARED + SNAPSHOT_VECTORS + index as u64 * 32) as *const u8,
				vector.as_mut_ptr(),
				vector.len(),
			)
		};
	}
	let mut zmms = [[0; 64]; 32];
	for (index, zmm) in zmms.iter_mut().enumerate() {
		// SAFETY: the generated snapshot wrote every ZMM slot in the shared mapping.
		unsafe {
			std::ptr::copy_nonoverlapping(
				(SHARED + SNAPSHOT_ZMMS + index as u64 * 64) as *const u8,
				zmm.as_mut_ptr(),
				zmm.len(),
			)
		};
	}
	let mut masks = [0; 7];
	for (index, mask) in masks.iter_mut().enumerate() {
		// SAFETY: the generated snapshot wrote every K-register slot in the shared mapping.
		*mask = unsafe { *((SHARED + SNAPSHOT_MASKS + index as u64 * 8) as *const u64) };
	}
	let mut memory = [0; MEMORY_BYTES];
	// SAFETY: the generated block's target buffer is within the shared page.
	unsafe {
		std::ptr::copy_nonoverlapping(
			(SHARED + MEMORY_BUFFER) as *const u8,
			memory.as_mut_ptr(),
			memory.len(),
		)
	};
	// SAFETY: this executable mapping is owned by this serialized test invocation.
	assert_eq!(unsafe { libc::munmap(executable, code_len as usize) }, 0);
	// SAFETY: this shared mapping is owned by this serialized test invocation.
	assert_eq!(unsafe { libc::munmap(shared, SHARED_BYTES) }, 0);
	// SAFETY: this far mapping is owned by this serialized test invocation.
	assert_eq!(unsafe { libc::munmap(far, mem::PAGE as usize) }, 0);
	// SAFETY: `addr32` is the low page mapped above for this serialized run.
	assert_eq!(unsafe { libc::munmap(addr32, mem::PAGE as usize) }, 0);
	(registers, flags, (vectors, zmms, masks), memory, rsp_before, rsp_after)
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
	if direction < 0 {
		bytes.push(0xfc); // cld, so the native shim returns with its caller's direction.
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
	// Seed every architectural AVX-512 register so native and translated runs start from the same
	// state. The snapshot suffix uses K1 as an all-lanes store mask.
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
fn seeded_native_state_matches_the_independent_model_and_translator_decode() {
	let corpus_seed = seed();
	for n in 0..iterations() {
		let mut rng = Rng(corpus_seed.wrapping_add(n as u64));
		let (bytes, initial, initial_flags, model_value, expected_flags, known_flags) = corpus(&mut rng);
		let map = executable(&bytes);
		// SAFETY: the mapping is executable, ends in `ret`, and the generated block touches only
		// RAX and architectural flags.
		// SAFETY: `map` is an executable, ret-terminated corpus mapping.
		let (value, flags) = unsafe { native(map.as_ptr(), initial, initial_flags) };
		assert_eq!(value, model_value, "native RAX seed {corpus_seed} iteration {n}");
		assert_eq!(flags & known_flags, expected_flags & known_flags, "RFLAGS seed {corpus_seed} iteration {n}");
		let (translated_registers, translated_flags, _, _, translated_ir, expected_ir) =
			translated_execution(&bytes, initial, initial_flags);
		assert_eq!(translated_registers[0], value, "translated RAX seed {corpus_seed} iteration {n}");
		assert_eq!(translated_flags & known_flags, flags & known_flags, "translated RFLAGS seed {corpus_seed} iteration {n}");

		let rip = map.as_ptr() as u64;
		let jit = translate_metadata(&bytes, rip);
		let info = &jit.infos[0];
		let mut decoder = Decoder::with_ip(64, &bytes, rip, DecoderOptions::NONE);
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
		assert_eq!(translated_ir, expected_ir, "translated Ir seed {corpus_seed} iteration {n}");
		assert_eq!(info.flow, Flow::Return);
		assert!(info.events >= 1, "return stack event seed {n}");
	}
}

#[test]
fn seeded_full_architectural_state_matches_native_and_translated_execution() {
	if !std::arch::is_x86_feature_detected!("avx2") {
		eprintln!("swole oracle: skipping AVX2 full-state corpus, host lacks avx2");
		return;
	}
	let corpus_seed = seed();
	for n in 0..iterations().min(8) {
		let mut rng = Rng(corpus_seed.wrapping_add(0x1000 + n as u64));
		let bytes = all_gpr_seeded_block(&mut rng);
		let (native, native_flags, native_vectors, _, rsp_before, _rsp_after) = native_snapshot(&bytes, 0, 0x202);
		let (translated, translated_flags, translated_vectors, _, translated_ir, expected_ir) = translated_execution(&bytes, 0, 0x202);
		assert_eq!(translated_ir, expected_ir, "full-state simulated Ir seed {corpus_seed} iteration {n}");
		assert_hardware_ir(&bytes, 0x202, translated_ir, &format!("full-state corpus {n}"));
		for register in 0..16 {
			if register != state::reg::RSP {
				assert_eq!(translated[register], native[register], "GPR {register} seed {corpus_seed} iteration {n}");
			}
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "oracle");
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "RFLAGS seed {corpus_seed} iteration {n}");
		assert_eq!(translated_vectors.0, native_vectors.0, "vector state seed {corpus_seed} iteration {n}");
	}
}

#[test]
fn rep_string_families_match_native_memory_and_state() {
	let cases = [
		("movs-forward", [0xf3, 0xa4], 1, 8, false),
		("movs-backward", [0xf3, 0xa4], -1, 8, false),
		("stos-zero", [0xf3, 0xaa], 1, 0, false),
		("scas-early-exit", [0xf3, 0xae], 1, 8, true),
		("cmps-forward", [0xf3, 0xa6], 1, 8, false),
	];
	for (name, instruction, direction, count, early_exit) in cases {
		let bytes = rep_block(instruction, direction, count, early_exit);
		let (native, native_flags, native_vectors, native_memory, rsp_before, _rsp_after) = native_snapshot(&bytes, 0, 0x202);
		let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, _) = translated_execution(&bytes, 0, 0x202);
		assert_eq!(translated_ir, expected_rep_ir(&bytes, count, early_exit), "{name} simulated Ir");
		for register in 0..16 {
			if register != state::reg::RSP {
				assert_eq!(translated[register], native[register], "{name} GPR {register}");
			}
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, name);
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "{name} flags");
		assert_eq!(translated_vectors.0, native_vectors.0, "{name} vectors");
		assert_eq!(translated_memory, native_memory, "{name} target memory");
	}
}

#[test]
fn avx2_gather_and_masked_memory_families_match_native() {
	if !std::arch::is_x86_feature_detected!("avx2") {
		eprintln!("swole oracle: skipping AVX2 gather/masked corpus, host lacks avx2");
		return;
	}
	let mut rng = Rng(seed().wrapping_add(0x3000));
	for family in 0..3 {
		let bytes = vector_family_block(family, &mut rng);
		let (native, native_flags, native_vectors, native_memory, rsp_before, _rsp_after) = native_snapshot(&bytes, 0, 0x202);
		let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, _) = translated_execution(&bytes, 0, 0x202);
		assert_hardware_ir(&bytes, 0x202, translated_ir, &format!("vector family {family}"));
		for register in 0..16 {
			if register != state::reg::RSP {
				assert_eq!(translated[register], native[register], "vector family {family} GPR {register}");
			}
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "oracle");
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "vector family {family} flags");
		assert_eq!(translated_vectors.0, native_vectors.0, "vector family {family} vectors");
		assert_eq!(translated_memory, native_memory, "vector family {family} memory");
	}
}

#[test]
fn avx512_masked_gather_scatter_family_matches_native() {
	if !(std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")) {
		eprintln!("swole oracle: skipping AVX-512 family, host lacks avx512f or avx512bw");
		return;
	}
	let corpus_seed = seed().wrapping_add(0x5000);
	let mut rng = Rng(corpus_seed);
	let bytes = avx512_vector_family_block(&mut rng, 0x1111_2222_3333_4444);
	let (native, native_flags, native_vectors, native_memory, rsp_before, _rsp_after) =
		native_snapshot(&bytes, 0, 0x202);
	let ((translated, translated_flags, translated_vectors, translated_memory, translated_ir, _), trace_hash) =
		translated_execution_with_trace(&bytes, 0, 0x202);
	let mut alternate_rng = Rng(corpus_seed);
	let alternate = avx512_vector_family_block(&mut alternate_rng, 0xaaaa_bbbb_cccc_dddd);
	let (_, alternate_trace_hash) = translated_execution_with_trace(&alternate, 0, 0x202);
	assert_ne!(trace_hash, 0, "AVX-512 oracle must capture a non-empty translated trace");
	assert_eq!(trace_hash, alternate_trace_hash, "AVX-512 trace addresses must not depend on guest rcx");
	assert_hardware_ir(&bytes, 0x202, translated_ir, "AVX-512 vector family");
	for register in 0..16 {
		if register != state::reg::RSP {
			assert_eq!(translated[register], native[register], "AVX-512 GPR {register}");
		}
	}
	assert_rsp_delta(
		translated[state::reg::RSP],
		native[state::reg::RSP],
		rsp_before,
		"AVX-512 vector family",
	);
	assert_eq!(
		translated_flags & ARCH_FLAGS,
		native_flags & ARCH_FLAGS,
		"AVX-512 flags"
	);
	assert_eq!(translated_vectors.0, native_vectors.0, "AVX-512 vector state");
	for (index, (translated_zmm, native_zmm)) in translated_vectors.1.iter().zip(native_vectors.1.iter()).enumerate() {
		assert_eq!(translated_zmm, native_zmm, "AVX-512 ZMM{index}");
	}
	assert_eq!(translated_vectors.2, native_vectors.2, "AVX-512 K state");
	assert_eq!(translated_memory, native_memory, "AVX-512 memory");
}

#[test]
fn avx512_narrow_high_register_and_compact_forms_match_native() {
	if !(std::arch::is_x86_feature_detected!("avx512f") && std::arch::is_x86_feature_detected!("avx512bw")) {
		eprintln!("swole oracle: skipping AVX-512 narrow/compact corpus, host lacks avx512f or avx512bw");
		return;
	}
	let bytes = avx512_layout_family_block();
	let (native, native_flags, native_vectors, native_memory, rsp_before, _) = native_snapshot(&bytes, 0, 0x202);
	let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, expected_ir) = translated_execution(&bytes, 0, 0x202);
	assert_eq!(translated_ir, expected_ir, "AVX-512 narrow/compact simulated Ir");
	for register in 0..16 {
		if register != state::reg::RSP {
			assert_eq!(translated[register], native[register], "AVX-512 narrow/compact GPR {register}");
		}
	}
	assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "AVX-512 narrow/compact");
	assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "AVX-512 narrow/compact flags");
	for (index, (translated_zmm, native_zmm)) in translated_vectors.1.iter().zip(native_vectors.1.iter()).enumerate() {
		if translated_zmm != native_zmm {
			eprintln!("ZMM{index} differs");
			assert_eq!(translated_zmm, native_zmm, "AVX-512 narrow/compact ZMM{index}");
		}
	}
	assert_eq!(translated_vectors.2, native_vectors.2, "AVX-512 narrow/compact K state");
	assert_eq!(translated_memory, native_memory, "AVX-512 narrow/compact memory");
}

#[test]
fn flag_readers_writers_and_high8_rip_accesses_match_native() {
	let bytes = flag_and_high8_block();
	for initial_flags in [0x202, 0x203] {
		let (native, native_flags, native_vectors, native_memory, rsp_before, _rsp_after) = native_snapshot(&bytes, 0, initial_flags);
		let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, _expected_ir) =
			translated_execution(&bytes, 0, initial_flags);
		let skipped = u64::from(initial_flags == 0x202);
		assert_eq!(
			translated_ir + skipped,
			decoded_instruction_count(&bytes, GUEST),
			"flag/high8 executed Ir flags {initial_flags:#x}"
		);
		assert_hardware_ir(&bytes, initial_flags, translated_ir, &format!("flag/high8 flags {initial_flags:#x}"));
		for register in 0..16 {
			if register != state::reg::RSP {
				assert_eq!(translated[register], native[register], "flag/high8 GPR {register} flags {initial_flags:#x}");
			}
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "oracle");
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "flag/high8 flags {initial_flags:#x}");
		assert_eq!(translated_vectors.0, native_vectors.0, "flag/high8 vectors {initial_flags:#x}");
		assert_eq!(translated_memory, native_memory, "flag/high8 memory {initial_flags:#x}");
	}
}

#[test]
fn indirect_control_flow_and_ret_imm_match_native() {
	for kind in 0..4 {
		let bytes = control_flow_block(kind);
		let (native, native_flags, native_vectors, native_memory, rsp_before, _rsp_after) = native_snapshot(&bytes, 0, 0x202);
		let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, _) = translated_execution(&bytes, 0, 0x202);
		assert_eq!(translated_ir, control_flow_expected_ir(kind), "control flow {kind} executed Ir");
		assert_hardware_ir(&bytes, 0x202, translated_ir, &format!("control flow {kind}"));
		for register in 0..16 {
			if register != state::reg::RSP {
				assert_eq!(translated[register], native[register], "control flow {kind} GPR {register}");
			}
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, &format!("control flow {kind}"));
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "control flow {kind} flags");
		assert_eq!(translated_vectors.0, native_vectors.0, "control flow {kind} vectors");
		assert_eq!(translated_memory, native_memory, "control flow {kind} memory");
	}
}

#[test]
fn prefixed_counter_branches_match_native_and_translated_state() {
	for kind in 0..6 {
		let (bytes, expected) = prefixed_counter_branch_block(kind);
		let native = native_snapshot(&bytes, 0, 0x202);
		let translated = translated_execution(&bytes, 0, 0x202);
		assert_eq!(translated.0[state::reg::RAX], native.0[state::reg::RAX], "counter branch {kind} RAX");
		assert_eq!(native.0[state::reg::RAX], u64::from(expected), "counter branch {kind} fixture");
		assert_eq!(translated.1 & ARCH_FLAGS, native.1 & ARCH_FLAGS, "counter branch {kind} flags");
	}
}

#[test]
fn address_size_and_fs_relative_memory_match_native_and_translated() {
	for (name, bytes) in [("address-size-32", address_size_32_block()), ("fs-relative", fs_relative_block())] {
		let (native, native_flags, native_vectors, native_memory, rsp_before, _) = native_snapshot(&bytes, 0, 0x202);
		let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, expected_ir) = translated_execution(&bytes, 0, 0x202);
		assert_eq!(translated_ir, expected_ir, "{name} simulated Ir");
		if name == "address-size-32" {
			for register in 0..16 {
				if register != state::reg::RSP {
					assert_eq!(translated[register], native[register], "{name} GPR {register}");
				}
			}
		} else {
			assert_eq!(translated[state::reg::RBX], native[state::reg::RBX], "{name} loaded value");
		}
		assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, name);
		assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "{name} flags");
		assert_eq!(translated_vectors.0, native_vectors.0, "{name} vector state");
		if name == "fs-relative" {
			for (index, (&translated_byte, &native_byte)) in translated_memory.iter().zip(native_memory.iter()).enumerate() {
				if (0x20..0x28).contains(&index) {
					continue;
				}
				assert_eq!(translated_byte, native_byte, "{name} memory byte {index}");
			}
		} else {
			assert_eq!(translated_memory, native_memory, "{name} memory");
		}
	}
}

#[test]
fn translated_counts_check_data_and_branch_dimensions_independently() {
	let (_, counts) = translated_execution_with_counts(&independent_count_block(), 0, 0x202);
	assert_eq!(counts, [3, 2, 1, 1], "read/write/conditional/indirect counts");
	let (_, control_counts) = translated_execution_with_counts(&control_flow_block(0), 0, 0x202);
	assert_eq!(control_counts[0..3], [2, 1, 0], "indirect call stack read/write counts");
	assert_eq!(control_counts[3], 1, "indirect call count");
}

#[test]
fn relocated_rip_access_executes_and_restores_borrowed_register() {
	let bytes = far_rip_block();
	let (native, native_flags, native_vectors, native_memory, rsp_before, _) = native_snapshot(&bytes, 0, 0x202);
	let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, expected_ir) =
		translated_execution(&bytes, 0, 0x202);
	assert_eq!(translated_ir, expected_ir, "far RIP simulated Ir");
	assert_hardware_ir(&bytes, 0x202, translated_ir, "far RIP");
	for register in 0..16 {
		if register != state::reg::RSP {
			assert_eq!(translated[register], native[register], "far RIP GPR {register}");
		}
	}
	assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "far RIP");
	assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "far RIP flags");
	assert_eq!(translated_vectors.0, native_vectors.0, "far RIP vectors");
	assert_eq!(translated_memory, native_memory, "far RIP memory");
	assert_eq!(translated[state::reg::RBX], FAR_VALUE, "far RIP loaded value");
}

#[test]
fn self_modifying_code_crosses_the_wx_transition() {
	let bytes = smc_block();
	let (native, native_flags, native_vectors, native_memory, rsp_before, _) = native_snapshot_writable_code(&bytes, 0, 0x202);
	let (translated, translated_flags, translated_vectors, translated_memory, translated_ir, expected_ir) =
		translated_execution_writable_code(&bytes, 0, 0x202);
	let expected = deterministic_prefix_ir() + 10;
	assert_eq!(expected_ir + 2, expected, "SMC static body plus second target execution");
	assert_eq!(translated_ir, expected, "SMC executed Ir");
	assert_hardware_ir_with_protection(
		&bytes,
		0x202,
		translated_ir,
		"SMC",
		libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
	);
	for register in 0..16 {
		if register != state::reg::RSP {
			assert_eq!(translated[register], native[register], "SMC GPR {register}");
		}
	}
	assert_rsp_delta(translated[state::reg::RSP], native[state::reg::RSP], rsp_before, "SMC");
	assert_eq!(translated_flags & ARCH_FLAGS, native_flags & ARCH_FLAGS, "SMC flags");
	assert_eq!(translated_vectors.0, native_vectors.0, "SMC vectors");
	assert_eq!(translated_memory, native_memory, "SMC memory");
	assert_eq!(translated[state::reg::RAX], 2, "SMC retranslated result");
}


#[test]
fn relocated_rip_high8_and_control_flow_families_are_translated() {
	let mut near_cache = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).expect("map near translation cache");
	let near_rip = near_cache.as_mut_ptr() as u64;
	let near_target = near_rip + 0x200;
	let mut near = Vec::from(rip_byte(0x8a, near_target, near_rip)); // mov ah,[rip+target]
	near.push(0xc3);
	let mut near_jit = Jit::new(near_rip);
	assert!(near_jit.translate(near_rip, near_rip, 1, &near, None).expect("translate near RIP access").is_some());

	let rip = state::ANON + 0x100_000;
	let target = rip + 0x200_000;
	let mut relocated = Vec::from(rip_byte(0x8a, target, rip)); // mov ah,[rip+target]
	relocated.push(0xc3);
	let jit = translate_metadata(&relocated, rip);
	assert!(jit.test_points().any(|point| point.undo.regs.iter().flatten().next().is_some()));
	assert_eq!(jit.infos[0].flow, Flow::Return);

	for (bytes, flow) in [
		(vec![0xc2, 8, 0], Flow::Return), // ret imm16
		(vec![0xff, 0xd0], Flow::Call),
		(vec![0xff, 0xe0], Flow::IndirectJump),
	] {
		let jit = translate_metadata(&bytes, GUEST);
		assert_eq!(jit.infos[0].flow, flow, "control flow bytes {bytes:02x?}");
	}

	// A write to the executable page is the W^X transition boundary. The dispatcher tests cover
	// the host reprotection and invalidation, while this corpus keeps the self-modifying shape in
	// the same seeded instruction inventory.
	let smc = [0x89, 0x05, 0, 0, 0, 0, 0xc3]; // mov [rip],eax; ret
	let mut decoder = Decoder::with_ip(64, &smc, rip, DecoderOptions::NONE);
	assert_eq!(decoder.decode().mnemonic(), iced_x86::Mnemonic::Mov);
}

#[test]
fn translated_real_guest_faults_recover_architectural_state() {
	for signal in [libc::SIGSEGV, libc::SIGFPE, libc::SIGILL] {
		let native = native_fault_execution(signal);
		let recovered = translated_fault_execution(signal);
		assert_eq!(&recovered[..17], &native[..17], "recovered guest GPRs for signal {signal}");
		assert_eq!(recovered[17] & ARCH_FLAGS, native[17] & ARCH_FLAGS, "recovered guest RFLAGS for signal {signal}");
		assert_eq!(recovered[0], fault_block(signal).1, "recovered guest RIP for signal {signal}");
		assert_eq!(recovered[1 + state::reg::RAX], 0x1122_3344_5566_7788, "recovered RAX for signal {signal}");
		assert_eq!(recovered[1 + state::reg::RBX], 0x8877_6655_4433_2211, "recovered RBX for signal {signal}");
		assert_eq!(recovered[17] & ARCH_FLAGS, native[17] & ARCH_FLAGS, "recovered RFLAGS for signal {signal}");
	}
}

#[test]
fn translated_faults_recover_call_return_jump_and_rep_points() {
	for path in [FaultPath::Call, FaultPath::IndirectCall, FaultPath::Return, FaultPath::IndirectJump, FaultPath::Rep] {
		let block = control_flow_fault_block(path);
		let native = native_fault_execution_with_block(libc::SIGSEGV, block.clone());
		let recovered = translated_fault_execution_with_block(libc::SIGSEGV, block.clone());
		assert_eq!(&recovered[..17], &native[..17], "recovered GPRs for {path:?}");
		assert_eq!(recovered[17] & ARCH_FLAGS, native[17] & ARCH_FLAGS, "recovered RFLAGS for {path:?}");
		assert_eq!(recovered[0], block.1, "recovered RIP for {path:?}");
	}
}

#[cfg(target_os = "linux")]
fn assert_hardware_ir(bytes: &[u8], flags: u64, expected_ir: u64, label: &str) {
	match perf_instruction_delta(bytes, flags) {
		Ok(Some(instructions)) => assert_eq!(instructions, expected_ir, "{label}: hardware instructions:u versus simulated Ir"),
		Ok(None) => eprintln!("swole oracle: skipping instructions:u parity for {label}, perf_event_open unavailable"),
		Err(err) => panic!("{label}: perf_event_open instructions:u measurement failed after opening: {err}"),
	}
}

#[cfg(target_os = "linux")]
fn assert_hardware_ir_with_protection(bytes: &[u8], flags: u64, expected_ir: u64, label: &str, protection: i32) {
	match perf_instruction_delta_with_protection(bytes, flags, protection) {
		Ok(Some(instructions)) => assert_eq!(instructions, expected_ir, "{label}: hardware instructions:u versus simulated Ir"),
		Ok(None) => eprintln!("swole oracle: skipping instructions:u parity for {label}, perf_event_open unavailable"),
		Err(err) => panic!("{label}: perf_event_open instructions:u measurement failed after opening: {err}"),
	}
}


#[cfg(not(target_os = "linux"))]
fn assert_hardware_ir(_bytes: &[u8], _flags: u64, _expected_ir: u64, _label: &str) {}

#[cfg(not(target_os = "linux"))]
fn assert_hardware_ir_with_protection(_bytes: &[u8], _flags: u64, _expected_ir: u64, _label: &str, _protection: i32) {}

#[cfg(target_os = "linux")]
#[test]
fn hardware_instructions_user_counter_matches_simulated_ir_when_available() {
	let mut rng = Rng(seed());
	let (bytes, ..) = corpus(&mut rng);
	let (_, _, _, _, simulated_ir, _) = translated_execution(&bytes, 0, 0x202);
	assert_hardware_ir(&bytes, 0x202, simulated_ir, "arithmetic corpus");
}

#[test]
fn translated_flag_readers_cover_equal_and_unequal_comparisons() {
	let cases: [(&[u8], u64); 4] = [
		(&[0xb8, 42, 0, 0, 0, 0x3d, 42, 0, 0, 0, 0x0f, 0x94, 0xc0, 0xc3], 1),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 41, 0, 0, 0, 0x0f, 0x94, 0xc0, 0xc3], 0),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 41, 0, 0, 0, 0x0f, 0x95, 0xc0, 0xc3], 1),
		(&[0xb8, 42, 0, 0, 0, 0x3d, 42, 0, 0, 0, 0x0f, 0x95, 0xc0, 0xc3], 0),
	];
	for (bytes, expected) in cases {
		let map = executable(bytes);
		// SAFETY: `map` is an executable, ret-terminated corpus mapping.
		let (native_value, _) = unsafe { native(map.as_ptr(), 0, 0x202) };
		let (translated_registers, _, _, _, _, _) = translated_execution(bytes, 0, 0x202);
		assert_eq!(native_value & 0xff, expected);
		assert_eq!(translated_registers[0], native_value);
	}
}

#[test]
fn translated_register_snapshot_covers_every_general_register() {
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
	let (translated, _, _, _, _, _) = translated_execution(&bytes, 0, 0x202);
	for register in 0..16 {
		if register != 4 {
			assert_eq!(translated[register], expected[register], "translated register {register}");
		}
	}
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
	for (bytes, expectation) in corpus {
		let map = executable(bytes);
		let rip = map.as_ptr() as u64;
		let jit = translate_metadata(bytes, rip);
		let points: Vec<_> = jit.test_points().copied().collect();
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
