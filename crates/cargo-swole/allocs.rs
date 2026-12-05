//! Heap allocation counts, shared by each library that interposes the allocator: what the
//! allocations made while the harness's meter has them count add up to, the most bytes they held
//! at once, and the call's net change to the heap, frees of blocks from before it included. Each
//! library's own glue forwards each call to the allocator and reports it here.

use core::cell::UnsafeCell;
use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicBool, Ordering::*};

use super::refuse;

struct Shared<T>(UnsafeCell<T>);

// SAFETY: TABLE, the one user, is reached only under LOCK.
unsafe impl<T> Sync for Shared<T> {}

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
	size_buckets: [u64; 7],
	realloc_growth: u64,
	realloc_moves: u64,
	/// The bytes the window's own blocks hold, and the most they held at once.
	live: u64,
	peak: u64,
	/// The bytes the window allocated less every byte it freed, its blocks or older ones.
	retained: i64,
	/// How many times the harness started counting: the window a block was allocated in.
	generation: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Slot {
	/// The block's address, or [`EMPTY`] or [`REMOVED`].
	at: usize,
	size: u64,
	/// The [`Table::generation`] it was allocated in.
	generation: u64,
}

const EMPTY: usize = 0;
const REMOVED: usize = 1;

static TABLE: Shared<Table> = Shared(UnsafeCell::new(Table::new()));
static LOCK: AtomicBool = AtomicBool::new(false);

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

#[cfg(windows)]
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
	fn VirtualAlloc(addr: *mut c_void, len: usize, kind: u32, protect: u32) -> *mut c_void;
	fn VirtualFree(addr: *mut c_void, len: usize, kind: u32) -> c_int;
}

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
		if pages == MAP_FAILED { core::ptr::null_mut() } else { pages }
	}
	// SAFETY: committed pages of a new reservation, which start zeroed: MEM_COMMIT | MEM_RESERVE,
	// PAGE_READWRITE.
	#[cfg(windows)]
	unsafe {
		VirtualAlloc(core::ptr::null_mut(), len, 0x3000, 0x04)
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
	// SAFETY: the caller's reservation, released whole: MEM_RELEASE takes no length.
	#[cfg(windows)]
	unsafe {
		let _ = len;
		VirtualFree(pages, 0, 0x8000);
	}
}

/// Runs `f` on the table, under its lock.
fn locked<R>(f: impl FnOnce(&mut Table) -> R) -> R {
	while LOCK.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
		core::hint::spin_loop();
	}
	// SAFETY: the lock gives this thread the table alone.
	let out = f(unsafe { &mut *TABLE.0.get() });
	LOCK.store(false, Release);
	out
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
			size_buckets: [0; 7],
			realloc_growth: 0,
			realloc_moves: 0,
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
		// A block the table holds already the allocator handed out again, which it never does
		// for a live one, unless it was freed past this library: it is the new one.
		while !matches!(self.slot(i).at, EMPTY | REMOVED) && self.slot(i).at != at {
			i += 1;
		}
		let slot = self.slot(i);
		let was = slot.at;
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
			let bucket = match size {
				0..=16 => 0,
				17..=64 => 1,
				65..=256 => 2,
				257..=1024 => 3,
				1025..=4096 => 4,
				4097..=65536 => 5,
				_ => 6,
			};
			self.size_buckets[bucket] += 1;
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
	locked(|table| table.track(ptr, size));
}

/// Untracks the block at `ptr`, counting its free while counting, before the allocator frees it:
/// once freed, another thread may be handed the same address. A block the table never held, as
/// one from before the library loaded, has no size to count.
pub fn freed(ptr: *mut c_void) {
	if ptr.is_null() {
		return;
	}
	locked(|table| {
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
	locked(|table| table.remove(ptr as usize).map(Resizing))
}

/// Settles a `realloc` under one lock, so a window never opens or closes between its halves: the
/// block that [`resizing`] took out, freed when the allocator `released` it, as a resize that
/// succeeded did, else back in the table as it was; and the block of `size` bytes it returned at
/// `result`, if any. `original` lets a successful resize be classified even if the old
/// block was outside the table.
pub fn resized(
	original: *mut c_void,
	resizing: Option<Resizing>,
	released: bool,
	result: *mut c_void,
	size: usize,
) {
	locked(|table| {
		let resized = table.counting && !original.is_null() && !result.is_null();
		if resized && result != original {
			table.realloc_moves += 1;
		}
		if let Some(Resizing(block)) = resizing {
			if resized && size as u64 > block.size {
				table.realloc_growth += 1;
			}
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
	locked(|table| {
		table.generation += 1;
		table.counting = true;
		table.count = 0;
		table.bytes = 0;
		table.size_buckets = [0; 7];
		table.realloc_growth = 0;
		table.realloc_moves = 0;
		table.live = 0;
		table.peak = 0;
		table.retained = 0;
	});
}

/// Stops counting, which the meter calls as its window closes.
#[unsafe(no_mangle)]
pub extern "C" fn swole_heap_stop() {
	locked(|table| table.counting = false);
}

/// Writes the allocations counted, their bytes, and the most bytes live at once to `out`.
///
/// # Safety
///
/// `out` holds three writable `u64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn swole_heap_read(out: *mut u64) {
	let counts = locked(|table| [table.count, table.bytes, table.peak]);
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
	locked(|table| table.retained)
}

/// Writes the last window's seven size buckets and its counts of reallocations that grew or moved.
///
/// # Safety
/// `out` holds nine writable `u64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn swole_heap_profile(out: *mut u64) {
	let profile = locked(|table| {
		let [a, b, c, d, e, f, g] = table.size_buckets;
		[a, b, c, d, e, f, g, table.realloc_growth, table.realloc_moves]
	});
	// SAFETY: the caller provides space for the entire profile.
	unsafe { core::ptr::copy_nonoverlapping(profile.as_ptr(), out, profile.len()) };
}
