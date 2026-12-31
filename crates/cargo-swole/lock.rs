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
		self.prepare();
		// SAFETY: the lock gives this thread the value alone.
		let out = f(unsafe { &mut *self.value.get() });
		self.parent();
		out
	}

	/// Acquires the lock for an `atfork` prepare callback.
	pub fn prepare(&self) {
		while self.held.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
			core::hint::spin_loop();
		}
	}

	/// Releases the lock for an `atfork` parent callback.
	pub fn parent(&self) {
		self.held.store(false, Release);
	}

	/// Releases the lock for an `atfork` child callback. The child has only the thread that called
	/// `fork`, so the lock's inherited state cannot be left held by another thread.
	pub fn child(&self) {
		self.held.store(false, Release);
	}
}
