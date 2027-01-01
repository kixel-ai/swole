//! Callgrind's client requests, from valgrind/callgrind.h, which SwoleSim serves.

const BASE: u64 = (b'C' as u64) << 24 | (b'T' as u64) << 16;
pub const DUMP_STATS_AT: u64 = BASE + 3;
pub const ZERO_STATS: u64 = BASE + 1;
pub const START_INSTRUMENTATION: u64 = BASE + 4;
pub const STOP_INSTRUMENTATION: u64 = BASE + 5;

/// A client request: Valgrind's magic preamble, a no-op on the CPU, then the request.
pub fn request(code: u64, arg: u64) {
	let args = [code, arg, 0, 0, 0, 0];
	#[cfg(target_arch = "aarch64")]
	// SAFETY: the rotations sum to 128, leaving x12 as it was, and `orr x10, x10, x10` changes
	// nothing; under SwoleSim, the request reads `args` and writes x3.
	unsafe {
		std::arch::asm!(
			"ror x12, x12, #3", "ror x12, x12, #13", "ror x12, x12, #51", "ror x12, x12, #61",
			"orr x10, x10, x10",
			in("x4") args.as_ptr(),
			inout("x3") 0u64 => _,
			options(nostack),
		);
	}
	#[cfg(target_arch = "x86_64")]
	// SAFETY: the rotations sum to 128, leaving rdi as it was, and `xchg rbx, rbx` changes
	// nothing; under SwoleSim, the request reads `args` and writes rdx.
	unsafe {
		std::arch::asm!(
			"rol rdi, 3", "rol rdi, 13", "rol rdi, 61", "rol rdi, 51", "xchg rbx, rbx",
			in("rax") args.as_ptr(),
			inout("rdx") 0u64 => _,
			options(nostack),
		);
	}
}
