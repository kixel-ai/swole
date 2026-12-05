//! Heap allocation counts from swole's allocation interposer, which swole preloads, or on Windows
//! injects, into a pass of its own: the meter has it count over each call, and reads what it
//! counted.

use std::ffi::{CStr, c_void};

/// The interposer's controls, found in the process by name.
#[derive(Clone, Copy)]
pub struct Hooks {
	start: extern "C" fn(),
	stop: extern "C" fn(),
	read: unsafe extern "C" fn(*mut u64),
	profile: Option<unsafe extern "C" fn(*mut u64)>,
	/// The window's net change to the heap.
	retained: extern "C" fn() -> i64,
}

/// What the interposer counted over a window: allocations, their bytes, the most bytes the
/// window's own allocations held at once, and the bytes the window allocated less every byte it
/// freed; and the same net change over the window before it, from the case's setup to the call.
pub struct Counted {
	pub count: u64,
	pub bytes: u64,
	pub peak: u64,
	pub retained: i64,
	pub setup: i64,
	pub profile: Option<[u64; 9]>,
}

#[cfg(target_os = "linux")]
const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
#[cfg(all(unix, not(target_os = "linux")))]
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

#[cfg(unix)]
unsafe extern "C" {
	fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

/// The function `name` some loaded library, such as swole's preload or interposer, defines, if any.
#[cfg(unix)]
pub(crate) fn find(name: &CStr) -> Option<*mut c_void> {
	// SAFETY: the name is a C string; RTLD_DEFAULT searches every loaded library.
	let found = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
	(!found.is_null()).then_some(found)
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
	fn GetCurrentProcess() -> *mut c_void;
	fn K32EnumProcessModules(process: *mut c_void, modules: *mut *mut c_void, size: u32, needed: *mut u32) -> i32;
	fn GetProcAddress(module: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
}

/// The function `name` some loaded module, such as the library swole injects, exports, if any.
#[cfg(windows)]
pub(crate) fn find(name: &CStr) -> Option<*mut c_void> {
	let mut modules: Vec<*mut c_void> = Vec::new();
	loop {
		let mut needed = 0;
		// SAFETY: `modules` holds as many handles as its size in bytes says.
		let listed = unsafe {
			K32EnumProcessModules(
				GetCurrentProcess(),
				modules.as_mut_ptr(),
				size_of_val(modules.as_slice()) as u32,
				&mut needed,
			)
		};
		if listed == 0 {
			return None;
		}
		let needed = needed as usize / size_of::<*mut c_void>();
		if needed <= modules.len() {
			modules.truncate(needed);
			break;
		}
		modules.resize(needed, std::ptr::null_mut());
	}
	modules.into_iter().find_map(|module| {
		// SAFETY: a module of this process, and a C string.
		let found = unsafe { GetProcAddress(module, name.as_ptr()) };
		(!found.is_null()).then_some(found)
	})
}

impl Hooks {
	/// The interposer's controls, or why the process has none.
	pub fn find() -> Result<Self, String> {
		let missing = || {
			if cfg!(windows) {
				"SWOLE_HEAP counts allocations only under swole's allocation library, which swole injects and this \
				 process never loaded"
					.to_owned()
			} else {
				"SWOLE_HEAP counts allocations only under swole's allocation interposer, which this process never \
				 loaded: a static executable, or one whose environment drops LD_PRELOAD, bypasses it"
					.to_owned()
			}
		};
		let start = find(c"swole_heap_start").ok_or_else(missing)?;
		let stop = find(c"swole_heap_stop").ok_or_else(missing)?;
		let read = find(c"swole_heap_read").ok_or_else(missing)?;
		let retained = find(c"swole_heap_retained").ok_or(
			"SWOLE_HEAP found swole's allocation interposer without `swole_heap_retained`, so it is not the one this \
			 swole release ships",
		)?;
		// SAFETY: the interposer defines each as a function of this signature.
		unsafe {
			Ok(Self {
				start: std::mem::transmute::<*mut c_void, extern "C" fn()>(start),
				stop: std::mem::transmute::<*mut c_void, extern "C" fn()>(stop),
				read: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut u64)>(read),
				profile: find(c"swole_heap_profile")
					.map(|profile| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut u64)>(profile)),
				retained: std::mem::transmute::<*mut c_void, extern "C" fn() -> i64>(retained),
			})
		}
	}

	/// Zeroes the counts and starts counting.
	#[inline(always)]
	pub fn start(&self) {
		(self.start)();
	}

	/// Stops counting.
	#[inline(always)]
	pub fn stop(&self) {
		(self.stop)();
	}

	/// The open window's net change to the heap so far.
	pub fn retained(&self) -> i64 {
		(self.retained)()
	}

	/// What the last window counted, beside `setup`, the window before it's net change.
	pub fn read(&self, setup: i64) -> Counted {
		let mut out = [0u64; 3];
		// SAFETY: `out` holds the three counts the interposer writes.
		unsafe { (self.read)(out.as_mut_ptr()) };
		let [count, bytes, peak] = out;
		Counted {
			count,
			bytes,
			peak,
			retained: (self.retained)(),
			setup,
			profile: self.profile.map(|read| {
				let mut profile = [0; 9];
				// SAFETY: the profile has the nine counts the interposer writes.
				unsafe { read(profile.as_mut_ptr()) };
				profile
			}),
		}
	}

	/// Whether an allocation through the program's global allocator reaches the interposer: one
	/// that serves memory of its own, as a `#[global_allocator]` that maps pages itself or a static
	/// allocator replacing `malloc` in the executable does, bypasses it, and its counts would read
	/// as none.
	pub fn reaches(&self) -> bool {
		let layout = std::alloc::Layout::new::<[u64; 4]>();
		self.start();
		// SAFETY: a layout of nonzero size, freed once with the same layout.
		unsafe {
			let block = std::hint::black_box(std::alloc::alloc(layout));
			if !block.is_null() {
				std::alloc::dealloc(block, layout);
			}
		}
		self.stop();
		self.read(0).count > 0
	}
}
