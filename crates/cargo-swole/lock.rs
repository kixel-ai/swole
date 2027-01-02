//! The spin lock of the preloaded libraries' tables, which take no allocator and no libc: a
//! library that interposes the allocator cannot lock through one that may allocate.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering::*};

/// A `T` that one thread at a time reaches, through [`Locked::with`] or [`Locked::lock`].
pub struct Locked<T> {
	held: AtomicBool,
	value: UnsafeCell<T>,
}

// SAFETY: `value` is reached only while `held` is this thread's.
unsafe impl<T> Sync for Locked<T> {}

/// Exclusive guard for a [`Locked<T>`], releasing the spin lock on drop.
pub struct Guard<'a, T>(&'a Locked<T>);

impl<T> Deref for Guard<'_, T> {
	type Target = T;

	#[inline]
	fn deref(&self) -> &T {
		// SAFETY: this guard holds `self.0`'s lock exclusively.
		unsafe { &*self.0.value.get() }
	}
}

impl<T> DerefMut for Guard<'_, T> {
	#[inline]
	fn deref_mut(&mut self) -> &mut T {
		// SAFETY: this guard holds `self.0`'s lock exclusively.
		unsafe { &mut *self.0.value.get() }
	}
}

impl<T> Drop for Guard<'_, T> {
	#[inline]
	fn drop(&mut self) {
		self.0.parent();
	}
}

impl<T> Locked<T> {
	pub const fn new(value: T) -> Self {
		Self {
			held: AtomicBool::new(false),
			value: UnsafeCell::new(value),
		}
	}

	/// Acquires the lock and returns an RAII guard that releases it on drop.
	#[inline]
	pub fn lock(&self) -> Guard<'_, T> {
		self.prepare();
		Guard(self)
	}

	/// Runs `f` on the value, under the lock.
	#[inline]
	pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
		let mut guard = self.lock();
		f(&mut guard)
	}

	/// Acquires the lock for an `atfork` prepare callback using test-and-test-and-set so waiting
	/// threads spin on shared reads instead of issuing exclusive cache writes.
	#[inline]
	pub fn prepare(&self) {
		#[cfg(test)]
		order::check_ascending(self as *const Self as usize);
		while self.held.swap(true, Acquire) {
			while self.held.load(Relaxed) {
				core::hint::spin_loop();
			}
		}
		#[cfg(test)]
		order::record_acquired(self as *const Self as usize);
	}

	/// Releases the lock for an `atfork` parent callback.
	#[inline]
	pub fn parent(&self) {
		#[cfg(test)]
		order::record_released(self as *const Self as usize);
		self.held.store(false, Release);
	}

	/// Releases the lock for an `atfork` child callback. The child has only the thread that called
	/// `fork`, so the lock's inherited state cannot be left held by another thread.
	#[inline]
	pub fn child(&self) {
		#[cfg(test)]
		order::record_released(self as *const Self as usize);
		self.held.store(false, Release);
	}

	/// Reads the guarded value while the current thread holds this lock through [`Self::prepare`].
	///
	/// # Safety
	///
	/// The caller exclusively holds this lock for the lifetime of the returned reference.
	#[cfg(test)]
	pub(crate) unsafe fn get_prepared(&self) -> &T {
		// SAFETY: caller exclusively holds this lock via `prepare()`.
		unsafe { &*self.value.get() }
	}
}

#[cfg(test)]
pub(crate) mod order {
	use std::cell::RefCell;

	std::thread_local! {
		static HELD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
	}

	pub(super) fn check_ascending(addr: usize) {
		HELD.with(|held| {
			let held = held.borrow();
			for &prev in held.iter() {
				assert!(
					prev < addr,
					"spinlock order violation: acquiring {addr:#x} while holding {prev:#x}"
				);
			}
		});
	}

	pub(super) fn record_acquired(addr: usize) {
		HELD.with(|held| held.borrow_mut().push(addr));
	}

	pub(super) fn record_released(addr: usize) {
		HELD.with(|held| {
			let mut held = held.borrow_mut();
			let pos = held
				.iter()
				.rposition(|&a| a == addr)
				.expect("releasing spinlock not held by current thread");
			held.remove(pos);
		});
	}

	pub(crate) fn held_count() -> usize {
		HELD.with(|held| held.borrow().len())
	}
}
