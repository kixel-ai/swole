//! swole's allocation counts on Windows end to end, through the library it injects: the harness's
//! allocation fixtures, a global allocator that bypasses the heap, and a library a benchmark loads
//! after its process started.

// Only x86_64 MSVC has swole's allocation library (see `heap::library`).
#![cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]

use std::path::Path;
use std::process::{Command, Output};

mod common;
use common::scratch;

use serde_json::Value;

fn succeeded(out: &Output) {
	assert!(
		out.status.success(),
		"{}\n{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	);
}

/// `swole bench` with `args`, then Cargo's, in `dir`.
fn bench(dir: &Path, args: &[&std::ffi::OsStr], cargo: &[&str]) -> Command {
	let mut command = Command::new(env!("CARGO_BIN_EXE_swole"));
	command
		.arg("bench")
		.args(args)
		.arg("--")
		.args(cargo)
		.current_dir(dir)
		// The target directory the other tests build the harness's fixtures in, apart from this
		// test's own.
		.env("CARGO_TARGET_DIR", common::tmpdir().join("harness-target"));
	command
}

fn read(path: &Path) -> Value {
	serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Each of a benchmark's allocation measures in a report's side, and whether they are sampled.
fn allocs(side: &Value) -> ([i64; 5], bool) {
	let mut values = [0; 5];
	let mut sampled = None;
	for (i, name) in [
		"alloc_count",
		"alloc_bytes",
		"peak_live_bytes",
		"retained_bytes",
		"setup_bytes",
	]
	.into_iter()
	.enumerate()
	{
		let measure = &side[name];
		assert_eq!(measure["pass"], "allocation", "{name}: {side}");
		values[i] = measure["value"].as_i64().unwrap_or_else(|| panic!("{name}: {side}"));
		let this = measure["sampled"].as_bool().unwrap();
		assert_eq!(*sampled.get_or_insert(this), this, "{side}");
	}
	(values, sampled.unwrap())
}

/// The injected library counts what a counting `#[global_allocator]` does on every
/// single-threaded workload, and the heap a case's setup holds; a call beside another thread is
/// sampled; and an allocator that never reaches the heap has no counts rather than none.
#[test]
fn counts_allocations_as_a_global_allocator_does() {
	let dir = scratch("windows-allocs");
	let path = dir.join("report.json");
	let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
	let out = bench(
		manifest,
		&["--all-details".as_ref(), "--report".as_ref(), path.as_os_str()],
		&["-p", "swole", "--bench", "allocs"],
	)
	.env("SWOLE_TEST_ALLOCS", &dir)
	.output()
	.unwrap();
	succeeded(&out);
	let report = read(&path);
	let row = |name: &str| report["benchmarks"][format!("crates/swole/benches/allocs.rs::{name}")].clone();
	let side = |name: &str| row(name)["head"].clone();
	// Not `aligned`: Rust's allocator asks Windows' heap for room to align a block itself, more
	// than the layout a global allocator sees.
	for name in ["vec", "boxes", "string", "grown", "dropped", "warmed"] {
		let counted: Vec<i64> = std::fs::read_to_string(dir.join(name))
			.unwrap()
			.split(' ')
			.map(|n| n.parse().unwrap())
			.collect();
		let (values, sampled) = allocs(&side(name));
		assert!(!sampled, "{name}");
		assert_eq!(
			&values[..4],
			&counted[..4],
			"{name}: the injected library against the global allocator"
		);
		if matches!(name, "vec" | "string" | "grown") {
			assert_eq!(
				row(name)["alloc_profile"]["head"]["realloc_moved_count"],
				counted[4],
				"{name}"
			);
		}
	}
	assert_eq!(allocs(&side("grown")).0[4], 64 * 8);
	assert_eq!(allocs(&side("dropped")).0[4], 4096);
	assert_eq!(allocs(&side("warmed")).0[4], 128 * 8);
	for name in ["vec", "boxes", "string", "aligned", "arged[8]"] {
		assert_eq!(allocs(&side(name)).0[4], 0, "{name}");
	}
	for name in ["spawned", "beside", "after"] {
		assert!(allocs(&side(name)).1, "{name}");
	}

	let path = dir.join("bypass.json");
	let out = bench(
		manifest,
		&["--report".as_ref(), path.as_os_str()],
		&["-p", "swole", "--bench", "bypass"],
	)
	.output()
	.unwrap();
	succeeded(&out);
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(err.contains("never reaches swole's allocation interposer"), "{err}");
	let head = &read(&path)["benchmarks"]["crates/swole/benches/bypass.rs::bumped"]["head"];
	assert!(head["time"].is_object() && head.get("alloc_count").is_none(), "{head}");
}

/// A benchmark that loads a library after its process started, whose imports the injected
/// library rewrites as it loads: one allocation through an API set's import, and one grown
/// through a delay-loaded import, all counted.
#[test]
fn counts_a_library_loaded_later() {
	let dir = scratch("windows-late");
	let library = dir.join("late.dll");
	let built = Command::new("rustc")
		.args([
			"--crate-type=cdylib",
			"--crate-name=late",
			"--edition=2024",
			"-Cpanic=abort",
			"-Copt-level=3",
			"-Cdebuginfo=0",
			"-Clinker=rust-lld",
			"-Clinker-flavor=lld-link",
			"-Clink-arg=/ENTRY:DllMain",
			"-Clink-arg=/NODEFAULTLIB",
			"-Clink-arg=/DEBUG:NONE",
			"-Clink-arg=/DELAYLOAD:api-ms-win-core-heap-l1-2-0.dll",
			"-o",
		])
		.arg(&library)
		.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/windows/late.rs.in"))
		// The toolchain the workspace pins.
		.current_dir(env!("CARGO_MANIFEST_DIR"))
		.output()
		.unwrap();
	succeeded(&built);
	let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("../swole");
	std::fs::write(
		dir.join("Cargo.toml"),
		format!(
			"[package]\nname = \"late\"\nedition = \"2024\"\n\n[workspace]\n\n[dev-dependencies]\nswole = {{ path = '{}' }}\n\n[[bench]]\nname = \"late\"\nharness = false\n",
			harness.display()
		),
	)
	.unwrap();
	std::fs::create_dir_all(dir.join("benches")).unwrap();
	std::fs::write(dir.join("benches/late.rs"), BENCH).unwrap();
	let path = dir.join("report.json");
	let out = bench(&dir, &["--report".as_ref(), path.as_os_str()], &[])
		.env("SWOLE_TEST_LATE", &library)
		.output()
		.unwrap();
	succeeded(&out);
	let report = read(&path);
	let side = |name: &str| report["benchmarks"][format!("benches/late.rs::{name}")]["head"].clone();
	let (values, sampled) = allocs(&side("late"));
	assert!(!sampled);
	// 1000 bytes, and 16 grown to 4000: three allocations, the 16 freed as it grew.
	assert_eq!(values[..4], [3, 1000 + 16 + 4000, 5000, 5000]);
	// Work on the system's thread pool, whose threads no import of the benchmark's started, still
	// makes the count a sample; and a thread still allocating as the process exits, which may
	// hold the table's lock as the exit ends it, leaves the exit to finish.
	for name in ["pooled", "churned"] {
		assert!(allocs(&side(name)).1, "{name}");
	}
}

/// The scratch benchmark: its setup loads the library `SWOLE_TEST_LATE` names, and each call
/// allocates through it, freeing what it allocated once the meter stops.
const BENCH: &str = r#"use std::ffi::{c_char, c_void};
use std::os::windows::ffi::OsStrExt;

#[link(name = "kernel32")]
unsafe extern "system" {
	fn LoadLibraryW(name: *const u16) -> *mut c_void;
	fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

struct Late {
	alloc: unsafe extern "C" fn(*mut *mut c_void),
	free: unsafe extern "C" fn(*mut c_void),
}

fn load() -> Late {
	let path = std::env::var_os("SWOLE_TEST_LATE").expect("SWOLE_TEST_LATE names the library");
	let path: Vec<u16> = path.encode_wide().chain([0]).collect();
	unsafe {
		let module = LoadLibraryW(path.as_ptr());
		assert!(!module.is_null(), "{}", std::io::Error::last_os_error());
		let alloc = GetProcAddress(module, c"late_alloc".as_ptr());
		let free = GetProcAddress(module, c"late_free".as_ptr());
		assert!(!alloc.is_null() && !free.is_null());
		Late {
			alloc: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut *mut c_void)>(alloc),
			free: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(free),
		}
	}
}

struct Blocks([*mut c_void; 2], unsafe extern "C" fn(*mut c_void));

impl Drop for Blocks {
	fn drop(&mut self) {
		for block in self.0 {
			unsafe { (self.1)(block) };
		}
	}
}

#[swole::bench(setup = load)]
fn late(late: &mut Late) -> Blocks {
	let mut blocks = [std::ptr::null_mut(); 2];
	unsafe { (late.alloc)(blocks.as_mut_ptr()) };
	Blocks(blocks, late.free)
}

#[link(name = "kernel32")]
unsafe extern "system" {
	fn TrySubmitThreadpoolCallback(
		callback: unsafe extern "system" fn(*mut c_void, *mut c_void),
		context: *mut c_void,
		environment: *const c_void,
	) -> i32;
}

unsafe extern "system" fn pool(_: *mut c_void, done: *mut c_void) {
	std::hint::black_box(vec![1u8; 100]);
	unsafe { &*done.cast::<std::sync::atomic::AtomicBool>() }.store(true, std::sync::atomic::Ordering::Release);
}

/// Work the system's thread pool runs, waited for.
#[swole::bench]
fn pooled() -> usize {
	let done = std::sync::atomic::AtomicBool::new(false);
	assert_ne!(unsafe { TrySubmitThreadpoolCallback(pool, (&raw const done).cast_mut().cast(), std::ptr::null()) }, 0);
	while !done.load(std::sync::atomic::Ordering::Acquire) {
		std::hint::spin_loop();
	}
	1
}

/// A thread that allocates until the process exits.
fn churn() -> std::thread::JoinHandle<()> {
	std::thread::spawn(|| loop {
		std::hint::black_box(vec![1u8; 64]);
	})
}

#[swole::bench(setup = churn)]
fn churned(_churn: &mut std::thread::JoinHandle<()>) -> Vec<u8> {
	vec![1; 10]
}

fn main() {
	swole::main();
}
"#;
