//! In-DBT allocation tracking, in place of a second heap pass: the C allocator's entry points
//! exit to the dispatcher on entry, and their returns miss the IBL while one is pending, so the
//! dispatcher reads each call's arguments and result without running any code in the guest.

use std::collections::HashMap;

use object::{Object, ObjectSymbol};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fn {
	Malloc,
	Calloc,
	Realloc,
	Free,
	PosixMemalign,
	AlignedAlloc,
}

const NAMES: [(&str, Fn); 7] = [
	("malloc", Fn::Malloc),
	("calloc", Fn::Calloc),
	("realloc", Fn::Realloc),
	("free", Fn::Free),
	("posix_memalign", Fn::PosixMemalign),
	("aligned_alloc", Fn::AlignedAlloc),
	("memalign", Fn::AlignedAlloc),
];

struct Pending {
	ret: u64,
	rsp: u64,
	f: Fn,
	size: u64,
	/// realloc's old pointer, or posix_memalign's out pointer.
	arg: u64,
}

#[derive(Default)]
pub struct Heap {
	/// The allocator's entry points, once the guest maps its libc.
	pub hooks: HashMap<u64, Fn>,
	pending: Vec<Pending>,
	live_map: HashMap<u64, u64>,
	pub count: u64,
	pub bytes: u64,
	pub live: i64,
	pub peak: i64,
	pub calls: u64,
}

impl Heap {
	/// Registers the allocator of the libc at `path`, mapped at `base`.
	pub fn note_map(&mut self, path: &str, base: u64) {
		if !path.rsplit('/').next().is_some_and(|n| n.starts_with("libc.so")) {
			return;
		}
		let Some(data) = crate::symbols::map(path) else { return };
		let Ok(file) = object::File::parse(data) else { return };
		for s in file.dynamic_symbols() {
			let Ok(name) = s.name() else { continue };
			let name = name.split('@').next().unwrap_or(name);
			if let Some((_, f)) = NAMES.iter().find(|(n, _)| *n == name) {
				self.hooks.insert(base + s.address(), *f);
			}
		}
	}

	/// Whether an IBL miss to `target` must stay a miss: a hooked call returns there.
	pub fn watching(&self, target: u64) -> bool {
		self.pending.iter().any(|p| p.ret == target)
	}

	fn alloc(&mut self, ptr: u64, size: u64) {
		if ptr == 0 {
			return;
		}
		self.count += 1;
		self.bytes += size;
		self.live += size as i64;
		self.peak = self.peak.max(self.live);
		self.live_map.insert(ptr, size);
	}

	fn free(&mut self, ptr: u64) {
		if let Some(size) = self.live_map.remove(&ptr) {
			self.live -= size as i64;
		}
	}

	/// A hooked entry: `gpr` holds the arguments, the return address is at rsp.
	pub fn enter(&mut self, f: Fn, gpr: &[u64; 16]) -> Option<u64> {
		self.calls += 1;
		let (rdi, rsi, rdx, rsp) = (gpr[7], gpr[6], gpr[2], gpr[4]);
		if f == Fn::Free {
			self.free(rdi);
			return None;
		}
		// SAFETY: a call just pushed its return address at rsp.
		let ret = unsafe { *(rsp as *const u64) };
		let (size, arg) = match f {
			Fn::Malloc => (rdi, 0),
			Fn::Calloc => (rdi.saturating_mul(rsi), 0),
			Fn::Realloc => (rsi, rdi),
			Fn::PosixMemalign => (rdx, rdi),
			Fn::AlignedAlloc => (rsi, 0),
			Fn::Free => unreachable!(),
		};
		self.pending.push(Pending { ret, rsp: rsp + 8, f, size, arg });
		Some(ret)
	}

	/// An IBL miss to `target` with the guest's registers: completes a pending call returning there.
	pub fn returned(&mut self, target: u64, gpr: &[u64; 16]) {
		let Some(i) = self.pending.iter().rposition(|p| p.ret == target && p.rsp == gpr[4]) else { return };
		let p = self.pending.remove(i);
		let rax = gpr[0];
		match p.f {
			Fn::Realloc => {
				if p.arg != 0 && (rax != 0 || p.size == 0) {
					self.free(p.arg);
				}
				self.alloc(rax, p.size);
			}
			Fn::PosixMemalign => {
				if rax == 0 {
					// SAFETY: posix_memalign succeeded and wrote its out pointer.
					let ptr = unsafe { *(p.arg as *const u64) };
					self.alloc(ptr, p.size);
				}
			}
			_ => self.alloc(rax, p.size),
		}
	}

	/// Starts a new window: the allocations it counts are its own.
	pub fn zero(&mut self) {
		self.count = 0;
		self.bytes = 0;
		self.live = 0;
		self.peak = 0;
		self.live_map.clear();
		self.pending.clear();
	}
}
