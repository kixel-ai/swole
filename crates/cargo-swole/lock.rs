//! The spin lock of the preloaded libraries' tables, which take no allocator and no libc: a
//! library that interposes the allocator cannot lock through one that may allocate.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering::*};

/// A `T` that one thread at a time reaches, through [`Locked::with`].
pub struct Locked<T> {
	held: AtomicBool,
	value: UnsafeCell<T>,
}

// SAFETY: `value` is reached only while `held` is this thread's.
unsafe impl<T> Sync for Locked<T> {}

impl<T> Locked<T> {
	pub const fn new(value: T) -> Self {
		Self {
			held: AtomicBool::new(false),
			value: UnsafeCell::new(value),
		}
	}

	/// Runs `f` on the value, under the lock.
	pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
		while self.held.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
			core::hint::spin_loop();
		}
		// SAFETY: the lock gives this thread the value alone.
		let out = f(unsafe { &mut *self.value.get() });
		self.held.store(false, Release);
		out
	}

	/// Frees the lock in a child `fork` made, whose only thread holds nothing, though the thread
	/// that held it in the parent may have.
	#[cfg_attr(not(test_shim), expect(dead_code, reason = "only the test preload forks with a table"))]
	pub fn forked(&self) {
		self.held.store(false, Release);
	}
}
