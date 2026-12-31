//! SPIKE: kernels with one known bottleneck each, in assembly so every build runs the same
//! instructions, for comparing cycle estimates against `cycles:u`.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod kernels {
	use std::arch::asm;

	use swole::{bench, black_box};

	/// Runs `$body` `$n` times over the named registers.
	macro_rules! kernel {
		($name:ident, $n:expr, $($body:literal),+ $(; $($regs:tt)*)?) => {
			#[bench]
			fn $name() -> u64 {
				let mut n: u64 = black_box($n);
				// SAFETY: the body only touches the registers it declares.
				unsafe {
					asm!("mov eax, 7", "mov ecx, 3", "mov r8d, 5", "mov r9d, 9", "mov r10d, 11", "mov r11d, 13", "mov edi, 17",
						// Every lane 1.5, so no operation meets a subnormal.
						"vpcmpeqd xmm15, xmm15, xmm15", "vpsllq xmm15, xmm15, 54", "vpsrlq xmm15, xmm15, 2",
						"vmovdqa xmm0, xmm15", "vmovdqa xmm1, xmm15", "vmovdqa xmm2, xmm15", "vmovdqa xmm3, xmm15",
						".p2align 6", "2:", $($body,)+ "dec {n}", "jnz 2b",
						n = inout(reg) n, out("rax") _, out("rcx") _, out("rdx") _, out("rdi") _, out("r8") _, out("r9") _,
						out("r10") _, out("r11") _, out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
						out("xmm15") _, options(nomem, nostack));
				}
				n
			}
		};
	}

	// Latency chains against the same operations made independent.
	kernel!(add_chain, 8192, "add rax, rdi", "add rax, rdi", "add rax, rdi", "add rax, rdi");
	kernel!(add_ilp, 8192, "add rax, rdi", "add rcx, rdi", "add r8, rdi", "add r9, rdi");
	// Golden Cove and later fold immediate adds at rename, which the reference core does not.
	kernel!(add_immediate, 8192, "add rax, 1", "add rax, 1", "add rax, 1", "add rax, 1");
	kernel!(mul_chain, 8192, "imul rax, rax, 3", "imul rax, rax, 3");
	kernel!(mul_ilp, 8192, "imul rax, rax, 3", "imul rcx, rcx, 3");
	kernel!(div_chain, 4096, "xor edx, edx", "add rax, 0x12345678", "div rcx");
	kernel!(shift_for_div, 4096, "add rax, 0x12345678", "shr rax, 3");
	kernel!(fp_chain, 8192, "vaddsd xmm0, xmm0, xmm15", "vaddsd xmm0, xmm0, xmm15", "vaddsd xmm0, xmm0, xmm15", "vaddsd xmm0, xmm0, xmm15");
	kernel!(fp_ilp, 8192, "vaddsd xmm0, xmm0, xmm15", "vaddsd xmm1, xmm1, xmm15", "vaddsd xmm2, xmm2, xmm15", "vaddsd xmm3, xmm3, xmm15");
	kernel!(fma_chain, 8192, "vfmadd231sd xmm0, xmm0, xmm15", "vfmadd231sd xmm0, xmm0, xmm15");
	kernel!(fpdiv_chain, 4096, "vdivsd xmm0, xmm15, xmm0");
	kernel!(aes_chain, 8192, "vaesenc xmm0, xmm0, xmm15", "vaesenc xmm0, xmm0, xmm15", "vaesenc xmm0, xmm0, xmm15", "vaesenc xmm0, xmm0, xmm15");
	kernel!(aes_ilp, 8192, "vaesenc xmm0, xmm0, xmm15", "vaesenc xmm1, xmm1, xmm15", "vaesenc xmm2, xmm2, xmm15", "vaesenc xmm3, xmm3, xmm15");
	kernel!(sha_rounds, 8192, "sha256rnds2 xmm1, xmm2, xmm0", "sha256rnds2 xmm2, xmm1, xmm0");
	kernel!(carry_chain, 8192, "add rax, r8", "adc rcx, r9", "adc r10, r9", "adc r11, 0");

	const LINE: usize = 64;

	/// `lines` cache lines whose first word holds the byte offset of the next in a random cycle.
	fn chain(lines: usize) -> Vec<u64> {
		let mut order: Vec<usize> = (0..lines).collect();
		let mut x = 0x9e37_79b9_7f4a_7c15u64;
		for i in (1..lines).rev() {
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			order.swap(i, (x % (i as u64 + 1)) as usize);
		}
		let mut words = vec![0u64; lines * LINE / 8];
		for k in 0..lines {
			words[order[k] * LINE / 8] = (order[(k + 1) % lines] * LINE) as u64;
		}
		words
	}

	fn follow(words: &[u64], steps: u64) -> u64 {
		let mut at = 0u64;
		let mut n = steps;
		// SAFETY: every offset the chain holds is inside `words`.
		unsafe {
			asm!(".p2align 6", "2:", "mov {at}, [{p} + {at}]", "dec {n}", "jnz 2b",
				at = inout(reg) at, n = inout(reg) n, p = in(reg) words.as_ptr(), options(readonly, nostack));
		}
		at + n
	}

	/// The same loads, whose addresses a counter gives instead.
	fn stride(words: &[u64], steps: u64) -> u64 {
		let mask = (words.len() * 8 - 1) as u64;
		let mut sum = 0u64;
		let mut n = steps;
		// SAFETY: the mask keeps every offset inside `words`.
		unsafe {
			asm!("xor {i:e}, {i:e}", ".p2align 6", "2:", "add {sum}, [{p} + {i}]", "add {i}, 4160", "and {i}, {mask}",
				"dec {n}", "jnz 2b", sum = inout(reg) sum, i = out(reg) _, n = inout(reg) n, mask = in(reg) mask,
				p = in(reg) words.as_ptr(), options(readonly, nostack));
		}
		sum + n
	}

	// 16 KiB fits L1, 256 KiB the LL, and 32 MiB neither.
	#[bench(setup = || chain(256))]
	fn chase_l1(words: &[u64]) -> u64 {
		follow(words, 16384)
	}
	#[bench(setup = || chain(256))]
	fn loads_l1(words: &[u64]) -> u64 {
		stride(words, 16384)
	}
	#[bench(setup = || chain(4096))]
	fn chase_l2(words: &[u64]) -> u64 {
		follow(words, 32768)
	}
	#[bench(setup = || chain(4096))]
	fn loads_l2(words: &[u64]) -> u64 {
		stride(words, 32768)
	}
	#[bench(setup = || chain(1 << 19))]
	fn chase_mem(words: &[u64]) -> u64 {
		follow(words, 1 << 17)
	}
	#[bench(setup = || chain(1 << 19))]
	fn loads_mem(words: &[u64]) -> u64 {
		stride(words, 1 << 17)
	}

	/// A read-modify-write of one word, which waits on its own last store.
	#[bench(setup = || vec![0u64; 8])]
	fn store_forward(words: &mut [u64]) -> u64 {
		let mut n = 8192u64;
		// SAFETY: writes the slice's first word.
		unsafe {
			asm!(".p2align 6", "2:", "add qword ptr [{p}], 1", "dec {n}", "jnz 2b", n = inout(reg) n,
				p = in(reg) words.as_mut_ptr(), options(nostack));
		}
		n
	}

	fn random(len: usize) -> Vec<u32> {
		let mut x = 0x2545_f491_4f6c_dd1du64;
		(0..len)
			.map(|_| {
				x ^= x << 13;
				x ^= x >> 7;
				x ^= x << 17;
				(x >> 32) as u32
			})
			.collect()
	}

	// 1 MiB of random words, since Zen 5 learns a repeated sequence of 16 Ki.
	#[bench(setup = || random(1 << 18))]
	fn branch_random(words: &[u32]) -> u64 {
		let (mut sum, mut i) = (0u64, words.len());
		// SAFETY: `i` counts down from the slice's length.
		unsafe {
			asm!(".p2align 6", "2:", "mov {w:e}, [{p} + {i}*4 - 4]", "test {w:e}, {w:e}", "js 3f", "add {sum}, {w}", "3:",
				"dec {i}", "jnz 2b", w = out(reg) _, i = inout(reg) i, sum = inout(reg) sum, p = in(reg) words.as_ptr(),
				options(readonly, nostack));
		}
		sum + i as u64
	}
	#[bench(setup = || random(1 << 18))]
	fn branch_cmov(words: &[u32]) -> u64 {
		let (mut sum, mut i) = (0u64, words.len());
		// SAFETY: `i` counts down from the slice's length.
		unsafe {
			asm!("xor {z:e}, {z:e}", ".p2align 6", "2:", "mov {w:e}, [{p} + {i}*4 - 4]", "test {w:e}, {w:e}",
				"cmovs {w}, {z}", "add {sum}, {w}", "dec {i}", "jnz 2b", w = out(reg) _, z = out(reg) _,
				i = inout(reg) i, sum = inout(reg) sum, p = in(reg) words.as_ptr(), options(readonly, nostack));
		}
		sum + i as u64
	}

	/// Sums 16 KiB of words 16 times at one width: the same work in fewer instructions.
	macro_rules! sum {
		($name:ident, $feature:tt, $step:literal, $($body:literal),+) => {
			#[bench(args = std::is_x86_feature_detected!($feature).then_some(4096), setup = random)]
			fn $name(words: &[u32]) -> u64 {
				let mut laps = 16u64;
				// SAFETY: the host has the feature, and offsets stay inside the slice.
				unsafe {
					asm!("vpxor xmm0, xmm0, xmm0", "vpxor xmm1, xmm1, xmm1", "xor r8d, r8d", "xor r9d, r9d", "3:", "xor eax, eax",
						".p2align 6", "2:", $($body,)+ concat!("add rax, ", $step), "cmp rax, 16384", "jb 2b",
						"dec {laps}", "jnz 3b", "vzeroupper", laps = inout(reg) laps, p = in(reg) words.as_ptr(), out("rax") _,
						out("r8") _, out("r9") _, out("xmm0") _, out("xmm1") _, options(readonly, nostack));
				}
				laps
			}
		};
	}
	sum!(sum_scalar, "sse2", "4", "add r8d, [{p} + rax]");
	sum!(sum_scalar_unrolled, "sse2", "16", "add r8d, [{p} + rax]", "add r9d, [{p} + rax + 4]", "add r8d, [{p} + rax + 8]", "add r9d, [{p} + rax + 12]");
	sum!(sum_avx2, "avx2", "64", "vpaddd ymm0, ymm0, [{p} + rax]", "vpaddd ymm1, ymm1, [{p} + rax + 32]");
	sum!(sum_avx512, "avx512f", "128", "vpaddd zmm0, zmm0, [{p} + rax]", "vpaddd zmm1, zmm1, [{p} + rax + 64]");
	// A multiply chain per lane, which width does not shorten.
	sum!(mul_avx2, "avx2", "64", "vpmaddwd ymm0, ymm0, [{p} + rax]", "vpmaddwd ymm1, ymm1, [{p} + rax + 32]");
	sum!(mul_avx512, "avx512bw", "128", "vpmaddwd zmm0, zmm0, [{p} + rax]", "vpmaddwd zmm1, zmm1, [{p} + rax + 64]");
	sum!(perm_avx512, "avx512f", "128", "vpermd zmm0, zmm0, [{p} + rax]", "vpermd zmm0, zmm0, [{p} + rax + 64]");
}

fn main() {
	swole::main();
}
