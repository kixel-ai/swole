//! Heap allocation counts, shared by each library that interposes the allocator: what the
//! allocations made while the harness's meter has them count add up to, the most bytes they held
//! at once, and the call's net change to the heap, frees of blocks from before it included. Each
//! library's own glue forwards each call to the allocator and reports it here.
//!
//! Locking protocol:
//! - Live blocks are partitioned across [`SHARDS`] cache-line-padded shards hashed by pointer
//!   address. Single-pointer operations (`allocated`, `freed`, `resizing`) acquire one shard lock.
//! - Cross-shard `resized` acquires both shard locks in strictly ascending index order
//!   (`min(a, b)` then `max(a, b)`).
//! - Window boundaries (`swole_heap_start`, `swole_heap_stop`, `swole_heap_read`,
//!   `swole_heap_retained`) and `atfork` `prepare()` acquire all shard locks in strictly ascending
//!   index order `0..SHARDS`.
//! - Because every multi-lock acquisition follows the strict total order `0 < 1 < ... < SHARDS - 1`,
//!   deadlock is impossible and no window boundary or `fork` snapshot can observe a half-settled
//!   operation (including a cross-shard `realloc`).
//! - Per-shard additive counters (`count`, `bytes`, `retained`) update under their shard lock and
//!   are summed under all shard locks on read. Exact global `live` and monotonic `peak` are kept
//!   in separate cache-line-padded atomics updated *while holding the operation's shard lock(s)*,
//!   applying a `realloc` or address-reuse overwrite as one net atomic delta so `live` never dips
//!   below zero or splits an atomic resize, and `peak` is exact across all concurrent shards.

use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicU64, Ordering::*};

use super::lock::{Guard, Locked};
use super::refuse;

/// Number of independent shards in the pointer table (power of two).
const SHARDS: usize = 64;
const SHARD_BITS: u32 = SHARDS.trailing_zeros();
const SHARD_MASK: usize = SHARDS - 1;

/// Initial slot capacity per lazily-mapped shard: 128 * 24 B = 3,072 B, fitting in one 4 KiB page.
const INITIAL_CAPACITY: usize = 128;

/// Pads a value to its own 64-byte cache line to avoid false sharing across cores.
#[repr(align(64))]
struct CachePadded<T>(T);

/// One shard of the open-addressed pointer table, kept in private anonymous pages so it never
/// allocates through the allocator it watches.
struct Shard {
	slots: *mut Slot,
	/// Log2 of the mapped slot count, or 0 before the first insert into this shard.
	capacity_shift: u8,
	/// Whether the harness's meter has the table count. Kept identical across all shards under the
	/// all-shard lock in `start`/`stop`.
	counting: bool,
	len: usize,
	/// How many times the harness started counting: the window a block was allocated in.
	generation: u64,
	/// This shard's allocations and their bytes during the current window.
	count: u64,
	bytes: u64,
	/// This shard's net retained bytes during the current window (allocated minus freed).
	retained: i64,
}

const _: () = assert!(core::mem::size_of::<CachePadded<Locked<Shard>>>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
	/// The block's address, or [`EMPTY`].
	at: usize,
	size: u64,
	/// The [`Shard::generation`] it was allocated in.
	generation: u64,
}

const EMPTY: usize = 0;

/// Sharded live-allocation table and exact global `live`/`peak` counters.
struct Table {
	shards: [CachePadded<Locked<Shard>>; SHARDS],
	/// Exact global bytes currently live from the open window's own allocations.
	live: CachePadded<AtomicU64>,
	/// Exact monotonic maximum of `live` over the open window, on a separate cache line so steady
	/// state reads stay shared in L1 across cores without bouncing with `live`.
	peak: CachePadded<AtomicU64>,
	/// Test-only linearization recorder, completely absent from preload builds.
	#[cfg(test)]
	tracing: core::sync::atomic::AtomicBool,
	#[cfg(test)]
	trace: std::sync::Mutex<Vec<test::TraceOp>>,
}

static TABLE: Table = Table::new();

/// Acquires all shard locks in ascending order before a `fork` snapshots the table.
pub extern "C" fn prepare() {
	TABLE.prepare();
}

/// Releases all shard locks in the parent after a prepared `fork`.
pub extern "C" fn parent() {
	TABLE.parent();
}

/// Resets all shard locks in a child created by a prepared `fork`.
pub extern "C" fn child() {
	TABLE.child();
}

#[cfg(unix)]
unsafe extern "C" {
	fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
	fn munmap(addr: *mut c_void, len: usize) -> c_int;
}

#[cfg(unix)]
const PROT_READ: c_int = 1;
#[cfg(unix)]
const PROT_WRITE: c_int = 2;
#[cfg(unix)]
const MAP_PRIVATE: c_int = 2;
#[cfg(target_os = "linux")]
const MAP_ANONYMOUS: c_int = 0x20;
#[cfg(target_os = "macos")]
const MAP_ANONYMOUS: c_int = 0x1000;
#[cfg(unix)]
const MAP_FAILED: *mut c_void = !0 as *mut c_void;

/// `len` bytes of zeroed pages of the table's own, or null.
fn map(len: usize) -> *mut c_void {
	// SAFETY: a private anonymous mapping, which starts zeroed.
	#[cfg(unix)]
	unsafe {
		let pages = mmap(
			core::ptr::null_mut(),
			len,
			PROT_READ | PROT_WRITE,
			MAP_PRIVATE | MAP_ANONYMOUS,
			-1,
			0,
		);
		if pages == MAP_FAILED {
			core::ptr::null_mut()
		} else {
			pages
		}
	}
}

/// Unmaps the `len` bytes [`map`] returned at `pages`.
///
/// # Safety
///
/// Nothing reaches the pages once unmapped.
unsafe fn unmap(pages: *mut c_void, len: usize) {
	// SAFETY: the caller's mapping.
	#[cfg(unix)]
	unsafe {
		munmap(pages, len);
	}
}

/// Hashes a 16-byte-aligned pointer address once with Fibonacci multiplication plus high-to-low
/// folding so both shard selection (low [`SHARD_BITS`] bits) and intra-shard slot probing (upper
/// bits) are uncorrelated even for page- or hugepage-aligned allocations.
#[inline(always)]
fn hash(at: usize) -> u64 {
	let h = ((at as u64) >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15);
	h ^ (h >> 32)
}

#[inline(always)]
fn shard_of_hash(h: u64) -> usize {
	(h as usize) & SHARD_MASK
}

#[cfg(test)]
#[inline(always)]
fn shard_of(at: usize) -> usize {
	shard_of_hash(hash(at))
}

impl Shard {
	const fn new() -> Self {
		Shard {
			slots: core::ptr::null_mut(),
			capacity_shift: 0,
			counting: false,
			len: 0,
			generation: 0,
			count: 0,
			bytes: 0,
			retained: 0,
		}
	}

	#[inline]
	fn capacity(&self) -> usize {
		if self.capacity_shift == 0 {
			0
		} else {
			1usize << self.capacity_shift
		}
	}

	#[inline]
	fn mask(&self) -> usize {
		(1usize << self.capacity_shift) - 1
	}

	#[inline(always)]
	fn index_of_hash(&self, h: u64) -> usize {
		((h >> SHARD_BITS) as usize) & self.mask()
	}

	#[inline(always)]
	fn index(&self, at: usize) -> usize {
		self.index_of_hash(hash(at))
	}

	/// The slot `i`, masked by the shard capacity: no slice, whose bounds check would link core's
	/// formatting and unwinding into the library.
	#[inline(always)]
	fn slot(&mut self, i: usize) -> &mut Slot {
		// SAFETY: `slots` maps `1 << capacity_shift` slots, which only this shard reaches, and
		// `i & self.mask()` is strictly below capacity whenever `capacity_shift > 0`.
		unsafe { &mut *self.slots.add(i & self.mask()) }
	}

	/// Inserts `block` (with precomputed `h = hash(block.at)`) into this shard. If `block.at` was
	/// already present (freed past this library and reused by the allocator), returns the replaced
	/// slot's live bytes if it belonged to the open window and removes them from this shard's
	/// `retained`.
	#[inline]
	fn insert(&mut self, block: Slot, h: u64) -> u64 {
		let at = block.at;
		if (self.len + 1) * 2 > self.capacity() {
			self.grow();
		}
		let mask = self.mask();
		let mut i = self.index_of_hash(h);
		loop {
			let cur = self.slot(i).at;
			if cur == EMPTY || cur == at {
				break;
			}
			i = (i + 1) & mask;
		}
		let was = self.slot(i).at;
		let mut overwritten_live = 0u64;
		if was == at {
			let old = *self.slot(i);
			if self.owns(&old) {
				overwritten_live = old.size;
				self.retained = self.retained.wrapping_sub(old.size as i64);
			}
		} else {
			self.len += 1;
		}
		*self.slot(i) = block;
		overwritten_live
	}

	/// Removes `at` (with precomputed `h = hash(at)`) using backward-shift deletion so tombstones
	/// never accumulate and steady-state alloc/free churn avoids `mmap`/`munmap` rehashes and
	/// cross-core TLB shootdowns.
	#[inline]
	fn remove(&mut self, at: usize, h: u64) -> Option<Slot> {
		if self.capacity_shift == 0 {
			return None;
		}
		let mask = self.mask();
		let mut i = self.index_of_hash(h);
		loop {
			let cur = self.slot(i).at;
			if cur == EMPTY {
				return None;
			}
			if cur == at {
				break;
			}
			i = (i + 1) & mask;
		}
		let block = *self.slot(i);
		self.len -= 1;
		let mut hole = i;
		let mut next = (hole + 1) & mask;
		loop {
			let candidate = *self.slot(next);
			if candidate.at == EMPTY {
				self.slot(hole).at = EMPTY;
				break;
			}
			let home = self.index(candidate.at);
			// Move `candidate` back into `hole` when `hole` lies in `[home, next)` cyclically.
			if (hole.wrapping_sub(home) & mask) < (next.wrapping_sub(home) & mask) {
				*self.slot(hole) = candidate;
				hole = next;
			}
			next = (next + 1) & mask;
		}
		Some(block)
	}

	/// Rehashes into at least four times as many slots as live blocks in this shard.
	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let Some(needed) = self.len.checked_add(1).and_then(|n| n.checked_mul(4)) else {
			refuse(b"swole preload: allocation table capacity overflowed\n\0");
		};
		let Some(capacity) = needed.checked_next_power_of_two() else {
			refuse(b"swole preload: allocation table capacity overflowed\n\0");
		};
		let capacity = capacity.max(INITIAL_CAPACITY);
		let Some(bytes) = capacity.checked_mul(core::mem::size_of::<Slot>()) else {
			refuse(b"swole preload: allocation table mapping overflowed\n\0");
		};
		// Zeroed, so every slot is EMPTY.
		let slots = map(bytes);
		if slots.is_null() {
			refuse(b"swole preload: cannot map the table of live allocations\n\0");
		}
		let (old, old_capacity) = (self.slots, self.capacity());
		self.slots = slots.cast();
		self.capacity_shift = capacity.trailing_zeros() as u8;
		self.len = 0;
		for i in 0..old_capacity {
			// SAFETY: the old mapping holds `old_capacity` slots, unmapped only below.
			let slot = unsafe { *old.add(i) };
			if slot.at != EMPTY {
				let _ = self.insert(slot, hash(slot.at));
			}
		}
		if old_capacity > 0 {
			// SAFETY: the old mapping, which nothing reaches once replaced.
			unsafe { unmap(old.cast(), old_capacity * core::mem::size_of::<Slot>()) };
		}
	}

	/// Whether `block` is the open window's own.
	#[inline(always)]
	fn owns(&self, block: &Slot) -> bool {
		self.counting && block.generation == self.generation
	}

	/// Tracks a non-null block of `size` bytes at `at` in this shard, returning
	/// `(counting, overwritten_live)` for the caller to apply to the global `live`/`peak`.
	#[inline(always)]
	fn track_local(&mut self, at: usize, h: u64, size: u64) -> (bool, u64) {
		let overwritten_live = self.insert(
			Slot {
				at,
				size,
				generation: self.generation,
			},
			h,
		);
		if self.counting {
			self.count = self.count.wrapping_add(1);
			self.bytes = self.bytes.wrapping_add(size);
			self.retained = self.retained.wrapping_add(size as i64);
		}
		(self.counting, overwritten_live)
	}

	/// Counts the free of `block`, which the shard no longer holds, returning how many bytes to
	/// subtract from the global `live`.
	#[inline]
	fn release_local(&mut self, block: &Slot) -> u64 {
		if self.counting {
			self.retained = self.retained.wrapping_sub(block.size as i64);
		}
		if self.owns(block) { block.size } else { 0 }
	}
}

impl Table {
	const fn new() -> Self {
		Self {
			shards: [const { CachePadded(Locked::new(Shard::new())) }; SHARDS],
			live: CachePadded(AtomicU64::new(0)),
			peak: CachePadded(AtomicU64::new(0)),
			#[cfg(test)]
			tracing: core::sync::atomic::AtomicBool::new(false),
			#[cfg(test)]
			trace: std::sync::Mutex::new(Vec::new()),
		}
	}

	#[cfg(test)]
	fn trace_linearize<R>(&self, op: test::TraceOp, f: impl FnOnce() -> R) -> R {
		if !self.tracing.load(Relaxed) {
			return f();
		}
		let mut log = self.trace.lock().expect("trace lock");
		let out = f();
		log.push(op);
		out
	}

	#[cfg(test)]
	fn trace_yield(&self) {
		if self.tracing.load(Relaxed) {
			std::thread::yield_now();
		}
	}

	/// Applies the net delta `add - sub1 - sub2` to `live` in at most one atomic RMW, returning
	/// the new `live` value if it increased. Must be called only while holding the shard lock(s)
	/// protecting the operation.
	#[inline]
	fn apply_live_only(&self, add: u64, sub1: u64, sub2: u64) -> Option<u64> {
		let (add, rem1) = if add >= sub1 { (add - sub1, 0) } else { (0, sub1 - add) };
		let (add, rem2) = if add >= sub2 { (add - sub2, 0) } else { (0, sub2 - add) };
		if add > 0 {
			Some(self.live.0.fetch_add(add, Relaxed).wrapping_add(add))
		} else {
			let dec = rem1.wrapping_add(rem2);
			if dec > 0 {
				self.live.0.fetch_sub(dec, Relaxed);
			}
			None
		}
	}

	/// Monotonically raises `peak` if `live` grew past it. Must be called before releasing the
	/// shard lock(s) held during [`Self::apply_live_only`].
	#[inline]
	fn raise_peak(&self, after: u64) {
		// `peak` is monotonically non-decreasing across a window, so a relaxed read that is
		// already >= `after` proves `peak` will stay >= `after` without dirtying its line.
		if after > self.peak.0.load(Relaxed) {
			self.peak.0.fetch_max(after, Relaxed);
		}
	}

	/// Applies the net delta `add - sub1 - sub2` to `live` in at most one atomic RMW and
	/// monotonically raises `peak` if `live` grew past it.
	#[cfg(not(test))]
	#[inline]
	fn apply_live_delta(&self, add: u64, sub1: u64, sub2: u64) {
		if let Some(after) = self.apply_live_only(add, sub1, sub2) {
			self.raise_peak(after);
		}
	}

	#[inline]
	fn with_all<R>(&self, f: impl FnOnce(&mut [Guard<'_, Shard>; SHARDS]) -> R) -> R {
		// `core::array::from_fn` evaluates indices `0..SHARDS` in strictly ascending order.
		let mut guards = core::array::from_fn(|i| self.shards[i].0.lock());
		#[cfg(test)]
		assert_eq!(super::lock::order::held_count(), SHARDS);
		f(&mut guards)
	}

	#[inline]
	fn allocated(&self, ptr: *mut c_void, size: usize) {
		if ptr.is_null() {
			return;
		}
		let at = ptr as usize;
		let h = hash(at);
		let size = size as u64;
		self.shards[shard_of_hash(h)].0.with(|shard| {
			let (counting, overwritten_live) = shard.track_local(at, h, size);
			#[cfg(not(test))]
			if counting {
				self.apply_live_delta(size, overwritten_live, 0);
			}
			#[cfg(test)]
			{
				let after = self.trace_linearize(
					test::TraceOp::Allocated {
						at,
						size: size as usize,
					},
					|| {
						if counting {
							self.apply_live_only(size, overwritten_live, 0)
						} else {
							None
						}
					},
				);
				if let Some(after) = after {
					self.trace_yield();
					self.raise_peak(after);
				}
			}
		});
	}

	#[inline]
	fn freed(&self, ptr: *mut c_void) {
		if ptr.is_null() {
			return;
		}
		let at = ptr as usize;
		let h = hash(at);
		self.shards[shard_of_hash(h)].0.with(|shard| {
			let released_live = shard.remove(at, h).map_or(0, |block| shard.release_local(&block));
			#[cfg(not(test))]
			if released_live > 0 {
				self.live.0.fetch_sub(released_live, Relaxed);
			}
			#[cfg(test)]
			self.trace_linearize(test::TraceOp::Freed { at }, || {
				if released_live > 0 {
					self.live.0.fetch_sub(released_live, Relaxed);
				}
			});
		});
	}

	#[inline]
	fn resizing(&self, ptr: *mut c_void) -> Option<Resizing> {
		if ptr.is_null() {
			return None;
		}
		let at = ptr as usize;
		let h = hash(at);
		self.shards[shard_of_hash(h)].0.with(|shard| {
			let removed = shard.remove(at, h);
			#[cfg(test)]
			self.trace_linearize(test::TraceOp::Resizing { at }, || {});
			removed.map(Resizing)
		})
	}

	#[inline]
	fn resized(&self, resizing: Option<Resizing>, released: bool, result: *mut c_void, size: usize) {
		let new_at = (!result.is_null()).then_some(result as usize);
		match (resizing, new_at) {
			(None, None) => {}
			(Some(Resizing(block)), None) => {
				let h = hash(block.at);
				let mut shard = self.shards[shard_of_hash(h)].0.lock();
				let sub = if released {
					shard.release_local(&block)
				} else {
					shard.insert(block, h)
				};
				#[cfg(not(test))]
				if shard.counting && sub > 0 {
					self.live.0.fetch_sub(sub, Relaxed);
				}
				#[cfg(test)]
				self.trace_linearize(
					test::TraceOp::Resized {
						old: Some(block),
						released,
						new_at: None,
						size,
					},
					|| {
						if shard.counting && sub > 0 {
							self.live.0.fetch_sub(sub, Relaxed);
						}
					},
				);
			}
			(None, Some(at)) => {
				let h = hash(at);
				let size_u64 = size as u64;
				let mut shard = self.shards[shard_of_hash(h)].0.lock();
				let (counting, overwritten_live) = shard.track_local(at, h, size_u64);
				#[cfg(not(test))]
				if counting {
					self.apply_live_delta(size_u64, overwritten_live, 0);
				}
				#[cfg(test)]
				{
					let after = self.trace_linearize(
						test::TraceOp::Resized {
							old: None,
							released,
							new_at: Some(at),
							size,
						},
						|| {
							if counting {
								self.apply_live_only(size_u64, overwritten_live, 0)
							} else {
								None
							}
						},
					);
					if let Some(after) = after {
						self.trace_yield();
						self.raise_peak(after);
					}
				}
			}
			(Some(Resizing(block)), Some(at)) => {
				let ha = hash(block.at);
				let hb = hash(at);
				let a = shard_of_hash(ha);
				let b = shard_of_hash(hb);
				let size_u64 = size as u64;
				if a == b {
					let mut shard = self.shards[a].0.lock();
					let sub1 = if released {
						shard.release_local(&block)
					} else {
						shard.insert(block, ha)
					};
					let (counting, sub2) = shard.track_local(at, hb, size_u64);
					#[cfg(not(test))]
					if counting {
						self.apply_live_delta(size_u64, sub1, sub2);
					}
					#[cfg(test)]
					{
						let after = self.trace_linearize(
							test::TraceOp::Resized {
								old: Some(block),
								released,
								new_at: Some(at),
								size,
							},
							|| {
								if counting {
									self.apply_live_only(size_u64, sub1, sub2)
								} else {
									None
								}
							},
						);
						if let Some(after) = after {
							self.trace_yield();
							self.raise_peak(after);
						}
					}
				} else {
					// Acquire both shard locks in strictly ascending index order so no deadlock can
					// arise with another cross-shard `resized`, a window boundary, or `fork`.
					let (mut first, mut second) = if a < b {
						let first = self.shards[a].0.lock();
						#[cfg(test)]
						self.trace_yield();
						(first, self.shards[b].0.lock())
					} else {
						let first = self.shards[b].0.lock();
						#[cfg(test)]
						self.trace_yield();
						(first, self.shards[a].0.lock())
					};
					let (old_shard, new_shard) = if a < b {
						(&mut *first, &mut *second)
					} else {
						(&mut *second, &mut *first)
					};
					let sub1 = if released {
						old_shard.release_local(&block)
					} else {
						old_shard.insert(block, ha)
					};
					let (counting, sub2) = new_shard.track_local(at, hb, size_u64);
					#[cfg(not(test))]
					if counting {
						self.apply_live_delta(size_u64, sub1, sub2);
					}
					#[cfg(test)]
					{
						let after = self.trace_linearize(
							test::TraceOp::Resized {
								old: Some(block),
								released,
								new_at: Some(at),
								size,
							},
							|| {
								if counting {
									self.apply_live_only(size_u64, sub1, sub2)
								} else {
									None
								}
							},
						);
						if let Some(after) = after {
							self.trace_yield();
							self.raise_peak(after);
						}
					}
				}
			}
		}
	}

	fn start(&self) {
		self.with_all(|shards| {
			self.live.0.store(0, Relaxed);
			self.peak.0.store(0, Relaxed);
			for shard in shards.iter_mut() {
				shard.generation = shard.generation.wrapping_add(1);
				shard.counting = true;
				shard.count = 0;
				shard.bytes = 0;
				shard.retained = 0;
			}
			#[cfg(test)]
			self.trace_linearize(test::TraceOp::Start, || {});
		});
	}

	fn stop(&self) {
		self.with_all(|shards| {
			for shard in shards.iter_mut() {
				shard.counting = false;
			}
			#[cfg(test)]
			self.trace_linearize(test::TraceOp::Stop, || {});
		});
	}

	fn read(&self) -> [u64; 3] {
		self.with_all(|shards| {
			let mut count = 0u64;
			let mut bytes = 0u64;
			for shard in shards.iter() {
				count = count.wrapping_add(shard.count);
				bytes = bytes.wrapping_add(shard.bytes);
			}
			[count, bytes, self.peak.0.load(Relaxed)]
		})
	}

	fn retained(&self) -> i64 {
		self.with_all(|shards| {
			let mut retained = 0i64;
			for shard in shards.iter() {
				retained = retained.wrapping_add(shard.retained);
			}
			retained
		})
	}

	fn prepare(&self) {
		for shard in &self.shards {
			shard.0.prepare();
		}
		#[cfg(test)]
		assert_eq!(super::lock::order::held_count(), SHARDS);
	}

	fn parent(&self) {
		for shard in self.shards.iter().rev() {
			shard.0.parent();
		}
	}

	fn child(&self) {
		for shard in self.shards.iter().rev() {
			shard.0.child();
		}
	}
}

/// Tracks a block of `size` bytes allocated at `ptr`, if it was, and counts it while counting.
#[inline]
pub fn allocated(ptr: *mut c_void, size: usize) {
	TABLE.allocated(ptr, size);
}

/// Untracks the block at `ptr`, counting its free while counting, before the allocator frees it:
/// once freed, another thread may be handed the same address. A block the table never held, as
/// one from before the library loaded, has no size to count.
#[inline]
pub fn freed(ptr: *mut c_void) {
	TABLE.freed(ptr);
}

/// A block a `realloc` is resizing: no longer in the table, whose address the allocator may hand
/// out again once it frees it, but its bytes still live.
pub struct Resizing(Slot);

/// Takes the block at `ptr` out of the table before a `realloc` resizes it, its bytes counted live
/// until [`resized`] says whether the allocator freed it.
#[inline]
pub fn resizing(ptr: *mut c_void) -> Option<Resizing> {
	TABLE.resizing(ptr)
}

/// Settles a `realloc` atomically across source and destination shards, so a window never opens or
/// closes between its halves: the block that [`resizing`] took out, freed when the allocator
/// `released` it, as a resize that succeeded did, else back in the table as it was; and the block
/// of `size` bytes it returned at `result`, if any.
#[inline]
pub fn resized(resizing: Option<Resizing>, released: bool, result: *mut c_void, size: usize) {
	TABLE.resized(resizing, released, result, size);
}

/// Zeroes the counts and starts counting, which the harness's meter calls as its window opens.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_start() {
	TABLE.start();
}

/// Stops counting, which the meter calls as its window closes.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_stop() {
	TABLE.stop();
}

/// Writes the allocations counted, their bytes, and the most bytes live at once to `out`.
///
/// # Safety
///
/// `out` holds three writable `u64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn swole_heap_read(out: *mut u64) {
	let counts = TABLE.read();
	for (i, count) in counts.into_iter().enumerate() {
		// SAFETY: the caller hands three.
		unsafe { out.add(i).write(count) };
	}
}

/// The last window's net change to the heap: the bytes it allocated less every byte it freed, so a
/// call that frees more than it keeps reads negative. A symbol of its own, since the buffer
/// [`swole_heap_read`] fills, which the harness owns, holds three counts.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_retained() -> i64 {
	TABLE.retained()
}

#[cfg(test)]
impl Drop for Table {
	fn drop(&mut self) {
		for shard in &self.shards {
			let mut guard = shard.0.lock();
			let cap = guard.capacity();
			if cap > 0 {
				// SAFETY: owned exclusively by this test Table being dropped.
				unsafe { unmap(guard.slots.cast(), cap * core::mem::size_of::<Slot>()) };
				guard.slots = core::ptr::null_mut();
				guard.capacity_shift = 0;
			}
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use std::collections::HashMap;
	use std::sync::Arc;
	use std::sync::atomic::{AtomicBool, AtomicUsize};

	#[derive(Clone, Copy, Debug)]
	pub(super) enum TraceOp {
		Allocated {
			at: usize,
			size: usize,
		},
		Freed {
			at: usize,
		},
		Resizing {
			at: usize,
		},
		Resized {
			old: Option<Slot>,
			released: bool,
			new_at: Option<usize>,
			size: usize,
		},
		Start,
		Stop,
	}

	#[derive(Default)]
	struct Expected {
		blocks: HashMap<usize, Slot>,
		active: HashMap<usize, ()>,
		counting: bool,
		generation: u64,
		count: u64,
		bytes: u64,
		live: u64,
		peak: u64,
		retained: i64,
	}

	impl Expected {
		fn insert_slot(&mut self, block: Slot) {
			if let Some(old) = self.blocks.insert(block.at, block)
				&& self.counting
				&& old.generation == self.generation
			{
				self.live -= old.size;
				self.retained -= old.size as i64;
			}
		}

		fn track(&mut self, at: usize, size: usize) {
			let size = size as u64;
			self.insert_slot(Slot {
				at,
				size,
				generation: self.generation,
			});
			if self.counting {
				self.count += 1;
				self.bytes += size;
				self.live += size;
				self.peak = self.peak.max(self.live);
				self.retained += size as i64;
			}
		}

		fn release(&mut self, block: &Slot) {
			if self.counting && block.generation == self.generation {
				self.live -= block.size;
			}
			if self.counting {
				self.retained -= block.size as i64;
			}
		}

		fn remove(&mut self, at: usize) {
			if let Some(block) = self.blocks.remove(&at) {
				self.release(&block);
			}
		}

		fn start(&mut self) {
			self.generation += 1;
			self.counting = true;
			self.count = 0;
			self.bytes = 0;
			self.live = 0;
			self.peak = 0;
			self.retained = 0;
		}

		fn stop(&mut self) {
			self.counting = false;
		}

		fn apply(&mut self, op: TraceOp) {
			match op {
				TraceOp::Allocated { at, size } => self.track(at, size),
				TraceOp::Freed { at } => self.remove(at),
				TraceOp::Resizing { at } => {
					let _ = self.blocks.remove(&at);
				}
				TraceOp::Resized {
					old,
					released,
					new_at,
					size,
				} => {
					if let Some(block) = old {
						if released {
							self.release(&block);
						} else {
							self.insert_slot(block);
						}
					}
					if let Some(at) = new_at {
						self.track(at, size);
					}
				}
				TraceOp::Start => self.start(),
				TraceOp::Stop => self.stop(),
			}
		}

		fn bypass_free(&mut self, at: usize) {
			self.active.remove(&at);
		}

		fn assert_matches_shards(&self, shards: [&Shard; SHARDS], table: &Table) {
			let mut count = 0u64;
			let mut bytes = 0u64;
			let mut retained = 0i64;
			let mut total_len = 0usize;
			let mut found = HashMap::new();
			for (shard_idx, shard) in shards.iter().enumerate() {
				assert_eq!(shard.counting, self.counting);
				assert_eq!(shard.generation, self.generation);
				count = count.wrapping_add(shard.count);
				bytes = bytes.wrapping_add(shard.bytes);
				retained = retained.wrapping_add(shard.retained);
				total_len += shard.len;
				let cap = shard.capacity();
				for i in 0..cap {
					// SAFETY: the shard's mapping holds `cap` slots and all shard locks are held.
					let slot = unsafe { *shard.slots.add(i) };
					if slot.at != EMPTY {
						assert_eq!(shard_of(slot.at), shard_idx);
						assert!(found.insert(slot.at, slot).is_none(), "duplicate key {:#x}", slot.at);
					}
				}
			}
			let live = table.live.0.load(Relaxed);
			let peak = table.peak.0.load(Relaxed);
			assert_eq!(
				[count, bytes, live, peak],
				[self.count, self.bytes, self.live, self.peak]
			);
			assert_eq!(retained, self.retained);
			assert_eq!(total_len, self.blocks.len());
			assert_eq!(found, self.blocks);
		}

		fn assert_matches(&self, table: &Table) {
			table.with_all(|guards| {
				let refs: [&Shard; SHARDS] = core::array::from_fn(|i| &*guards[i]);
				self.assert_matches_shards(refs, table);
			});
		}
	}

	struct Rng(u64);

	impl Rng {
		fn next(&mut self) -> u64 {
			self.0 ^= self.0 << 7;
			self.0 ^= self.0 >> 9;
			self.0
		}

		fn index(&mut self, len: usize) -> usize {
			(self.next() as usize) % len
		}
	}

	#[test]
	fn table_randomized_lifecycle_matches_reference() {
		let table = Table::new();
		let mut expected = Expected::default();
		let addresses: Vec<_> = (0..512).map(|i| 0x1000 + i * 16).collect();
		let mut rng = Rng(0x5eed_cafe_d15e_a5e5);

		for _ in 0..30_000 {
			let at = addresses[rng.index(addresses.len())];
			match rng.next() % 100 {
				0..=34 => {
					let size = rng.index(4096);
					table.allocated(at as *mut c_void, size);
					expected.track(at, size);
					expected.active.insert(at, ());
				}
				35..=54 => {
					table.freed(at as *mut c_void);
					expected.remove(at);
					expected.active.remove(&at);
				}
				55..=69 => expected.bypass_free(at),
				70..=84 => {
					if expected.active.contains_key(&at) {
						let result = if rng.next().is_multiple_of(3) {
							at
						} else {
							let mut result = addresses[rng.index(addresses.len())];
							while result != at && expected.active.contains_key(&result) {
								result = addresses[rng.index(addresses.len())];
							}
							result
						};
						let size = rng.index(4096);
						let old = table.resizing(at as *mut c_void);
						let old_expected = expected.blocks.remove(&at);
						assert_eq!(old.as_ref().map(|Resizing(b)| b.at), old_expected.map(|b| b.at));
						let released = rng.next().is_multiple_of(2);
						table.resized(old, released, result as *mut c_void, size);
						if let Some(block) = old_expected {
							if released {
								if expected.counting && block.generation == expected.generation {
									expected.live -= block.size;
								}
								if expected.counting {
									expected.retained -= block.size as i64;
								}
							} else {
								expected.blocks.insert(at, block);
							}
						}
						expected.track(result, size);
						expected.active.remove(&at);
						expected.active.insert(result, ());
					}
				}
				85..=92 => {
					table.start();
					expected.generation += 1;
					expected.counting = true;
					expected.count = 0;
					expected.bytes = 0;
					expected.live = 0;
					expected.peak = 0;
					expected.retained = 0;
				}
				_ => {
					table.stop();
					expected.counting = false;
				}
			}
			expected.assert_matches(&table);
		}
	}

	#[test]
	fn backward_shift_reinsert_and_wraparound_deletes_preserve_table_integrity() {
		let mut shard = Shard::new();
		// Seed initial table so `capacity_shift` is initialized.
		let first = (0x1000usize..0x10_0000)
			.step_by(16)
			.find(|&at| shard_of(at) == 0)
			.unwrap();
		assert_eq!(
			shard.insert(
				Slot {
					at: first,
					size: 11,
					generation: 1
				},
				hash(first)
			),
			0
		);
		// Pick addresses in shard 0 that collide at the last bucket (`mask`) to exercise wraparound.
		let target_bucket = shard.mask();
		let colliding: Vec<usize> = (0x1000usize..0x400_0000)
			.step_by(16)
			.filter(|&at| at != first && shard_of(at) == 0 && shard.index(at) == target_bucket)
			.take(6)
			.collect();
		assert_eq!(colliding.len(), 6);
		let _ = shard.remove(first, hash(first));

		for (idx, &at) in colliding.iter().enumerate() {
			assert_eq!(
				shard.insert(
					Slot {
						at,
						size: (idx as u64 + 1) * 10,
						generation: 1
					},
					hash(at)
				),
				0
			);
		}
		// Delete entries from the front and middle of the wrapped probe cluster and verify every
		// remaining colliding key is still found and never duplicated on re-insert.
		assert_eq!(
			shard.remove(colliding[0], hash(colliding[0])).map(|s| s.at),
			Some(colliding[0])
		);
		assert_eq!(
			shard.remove(colliding[2], hash(colliding[2])).map(|s| s.at),
			Some(colliding[2])
		);
		// Re-insert an existing colliding key after deletions.
		shard.counting = true;
		shard.generation = 1;
		assert_eq!(
			shard.insert(
				Slot {
					at: colliding[4],
					size: 99,
					generation: 1
				},
				hash(colliding[4])
			),
			50
		);
		let mut seen = HashMap::new();
		for i in 0..shard.capacity() {
			// SAFETY: the shard's mapping holds `capacity()` slots.
			let slot = unsafe { *shard.slots.add(i) };
			if slot.at != EMPTY {
				assert!(seen.insert(slot.at, slot.size).is_none(), "duplicate {:#x}", slot.at);
			}
		}
		assert_eq!(shard.len, 4);
		assert_eq!(seen.len(), 4);
		assert_eq!(seen[&colliding[1]], 20);
		assert_eq!(seen[&colliding[3]], 40);
		assert_eq!(seen[&colliding[4]], 99);
		assert_eq!(seen[&colliding[5]], 60);

		let cap = shard.capacity();
		// SAFETY: test-owned mapping.
		unsafe { unmap(shard.slots.cast(), cap * core::mem::size_of::<Slot>()) };
	}

	/// Multi-threaded cross-thread allocation, cross-shard realloc, and free stress test verifying
	/// exact totals (`count`, `bytes`, `retained == 0`, `live == 0`, valid `peak`).
	#[test]
	fn multithreaded_cross_thread_alloc_free_and_realloc_exact_totals() {
		let table = Table::new();
		// Find distinct addresses across many shards.
		let mut by_shard: Vec<Vec<usize>> = vec![Vec::new(); SHARDS];
		let mut addr = 0x10_0000usize;
		while by_shard.iter().any(|v| v.len() < 16) {
			let s = shard_of(addr);
			if by_shard[s].len() < 16 {
				by_shard[s].push(addr);
			}
			addr += 16;
		}
		// Partition addresses into 8 disjoint worker pools where each pair `(a, b)` spans distinct
		// shards (`shard_of(a) == s`, `shard_of(b) == (s + 1) % SHARDS`).
		let pools: Vec<Vec<(usize, usize)>> = (0..8)
			.map(|t| {
				(0..SHARDS)
					.map(|s| (by_shard[s][t * 2], by_shard[(s + 1) % SHARDS][t * 2 + 1]))
					.collect()
			})
			.collect();

		table.start();
		const ROUNDS: usize = 50;
		let round_barrier = std::sync::Barrier::new(8);
		std::thread::scope(|scope| {
			let table = &table;
			let round_barrier = &round_barrier;
			let (txs, rxs): (Vec<_>, Vec<_>) = (0..8).map(|_| std::sync::mpsc::channel::<(usize, usize)>()).unzip();
			for (tid, (pool, rx)) in pools.into_iter().zip(rxs).enumerate() {
				let next_tx = txs[(tid + 1) % 8].clone();
				scope.spawn(move || {
					for round in 0..ROUNDS {
						for &(a, b) in &pool {
							// Alternate direction each round (`lo -> hi` and `hi -> lo`) so cross-shard
							// reallocs exercise both lock orderings, then hand off to another thread to free.
							let (src, dst) = if round % 2 == 0 { (a, b) } else { (b, a) };
							assert_ne!(shard_of(src), shard_of(dst));
							table.allocated(src as *mut c_void, 64);
							let old = table.resizing(src as *mut c_void);
							assert!(old.is_some());
							table.resized(old, true, dst as *mut c_void, 128);
							next_tx.send((dst, 128)).unwrap();
						}
						for _ in 0..pool.len() {
							let (ptr, _) = rx.recv().unwrap();
							table.freed(ptr as *mut c_void);
						}
						// Wait for every peer's `freed(dst)` from this round before the next round
						// reuses `dst` as `src` (in real execution `freed(p)` completes before
						// `real.free(p)` can return `p` to the allocator for reuse).
						round_barrier.wait();
					}
				});
			}
		});
		table.stop();

		let expected_ops = (8 * SHARDS * ROUNDS) as u64;
		let [count, bytes, peak] = table.read();
		let retained = table.retained();
		assert_eq!(count, expected_ops * 2);
		assert_eq!(bytes, expected_ops * (64 + 128));
		assert_eq!(retained, 0);
		assert_eq!(table.live.0.load(Relaxed), 0);
		assert!(peak >= 128 && peak <= bytes, "peak={peak} bytes={bytes}");
		table.with_all(|shards| {
			for shard in shards.iter() {
				assert_eq!(shard.len, 0);
			}
		});
	}

	/// Multi-threaded test of true allocator address reuse during an in-flight cross-shard
	/// `realloc`: after `resizing(src)` removes `src`, a peer thread immediately allocates and
	/// frees the same `src` address concurrently with `resized(old, true, dst, 128)` (modeling
	/// glibc freeing `src` inside `real.realloc` and handing it to another thread before `resized`
	/// runs).
	#[test]
	fn multithreaded_address_reuse_during_inflight_realloc_exact_totals() {
		let table = Table::new();
		let mut by_shard: Vec<Vec<usize>> = vec![Vec::new(); SHARDS];
		let mut addr = 0x40_0000usize;
		while by_shard.iter().any(|v| v.len() < 8) {
			let s = shard_of(addr);
			if by_shard[s].len() < 8 {
				by_shard[s].push(addr);
			}
			addr += 16;
		}
		// 4 producer/reuser thread pairs = 8 concurrent threads spanning all 64 shards.
		let pools: Vec<Vec<(usize, usize)>> = (0..4)
			.map(|p| {
				(0..SHARDS)
					.map(|s| (by_shard[s][p * 2], by_shard[(s + 1) % SHARDS][p * 2 + 1]))
					.collect()
			})
			.collect();

		table.start();
		const ROUNDS: usize = 40;
		std::thread::scope(|scope| {
			let table = &table;
			for pool in pools {
				let count = pool.len();
				let (reuse_tx, reuse_rx) = std::sync::mpsc::channel::<usize>();
				let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
				scope.spawn(move || {
					for _ in 0..ROUNDS {
						for _ in 0..count {
							let reused = reuse_rx.recv().unwrap();
							table.allocated(reused as *mut c_void, 48);
							table.freed(reused as *mut c_void);
						}
						done_tx.send(()).unwrap();
					}
				});
				scope.spawn(move || {
					for round in 0..ROUNDS {
						for &(a, b) in &pool {
							let (src, dst) = if round % 2 == 0 { (a, b) } else { (b, a) };
							table.allocated(src as *mut c_void, 64);
							let old = table.resizing(src as *mut c_void);
							assert!(old.is_some());
							// Hand `src` to the reuser thread BEFORE `resized` settles, so `src` is
							// allocated and freed concurrently with cross-shard `resized`.
							reuse_tx.send(src).unwrap();
							table.resized(old, true, dst as *mut c_void, 128);
							table.freed(dst as *mut c_void);
						}
						done_rx.recv().unwrap();
					}
				});
			}
		});
		table.stop();

		let expected_ops = (4 * SHARDS * ROUNDS) as u64;
		let [count, bytes, peak] = table.read();
		let retained = table.retained();
		assert_eq!(count, expected_ops * 3);
		assert_eq!(bytes, expected_ops * (64 + 48 + 128));
		assert_eq!(retained, 0);
		assert_eq!(table.live.0.load(Relaxed), 0);
		assert!(peak >= 128 && peak <= bytes, "peak={peak} bytes={bytes}");
		table.with_all(|shards| {
			for shard in shards.iter() {
				assert_eq!(shard.len, 0);
			}
		});
	}

	/// Dedicated cross-shard `realloc` vs `swole_heap_start`/`stop` window-atomicity test:
	/// workers continuously move live 100-byte blocks between distinct shards (`a -> b -> a`)
	/// while the controller opens/closes/reads thousands of measurement windows. Any half-settled
	/// `realloc` would leave `retained != 0` or `bytes != count * 100`.
	#[test]
	fn concurrent_cross_shard_realloc_vs_window_start_stop_is_atomic() {
		let table = Table::new();
		// Build 8 pairs of addresses with strictly distinct shards (`shard(a) < shard(b)` and
		// alternating directions so both `a -> b` and `b -> a` run concurrently).
		let mut pairs = Vec::with_capacity(8);
		let mut cursor = 0x20_0000usize;
		while pairs.len() < 8 {
			let a = cursor;
			cursor += 16;
			let sa = shard_of(a);
			while shard_of(cursor) == sa {
				cursor += 16;
			}
			let b = cursor;
			cursor += 16;
			pairs.push((a, b));
		}
		for &(a, _) in &pairs {
			table.allocated(a as *mut c_void, 100);
		}

		let stop = Arc::new(AtomicBool::new(false));
		let reallocs = Arc::new(AtomicUsize::new(0));
		std::thread::scope(|scope| {
			for (idx, &(a, b)) in pairs.iter().enumerate() {
				let table = &table;
				let stop = Arc::clone(&stop);
				let reallocs = Arc::clone(&reallocs);
				scope.spawn(move || {
					let mut cur = a;
					let mut other = b;
					if idx % 2 == 1 {
						// Start from `b` on odd threads so both `lo -> hi` and `hi -> lo` collide.
						let old = table.resizing(cur as *mut c_void);
						table.resized(old, true, other as *mut c_void, 100);
						core::mem::swap(&mut cur, &mut other);
					}
					while !stop.load(Relaxed) {
						let old = table.resizing(cur as *mut c_void);
						assert!(old.is_some());
						table.resized(old, true, other as *mut c_void, 100);
						core::mem::swap(&mut cur, &mut other);
						reallocs.fetch_add(1, Relaxed);
					}
				});
			}

			// Wait until workers are actively moving blocks across shards.
			while reallocs.load(Relaxed) < 1000 {
				std::thread::yield_now();
			}
			let mut observed_nonzero = 0usize;
			for _ in 0..2000 {
				table.start();
				std::thread::yield_now();
				table.stop();
				let [count, bytes, peak] = table.read();
				let retained = table.retained();
				// Every settled 100B->100B realloc adds +100 and subtracts -100 -> retained MUST be 0!
				assert_eq!(retained, 0, "half-settled realloc leaked into window: count={count}");
				assert_eq!(bytes, count * 100);
				// At most 8 distinct blocks exist; each pre-window block moved into the window adds
				// at most 100B to `live`, so `peak <= 800`.
				assert!(peak <= 800, "unexpected peak={peak} for 8 100-byte blocks");
				if count > 0 {
					observed_nonzero += 1;
					assert!(peak >= 100, "count={count} but peak={peak}");
				}
			}
			assert!(observed_nonzero > 0, "expected at least one realloc inside a window");
			stop.store(true, Relaxed);
		});
	}

	/// Seeded concurrent simulation driving the real `Table` and `Locked` across 20 seeds of
	/// 6 concurrent threads (alloc, free, opposite-direction cross-shard `realloc` both growing
	/// and shrinking, same-shard in-place `realloc`, null-shrink and failed OOM `realloc`,
	/// concurrent in-flight address reuse immediately after `resizing()`, window `start`/`stop`,
	/// and `atfork` `prepare`/`parent`), with yield points between `lo`/`hi` lock acquisitions and
	/// between `live` and `peak` updates.
	///
	/// Every lock acquisition enforces strict ascending lock-address order in `lock::order`, every
	/// `with_all` and `prepare()` asserts all `SHARDS` locks are held, and every window snapshot,
	/// `prepare()` snapshot, and seed completion asserts exact bit-for-bit equality (`count`,
	/// `bytes`, `live`, `peak`, `retained`, and all live slots) against the single-lock `Expected`
	/// reference table replayed in the real `Table`'s linearization order.
	#[test]
	fn seeded_concurrent_simulation_matches_single_lock_reference() {
		let mut by_shard: Vec<Vec<usize>> = vec![Vec::new(); SHARDS];
		let mut addr = 0x80_0000usize;
		while by_shard.iter().any(|v| v.len() < 12) {
			let s = shard_of(addr);
			if by_shard[s].len() < 12 {
				by_shard[s].push(addr);
			}
			addr += 16;
		}
		// 4 disjoint worker pools of `(a, b, c)` triples spanning 3 distinct shards each.
		let pools: Vec<Vec<(usize, usize, usize)>> = (0..4)
			.map(|w| {
				(0..16)
					.map(|k| {
						let s = (w * 16 + k) % SHARDS;
						(
							by_shard[s][w * 3],
							by_shard[(s + 1) % SHARDS][w * 3 + 1],
							by_shard[(s + 2) % SHARDS][w * 3 + 2],
						)
					})
					.collect()
			})
			.collect();

		let cross_shard_reallocs = AtomicUsize::new(0);
		let same_shard_reallocs = AtomicUsize::new(0);
		let failed_or_null_reallocs = AtomicUsize::new(0);
		let inflight_reuses = AtomicUsize::new(0);
		let window_snapshots = AtomicUsize::new(0);
		let fork_snapshots = AtomicUsize::new(0);

		for seed in 1u64..=20 {
			let table = Table::new();
			table.tracing.store(true, Relaxed);
			let expected = std::sync::Mutex::new(Expected::default());
			let stop = AtomicBool::new(false);

			let replay_into = |exp: &mut Expected| {
				let mut log = table.trace.lock().expect("trace lock");
				for op in log.drain(..) {
					exp.apply(op);
				}
			};

			std::thread::scope(|scope| {
				let table = &table;
				let expected = &expected;
				let stop = &stop;
				let cross_shard_reallocs = &cross_shard_reallocs;
				let same_shard_reallocs = &same_shard_reallocs;
				let failed_or_null_reallocs = &failed_or_null_reallocs;
				let inflight_reuses = &inflight_reuses;
				let window_snapshots = &window_snapshots;
				let fork_snapshots = &fork_snapshots;

				// 4 worker threads plus a paired in-flight address reuser thread.
				let (reuse_tx, reuse_rx) = std::sync::mpsc::channel::<(usize, std::sync::mpsc::Sender<()>)>();
				let reuser = scope.spawn(move || {
					while let Ok((reused, ack)) = reuse_rx.recv() {
						table.allocated(reused as *mut c_void, 48);
						table.freed(reused as *mut c_void);
						inflight_reuses.fetch_add(1, Relaxed);
						let _ = ack.send(());
					}
				});

				let mut workers = Vec::new();
				for (wid, pool) in pools.iter().enumerate() {
					let reuse_tx = reuse_tx.clone();
					workers.push(scope.spawn(move || {
						let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15)
							^ ((wid as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9)));
						for step in 0..80 {
							let (a, b, c) = pool[rng.index(pool.len())];
							let (src, dst) = if step % 2 == 0 { (a, b) } else { (b, a) };
							let init_sz = ((rng.next() % 240) + 32) as usize;
							match rng.next() % 6 {
								// Cross-shard realloc (growing or shrinking) paired with concurrent
								// in-flight address reuse of `src` immediately after `resizing(src)`.
								0 | 1 => {
									table.allocated(src as *mut c_void, init_sz);
									let old = table.resizing(src as *mut c_void);
									assert!(old.is_some());
									let (ack_tx, ack_rx) = std::sync::mpsc::channel();
									reuse_tx.send((src, ack_tx)).unwrap();
									let next_sz = if rng.next().is_multiple_of(2) {
										init_sz + 96
									} else {
										init_sz / 2 + 1
									};
									table.resized(old, true, dst as *mut c_void, next_sz);
									cross_shard_reallocs.fetch_add(1, Relaxed);
									table.freed(dst as *mut c_void);
									ack_rx.recv().unwrap();
								}
								// Same-shard in-place realloc.
								2 => {
									table.allocated(src as *mut c_void, init_sz);
									let old = table.resizing(src as *mut c_void);
									assert!(old.is_some());
									let next_sz = ((rng.next() % 256) + 16) as usize;
									table.resized(old, true, src as *mut c_void, next_sz);
									same_shard_reallocs.fetch_add(1, Relaxed);
									table.freed(src as *mut c_void);
								}
								// Null-shrink `realloc(p, 0)` (`released = true, result = null`).
								3 => {
									table.allocated(src as *mut c_void, init_sz);
									let old = table.resizing(src as *mut c_void);
									assert!(old.is_some());
									table.resized(old, true, core::ptr::null_mut(), 0);
									failed_or_null_reallocs.fetch_add(1, Relaxed);
								}
								// Failed OOM `realloc` (`released = false, result = null`), then free.
								4 => {
									table.allocated(src as *mut c_void, init_sz);
									let old = table.resizing(src as *mut c_void);
									assert!(old.is_some());
									table.resized(old, false, core::ptr::null_mut(), init_sz + 1024);
									failed_or_null_reallocs.fetch_add(1, Relaxed);
									table.freed(src as *mut c_void);
								}
								// Independent third-shard alloc + free racing with shrinking reallocs.
								_ => {
									table.allocated(c as *mut c_void, ((rng.next() % 192) + 16) as usize);
									table.freed(c as *mut c_void);
								}
							}
						}
					}));
				}
				drop(reuse_tx);

				// Window controller thread: opens/closes windows and verifies exact equality with
				// the single-lock `Expected` reference under the all-shard lock.
				let window = scope.spawn(move || {
					while !stop.load(Relaxed) {
						table.start();
						std::thread::yield_now();
						table.stop();
						table.with_all(|guards| {
							let mut exp = expected.lock().expect("expected lock");
							replay_into(&mut exp);
							let refs: [&Shard; SHARDS] = core::array::from_fn(|i| &*guards[i]);
							exp.assert_matches_shards(refs, table);
						});
						window_snapshots.fetch_add(1, Relaxed);
					}
				});

				// `atfork` thread: repeatedly takes `prepare()` across all 64 shards, verifies
				// exact equality with `Expected` while all 64 locks are held, and releases via
				// `parent()`.
				let forker = scope.spawn(move || {
					while !stop.load(Relaxed) {
						table.prepare();
						{
							let mut exp = expected.lock().expect("expected lock");
							replay_into(&mut exp);
							// SAFETY: `table.prepare()` exclusively holds all `SHARDS` locks.
							let refs: [&Shard; SHARDS] =
								core::array::from_fn(|i| unsafe { table.shards[i].0.get_prepared() });
							exp.assert_matches_shards(refs, table);
						}
						table.parent();
						fork_snapshots.fetch_add(1, Relaxed);
						std::thread::yield_now();
					}
				});

				for w in workers {
					w.join().unwrap();
				}
				reuser.join().unwrap();
				stop.store(true, Relaxed);
				window.join().unwrap();
				forker.join().unwrap();
			});

			let mut exp = expected.into_inner().expect("expected lock");
			replay_into(&mut exp);
			exp.assert_matches(&table);
			assert!(exp.blocks.is_empty());
		}

		assert!(cross_shard_reallocs.load(Relaxed) > 1000);
		assert!(same_shard_reallocs.load(Relaxed) > 400);
		assert!(failed_or_null_reallocs.load(Relaxed) > 800);
		assert!(inflight_reuses.load(Relaxed) > 1000);
		assert!(window_snapshots.load(Relaxed) > 20);
		assert!(fork_snapshots.load(Relaxed) > 20);
	}
}
