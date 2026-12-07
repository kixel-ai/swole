//! Benchmarks whose setup reads the CPU's clock and randomness through its own instructions,
//! which `sim` patches out and answers with fixed values, and whose spins follow what it read, so
//! a host value would move their counts; the setup also raises a `SIGILL` of its own, which its
//! own handler must still get, through glibc's `sigaction`, so they build on x86_64 Linux alone.
//! One spins only when it sees the RDRAND mask `sim` sets.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod read {
	use std::arch::asm;
	use std::ffi::c_void;
	use std::sync::atomic::{AtomicBool, Ordering};

	pub fn rdtsc() -> u64 {
		let (lo, hi): (u32, u32);
		// SAFETY: rdtsc only writes edx:eax.
		unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
		u64::from(hi) << 32 | u64::from(lo)
	}

	pub fn rdtscp() -> u64 {
		let (lo, hi, aux): (u32, u32, u32);
		// SAFETY: rdtscp only writes edx:eax and ecx.
		unsafe { asm!("rdtscp", out("eax") lo, out("edx") hi, out("ecx") aux, options(nomem, nostack)) };
		(u64::from(hi) << 32 | u64::from(lo)) ^ u64::from(aux)
	}

	/// `rdrand` into a 64-bit register, retried until it reports success through the carry flag.
	pub fn rdrand() -> u64 {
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
	pub fn rdrand_word() -> u64 {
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
	pub fn rdseed() -> u64 {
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

	/// glibc's `struct sigaction` on x86_64.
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
		// The interrupted rip, gregs[16] of x86_64's ucontext_t, past the two-byte ud2.
		// SAFETY: the kernel hands an SA_SIGINFO handler its context.
		unsafe { *context.cast::<u8>().add(40 + 16 * 8).cast::<u64>() += 2 };
	}

	/// Runs a `ud2` of its own under a `SIGILL` handler of its own, which steps past it.
	pub fn raise() {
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
		unsafe { asm!("ud2", options(nomem, nostack)) };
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
	}
}

/// How many times a case spins: what the reads returned, as a number under a thousand.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn drawn(case: u64) -> u64 {
	assert!(
		std::arch::is_x86_feature_detected!("rdrand") && std::arch::is_x86_feature_detected!("rdseed"),
		"this fixture needs a CPU with rdrand and rdseed"
	);
	read::raise();
	let (first, second) = (read::rdtsc(), read::rdtscp());
	assert!(second > first, "the time-stamp counter went back");
	let n = first ^ second ^ read::rdrand() ^ read::rdrand_word() ^ read::rdseed();
	(n ^ case) % 1000
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[swole::bench(args = [1, 2, 3, 4], setup = drawn)]
fn spun(n: &u64) -> u64 {
	(0..*n).map(std::hint::black_box).sum()
}

/// One spin when the process sees the OpenSSL-family RDRAND mask sim sets, none otherwise.
fn masked() -> u64 {
	u64::from(std::env::var_os("OPENSSL_ia32cap").is_some_and(|value| value == "~0x4000000000000000"))
}

#[swole::bench(setup = masked)]
fn mask(n: &u64) -> u64 {
	(0..*n * 1000).map(std::hint::black_box).sum()
}

fn main() {
	swole::main();
}
