//! Exact linear-space LCS diffing and multiset-overlap copy pairing pre-filter.
//!
//! Combines common prefix/suffix trimming, exact unique-token elimination, bounded linear-space
//! bidirectional Myers (`O((N+M)·D)` for small edit distances), and bit-parallel Hirschberg
//! (`O(N·M / 64)` time, `O(N + M)` space) so diffs up to [`DIFFED`] instructions stay fast and
//! bounded in memory even on completely unrelated functions while always computing a true longest
//! common subsequence.

use std::collections::HashMap;

use super::{Insn, Normal, Step};

/// The most instructions of either side's function a diff compares.
pub(super) const DIFFED: usize = 64_000;

/// Maximum half-edit-distance attempted with bidirectional Myers before switching to bit-parallel
/// Hirschberg. Solves diffs up to `2 * MYERS_BUDGET` edits in sub-millisecond time while capping
/// Myers work on unrelated functions.
const MYERS_BUDGET: usize = 512;

/// Exact longest common subsequence edits turning `a` into `b`.
pub(super) fn lcs(a: &[Insn], b: &[Insn]) -> Vec<Step> {
	let (n, m) = (a.len(), b.len());
	let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x.normal == y.normal).count();
	let suffix = a[prefix..]
		.iter()
		.rev()
		.zip(b[prefix..].iter().rev())
		.take_while(|(x, y)| x.normal == y.normal)
		.count();

	let mut steps = Vec::with_capacity(n.max(m));
	for i in 0..prefix {
		steps.push(Step::Same(i, i));
	}

	let a_mid = &a[prefix..n - suffix];
	let b_mid = &b[prefix..m - suffix];
	if !a_mid.is_empty() && !b_mid.is_empty() {
		let (a_ids, a_orig, b_ids, b_orig, alphabet) = intern_common(a_mid, b_mid);
		if !a_ids.is_empty() && !b_ids.is_empty() {
			let mut matches = Vec::new();
			let mut scratch = Scratch::new(alphabet);
			solve(&a_ids, &b_ids, 0, 0, true, &mut matches, &mut scratch);
			emit_steps(&mut steps, prefix, a_mid.len(), b_mid.len(), &matches, &a_orig, &b_orig);
		} else {
			for i in 0..a_mid.len() {
				steps.push(Step::Del(prefix + i));
			}
			for j in 0..b_mid.len() {
				steps.push(Step::Add(prefix + j));
			}
		}
	} else {
		for i in 0..a_mid.len() {
			steps.push(Step::Del(prefix + i));
		}
		for j in 0..b_mid.len() {
			steps.push(Step::Add(prefix + j));
		}
	}

	for k in 0..suffix {
		steps.push(Step::Same(n - suffix + k, m - suffix + k));
	}
	debug_assert!(valid_steps(&steps, a, b));
	steps
}

/// Exact resemblance matrix (`2 * lcs_len / (a.len() + b.len())`) for `was × is`, skipping any
/// pair whose `O(N + M)` multiset-overlap upper bound falls strictly below `min_resemblance`.
pub(super) fn pair_scores<'a>(was: &[&'a [Insn]], is: &[&'a [Insn]], min_resemblance: f64) -> Vec<Vec<f64>> {
	fn intern_side<'a>(dict: &mut HashMap<&'a Normal, u32>, insns: &'a [Insn]) -> (Vec<u32>, Vec<(u32, u32)>) {
		let mut ids = Vec::with_capacity(insns.len());
		let mut counts: HashMap<u32, u32> = HashMap::new();
		for insn in insns {
			let next = dict.len() as u32;
			let id = *dict.entry(&insn.normal).or_insert(next);
			ids.push(id);
			*counts.entry(id).or_default() += 1;
		}
		let mut freqs: Vec<(u32, u32)> = counts.into_iter().collect();
		freqs.sort_unstable_by_key(|&(id, _)| id);
		(ids, freqs)
	}
	let mut dict: HashMap<&'a Normal, u32> = HashMap::new();
	let was_interned: Vec<_> = was.iter().map(|s| intern_side(&mut dict, s)).collect();
	let is_interned: Vec<_> = is.iter().map(|s| intern_side(&mut dict, s)).collect();

	was_interned
		.iter()
		.map(|(a_ids, a_freqs)| {
			is_interned
				.iter()
				.map(|(b_ids, b_freqs)| {
					if a_ids.is_empty() || b_ids.is_empty() {
						return 0.0;
					}
					let denom = (a_ids.len() + b_ids.len()) as f64;
					let overlap = sorted_multiset_overlap(a_freqs, b_freqs);
					if 2.0 * overlap as f64 / denom < min_resemblance {
						return 0.0;
					}
					let same = lcs_len_ids(a_ids, b_ids);
					2.0 * same as f64 / denom
				})
				.collect()
		})
		.collect()
}

/// Exact multiset overlap `sum_t min(count_a[t], count_b[t])`, an upper bound on LCS length.
#[cfg(test)]
pub(super) fn multiset_overlap(a: &[Insn], b: &[Insn]) -> usize {
	let mut counts: HashMap<&Normal, usize> = HashMap::new();
	for insn in a {
		*counts.entry(&insn.normal).or_default() += 1;
	}
	let mut overlap = 0;
	for insn in b {
		if let Some(left) = counts.get_mut(&insn.normal)
			&& *left > 0
		{
			*left -= 1;
			overlap += 1;
		}
	}
	overlap
}

fn sorted_multiset_overlap(a: &[(u32, u32)], b: &[(u32, u32)]) -> usize {
	let (mut i, mut j, mut overlap) = (0, 0, 0usize);
	while i < a.len() && j < b.len() {
		match a[i].0.cmp(&b[j].0) {
			std::cmp::Ordering::Less => i += 1,
			std::cmp::Ordering::Greater => j += 1,
			std::cmp::Ordering::Equal => {
				overlap += a[i].1.min(b[j].1) as usize;
				i += 1;
				j += 1;
			}
		}
	}
	overlap
}

/// Interns tokens appearing in both `a` and `b` to dense IDs `0..alphabet`, dropping elements that
/// exist on only one side (which can never participate in any common subsequence).
fn intern_common(a: &[Insn], b: &[Insn]) -> (Vec<u32>, Vec<usize>, Vec<u32>, Vec<usize>, usize) {
	let mut map: HashMap<&Normal, u32> = HashMap::with_capacity(a.len().min(b.len()));
	for insn in a {
		map.entry(&insn.normal).or_insert(u32::MAX);
	}
	let mut next_id = 0u32;
	let mut b_ids = Vec::new();
	let mut b_orig = Vec::new();
	for (j, insn) in b.iter().enumerate() {
		if let Some(slot) = map.get_mut(&insn.normal) {
			if *slot == u32::MAX {
				*slot = next_id;
				next_id += 1;
			}
			b_ids.push(*slot);
			b_orig.push(j);
		}
	}
	if next_id == 0 {
		return (Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0);
	}
	let mut a_ids = Vec::new();
	let mut a_orig = Vec::new();
	for (i, insn) in a.iter().enumerate() {
		if let Some(&id) = map.get(&insn.normal)
			&& id != u32::MAX
		{
			a_ids.push(id);
			a_orig.push(i);
		}
	}
	(a_ids, a_orig, b_ids, b_orig, next_id as usize)
}

/// Exact LCS length for pre-interned `u32` sequences.
fn lcs_len_ids(a: &[u32], b: &[u32]) -> usize {
	let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
	let a = &a[prefix..];
	let b = &b[prefix..];
	let suffix = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
	let a = &a[..a.len() - suffix];
	let b = &b[..b.len() - suffix];
	let fixed = prefix + suffix;
	if a.is_empty() || b.is_empty() {
		return fixed;
	}
	// Try bounded Myers first for the common near-identical case.
	let mut vf = vec![-1isize; 2 * MYERS_BUDGET + 3];
	let mut vb = vec![-1isize; 2 * MYERS_BUDGET + 3];
	if let Some((dist, _)) = myers_middle_snake(a, b, MYERS_BUDGET, &mut vf, &mut vb) {
		return fixed + (a.len() + b.len() - dist) / 2;
	}
	// Filter to common tokens and compact IDs to 0..alphabet for bit-parallel LCS.
	let mut map: HashMap<u32, u32> = HashMap::with_capacity(a.len().min(b.len()));
	for &x in a {
		map.entry(x).or_insert(u32::MAX);
	}
	let mut next_id = 0u32;
	let mut b_common = Vec::new();
	for &y in b {
		if let Some(slot) = map.get_mut(&y) {
			if *slot == u32::MAX {
				*slot = next_id;
				next_id += 1;
			}
			b_common.push(*slot);
		}
	}
	if next_id == 0 {
		return fixed;
	}
	let mut a_common = Vec::new();
	for &x in a {
		if let Some(&id) = map.get(&x)
			&& id != u32::MAX
		{
			a_common.push(id);
		}
	}
	let mut pm = vec![0u64; next_id as usize];
	let mut v_bits = Vec::new();
	fixed + bit_parallel_lcs_len(&a_common, &b_common, &mut pm, &mut v_bits)
}

struct Scratch {
	pm: Vec<u64>,
	v_bits: Vec<u64>,
	vf: Vec<isize>,
	vb: Vec<isize>,
}

impl Scratch {
	fn new(alphabet: usize) -> Self {
		Self {
			pm: vec![0u64; alphabet],
			v_bits: Vec::new(),
			vf: vec![-1isize; 2 * MYERS_BUDGET + 3],
			vb: vec![-1isize; 2 * MYERS_BUDGET + 3],
		}
	}
}

/// Exact LCS match coordinates `(a_idx, b_idx)` appended in strictly increasing order.
fn solve(
	mut a: &[u32],
	mut b: &[u32],
	mut a_off: usize,
	mut b_off: usize,
	try_myers: bool,
	matches: &mut Vec<(usize, usize)>,
	scratch: &mut Scratch,
) {
	let prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
	for k in 0..prefix {
		matches.push((a_off + k, b_off + k));
	}
	a = &a[prefix..];
	b = &b[prefix..];
	a_off += prefix;
	b_off += prefix;

	let suffix = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
	let a_suf = a_off + a.len() - suffix;
	let b_suf = b_off + b.len() - suffix;
	a = &a[..a.len() - suffix];
	b = &b[..b.len() - suffix];

	if !a.is_empty() && !b.is_empty() {
		if a.len() == 1 {
			if let Some(j) = b.iter().position(|&y| y == a[0]) {
				matches.push((a_off, b_off + j));
			}
		} else if b.len() == 1 {
			if let Some(i) = a.iter().position(|&x| x == b[0]) {
				matches.push((a_off + i, b_off));
			}
		} else if try_myers
			&& let Some((_, (x1, y1, x2, y2))) =
				myers_middle_snake(a, b, MYERS_BUDGET, &mut scratch.vf, &mut scratch.vb)
		{
			solve(&a[..x1], &b[..y1], a_off, b_off, true, matches, scratch);
			for t in 0..(x2 - x1) {
				matches.push((a_off + x1 + t, b_off + y1 + t));
			}
			solve(&a[x2..], &b[y2..], a_off + x2, b_off + y2, true, matches, scratch);
		} else {
			let mid = a.len() / 2;
			let fwd = bit_parallel_lcs_row(&a[..mid], b, false, &mut scratch.pm, &mut scratch.v_bits);
			let bwd = bit_parallel_lcs_row(&a[mid..], b, true, &mut scratch.pm, &mut scratch.v_bits);
			let m = b.len();
			let mut split = 0;
			let mut best = 0u32;
			for k in 0..=m {
				let total = fwd[k] + bwd[m - k];
				if total > best {
					best = total;
					split = k;
				}
			}
			if best > 0 {
				let left_lcs = fwd[split] as usize;
				let right_lcs = bwd[m - split] as usize;
				let left_dist = mid + split - 2 * left_lcs;
				let right_dist = (a.len() - mid) + (m - split) - 2 * right_lcs;
				if left_lcs > 0 {
					solve(
						&a[..mid],
						&b[..split],
						a_off,
						b_off,
						left_dist <= 2 * MYERS_BUDGET,
						matches,
						scratch,
					);
				}
				if right_lcs > 0 {
					solve(
						&a[mid..],
						&b[split..],
						a_off + mid,
						b_off + split,
						right_dist <= 2 * MYERS_BUDGET,
						matches,
						scratch,
					);
				}
			}
		}
	}

	for k in 0..suffix {
		matches.push((a_suf + k, b_suf + k));
	}
}

/// Bounded linear-space bidirectional Myers middle-snake search.
/// Precondition: `a` and `b` are non-empty with `a[0] != b[0]` and `a[n-1] != b[m-1]`.
/// Returns `Some((edit_distance, (x1, y1, x2, y2)))` for a middle snake on an exact shortest edit
/// script when the edit distance is at most `2 * budget`, or `None` when it exceeds `2 * budget`.
fn myers_middle_snake(
	a: &[u32],
	b: &[u32],
	budget: usize,
	vf: &mut [isize],
	vb: &mut [isize],
) -> Option<(usize, (usize, usize, usize, usize))> {
	let (n, m) = (a.len(), b.len());
	let delta = n as isize - m as isize;
	let odd = (delta & 1) != 0;
	let max_d = (n + m).div_ceil(2).min(budget);
	let off = max_d + 1;
	let span = 2 * max_d + 3;
	vf[..span].fill(-1);
	vb[..span].fill(-1);
	vf[off] = 0;
	vb[off] = 0;

	for d in 1..=max_d {
		let di = d as isize;
		// Forward search step `d`.
		let mut k = -di;
		while k <= di {
			let idx = (off as isize + k) as usize;
			let left = if k > -di { vf[idx - 1] } else { -1 };
			let right = if k < di { vf[idx + 1] } else { -1 };
			let x_del = if left >= 0 && (left as usize) < n { left + 1 } else { -1 };
			let x_add = if right >= 0 && right - k <= m as isize {
				right
			} else {
				-1
			};
			let x = x_del.max(x_add);
			if x < 0 {
				vf[idx] = -1;
				k += 2;
				continue;
			}
			let mut xu = x as usize;
			let mut yu = (x - k) as usize;
			let (x_start, y_start) = (xu, yu);
			while xu < n && yu < m && a[xu] == b[yu] {
				xu += 1;
				yu += 1;
			}
			vf[idx] = xu as isize;
			if odd {
				let c = delta - k;
				if c.abs() < di {
					let xb = vb[(off as isize + c) as usize];
					if xb >= 0 && xu + xb as usize >= n {
						return Some((2 * d - 1, (x_start, y_start, xu, yu)));
					}
				}
			}
			k += 2;
		}

		// Backward search step `d`.
		let mut c = -di;
		while c <= di {
			let idx = (off as isize + c) as usize;
			let left = if c > -di { vb[idx - 1] } else { -1 };
			let right = if c < di { vb[idx + 1] } else { -1 };
			let x_del = if left >= 0 && (left as usize) < n { left + 1 } else { -1 };
			let x_add = if right >= 0 && right - c <= m as isize {
				right
			} else {
				-1
			};
			let x = x_del.max(x_add);
			if x < 0 {
				vb[idx] = -1;
				c += 2;
				continue;
			}
			let mut xu = x as usize;
			let mut yu = (x - c) as usize;
			let (x_start, y_start) = (xu, yu);
			while xu < n && yu < m && a[n - 1 - xu] == b[m - 1 - yu] {
				xu += 1;
				yu += 1;
			}
			vb[idx] = xu as isize;
			if !odd {
				let kf = delta - c;
				if kf.abs() <= di {
					let xf = vf[(off as isize + kf) as usize];
					if xf >= 0 && xf as usize + xu >= n {
						return Some((2 * d, (n - xu, m - yu, n - x_start, m - y_start)));
					}
				}
			}
			c += 2;
		}
	}
	None
}

/// Bit-parallel exact LCS row: computes `row[j] = LCS(a, b[..j])` (or reversed sequences when
/// `rev` is true) in `O(a.len() * ceil(b.len() / 64))` time and `O(a.len() / 64 + b.len())` space
/// using Allison-Dix / Hyyrö 64-column horizontal strips.
fn bit_parallel_lcs_row(a: &[u32], b: &[u32], rev: bool, pm: &mut [u64], v_bits: &mut Vec<u64>) -> Vec<u32> {
	let (n, m) = (a.len(), b.len());
	let mut row = vec![0u32; m + 1];
	if n == 0 || m == 0 {
		return row;
	}
	let v_words = n.div_ceil(64);
	v_bits.clear();
	v_bits.resize(v_words, 0);

	let mut running = 0u32;
	let mut col = 0;
	while col < m {
		let strip = (m - col).min(64);
		if !rev {
			for k in 0..strip {
				pm[b[col + k] as usize] |= 1u64 << k;
			}
		} else {
			for k in 0..strip {
				pm[b[m - 1 - (col + k)] as usize] |= 1u64 << k;
			}
		}

		let s = sweep_strip(a, rev, pm, v_bits);

		if !rev {
			for k in 0..strip {
				pm[b[col + k] as usize] = 0;
			}
		} else {
			for k in 0..strip {
				pm[b[m - 1 - (col + k)] as usize] = 0;
			}
		}

		let mut h = !s;
		for k in 0..strip {
			running += (h & 1) as u32;
			row[col + k + 1] = running;
			h >>= 1;
		}
		col += strip;
	}
	row
}

/// Bit-parallel exact LCS length in `O(a.len() * ceil(b.len() / 64))` time and `O(alphabet + a.len()/64)` space.
fn bit_parallel_lcs_len(a: &[u32], b: &[u32], pm: &mut [u64], v_bits: &mut Vec<u64>) -> usize {
	let (n, m) = (a.len(), b.len());
	if n == 0 || m == 0 {
		return 0;
	}
	let v_words = n.div_ceil(64);
	v_bits.clear();
	v_bits.resize(v_words, 0);

	let mut total = 0usize;
	let mut col = 0;
	while col < m {
		let strip = (m - col).min(64);
		for k in 0..strip {
			pm[b[col + k] as usize] |= 1u64 << k;
		}
		let s = sweep_strip(a, false, pm, v_bits);
		for k in 0..strip {
			pm[b[col + k] as usize] = 0;
		}
		let mask = if strip == 64 { !0u64 } else { (1u64 << strip) - 1 };
		total += (!s & mask).count_ones() as usize;
		col += strip;
	}
	total
}

/// Sweeps one 64-column horizontal strip across `a`, updating vertical carry bits `v_bits` in place
/// and returning the complemented horizontal difference mask `s` (`!h`) for the final row.
#[inline]
fn sweep_strip(a: &[u32], rev: bool, pm: &[u64], v_bits: &mut [u64]) -> u64 {
	let n = a.len();
	let mut s = !0u64;
	if !rev {
		for (word_idx, slot) in v_bits.iter_mut().enumerate() {
			let base = word_idx * 64;
			let count = (n - base).min(64);
			let mut vin = *slot;
			let mut vout = 0u64;
			for bit in 0..count {
				let m_bits = pm[a[base + bit] as usize];
				let cin = vin & 1;
				vin >>= 1;
				let u = s & m_bits;
				let (t1, c1) = s.overflowing_add(u);
				let (t2, c2) = t1.overflowing_add(cin);
				s = t2 | (s & !m_bits);
				vout |= u64::from(c1 | c2) << bit;
			}
			*slot = vout;
		}
	} else {
		for (word_idx, slot) in v_bits.iter_mut().enumerate() {
			let base = word_idx * 64;
			let count = (n - base).min(64);
			let mut vin = *slot;
			let mut vout = 0u64;
			for bit in 0..count {
				let m_bits = pm[a[n - 1 - (base + bit)] as usize];
				let cin = vin & 1;
				vin >>= 1;
				let u = s & m_bits;
				let (t1, c1) = s.overflowing_add(u);
				let (t2, c2) = t1.overflowing_add(cin);
				s = t2 | (s & !m_bits);
				vout |= u64::from(c1 | c2) << bit;
			}
			*slot = vout;
		}
	}
	s
}

fn emit_steps(
	steps: &mut Vec<Step>,
	prefix: usize,
	a_len: usize,
	b_len: usize,
	matches: &[(usize, usize)],
	a_orig: &[usize],
	b_orig: &[usize],
) {
	let (mut i, mut j) = (0usize, 0usize);
	for &(ai, bj) in matches {
		let oi = a_orig[ai];
		let oj = b_orig[bj];
		while i < oi {
			steps.push(Step::Del(prefix + i));
			i += 1;
		}
		while j < oj {
			steps.push(Step::Add(prefix + j));
			j += 1;
		}
		steps.push(Step::Same(prefix + oi, prefix + oj));
		i += 1;
		j += 1;
	}
	while i < a_len {
		steps.push(Step::Del(prefix + i));
		i += 1;
	}
	while j < b_len {
		steps.push(Step::Add(prefix + j));
		j += 1;
	}
}

fn valid_steps(steps: &[Step], a: &[Insn], b: &[Insn]) -> bool {
	let (mut i, mut j) = (0, 0);
	for step in steps {
		match *step {
			Step::Same(si, sj) => {
				if si != i || sj != j || a[si].normal != b[sj].normal {
					return false;
				}
				i += 1;
				j += 1;
			}
			Step::Del(si) => {
				if si != i {
					return false;
				}
				i += 1;
			}
			Step::Add(sj) => {
				if sj != j {
					return false;
				}
				j += 1;
			}
			Step::Retargeted(..) => return false,
		}
	}
	i == a.len() && j == b.len()
}

#[cfg(test)]
mod test {
	use std::rc::Rc;

	use super::*;
	use crate::inspect::{RESEMBLANCE, disasm, mutual};
	#[cfg(swole_sim)]
	use crate::inspect::{edits, settle};

	struct Rng(u64);

	impl Rng {
		fn next(&mut self) -> u64 {
			let mut x = self.0;
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			self.0 = x;
			x
		}

		fn range(&mut self, bound: usize) -> usize {
			(self.next() as usize) % bound
		}
	}

	fn make_insn(token: usize) -> Insn {
		Insn {
			address: 0,
			text: String::new(),
			branch_target: None,
			normal: Normal {
				instruction: disasm::Code::default(),
				symbol: Some((Rc::from(format!("s{token}")), token as u64)),
			},
		}
	}

	fn seq(tokens: &[usize], pool: &[Insn]) -> Vec<Insn> {
		tokens.iter().map(|&t| pool[t].clone()).collect()
	}

	/// Reference quadratic DP LCS length oracle.
	fn reference_lcs_len(a: &[Insn], b: &[Insn]) -> usize {
		let (n, m) = (a.len(), b.len());
		let mut prev = vec![0u32; m + 1];
		let mut cur = vec![0u32; m + 1];
		for i in (0..n).rev() {
			for j in (0..m).rev() {
				cur[j] = if a[i].normal == b[j].normal {
					prev[j + 1] + 1
				} else {
					prev[j].max(cur[j + 1])
				};
			}
			std::mem::swap(&mut prev, &mut cur);
			cur.fill(0);
		}
		prev[0] as usize
	}

	#[test]
	fn lcs_matches_quadratic_reference_on_generated_and_repeated_inputs() {
		let pool: Vec<Insn> = (0..128).map(make_insn).collect();
		let mut rng = Rng(0x1234_5678_9abc_def0);

		// Edge cases: empty, singletons, repeated runs, reversals, disjoint.
		let edge_cases: Vec<(Vec<usize>, Vec<usize>)> = vec![
			(vec![], vec![]),
			(vec![0], vec![]),
			(vec![], vec![0]),
			(vec![0], vec![0]),
			(vec![0], vec![1]),
			(vec![0, 0, 0, 0], vec![0, 0]),
			(vec![0, 1, 0, 1, 0], vec![1, 0, 1, 0, 1]),
			(vec![0, 1, 2, 3], vec![3, 2, 1, 0]),
			(vec![0, 1, 2], vec![3, 4, 5]),
			((0..64).collect(), (0..64).rev().collect()),
			(vec![0; 70], vec![0; 65]),
			(
				(0..100).map(|i| i % 2).collect(),
				(0..100).map(|i| (i + 1) % 2).collect(),
			),
		];
		for (at, bt) in edge_cases {
			let a = seq(&at, &pool);
			let b = seq(&bt, &pool);
			let steps = lcs(&a, &b);
			assert!(valid_steps(&steps, &a, &b));
			let same = steps.iter().filter(|s| matches!(s, Step::Same(..))).count();
			let expected = reference_lcs_len(&a, &b);
			assert_eq!(same, expected, "edge case len=({}, {})", a.len(), b.len());
		}

		// 300 generated random pairs across small (heavy repeats) and large alphabets.
		for case in 0..300 {
			let alphabet = [2, 3, 4, 8, 16, 64][case % 6];
			let n = rng.range(90);
			let m = rng.range(90);
			let at: Vec<usize> = (0..n).map(|_| rng.range(alphabet)).collect();
			let bt: Vec<usize> = (0..m).map(|_| rng.range(alphabet)).collect();
			let a = seq(&at, &pool);
			let b = seq(&bt, &pool);
			let steps = lcs(&a, &b);
			assert!(valid_steps(&steps, &a, &b), "case {case}");
			let same = steps.iter().filter(|s| matches!(s, Step::Same(..))).count();
			let expected = reference_lcs_len(&a, &b);
			assert_eq!(same, expected, "case {case} alphabet={alphabet} len=({n},{m})");
			assert!(multiset_overlap(&a, &b) >= expected);
		}

		// Exercise the bit-parallel Hirschberg path explicitly (edit distance > 2 * MYERS_BUDGET = 1024).
		let n = 1300;
		let m = 1300;
		let at: Vec<usize> = (0..n).map(|_| rng.range(6)).collect();
		let bt: Vec<usize> = (0..m).map(|_| rng.range(6)).collect();
		let a = seq(&at, &pool);
		let b = seq(&bt, &pool);
		let steps = lcs(&a, &b);
		assert!(valid_steps(&steps, &a, &b));
		let same = steps.iter().filter(|s| matches!(s, Step::Same(..))).count();
		let expected = reference_lcs_len(&a, &b);
		assert_eq!(same, expected, "bit-parallel Hirschberg parity failed");
		// Verify edit distance really exceeded 2 * MYERS_BUDGET so Hirschberg ran.
		assert!(n + m - 2 * expected > 2 * MYERS_BUDGET);
	}

	#[test]
	fn multiset_prefilter_never_skips_a_qualifying_pair_and_preserves_mutual_pairing() {
		let pool: Vec<Insn> = (0..32).map(make_insn).collect();
		let mut rng = Rng(0xfedc_ba98_7654_3210);

		for round in 0..150 {
			let copies_a = 1 + rng.range(5);
			let copies_b = 1 + rng.range(5);
			let base_len = 8 + rng.range(24);
			let alphabet = [2, 3, 5, 10][round % 4];
			let mut was = Vec::new();
			let mut is = Vec::new();
			for _ in 0..copies_a {
				let len = 4 + rng.range(base_len);
				was.push(seq(&(0..len).map(|_| rng.range(alphabet)).collect::<Vec<_>>(), &pool));
			}
			for k in 0..copies_b {
				// Mix mutated copies (near 0.5 boundary), shuffled copies, and independent copies.
				let copy = if k < was.len() && rng.range(2) == 0 {
					let mut mutated = was[k].clone();
					let edits_n = rng.range(mutated.len() + 1);
					for _ in 0..edits_n {
						let pos = rng.range(mutated.len());
						mutated[pos] = pool[rng.range(alphabet)].clone();
					}
					mutated
				} else {
					let len = 4 + rng.range(base_len);
					seq(&(0..len).map(|_| rng.range(alphabet)).collect::<Vec<_>>(), &pool)
				};
				is.push(copy);
			}
			let was_refs: Vec<&[Insn]> = was.iter().map(Vec::as_slice).collect();
			let is_refs: Vec<&[Insn]> = is.iter().map(Vec::as_slice).collect();
			let filtered = pair_scores(&was_refs, &is_refs, RESEMBLANCE);
			let exact: Vec<Vec<f64>> = was
				.iter()
				.map(|a| {
					is.iter()
						.map(|b| {
							let l = reference_lcs_len(a, b);
							let score = 2.0 * l as f64 / (a.len() + b.len()) as f64;
							// Every qualifying pair must pass the multiset upper bound.
							if score >= RESEMBLANCE {
								let bound = 2.0 * multiset_overlap(a, b) as f64 / (a.len() + b.len()) as f64;
								assert!(
									bound >= RESEMBLANCE,
									"prefilter false negative: bound={bound} score={score}"
								);
							}
							score
						})
						.collect()
				})
				.collect();
			for (row_f, row_e) in filtered.iter().zip(&exact) {
				for (&sf, &se) in row_f.iter().zip(row_e) {
					if se >= RESEMBLANCE {
						assert_eq!(sf, se, "qualifying pair score differed");
					} else {
						assert!(sf < RESEMBLANCE);
					}
				}
			}
			assert_eq!(mutual(&filtered), mutual(&exact), "round {round}");
		}
	}

	#[cfg(swole_sim)]
	#[test]
	fn diffs_over_4000_instructions_with_retargeted_branches_and_enforces_limit() {
		#[cfg(target_arch = "x86_64")]
		const CODE: [&[u8]; 3] = [&[0x90], &[0xeb, 1], &[0xeb, 0]];
		#[cfg(target_arch = "aarch64")]
		const CODE: [&[u8]; 3] = [
			&0xd503_201f_u32.to_le_bytes(),
			&0x1400_0002_u32.to_le_bytes(),
			&0x1400_0001_u32.to_le_bytes(),
		];
		let [nop, over, next] = CODE;
		let mut before_bytes = Vec::with_capacity(5000 * nop.len() + over.len());
		let mut after_bytes = Vec::with_capacity(5000 * nop.len() + next.len());
		before_bytes.extend_from_slice(over);
		after_bytes.extend_from_slice(next);
		for _ in 0..5_000 {
			before_bytes.extend_from_slice(nop);
			after_bytes.extend_from_slice(nop);
		}
		let before = disasm::decode(&before_bytes, 0x1000, &Rc::default()).unwrap();
		let after = disasm::decode(&after_bytes, 0x1000, &Rc::default()).unwrap();
		assert_eq!(before.len(), 5_001);
		let steps = edits(&before, &after).expect("5,001 instructions must diff under 64,000 limit");
		assert_eq!(steps[0], Step::Retargeted(0, 0));
		assert!(steps[1..].iter().all(|s| matches!(s, Step::Same(..))));
		// Direct settle check also matches.
		assert_eq!(settle(lcs(&before, &after), &before, &after)[0], Step::Retargeted(0, 0));
		// Limit check at DIFFED + 1.
		let oversized = vec![before[0].clone(); DIFFED + 1];
		assert!(edits(&oversized, &oversized).is_none());
	}

	#[test]
	fn worst_case_64000_disjoint_instructions_finishes_in_linear_time() {
		let a: Vec<Insn> = (0..DIFFED).map(make_insn).collect();
		let b: Vec<Insn> = (DIFFED..2 * DIFFED).map(make_insn).collect();
		let steps = lcs(&a, &b);
		assert!(valid_steps(&steps, &a, &b));
		assert_eq!(steps.iter().filter(|s| matches!(s, Step::Same(..))).count(), 0);
		assert_eq!(steps.len(), 2 * DIFFED);
	}
}
