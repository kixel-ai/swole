//! Where a benchmark's allocations come from, from the Callgrind profiles sim already reads:
//! Callgrind names each call into one of glibc's allocating functions by the callers on its stack
//! (`--separate-callers`), and the site an allocation comes from is the first of them in the
//! workspace's own crates, else the first outside the allocator, glibc, and Rust's standard
//! library, whose generic helpers count as the code that called them.

use std::collections::{BTreeMap, BTreeSet};

/// glibc's allocating functions, each as Callgrind may name it, whose calls count as the
/// allocation interposer counts them: one each, but for a call one of them makes to another, as
/// `realloc` of no block makes to `malloc`.
pub const ENTRIES: [&str; 18] = [
	"malloc",
	"__libc_malloc",
	"calloc",
	"__libc_calloc",
	"realloc",
	"__libc_realloc",
	"reallocarray",
	"__libc_reallocarray",
	"posix_memalign",
	"__posix_memalign",
	"aligned_alloc",
	"__libc_aligned_alloc",
	"memalign",
	"__libc_memalign",
	"valloc",
	"__libc_valloc",
	"pvalloc",
	"__libc_pvalloc",
];

/// How many callers Callgrind names each allocating call by: deeper than any chain of library
/// helpers between a benchmark's code and the allocator.
pub const CALLERS: usize = 40;

const FREE: [&str; 2] = ["free", "__libc_free"];

/// The options that have Callgrind name each allocating call by its callers. They move no count,
/// only how a function's cost is split among its callers, so the fingerprint leaves them out.
pub fn options() -> impl Iterator<Item = String> {
	ENTRIES.iter().map(|entry| {
		// One more for `realloc`, whose first caller may be `reallocarray`, so a resize to zero
		// through it still names the 40 callers `reallocarray`'s own stack does.
		let callers = if realloc(entry) { CALLERS + 1 } else { CALLERS };
		format!("--separate-callers{callers}={entry}")
	})
}

/// Whether an edge from glibc's realloc to free is worth checking as a zero-size resize.
pub fn resize_free(callee: &str, caller: &str, object: &str) -> bool {
	FREE.contains(&callee) && realloc(caller) && libc(object)
}

fn realloc(name: &str) -> bool {
	matches!(name, "realloc" | "__libc_realloc")
}

/// The stack of the allocating entry whose direct call to glibc free releases a block to size zero.
pub fn zero_resize(stack: &[Frame]) -> Option<&[Frame]> {
	let [free, resize, callers @ ..] = stack else {
		return None;
	};
	if !free.system || !FREE.contains(&free.name.as_str()) || !resize.system || !realloc(&resize.name) {
		return None;
	}
	// glibc's reallocarray passes a checked product to realloc. Attribute the free to
	// that outer call just as we would attribute a successful reallocation; either way the
	// stack is as deep as that call's own, since `realloc` names one caller more.
	let start = if callers
		.first()
		.is_some_and(|frame| frame.system && matches!(frame.name.as_str(), "reallocarray" | "__libc_reallocarray"))
	{
		2
	} else {
		1
	};
	Some(&stack[start..])
}

/// A function on an allocating call's stack.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Frame {
	/// Its name, as Callgrind demangles it.
	pub name: String,
	/// Whether glibc, its dynamic loader, or swole's preload holds it, whose functions allocate
	/// for their callers or pass a call on, or no object Valgrind can name does, as the stubs that
	/// jump from one library's function to another's.
	pub system: bool,
}

impl Frame {
	/// The function `name` in the object Callgrind calls `object`, its file name.
	pub fn new(name: &str, object: &str) -> Self {
		let system = libc(object)
			|| object.starts_with("ld-linux")
			|| object.starts_with("ld-") && object.ends_with(".so")
			|| object.starts_with("preload-")
			|| object == "???";
		Self {
			name: name.to_owned(),
			system,
		}
	}
}

/// How many allocations each stack of a benchmark's allocating calls made, innermost first, the
/// allocating function first and at least one caller after it.
pub type Stacks = BTreeMap<Vec<Frame>, u64>;

/// Where allocations come from: the function on their stack [`sites`] picks, and the function it
/// called toward the allocator.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Site {
	pub function: String,
	pub calling: String,
}

/// How many allocations each site of a benchmark made.
pub type Sites = BTreeMap<Site, u64>;

/// Every site of `sites` as `--report` writes it, the most allocations first.
pub fn report(sites: &Sites) -> serde_json::Value {
	let mut sorted: Vec<(&Site, &u64)> = sites.iter().collect();
	sorted.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
	sorted
		.into_iter()
		.map(|(site, allocations)| {
			serde_json::json!({
				"function": site.function,
				"calling": site.calling,
				"allocations": allocations,
			})
		})
		.collect()
}

/// Whether `name` is one of glibc's allocating functions in `object`, glibc's.
pub fn entry(name: &str, object: &str) -> bool {
	ENTRIES.contains(&name) && libc(object)
}

/// Whether `object` is glibc: `libc.so.6`, or before 2.34, `libc-2.31.so`.
fn libc(object: &str) -> bool {
	object.starts_with("libc.so") || object.starts_with("libc-") && object.ends_with(".so")
}

/// The sites of `stacks`, given the crates the workspace's own code is in, when they add up to
/// `counted`, the allocation pass's count of the same call, or with no exact count to check them
/// by, as a sampled call's; else why not, such as a call that failed to allocate, which Callgrind
/// sees and the allocation pass does not count.
pub fn checked(stacks: &Stacks, own: &BTreeSet<String>, counted: Option<u64>) -> Result<Sites, String> {
	let sited: u64 = stacks.values().sum();
	match counted {
		Some(counted) if counted != sited => Err(format!(
			"Callgrind saw {sited} calls into glibc's allocator, but the allocation pass counted {counted} allocations \
			 of the same call"
		)),
		_ => Ok(sites(stacks, own)),
	}
}

/// The sites of `stacks`, given the crates the workspace's own code is in, as rustc names them.
pub fn sites(stacks: &Stacks, own: &BTreeSet<String>) -> Sites {
	let mut sites = Sites::new();
	for (stack, &calls) in stacks {
		*sites.entry(site(stack, own)).or_default() += calls;
	}
	sites
}

/// The site of an allocating call whose `stack` is innermost first, the allocating function first:
/// the first caller in one of the `own` crates, else the first outside the allocator, glibc, and
/// Rust's standard library, else the first outside glibc.
fn site(stack: &[Frame], own: &BTreeSet<String>) -> Site {
	let site = |i: usize| Site {
		function: stack[i].name.clone(),
		calling: stack[i - 1].name.clone(),
	};
	// A global allocator's own code, between Rust's allocation shim and glibc, is the allocator's.
	let start = stack
		.iter()
		.rposition(|frame| shim(&frame.name))
		.map_or(1, |shim| shim + 1)
		.min(stack.len() - 1)
		.max(1);
	let first = |pick: &dyn Fn(&Frame, &[&str]) -> bool| {
		(start..stack.len()).find(|&i| {
			let frame = &stack[i];
			!frame.system && !ENTRIES.contains(&frame.name.as_str()) && pick(frame, &crates(&frame.name))
		})
	};
	let ours = first(&|_, crates| crates.iter().any(|name| own.contains(*name)));
	let outside = || first(&|_, crates| !standard(crates));
	// A stack of the standard library's and glibc's alone, as a thread's start, names the innermost
	// function of the standard library's, such as the helper a thread's closure is inlined into.
	let innermost = || first(&|_, _| true);
	site(ours.or_else(outside).or_else(innermost).unwrap_or(start))
}

/// Whether `name` is Rust's allocation shim, which a `#[global_allocator]`'s code runs under.
fn shim(name: &str) -> bool {
	let name = name.strip_prefix("__rustc::").unwrap_or(name);
	matches!(name, "__rust_alloc" | "__rust_alloc_zeroed" | "__rust_realloc")
}

/// The crates of Rust's standard library a benchmark's code calls into.
const STANDARD: [&str; 5] = ["core", "alloc", "std", "hashbrown", "__rustc"];

/// The types a path may name without a crate, which the language defines.
const PRIMITIVES: [&str; 18] = [
	"bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
	"f32", "f64", "_",
];

/// Whether a function of `crates`, from [`crates`], is Rust's standard library's: a path in one
/// of its crates, or a method of a type the standard library or the language defines through a
/// trait the standard library does, but not a trait of another crate's a standard type implements.
fn standard(crates: &[&str]) -> bool {
	!crates.is_empty() && crates.iter().all(|name| STANDARD.contains(name))
}

/// The crates the function `name`, as Callgrind demangles it, belongs to: its path's first, or for
/// a method `<Type as Trait>::method`, the type's and the trait's, a type the language defines
/// counting as `core`'s; none for a function of no crate, as C's.
fn crates(name: &str) -> Vec<&str> {
	if ["__rust_", "__rdl_", "__rg_"]
		.iter()
		.any(|prefix| name.starts_with(prefix))
	{
		return vec!["__rustc"];
	}
	let mut path = name;
	loop {
		let trimmed = path
			.trim_start_matches(['&', '*'])
			.trim_start_matches("mut ")
			.trim_start_matches("const ")
			.trim_start_matches("dyn ");
		if trimmed == path {
			break;
		}
		path = trimmed;
	}
	if path.starts_with(['[', '(']) {
		return vec!["core"];
	}
	if let Some(qualified) = path.strip_prefix('<') {
		// `<Type as Trait>::method` or `<Type>::method`, each part of which may nest `<...>`.
		let mut depth = 0;
		let mut end = None;
		let mut split = None;
		for (i, c) in qualified.char_indices() {
			match c {
				'<' => depth += 1,
				'>' if depth == 0 => {
					end = Some(i);
					break;
				}
				'>' => depth -= 1,
				' ' if depth == 0 && split.is_none() && qualified[i..].starts_with(" as ") => split = Some(i),
				_ => {}
			}
		}
		let Some(end) = end else {
			return Vec::new();
		};
		return match split {
			Some(split) => [
				crates(&qualified[..split]),
				crates(&qualified[split + " as ".len()..end]),
			]
			.concat(),
			None => crates(&qualified[..end]),
		};
	}
	let first = path.split(['<', ':']).next().unwrap_or(path);
	let rest = &path[first.len()..];
	if rest.starts_with("::") {
		vec![first]
	} else if (rest.is_empty() || rest.starts_with('<')) && PRIMITIVES.contains(&first) {
		vec!["core"]
	} else {
		Vec::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_a_resize_to_zero_by_its_outer_calls_whole_stack() {
		let callers = |n: usize| (0..n).map(|i| Frame::new(&format!("a::f{i}"), "bench"));
		let libc = |name: &str| Frame::new(name, "libc.so.6");
		let option = |entry: &str| options().find(|option| option.ends_with(&format!("={entry}"))).unwrap();
		// At the depth limit, `realloc` names every caller of its own call as deep as `malloc` does,
		// and every caller of `reallocarray`'s beside it.
		assert_eq!(option("realloc"), format!("--separate-callers{}=realloc", CALLERS + 1));
		assert_eq!(
			option("reallocarray"),
			format!("--separate-callers{CALLERS}=reallocarray")
		);
		let direct: Vec<Frame> = [libc("free"), libc("realloc")]
			.into_iter()
			.chain(callers(CALLERS + 1))
			.collect();
		assert_eq!(zero_resize(&direct).unwrap(), &direct[1..]);
		let outer: Vec<Frame> = [libc("free"), libc("realloc"), libc("reallocarray")]
			.into_iter()
			.chain(callers(CALLERS))
			.collect();
		assert_eq!(zero_resize(&outer).unwrap().len(), CALLERS + 1);
		assert_eq!(zero_resize(&outer).unwrap()[0], libc("reallocarray"));
	}

	#[test]
	fn checks_sites_against_the_allocation_pass() {
		let stacks = Stacks::from([(vec![Frame::new("malloc", "libc.so.6"), Frame::new("a::f", "bench")], 2)]);
		let own = BTreeSet::new();
		assert_eq!(checked(&stacks, &own, Some(2)).unwrap().values().sum::<u64>(), 2);
		assert_eq!(checked(&stacks, &own, None).unwrap().len(), 1);
		let err = checked(&stacks, &own, Some(1)).unwrap_err();
		assert!(err.contains("saw 2 calls") && err.contains("counted 1"), "{err}");
	}

	#[test]
	fn tells_the_standard_library_from_other_crates() {
		for name in [
			"alloc::fmt::format::format_inner",
			"<alloc::raw_vec::RawVecInner>::finish_grow",
			"<alloc::raw_vec::RawVecInner<_>>::reserve::do_reserve_and_handle::<alloc::alloc::Global>",
			"<alloc::string::String as core::fmt::Write>::write_str",
			"<i32 as core::fmt::Display>::fmt",
			"<&mut alloc::string::String as core::fmt::Write>::write_str",
			"<[u8] as alloc::slice::hack::ConvertVec>::to_vec",
			"<hashbrown::raw::RawTable<(u64, a::Foo)>>::reserve_rehash",
			"std::sys::backtrace::__rust_begin_short_backtrace::<a::spawned::{closure#0}, usize>",
			"__rustc::__rust_alloc",
			"__rust_realloc",
			"__rdl_alloc",
			"<alloc::vec::Vec<a::Foo> as core::clone::Clone>::clone",
		] {
			assert!(standard(&crates(name)), "{name}");
		}
		for name in [
			"a::decode",
			"<a::Foo as core::clone::Clone>::clone",
			"<u64 as a::Encode>::encode",
			"<alloc::vec::Vec<u8> as a::Encode>::encode",
			"<a::Foo>::new",
			"a::spawned::{closure#0}",
			"<smallvec::SmallVec<[a::X; 4]>>::try_grow",
			"strdup",
			"u64ish::f",
			"<unbalanced",
		] {
			assert!(!standard(&crates(name)), "{name}");
		}
		assert_eq!(crates("<u64 as a::Encode>::encode"), ["core", "a"]);
		assert_eq!(crates("<smallvec::SmallVec<[a::X; 4]>>::try_grow"), ["smallvec"]);
		assert!(crates("strdup").is_empty());
	}

	/// The site of `stack`, glibc's, its loader's, and stubs' frames known by name, with `a` the
	/// workspace's own crate.
	fn site_of(stack: &[&str]) -> (String, String) {
		let stack: Vec<Frame> = stack
			.iter()
			.map(|name| {
				let object = match *name {
					"strdup" | "pthread_create" | "pthread_getattr_np" | "start_thread" | "clone" | "realloc"
					| "malloc" | "calloc" => "libc.so.6",
					"allocate_dtv" => "ld-linux-x86-64.so.2",
					"0x0000000004939450" => "???",
					_ => "bench",
				};
				Frame::new(name, object)
			})
			.collect();
		let Site { function, calling } = site(&stack, &BTreeSet::from(["a".to_owned()]));
		(function, calling)
	}

	#[test]
	fn names_the_first_caller_of_the_workspaces_own_else_outside_the_standard_library() {
		let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
		assert_eq!(
			site_of(&[
				"malloc",
				"__rustc::__rust_alloc",
				"<alloc::raw_vec::RawVecInner>::finish_grow",
				"<alloc::raw_vec::RawVec<u64>>::grow_one",
				"a::fill",
				"a::bench",
			]),
			pair("a::fill", "<alloc::raw_vec::RawVec<u64>>::grow_one")
		);
		// Past another crate's container, to the workspace's code that grew it.
		assert_eq!(
			site_of(&[
				"malloc",
				"<smallvec::SmallVec<[a::X; 4]>>::try_grow",
				"<a::Waiter>::register",
				"a::bench",
			]),
			pair("<a::Waiter>::register", "<smallvec::SmallVec<[a::X; 4]>>::try_grow")
		);
		// With none of the workspace's on the stack, the first outside the standard library.
		assert_eq!(
			site_of(&[
				"malloc",
				"<smallvec::SmallVec<[u8; 4]>>::try_grow",
				"std::rt::lang_start"
			]),
			pair("<smallvec::SmallVec<[u8; 4]>>::try_grow", "malloc")
		);
		// Called outright.
		assert_eq!(
			site_of(&["calloc", "a::zeroed", "a::bench"]),
			pair("a::zeroed", "calloc")
		);
		// Through glibc's or its loader's own allocating function.
		assert_eq!(site_of(&["malloc", "strdup", "a::copy"]), pair("a::copy", "strdup"));
		assert_eq!(
			site_of(&[
				"calloc",
				"allocate_dtv",
				"0x0000000004939450",
				"pthread_create",
				"a::spawn"
			]),
			pair("a::spawn", "pthread_create")
		);
		// A global allocator's own code is the allocator's, up to Rust's shim.
		assert_eq!(
			site_of(&[
				"malloc",
				"<std::alloc::System as core::alloc::global::GlobalAlloc>::alloc",
				"<a::Counting as core::alloc::global::GlobalAlloc>::alloc",
				"__rustc::__rust_alloc",
				"alloc::alloc::exchange_malloc",
				"a::boxed",
			]),
			pair("a::boxed", "alloc::alloc::exchange_malloc")
		);
		// A thread's start, the standard library's and glibc's alone, by the innermost of the
		// standard library's, which a closure may be inlined into.
		assert_eq!(
			site_of(&[
				"realloc",
				"0x0000000004939450",
				"pthread_getattr_np",
				"std::sys::pal::unix::stack_overflow::imp::make_handler",
				"start_thread",
				"clone",
			]),
			pair(
				"std::sys::pal::unix::stack_overflow::imp::make_handler",
				"pthread_getattr_np"
			)
		);
		// A shim as the outermost caller Callgrind kept names it.
		assert_eq!(
			site_of(&["malloc", "__rustc::__rust_alloc"]),
			pair("__rustc::__rust_alloc", "malloc")
		);
		// A loader before glibc 2.34 is the system's too.
		assert!(Frame::new("_dl_allocate_tls", "ld-2.31.so").system);
		assert!(entry("malloc", "libc-2.31.so") && !entry("malloc", "bench"));
		// The same site's stacks add up.
		let stacks = Stacks::from([
			(vec![Frame::new("malloc", "libc.so.6"), Frame::new("a::f", "bench")], 2),
			(
				vec![
					Frame::new("malloc", "libc.so.6"),
					Frame::new("a::f", "bench"),
					Frame::new("a::g", "bench"),
				],
				3,
			),
		]);
		assert_eq!(
			sites(&stacks, &BTreeSet::new()).into_iter().collect::<Vec<_>>(),
			[(
				Site {
					function: "a::f".to_owned(),
					calling: "malloc".to_owned()
				},
				5
			)]
		);
	}
}
