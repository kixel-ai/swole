//! Loads swole's allocation library, inject.rs beside this crate, into a Windows benchmark process
//! before it runs, as `LD_PRELOAD` and `DYLD_INSERT_LIBRARIES` load Unix's: the process starts
//! suspended, a thread of swole's in it loads the library, and only then does the process run.

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};

use windows_sys::Win32::{
	Foundation::{CloseHandle, HANDLE, HMODULE, WAIT_OBJECT_0},
	System::{
		Diagnostics::Debug::WriteProcessMemory,
		LibraryLoader::{GetModuleHandleW, GetProcAddress},
		Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx},
		ProcessStatus::{K32EnumProcessModulesEx, K32GetModuleFileNameExW, LIST_MODULES_ALL},
		Threading::{CREATE_SUSPENDED, CreateRemoteThread, INFINITE, LPTHREAD_START_ROUTINE, WaitForSingleObject},
	},
};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
	/// Resumes each thread of `process` once, as ResumeThread does one.
	fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Has `command` start its process suspended, for [`inject`] to load the library into.
pub fn suspended(command: &mut Command) {
	command.creation_flags(CREATE_SUSPENDED);
}

/// Loads `library` into `child`, which [`suspended`] started, then lets it run; or ends it, when the
/// library did not load.
pub fn inject(child: &mut Child, library: &Path) -> Result<(), String> {
	let process = child.as_raw_handle() as HANDLE;
	let loaded = load(process, library).and_then(|()| resume(process));
	if let Err(err) = loaded {
		let _ = child.kill();
		let status = child.wait().map(|status| format!(" ({status})")).unwrap_or_default();
		return Err(format!(
			"swole's allocation library {} never loaded into the benchmark process{status}: {err}",
			library.display()
		));
	}
	Ok(())
}

/// Lets `process`, which [`suspended`] started, run.
pub fn resume(process: HANDLE) -> Result<(), String> {
	// SAFETY: a process handle, which the caller holds open.
	let status = unsafe { NtResumeProcess(process) };
	if status < 0 {
		return Err(format!("cannot resume it (NTSTATUS {status:#x})"));
	}
	Ok(())
}

/// Has a thread in `process` call `LoadLibraryW` with `library`'s path, then checks it loaded.
fn load(process: HANDLE, library: &Path) -> Result<(), String> {
	let path: Vec<u16> = library.as_os_str().encode_wide().chain([0]).collect();
	let size = path.len() * 2;
	// SAFETY: a fresh region of the suspended process's, freed below once its thread returns.
	let remote = unsafe {
		VirtualAllocEx(
			process,
			std::ptr::null(),
			size,
			MEM_COMMIT | MEM_RESERVE,
			PAGE_READWRITE,
		)
	};
	if remote.is_null() {
		return Err(format!("cannot allocate in it: {}", std::io::Error::last_os_error()));
	}
	let out = (|| {
		// SAFETY: `remote` holds `size` bytes, and `path` as many.
		if unsafe { WriteProcessMemory(process, remote, path.as_ptr().cast(), size, std::ptr::null_mut()) } == 0 {
			return Err(format!(
				"cannot write the library's path: {}",
				std::io::Error::last_os_error()
			));
		}
		// kernel32 lies at the same address in every process of a boot, so LoadLibraryW is where
		// this process has it.
		// SAFETY: both names are terminated; kernel32 is loaded in every process.
		let start = unsafe {
			GetProcAddress(
				GetModuleHandleW(windows_sys::w!("kernel32.dll")),
				c"LoadLibraryW".as_ptr().cast(),
			)
		}
		.ok_or("kernel32 has no LoadLibraryW")?;
		// SAFETY: LoadLibraryW takes one pointer and returns a handle, as a thread's start does
		// its parameter and exit code.
		let start: LPTHREAD_START_ROUTINE = Some(unsafe {
			std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut c_void) -> u32>(
				start,
			)
		});
		// The thread initializes the suspended process, as its first to run, then loads the
		// library, whose entry rewrites each module's imports before the process's own code runs.
		// SAFETY: a thread of the process, starting at LoadLibraryW with the path written above.
		let thread =
			unsafe { CreateRemoteThread(process, std::ptr::null(), 0, start, remote, 0, std::ptr::null_mut()) };
		if thread.is_null() {
			return Err(format!(
				"cannot start a thread in it: {}",
				std::io::Error::last_os_error()
			));
		}
		// SAFETY: the thread's handle, closed once it returns.
		let waited = unsafe {
			let waited = WaitForSingleObject(thread, INFINITE);
			CloseHandle(thread);
			waited
		};
		if waited != WAIT_OBJECT_0 {
			return Err(format!(
				"cannot wait for its thread: {}",
				std::io::Error::last_os_error()
			));
		}
		// The thread's exit code holds only the low half of the module's handle, which may be
		// zero, so whether it loaded is the process's own list of modules.
		if !loaded(process, library)? {
			return Err(
				"LoadLibraryW failed or the library refused to load; its reason, if any, is in the benchmark's stderr"
					.to_owned(),
			);
		}
		Ok(())
	})();
	// SAFETY: the region allocated above, which nothing in the process reaches once its thread returned.
	unsafe { VirtualFreeEx(process, remote, 0, MEM_RELEASE) };
	out
}

/// Whether `process` has loaded a module of `library`'s file name, which holds its hash.
fn loaded(process: HANDLE, library: &Path) -> Result<bool, String> {
	let name = library.file_name().ok_or("the library has no file name")?;
	let mut modules: Vec<HMODULE> = Vec::new();
	loop {
		let mut needed = 0;
		// SAFETY: `modules` holds as many handles as its size in bytes says.
		let listed = unsafe {
			K32EnumProcessModulesEx(
				process,
				modules.as_mut_ptr(),
				(modules.len() * size_of::<HMODULE>()) as u32,
				&mut needed,
				LIST_MODULES_ALL,
			)
		};
		if listed == 0 {
			return Err(format!("cannot list its modules: {}", std::io::Error::last_os_error()));
		}
		let needed = needed as usize / size_of::<HMODULE>();
		if needed <= modules.len() {
			modules.truncate(needed);
			break;
		}
		modules.resize(needed, std::ptr::null_mut());
	}
	let mut buffer = [0u16; 32768];
	Ok(modules.into_iter().any(|module| {
		// SAFETY: `buffer` holds as many characters as its length says.
		let len = unsafe { K32GetModuleFileNameExW(process, module, buffer.as_mut_ptr(), buffer.len() as u32) };
		let path = OsString::from_wide(&buffer[..len as usize]);
		Path::new(&path)
			.file_name()
			.is_some_and(|file| file.eq_ignore_ascii_case(name))
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A library that does not load fails the pass and ends the process it was for; the one swole
	/// ships loads, and the process runs to its end.
	#[cfg(target_env = "msvc")]
	#[test]
	fn a_library_that_does_not_load_fails_the_pass() {
		let dir = std::env::temp_dir().join(format!("swole-inject-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let bogus = dir.join("bogus.dll");
		std::fs::write(&bogus, b"not a library").unwrap();
		let spawn = || {
			let mut command = Command::new("cmd");
			command.args(["/c", "exit 7"]);
			suspended(&mut command);
			command.spawn().unwrap()
		};
		let mut child = spawn();
		let err = inject(&mut child, &bogus).unwrap_err();
		assert!(err.contains("never loaded"), "{err}");
		assert!(child.try_wait().unwrap().is_some());
		let mut child = spawn();
		inject(&mut child, &crate::preload::heap(false).unwrap()).unwrap();
		assert_eq!(child.wait().unwrap().code(), Some(7));
		std::fs::remove_dir_all(dir).unwrap();
	}
}
