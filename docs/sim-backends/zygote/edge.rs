use swole::bench;
unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, flags: i32) -> i32;
    fn _exit(code: i32) -> !;
}

fn child() -> i32 {
    // SAFETY: single threaded, child exits immediately.
    unsafe {
        let pid = fork();
        assert!(pid >= 0);
        if pid == 0 {
            _exit(9);
        }
        let mut status = 0;
        assert_eq!(waitpid(pid, &mut status, 0), pid);
        assert_eq!(status, 9 << 8);
        pid
    }
}

#[bench(setup = child)]
fn after_fork(pid: &mut i32) -> i32 {
    std::hint::black_box(*pid) + 1
}

fn execute() -> i32 {
    let code = std::process::Command::new("/bin/sh").args(["-c","exit 7"]).status().unwrap().code().unwrap();
    assert_eq!(code, 7);
    code
}

#[bench(setup = execute)]
fn after_exec(code: &mut i32) -> i32 {
    std::hint::black_box(*code) + 1
}
// Write-then-protect JIT code: each rewrite must run, never a stale translation of the last.
#[swole::bench]
fn jit_code() -> i32 {
	// SAFETY: the page holds `mov eax, imm32; ret` whenever it is executable.
	unsafe {
		let page = mmap(std::ptr::null_mut(), 4096, 3, 0x22, -1, 0);
		assert_ne!(page as isize, -1);
		let mut sum = 0;
		for value in [42u8, 43] {
			assert_eq!(mprotect(page, 4096, 3), 0);
			page.copy_from_nonoverlapping([0xb8, value, 0, 0, 0, 0xc3].as_ptr(), 6);
			assert_eq!(mprotect(page, 4096, 5), 0);
			let f: extern "C" fn() -> i32 = std::mem::transmute(page);
			assert_eq!(f(), i32::from(value));
			sum += f();
		}
		assert_eq!(munmap(page, 4096), 0);
		sum
	}
}
fn main() { swole::main() }
