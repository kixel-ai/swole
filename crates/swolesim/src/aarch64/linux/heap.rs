use std::collections::BTreeMap;

use super::super::GuestState;
use super::GuestMemory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allocator {
	Malloc,
	Calloc,
	Realloc,
	Free,
	PosixMemalign,
	AlignedAlloc,
	ReallocArray,
}
#[derive(Clone, Copy)]
struct PendingAlloc {
	ret: u64,
	sp: u64,
	kind: Allocator,
	size: u64,
	old: u64,
	out: u64,
	generation: Option<u64>,
}

/// AAPCS64 allocator accounting.  The call frame is identified by x30 and the caller's SP is
/// never adjusted by the hook, matching `bl`/`ret` on AArch64.
#[derive(Default)]
pub struct Heap {
	hooks: BTreeMap<u64, Allocator>,
	live: BTreeMap<u64, (u64, Option<u64>)>,
	pending: Option<PendingAlloc>,
	measuring: bool,
	generation: u64,
	current: u64,
	pub allocs: u64,
	pub bytes: u64,
	pub peak: u64,
	pub retained: i64,
}
impl Heap {
	pub fn contains(&self, ptr: u64) -> bool {
		self.live.contains_key(&ptr)
	}

	pub fn register_hook(&mut self, address: u64, allocator: Allocator) {
		self.hooks.insert(address, allocator);
	}
	pub fn note_glibc_symbols<'a>(&mut self, base: u64, symbols: impl IntoIterator<Item = (u64, &'a str)>) {
		for (address, name) in symbols {
			let kind = match name.split('@').next().unwrap_or(name) {
				"malloc" | "valloc" | "pvalloc" | "__libc_malloc" => Some(Allocator::Malloc),
				"calloc" => Some(Allocator::Calloc),
				"realloc" | "__libc_realloc" => Some(Allocator::Realloc),
				"free" | "__libc_free" => Some(Allocator::Free),
				"posix_memalign" => Some(Allocator::PosixMemalign),
				"aligned_alloc" | "memalign" => Some(Allocator::AlignedAlloc),
				"reallocarray" | "__libc_reallocarray" => Some(Allocator::ReallocArray),
				_ => None,
			};
			if let Some(kind) = kind
				&& let Some(address) = base.checked_add(address)
			{
				self.register_hook(address, kind);
			}
		}
	}
	pub fn enter_at(&mut self, address: u64, state: &GuestState) -> Option<u64> {
		self.hooks
			.get(&address)
			.copied()
			.and_then(|kind| self.enter(kind, state))
	}
	pub fn start(&mut self) {
		assert!(!self.measuring && self.pending.is_none());
		self.measuring = true;
		self.generation += 1;
		self.current = 0;
		self.allocs = 0;
		self.bytes = 0;
		self.peak = 0;
		self.retained = 0;
	}
	pub fn stop(&mut self) {
		assert!(self.pending.is_none());
		self.measuring = false;
	}
	pub fn enter(&mut self, kind: Allocator, state: &GuestState) -> Option<u64> {
		if self.pending.is_some() {
			return None;
		}
		let size = match kind {
			Allocator::Malloc => state.x[0],
			Allocator::AlignedAlloc => state.x[1],
			Allocator::Calloc => state.x[0].saturating_mul(state.x[1]),
			Allocator::Realloc => state.x[1],
			Allocator::ReallocArray => state.x[1].saturating_mul(state.x[2]),
			Allocator::PosixMemalign => state.x[2],
			Allocator::Free => {
				self.free(state.x[0], self.measuring);
				return None;
			}
		};
		let p = PendingAlloc {
			ret: state.x[30],
			sp: state.sp,
			kind,
			size,
			old: if matches!(kind, Allocator::Realloc | Allocator::ReallocArray) {
				state.x[0]
			} else {
				0
			},
			out: if kind == Allocator::PosixMemalign {
				state.x[0]
			} else {
				0
			},
			generation: self.measuring.then_some(self.generation),
		};
		self.pending = Some(p);
		Some(p.ret)
	}
	/// Only the matching return site and caller stack can complete a hook.
	pub fn returned(&mut self, target: u64, state: &GuestState, memory: &GuestMemory) -> Result<(), String> {
		let Some(p) = self.pending.filter(|p| p.ret == target && p.sp == state.sp) else {
			return Ok(());
		};
		let ptr = match p.kind {
			Allocator::PosixMemalign if state.x[0] as u32 != 0 => 0,
			Allocator::PosixMemalign => u64::from_le_bytes(
				memory
					.read(p.out)
					.ok_or("posix_memalign returned an invalid guest pointer")?,
			),
			_ => state.x[0],
		};
		self.pending = None;
		let charge = self.measuring && p.generation == Some(self.generation);
		if p.old != 0 && (ptr != 0 || p.size == 0) {
			self.free(p.old, charge);
		}
		if ptr != 0 {
			if self.contains(ptr) {
				return Err("allocator returned an already live block".into());
			}
			self.live.insert(ptr, (p.size, charge.then_some(self.generation)));
			if charge {
				self.allocs += 1;
				self.bytes += p.size;
				self.current += p.size;
				self.peak = self.peak.max(self.current);
				self.retained += p.size as i64;
			}
		}
		Ok(())
	}

	fn free(&mut self, ptr: u64, charge: bool) {
		if let Some((size, generation)) = self.live.remove(&ptr) {
			if charge && generation == Some(self.generation) {
				self.current -= size;
			}
			if charge {
				self.retained -= size as i64;
			}
		}
	}
}
