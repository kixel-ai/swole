//! Count allocations over the entire sampler, including work outside its clock that
//! the separate allocation pass over a single call cannot see.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::__private::{Bench, BuildArgument, Window, argument};
use crate::{bench, time_sample};

struct Counting;

thread_local! {
	static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: System handles each request unchanged. The count is local to the test
// thread and uses no allocations, including when another test runs concurrently.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		ALLOCATIONS.set(ALLOCATIONS.get().wrapping_add(1));
		// SAFETY: the caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: the block and layout came from System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

static CALLS: AtomicUsize = AtomicUsize::new(0);
static CLONES: AtomicUsize = AtomicUsize::new(0);

#[bench]
fn bare() {
	CALLS.fetch_add(1, Relaxed);
}

#[bench(args = [4_294_967_296])]
fn scalar(n: u64) {
	assert_eq!(n, 1 << 32);
	CALLS.fetch_add(1, Relaxed);
}

// A raw array has no Display for naming a case.
#[derive(Clone, Copy)]
struct Block([u8; 256]);

impl fmt::Display for Block {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.0.len().fmt(f)
	}
}

#[bench(args = [Block([7; 256])])]
fn array(block: Block) {
	assert_eq!(block.0, [7; 256]);
	CALLS.fetch_add(1, Relaxed);
}

struct CloneOnly(usize);

impl fmt::Display for CloneOnly {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.0.fmt(f)
	}
}

impl Clone for CloneOnly {
	fn clone(&self) -> Self {
		assert_eq!(CLONES.fetch_add(1, Relaxed), CALLS.load(Relaxed));
		Self(self.0)
	}
}

#[bench(args = [CloneOnly(7)])]
fn clone_only(n: CloneOnly) {
	assert_eq!(n.0, 7);
	CALLS.fetch_add(1, Relaxed);
}

#[test]
fn samples_use_constant_storage_and_call_once_per_iteration() {
	let _serial = super::serial();
	const ITERATIONS: u64 = 100_000;
	for name in ["bare", "scalar", "array", "clone_only"] {
		let bench = inventory::iter::<Bench>
			.into_iter()
			.find(|b| b.module == module_path!() && b.name == name)
			.unwrap();
		CALLS.store(0, Relaxed);
		CLONES.store(0, Relaxed);
		let case = (bench.cases)().pop().unwrap();
		let (_, mut sampler) = case.prepare().build(name).unwrap();
		if name == "clone_only" {
			assert_eq!(sampler.window().to_string(), "call input_clone");
		} else {
			assert_eq!(sampler.window(), Window::Sample, "{name}");
		}
		let before = ALLOCATIONS.get();
		time_sample(name, sampler.as_mut(), ITERATIONS).unwrap();
		assert_eq!(ALLOCATIONS.get(), before, "{name}");
		assert_eq!(CALLS.load(Relaxed), ITERATIONS as usize, "{name}");
		let clones = if name == "clone_only" { ITERATIONS as usize } else { 0 };
		assert_eq!(CLONES.load(Relaxed), clones, "{name}");
	}

	let mut raw = argument([7u8; 256], |bytes| bytes[0]).sampler();
	assert_eq!(raw.window(), Window::Sample);
	let before = ALLOCATIONS.get();
	time_sample("raw", raw.as_mut(), ITERATIONS).unwrap();
	assert_eq!(ALLOCATIONS.get(), before);
}
