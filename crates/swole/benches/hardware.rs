//! Benchmarks whose setup reads the CPU's clock and randomness through its own instructions,
//! which `sim` answers with pinned values, and whose spins follow what it read, so a host value
//! would move their counts; the setup also raises a `SIGILL` of its own, which its own handler
//! must still get, through glibc's `sigaction`, so they build on
//! x86_64 and ARM64 Linux alone.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod cpu {
	use std::arch::asm;

	/// The interrupted rip: gregs[16] of x86_64's `ucontext_t`.
	pub const PC: usize = 40 + 16 * 8;
	/// The length of `ud2`.
	pub const UNDEFINED: u64 = 2;

	/// # Safety
	/// A `SIGILL` handler must step past the instruction.
	pub unsafe fn undefined() -> u64 {
		// SAFETY: as the caller promises.
		unsafe { asm!("ud2", options(nomem, nostack)) };
		0
	}

	pub fn drawn() -> u64 {
		let (first, (second, aux)) = (rdtsc(), rdtscp());
		assert!(second > first, "the time-stamp counter went back");
		first ^ second ^ aux ^ rdrand() ^ rdrand_word() ^ rdseed()
	}

	fn rdtsc() -> u64 {
		let (lo, hi): (u32, u32);
		// SAFETY: rdtsc only writes edx:eax.
		unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
		u64::from(hi) << 32 | u64::from(lo)
	}

	/// The counter and `IA32_TSC_AUX`, the CPU identifier, which is not part of the counter.
	fn rdtscp() -> (u64, u64) {
		let (lo, hi, aux): (u32, u32, u32);
		// SAFETY: rdtscp only writes edx:eax and ecx.
		unsafe { asm!("rdtscp", out("eax") lo, out("edx") hi, out("ecx") aux, options(nomem, nostack)) };
		(u64::from(hi) << 32 | u64::from(lo), u64::from(aux))
	}

	/// `rdrand` into a 64-bit register, retried until it reports success through the carry flag.
	fn rdrand() -> u64 {
		loop {
			let (value, ok): (u64, u8);
			// SAFETY: rdrand writes its register and the flags alone.
			unsafe {
				asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok, options(nomem, nostack))
			};
			if ok == 1 {
				return value;
			}
		}
	}

	/// `rdrand` into r8's low 16 bits, prefixed `66 41`, which leaves the rest of r8 as it was.
	fn rdrand_word() -> u64 {
		loop {
			let mut r8: u64 = 0x1234_5678_9abc_0000;
			let ok: u8;
			// SAFETY: as in rdrand.
			unsafe { asm!("rdrand r8w", "setc {ok}", inout("r8") r8, ok = out(reg_byte) ok, options(nomem, nostack)) };
			assert_eq!(r8 >> 16, 0x1234_5678_9abc, "rdrand r8w wrote past r8w");
			if ok == 1 {
				return r8 & 0xffff;
			}
		}
	}

	/// `rdseed` into a 32-bit register, which clears its upper half.
	fn rdseed() -> u64 {
		loop {
			let mut value: u64 = u64::MAX;
			let ok: u8;
			// SAFETY: rdseed writes its register and the flags alone.
			unsafe {
				asm!("rdseed {v:e}", "setc {ok}", v = inout(reg) value, ok = out(reg_byte) ok, options(nomem, nostack))
			};
			assert_eq!(value >> 32, 0, "rdseed into a 32-bit register kept its upper half");
			if ok == 1 {
				return value;
			}
		}
	}
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
mod cpu {
	use std::arch::asm;

	/// The interrupted pc: ARM64's `ucontext_t` aligns its `mcontext_t` to 16 bytes, which holds
	/// the faulting address, x0 to x30, and sp before it.
	pub const PC: usize = 176 + 8 + 31 * 8 + 8;
	/// The length of `udf`.
	pub const UNDEFINED: u64 = 4;

	/// Also draws from `RNDR` and `RNDRRS`, each zero on a CPU without it, which traps too.
	///
	/// # Safety
	/// A `SIGILL` handler must step past each instruction.
	pub unsafe fn undefined() -> u64 {
		let (mut value, mut reseeded) = (0u64, 0u64);
		// SAFETY: as the caller promises. The reads write their registers and the flags alone.
		unsafe {
			asm!(
				"udf #0", "mrs {v}, s3_3_c2_c4_0", "mrs {r}, s3_3_c2_c4_1",
				v = inout(reg) value, r = inout(reg) reseeded, options(nomem, nostack),
			)
		};
		value ^ reseeded
	}

	pub fn drawn() -> u64 {
		let (first, second) = (cntvct(), cntvct());
		assert!(second >= first, "the virtual counter went back");
		first ^ second.rotate_left(1)
	}

	fn cntvct() -> u64 {
		let ticks: u64;
		// SAFETY: the barrier and the read only write the register.
		unsafe { asm!("isb", "mrs {t}, cntvct_el0", t = out(reg) ticks, options(nomem, nostack)) };
		ticks
	}
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
mod read {
	use std::ffi::c_void;
	use std::sync::atomic::{AtomicBool, Ordering};

	use super::cpu::{PC, UNDEFINED, undefined};

	/// glibc's `struct sigaction`, which x86_64 and ARM64 share.
	#[repr(C)]
	struct Sigaction {
		handler: usize,
		mask: [u64; 16],
		flags: u64,
		restorer: usize,
	}

	unsafe extern "C" {
		fn sigaction(sig: i32, act: *const Sigaction, old: *mut Sigaction) -> i32;
	}

	static RAISED: AtomicBool = AtomicBool::new(false);

	extern "C" fn skip(_: i32, _: *mut c_void, context: *mut c_void) {
		RAISED.store(true, Ordering::Relaxed);
		// SAFETY: the kernel hands an SA_SIGINFO handler its context, which holds the pc there.
		unsafe { *context.cast::<u8>().add(PC).cast::<u64>() += UNDEFINED };
	}

	/// Runs an undefined instruction of its own under a `SIGILL` handler of its own, which steps past it.
	pub fn raise() -> u64 {
		let act = Sigaction {
			handler: skip as extern "C" fn(i32, *mut c_void, *mut c_void) as usize,
			mask: [0; 16],
			flags: 4, // SA_SIGINFO
			restorer: 0,
		};
		let mut old = Sigaction {
			handler: 0,
			mask: [0; 16],
			flags: 0,
			restorer: 0,
		};
		// SAFETY: both point to live structs of the type glibc takes.
		assert_eq!(unsafe { sigaction(4, &act, &mut old) }, 0);
		// SAFETY: the handler just installed steps past it.
		let drawn = unsafe { undefined() };
		assert!(
			RAISED.swap(false, Ordering::Relaxed),
			"the process's own SIGILL handler never ran"
		);
		let mut ours = Sigaction {
			handler: 0,
			mask: [0; 16],
			flags: 0,
			restorer: 0,
		};
		// SAFETY: as above.
		assert_eq!(unsafe { sigaction(4, &old, &mut ours) }, 0);
		assert_eq!(ours.handler, act.handler, "sigaction reported another SIGILL handler");
		drawn
	}
}

/// How many times a case spins: what the reads returned, as a number under a thousand. It reads
/// the random number instructions without checking for them, which `sim` hides while it still
/// answers them, so natively an x86_64 CPU must have them.
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn drawn(case: u64) -> u64 {
	let n = read::raise();
	(n ^ cpu::drawn() ^ case) % 1000
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[swole::bench(args = [1, 2, 3, 4], setup = drawn)]
fn spun(n: &u64) -> u64 {
	(0..*n).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
