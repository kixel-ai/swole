//! Disposable workloads for the SwoleSim cycle-model spike.

use std::hint::black_box;

use swole::bench;

const N: u64 = 4096;

#[inline(never)]
fn add_chain_kernel() -> u64 {
	let mut x = black_box(1u64);
	for _ in 0..N {
		x = black_box(x.wrapping_add(1));
	}
	x
}

#[bench(items = N)]
fn add_chain() -> u64 {
	add_chain_kernel()
}

#[inline(never)]
fn add_ilp_kernel() -> u64 {
	let (mut a, mut b, mut c, mut d) = (1u64, 2u64, 3u64, 4u64);
	for _ in 0..N {
		a = black_box(a.wrapping_add(1));
		b = black_box(b.wrapping_add(1));
		c = black_box(c.wrapping_add(1));
		d = black_box(d.wrapping_add(1));
	}
	a ^ b ^ c ^ d
}

#[bench(items = N)]
fn add_ilp() -> u64 {
	add_ilp_kernel()
}

#[inline(never)]
fn div_chain_kernel() -> u64 {
	let mut x = black_box(0x7fff_ffff_ffff_ffffu64);
	let divisor = black_box(3u64);
	for _ in 0..N {
		x = black_box(x / divisor + 1);
	}
	x
}

#[bench(items = N)]
fn div_chain() -> u64 {
	div_chain_kernel()
}

#[inline(never)]
fn pointer_chase_kernel() -> u64 {
	let mut next = [0usize; 4096];
	for (i, slot) in next.iter_mut().enumerate() {
		*slot = (i * 1973) & 4095;
	}
	let mut index = 0usize;
	for _ in 0..N {
		index = black_box(next[index]);
	}
	index as u64
}

#[bench(items = N)]
fn pointer_chase() -> u64 {
	pointer_chase_kernel()
}

#[target_feature(enable = "avx2")]
unsafe fn avx2_kernel() -> u64 {
	use std::arch::x86_64::{__m256i, _mm256_add_epi64, _mm256_set1_epi64x, _mm256_storeu_si256};

	let mut x: __m256i = _mm256_set1_epi64x(1);
	let one = _mm256_set1_epi64x(1);
	for _ in 0..N {
		x = _mm256_add_epi64(x, one);
	}
	let mut out = [0i64; 4];
	// SAFETY: `out` is four contiguous i64 values, exactly the width of `x`.
	unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), x) };
	out.iter().fold(0, |sum, value| sum ^ *value as u64)
}

#[bench(items = N)]
fn avx2() -> u64 {
	// SAFETY: the benchmark runs only on this x86-64 host, whose AVX2 feature is required by
	// the spike command. The production simulator still refuses unsupported guest features.
	unsafe { avx2_kernel() }
}

fn main() {
	swole::main();
}
