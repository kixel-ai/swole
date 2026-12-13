//! Callgrind's client requests, from valgrind/callgrind.h, which SwoleSim serves.

const BASE: u64 = (b'C' as u64) << 24 | (b'T' as u64) << 16;
pub const DUMP_STATS_AT: u64 = BASE + 3;
pub const ZERO_STATS: u64 = BASE + 1;
pub const START_INSTRUMENTATION: u64 = BASE + 4;
pub const STOP_INSTRUMENTATION: u64 = BASE + 5;

/// A client request: Valgrind's magic preamble, a no-op on the CPU, then the request.
pub fn request(code: u64, arg: u64) {
	let args = [code, arg, 0, 0, 0, 0];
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
