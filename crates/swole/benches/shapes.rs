//! Each shape of function, borrow, and closure `#[bench]` takes, which `cargo test --benches` runs
//! once: a shape the expansion cannot type fails to compile, and one it passes wrongly fails an
//! assertion.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use swole::{Iterations, bench};

#[bench]
fn error_path() -> Result<(), ()> {
	Err(())
}

#[bench(setup = Default::default, items = 2)]
fn inferred(n: usize) {
	assert_eq!(n, 0);
}

fn text() -> String {
	" a b ".to_owned()
}

fn spaced(text: &str) {
	assert!(text.starts_with(' '));
}

#[bench(setup = text)]
fn borrows_str(text: &str) -> &str {
	text.trim()
}

#[bench(setup = || vec![1, 0, 2])]
fn borrows_slices(bytes: &[u8]) -> Vec<&[u8]> {
	bytes.split(|&byte| byte == 0).collect()
}

/// An inline setup builds the state, and the result borrows the input prepared for this call.
#[bench(args = [3], setup = |len| vec![1u8; len], each = Vec::clone)]
fn borrows_prepared(bytes: &[u8]) -> &[u8] {
	assert_eq!(bytes.len(), 3);
	&bytes[1..]
}

/// An output whose type has no name to write, which owns what it holds.
#[bench(setup = text)]
fn returns_unnamed(text: &str) -> impl Iterator<Item = u8> + use<> {
	text.to_owned().into_bytes().into_iter()
}

#[bench(setup = Mutex::default)]
fn borrows_guard(lock: &Mutex<u64>) -> MutexGuard<'_, u64> {
	lock.try_lock().expect("the last call's guard is dropped")
}

#[bench(setup = || Box::new(1))]
extern "C" fn borrows_mutably(n: &mut u64) -> &mut u64 {
	*n += 1;
	n
}

/// Without setup, an output borrows from the argument itself.
#[bench(args = ["a ", "b "])]
fn borrows_argument(text: &str) -> &str {
	text.trim()
}

/// A new input for each call, from a clone of its argument.
#[bench(args = [2, 4], setup = |len| vec![0; len], items = |len| len)]
fn takes_closure_output(items: Vec<u8>) -> usize {
	assert!(!items.is_empty());
	items.len()
}

/// A typed closure takes a `&&str` as the `&str` it names, as a path does.
#[bench(args = &["a", "b"], setup = |text: &str| text.to_owned())]
fn takes_typed_closure_output(text: &str) -> usize {
	text.len()
}

/// Steps that share the input, the first made by a block.
#[bench(
	setup = || vec![1, 2],
	before = {
		let len = 2;
		move |items| assert_eq!(items.len(), len)
	},
	after = |items: &[u8]| assert_eq!(items, [1, 2]),
)]
fn shares_with_steps(items: &[u8]) -> &u8 {
	&items[0]
}

/// A closure that says only that it borrows still learns what.
#[bench(setup = || vec![1], before = |items: &mut _| items.push(2), after = |items: &mut _| items.clear())]
fn lends_to_references(items: &mut Vec<u8>) {
	items.push(3);
}

#[bench(args = [3], setup = Vec::with_capacity, before = Vec::clear, after = |items| assert_eq!(items.len(), 1))]
fn lends_to_steps(items: &mut Vec<u8>) {
	assert!(items.is_empty());
	items.push(1);
}

#[bench(self_timed, args = [3], setup = |len| vec![0u8; len])]
fn times_itself(items: &mut [u8], iterations: Iterations) -> Duration {
	assert_eq!(items.len(), 3);
	let start = Instant::now();
	for i in iterations {
		items[0] = i as u8;
	}
	start.elapsed()
}

/// A closure's fixture declares its own count, and its steps and output still see only the input.
#[bench(args = [3], setup = |len| swole::with_items(vec![1; len], len), before = |items| assert_eq!(items.len(), 3))]
fn borrows_counted(items: &[u8]) -> &[u8] {
	&items[1..]
}

/// The pieces of a declaration, each in the invisible group `macro_rules` passes it in.
macro_rules! grouped {
	($name:ident, $input:ty, $output:ty, $setup:expr, $before:expr) => {
		#[bench(setup = $setup, before = $before)]
		fn $name(input: $input) -> $output {
			input
		}
	};
}

grouped!(grouped_closures, &mut Vec<u8>, &mut [u8], || vec![1], |items| items
	.push(1));
grouped!(grouped_paths, &str, &str, text, spaced);

fn main() {
	swole::main();
}
