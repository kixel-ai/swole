//! Benchmarks whose measured call reads the CPU's clock or randomness through its own
//! instruction, which `sim` refuses, since emulating it would count the handler's instructions.

#[cfg(target_arch = "x86_64")]
#[swole::bench]
fn clock() -> u64 {
	let (lo, hi): (u32, u32);
	// SAFETY: rdtsc only writes edx:eax.
	unsafe { std::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
	u64::from(hi) << 32 | u64::from(lo)
}

#[cfg(target_arch = "x86_64")]
#[swole::bench]
fn random() -> u64 {
	let value: u64;
	// SAFETY: rdrand writes its register and the flags alone; a failed read returns zero.
	unsafe { std::arch::asm!("rdrand {v}", v = out(reg) value, options(nomem, nostack)) };
	value
}

fn main() {
	swole::main();
}
