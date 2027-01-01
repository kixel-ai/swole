//! In-DBT allocation tracking, in place of a second heap pass: the C allocator's entry points
//! exit to the dispatcher on entry, and their returns miss the IBL while one is pending, so the
//! dispatcher reads each call's arguments and result without running any code in the guest.

use std::collections::HashMap;

use object::{Object, ObjectSymbol};
use serde::{Deserialize, Serialize};

use super::symbols::Mapping;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fn {
	Malloc,
	Calloc,
	Realloc,
	Free,
	PosixMemalign,
	AlignedAlloc,
	ReallocArray,
}

const NAMES: [(&str, Fn); 13] = [
	("malloc", Fn::Malloc),
	("calloc", Fn::Calloc),
	("realloc", Fn::Realloc),
	("free", Fn::Free),
	("posix_memalign", Fn::PosixMemalign),
	("aligned_alloc", Fn::AlignedAlloc),
	("memalign", Fn::AlignedAlloc),
	("reallocarray", Fn::ReallocArray),
	("__libc_reallocarray", Fn::ReallocArray),
	("valloc", Fn::Malloc),
	("__libc_valloc", Fn::Malloc),
	("pvalloc", Fn::Malloc),
	("__libc_pvalloc", Fn::Malloc),
];

/// An allocator call in flight, which one guest thread made.
pub struct Pending {
	ret: u64,
	pub rsp: u64,
	f: Fn,
	size: u64,
	/// realloc's old pointer, or posix_memalign's out pointer.
	arg: u64,
	/// Measurement generation at entry and the allocating function's stack.
	stack: Option<(u64, Vec<u32>)>,
}

/// Allocation measurements for a closed benchmark window.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Counts {
	pub allocs: u64,
	pub bytes: u64,
	pub peak: u64,
	pub retained: i64,
	pub setup: Option<i64>,
}

#[derive(Default)]
pub struct Heap {
	/// The allocator's entry points, once the guest maps its libc.
	pub hooks: HashMap<u64, Fn>,
	/// The running guest thread's call in flight.
	pub pending: Option<Pending>,
	live_map: HashMap<u64, (u64, Option<u64>)>,
	generation: u64,
	total: i64,
	live: u64,
	setup_start: Option<i64>,
	setup_box: i64,
	measuring: bool,
	pub counts: Counts,
	/// How many counted allocations each stack of functions made.
	pub stacks: HashMap<Vec<u32>, u64>,
}

impl Heap {
	/// Checks whether a live Rust allocation was served by a hooked allocator.
	pub fn contains(&self, ptr: u64) -> bool {
		self.live_map.contains_key(&ptr)
	}

	/// Registers the allocator's entry points that this mapping of the libc image holds.
	pub fn note_map(&mut self, mapping: &Mapping<'_>) {
		if !super::observe::is_glibc(&mapping.file) {
			return;
		}
		for s in mapping.file.dynamic_symbols().filter(|s| !s.is_undefined()) {
			let Ok(name) = s.name() else { continue };
			let name = name.split('@').next().unwrap_or(name);
			if let Some((_, f)) = NAMES.iter().find(|(n, _)| *n == name) {
				let Some(addr) = mapping.address(s.address()) else {
					continue;
				};
				self.hooks.insert(addr, *f);
			}
		}
	}

	/// Whether an IBL miss to `target` must stay a miss: a hooked call returns there.
	pub fn watching(&self, target: u64) -> bool {
		self.pending.as_ref().is_some_and(|p| p.ret == target)
	}

	/// Whether a call of `f` now would be a counted allocation, whose stack [`Heap::enter`] takes.
	pub fn counting(&self, f: Fn) -> bool {
		self.measuring && self.pending.is_none() && f != Fn::Free
	}

	fn alloc(&mut self, ptr: u64, size: u64, stack: Option<Vec<u32>>) {
		if ptr == 0 {
			return;
		}
		let generation = stack.as_ref().map(|_| self.generation);
		assert!(
			self.live_map.insert(ptr, (size, generation)).is_none(),
			"allocator returned an already live block"
		);
		self.total += size as i64;
		if let Some(stack) = stack {
			self.counts.allocs += 1;
			self.counts.bytes += size;
			self.counts.retained += size as i64;
			self.live += size;
			self.counts.peak = self.counts.peak.max(self.live);
			*self.stacks.entry(stack).or_default() += 1;
		}
	}

	fn free(&mut self, ptr: u64, charge: bool) {
		if let Some((size, generation)) = self.live_map.remove(&ptr) {
			self.total -= size as i64;
			if charge {
				self.counts.retained -= size as i64;
				if generation == Some(self.generation) {
					self.live -= size;
				}
			}
		}
	}

	/// A hooked entry: `gpr` holds the arguments, the return address is at rsp, and `stack` is
	/// the call's, which [`Heap::counting`] asks for.
	pub fn enter(&mut self, f: Fn, gpr: &[u64; 16], stack: Option<Vec<u32>>) -> Option<u64> {
		// Allocators can call one another or tail-call an alias. Only the outer request
		// has the allocation semantics of the API the guest called.
		if self.pending.is_some() {
			return None;
		}
		let (rdi, rsi, rdx, rsp) = (gpr[7], gpr[6], gpr[2], gpr[4]);
		if f == Fn::Free {
			self.free(rdi, self.measuring);
			return None;
		}
		// SAFETY: a call just pushed its return address at rsp.
		let ret = unsafe { (rsp as *const u64).read_unaligned() };
		let (size, arg) = match f {
			Fn::Malloc => (rdi, 0),
			Fn::Calloc => (rdi.saturating_mul(rsi), 0),
			Fn::Realloc => (rsi, rdi),
			Fn::PosixMemalign => (rdx, rdi),
			Fn::AlignedAlloc => (rsi, 0),
			Fn::ReallocArray => (rsi.saturating_mul(rdx), rdi),
			Fn::Free => unreachable!(),
		};
		self.pending = Some(Pending {
			ret,
			rsp: rsp + 8,
			f,
			size,
			arg,
			stack: stack.map(|stack| (self.generation, stack)),
		});
		Some(ret)
	}

	/// An IBL miss to `target` with the guest's registers: completes a pending call returning there.
	pub fn returned(&mut self, target: u64, gpr: &[u64; 16]) {
		if !self
			.pending
			.as_ref()
			.is_some_and(|p| p.ret == target && p.rsp == gpr[4])
		{
			return;
		}
		let p = self.pending.take().expect("matched pending allocation");
		// A peer can change windows while the allocator is parked. Keep the live
		// map current but charge neither side of a realloc from another window.
		let stack = p
			.stack
			.filter(|(generation, _)| self.measuring && *generation == self.generation)
			.map(|(_, stack)| stack);
		let rax = gpr[0];
		match p.f {
			Fn::Realloc | Fn::ReallocArray => {
				if p.arg != 0 && (rax != 0 || p.size == 0) {
					self.free(p.arg, stack.is_some());
				}
				self.alloc(rax, p.size, stack);
			}
			Fn::PosixMemalign => {
				if rax == 0 {
					// SAFETY: posix_memalign succeeded and wrote its out pointer.
					let ptr = unsafe { (p.arg as *const u64).read_unaligned() };
					self.alloc(ptr, p.size, stack);
				}
			}
			_ => self.alloc(rax, p.size, stack),
		}
	}

	/// Records the live heap before the harness constructs the sampler.
	pub fn setup(&mut self) {
		assert!(
			!self.measuring && self.pending.is_none(),
			"setup inside an allocation window"
		);
		self.setup_start = Some(self.total);
		self.setup_box = 0;
	}

	/// The harness's sampler allocation, charged to the harness rather than the input.
	pub fn sampler(&mut self, size: i64) {
		self.setup_box = size;
	}

	/// Starts counting with the live map intact, so a free can debit an older allocation.
	pub fn start(&mut self) {
		assert!(
			!self.measuring && self.pending.is_none(),
			"overlapping allocation windows"
		);
		self.counts = Counts {
			setup: self
				.setup_start
				.take()
				.map(|before| self.total - before - self.setup_box),
			..Counts::default()
		};
		self.live = 0;
		self.stacks.clear();
		self.generation += 1;
		self.measuring = true;
	}

	pub fn stop(&mut self) {
		assert!(
			self.measuring && self.pending.is_none(),
			"allocation window ended before its allocator call"
		);
		self.measuring = false;
	}
}
