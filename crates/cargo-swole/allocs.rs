//! Heap allocation counts, shared by each library that interposes the allocator: what the
//! allocations made while the harness's meter has them count add up to, the most bytes they held
//! at once, and the call's net change to the heap, frees of blocks from before it included. Each
//! library's own glue forwards each call to the allocator and reports it here.

use core::ffi::{c_int, c_void};

use super::lock::Locked;
use super::refuse;

/// Each block allocated since the library loaded and not yet freed, by address, with its size and
/// the window it was allocated in, so a free during a window subtracts its size from the call's
/// net change, and from the live bytes only what the window added; and the counts, kept with the
/// blocks under one lock so no thread sees one moved without another. An open-addressed table in
/// pages of its own, so it never allocates through the allocator it watches.
struct Table {
	slots: *mut Slot,
	/// A power of two, or zero before the first insert.
	capacity: usize,
	len: usize,
	/// Slots of removed blocks, which a probe passes over.
	removed: usize,
	/// Whether the harness's meter has the table count.
	counting: bool,
	/// The window's allocations and their bytes.
	count: u64,
	bytes: u64,
	/// The bytes the window's own blocks hold, and the most they held at once.
	live: u64,
	peak: u64,
	/// The bytes the window allocated less every byte it freed, its blocks or older ones.
	retained: i64,
	/// How many times the harness started counting: the window a block was allocated in.
	generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
	/// The block's address, or [`EMPTY`] or [`REMOVED`].
	at: usize,
	size: u64,
	/// The [`Table::generation`] it was allocated in.
	generation: u64,
}

const EMPTY: usize = 0;
const REMOVED: usize = 1;

static TABLE: Locked<Table> = Locked::new(Table::new());

/// Acquires the table lock before a `fork` snapshots it.
pub extern "C" fn prepare() {
	TABLE.prepare();
}

/// Releases the table lock in the parent after a prepared `fork`.
pub extern "C" fn parent() {
	TABLE.parent();
}

/// Releases the table lock in a child created by a prepared `fork`.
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

impl Table {
	const fn new() -> Self {
		Table {
			slots: core::ptr::null_mut(),
			capacity: 0,
			len: 0,
			removed: 0,
			counting: false,
			count: 0,
			bytes: 0,
			live: 0,
			peak: 0,
			retained: 0,
			generation: 0,
		}
	}

	fn index(&self, at: usize) -> usize {
		(at >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - self.capacity.trailing_zeros())
	}

	/// The slot `i`, which must be below the capacity: no slice, whose bounds check would link
	/// core's formatting and unwinding into the library.
	fn slot(&mut self, i: usize) -> &mut Slot {
		// SAFETY: `slots` maps `capacity` slots, which only this table reaches, and callers
		// mask `i` by the capacity.
		unsafe { &mut *self.slots.add(i & (self.capacity - 1)) }
	}

	fn insert(&mut self, block: Slot) {
		let at = block.at;
		if (self.len + self.removed + 1) * 2 > self.capacity {
			self.grow();
		}
		let mut i = self.index(at);
		let mut removed = None;
		// A block the table holds already the allocator handed out again, which it never does
		// for a live one, unless it was freed past this library: it is the new one.
		loop {
			match self.slot(i).at {
				EMPTY => {
					i = removed.unwrap_or(i);
					break;
				}
				REMOVED => {
					removed.get_or_insert(i);
				}
				found if found == at => break,
				_ => {}
			}
			i += 1;
		}
		let was = self.slot(i).at;
		if was == at {
			let old = *self.slot(i);
			if self.owns(&old) {
				self.live -= old.size;
				self.retained -= old.size as i64;
			}
		}
		let slot = self.slot(i);
		*slot = block;
		if was == REMOVED {
			self.removed -= 1;
		}
		if was != at {
			self.len += 1;
		}
	}

	fn remove(&mut self, at: usize) -> Option<Slot> {
		if self.capacity == 0 {
			return None;
		}
		let mut i = self.index(at);
		loop {
			match self.slot(i).at {
				EMPTY => return None,
				found if found == at => break,
				_ => i += 1,
			}
		}
		let slot = self.slot(i);
		let block = *slot;
		slot.at = REMOVED;
		self.len -= 1;
		self.removed += 1;
		Some(block)
	}

	/// Rehashes into twice as many slots as the live blocks need, dropping removed ones.
	fn grow(&mut self) {
		let capacity = ((self.len + 1) * 4).next_power_of_two().max(4096);
		let bytes = capacity * core::mem::size_of::<Slot>();
		// Zeroed, so every slot EMPTY.
		let slots = map(bytes);
		if slots.is_null() {
			refuse(b"swole preload: cannot map the table of live allocations\n\0");
		}
		let (old, old_capacity) = (self.slots, self.capacity);
		self.slots = slots.cast();
		self.capacity = capacity;
		self.len = 0;
		self.removed = 0;
		for i in 0..old_capacity {
			// SAFETY: the old mapping holds `old_capacity` slots, unmapped only below.
			let slot = unsafe { *old.add(i) };
			if slot.at > REMOVED {
				self.insert(slot);
			}
		}
		if old_capacity > 0 {
			// SAFETY: the old mapping, which nothing reaches once replaced.
			unsafe { unmap(old.cast(), old_capacity * core::mem::size_of::<Slot>()) };
		}
	}

	/// Whether `block` is the open window's own.
	fn owns(&self, block: &Slot) -> bool {
		self.counting && block.generation == self.generation
	}

	/// Tracks a block of `size` bytes the allocator returned at `ptr`, counting it while counting.
	fn track(&mut self, ptr: *mut c_void, size: usize) {
		if ptr.is_null() {
			return;
		}
		let size = size as u64;
		self.insert(Slot {
			at: ptr as usize,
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

	/// Counts the free of `block`, which the table no longer holds.
	fn release(&mut self, block: &Slot) {
		if self.owns(block) {
			self.live -= block.size;
		}
		if self.counting {
			self.retained -= block.size as i64;
		}
	}
}

/// Tracks a block of `size` bytes allocated at `ptr`, if it was, and counts it while counting.
pub fn allocated(ptr: *mut c_void, size: usize) {
	if ptr.is_null() {
		return;
	}
	TABLE.with(|table| table.track(ptr, size));
}

/// Untracks the block at `ptr`, counting its free while counting, before the allocator frees it:
/// once freed, another thread may be handed the same address. A block the table never held, as
/// one from before the library loaded, has no size to count.
pub fn freed(ptr: *mut c_void) {
	if ptr.is_null() {
		return;
	}
	TABLE.with(|table| {
		if let Some(block) = table.remove(ptr as usize) {
			table.release(&block);
		}
	});
}

/// A block a `realloc` is resizing: no longer in the table, whose address the allocator may hand
/// out again once it frees it, but its bytes still live.
pub struct Resizing(Slot);

/// Takes the block at `ptr` out of the table before a `realloc` resizes it, its bytes counted live
/// until [`resized`] says whether the allocator freed it.
pub fn resizing(ptr: *mut c_void) -> Option<Resizing> {
	if ptr.is_null() {
		return None;
	}
	TABLE.with(|table| table.remove(ptr as usize).map(Resizing))
}

/// Settles a `realloc` under one lock, so a window never opens or closes between its halves: the
/// block that [`resizing`] took out, freed when the allocator `released` it, as a resize that
/// succeeded did, else back in the table as it was; and the block of `size` bytes it returned at
/// `result`, if any.
pub fn resized(resizing: Option<Resizing>, released: bool, result: *mut c_void, size: usize) {
	TABLE.with(|table| {
		if let Some(Resizing(block)) = resizing {
			if released {
				table.release(&block);
			} else {
				table.insert(block);
			}
		}
		table.track(result, size);
	});
}

/// Zeroes the counts and starts counting, which the harness's meter calls as its window opens.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_start() {
	TABLE.with(|table| {
		table.generation += 1;
		table.counting = true;
		table.count = 0;
		table.bytes = 0;
		table.live = 0;
		table.peak = 0;
		table.retained = 0;
	});
}

/// Stops counting, which the meter calls as its window closes.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_stop() {
	TABLE.with(|table| table.counting = false);
}

/// Writes the allocations counted, their bytes, and the most bytes live at once to `out`.
///
/// # Safety
///
/// `out` holds three writable `u64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn swole_heap_read(out: *mut u64) {
	let counts = TABLE.with(|table| [table.count, table.bytes, table.peak]);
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
	TABLE.with(|table| table.retained)
}

#[cfg(test)]
mod test {
	use super::*;
	use std::collections::HashMap;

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
		fn track(&mut self, at: usize, size: usize) {
			let size = size as u64;
			if let Some(old) = self.blocks.insert(
				at,
				Slot {
					at,
					size,
					generation: self.generation,
				},
			) && self.counting
				&& old.generation == self.generation
			{
				self.live -= old.size;
				self.retained -= old.size as i64;
			}
			if self.counting {
				self.count += 1;
				self.bytes += size;
				self.live += size;
				self.peak = self.peak.max(self.live);
				self.retained += size as i64;
			}
		}

		fn remove(&mut self, at: usize) {
			if let Some(block) = self.blocks.remove(&at) {
				if self.counting && block.generation == self.generation {
					self.live -= block.size;
				}
				if self.counting {
					self.retained -= block.size as i64;
				}
			}
		}

		fn bypass_free(&mut self, at: usize) {
			self.active.remove(&at);
		}

		fn assert_matches(&self, table: &mut Table) {
			assert_eq!(table.len, self.blocks.len());
			assert_eq!(table.counting, self.counting);
			assert_eq!(table.generation, self.generation);
			assert_eq!(
				[table.count, table.bytes, table.live, table.peak],
				[self.count, self.bytes, self.live, self.peak]
			);
			assert_eq!(table.retained, self.retained);
			let mut found = HashMap::new();
			for i in 0..table.capacity {
				// SAFETY: the table's mapping holds `capacity` slots.
				let slot = unsafe { *table.slots.add(i) };
				if slot.at > REMOVED {
					assert!(found.insert(slot.at, slot).is_none(), "duplicate key {:#x}", slot.at);
				}
			}
			assert_eq!(found, self.blocks);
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
		let mut table = Table::new();
		let mut expected = Expected::default();
		let addresses: Vec<_> = (0..256).map(|i| 0x1000 + i * 16).collect();
		let mut rng = Rng(0x5eed_cafe_d15e_a5e5);

		for _ in 0..20_000 {
			let at = addresses[rng.index(addresses.len())];
			match rng.next() % 100 {
				0..=34 => {
					let size = rng.index(4096);
					table.track(at as *mut c_void, size);
					expected.track(at, size);
					expected.active.insert(at, ());
				}
				35..=54 => {
					if let Some(block) = table.remove(at) {
						table.release(&block);
					}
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
						let old = table.remove(at);
						let old_expected = expected.blocks.remove(&at);
						assert_eq!(old.map(|block| block.at), old_expected.map(|block| block.at));
						let released = rng.next().is_multiple_of(2);
						if let Some(block) = old {
							if released {
								table.release(&block);
								if expected.counting && block.generation == expected.generation {
									expected.live -= block.size;
								}
								if expected.counting {
									expected.retained -= block.size as i64;
								}
							} else {
								table.insert(block);
								expected.blocks.insert(at, block);
							}
						}
						table.track(result as *mut c_void, size);
						expected.track(result, size);
						expected.active.remove(&at);
						expected.active.insert(result, ());
					}
				}
				85..=92 => {
					table.generation += 1;
					table.counting = true;
					table.count = 0;
					table.bytes = 0;
					table.live = 0;
					table.peak = 0;
					table.retained = 0;
					expected.generation += 1;
					expected.counting = true;
					expected.count = 0;
					expected.bytes = 0;
					expected.live = 0;
					expected.peak = 0;
					expected.retained = 0;
				}
				_ => {
					table.counting = false;
					expected.counting = false;
				}
			}
			expected.assert_matches(&mut table);
		}
	}

	#[test]
	fn tombstone_reinsert_does_not_duplicate_a_colliding_key() {
		let mut table = Table::new();
		table.track(0x1000 as *mut c_void, 11);
		let first = 0x1000;
		let home = table.index(first);
		let second = (0x1010..0x1000 + 16 * 1_000_000)
			.step_by(16)
			.find(|&at| table.index(at) == home)
			.expect("a colliding address");
		table.track(second as *mut c_void, 22);
		let removed = table.remove(first).unwrap();
		table.release(&removed);
		table.track(second as *mut c_void, 33);

		let mut found = 0;
		for i in 0..table.capacity {
			// SAFETY: the table's mapping holds `capacity` slots.
			if unsafe { (*table.slots.add(i)).at } == second {
				found += 1;
			}
		}
		assert_eq!(found, 1);
		assert_eq!(table.len, 1);
	}
}
