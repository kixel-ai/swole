//! What the fuzzers found, each as its smallest case.

use std::os::fd::AsFd as _;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// Runs `test` on a fresh guest, whose ledger must match the host after it.
fn with_guest(test: impl Fn(&mut Guest)) {
	let path = std::env::temp_dir().join(format!("swolesim-found-{}", std::process::id()));
	std::fs::write(&path, vec![b'f'; FILE_LEN as usize]).unwrap();
	let mut log = Log::to(std::io::stderr().as_fd().try_clone_to_owned().unwrap().into());
	let mut rng = Rng::new(0);
	let (_code, mut guest) = Guest::new(&format!("{}\0", path.to_str().unwrap()), 0, &mut rng, &mut log);
	test(&mut guest);
	guest.check();
	std::fs::remove_file(&path).unwrap();
}

fn ret(guest: &mut Guest, nr: i64, a: [u64; 6]) -> i64 {
	match guest.enter(nr, a) {
		Outcome::Return(ret) => ret,
		_ => panic!("{} did not return", crate::syscall::describe(nr as u64)),
	}
}

const FIXED: u64 = libc::MAP_FIXED as u64;

/// The host changes the mappings before the one that refuses, and the ledger did not.
#[test]
fn a_refused_mprotect_records_what_it_changed() {
	isolated(|| {
		with_guest(|guest| {
			let (file, arena) = (guest.file, guest.arena);
			let fd = guest.must(libc::SYS_openat, [libc::AT_FDCWD as u64, arena, 0, 0, 0, 0]);
			let shared = libc::MAP_SHARED as u64 | FIXED;
			guest.must(libc::SYS_mmap, [file + PAGE, PAGE, libc::PROT_READ as u64, shared, fd, 0]);
			guest.must(libc::SYS_mprotect, [file, PAGE, libc::PROT_READ as u64, 0, 0, 0]);
			let refused = ret(guest, libc::SYS_mprotect, [file, 2 * PAGE, RW as u64, 0, 0, 0]);
			assert_eq!(refused, -(libc::EACCES as i64));
			assert!(guest.d.mem.covers_prot(file, file + PAGE, RW));
			assert!(!guest.d.mem.covers_prot(file + PAGE, file + 2 * PAGE, libc::PROT_WRITE));
		});
	});
}

/// A heap that grew past a file the guest mapped over its top took the file's pages for its own.
#[test]
fn a_heap_grows_past_a_file_mapped_over_its_top() {
	isolated(|| {
		with_guest(|guest| {
			let (top, arena) = (state::BRK + 2 * PAGE, guest.arena);
			let fd = guest.must(libc::SYS_openat, [libc::AT_FDCWD as u64, arena, 0, 0, 0, 0]);
			let private = libc::MAP_PRIVATE as u64 | FIXED;
			guest.must(libc::SYS_mmap, [top - PAGE, PAGE, RW as u64, private, fd, 0]);
			assert_eq!(guest.must(libc::SYS_brk, [top + PAGE, 0, 0, 0, 0, 0]), top + PAGE);
			let (_, mapped) = guest.d.mem.find(top - PAGE).unwrap();
			assert!(mapped.file.is_some(), "the heap took a file's page");
			assert!(guest.d.mem.find(top).unwrap().1.file.is_none());
		});
	});
}

/// A page past its file's end raises `SIGBUS` for whoever touches it, which was the translator.
#[test]
fn a_pointer_past_the_end_of_a_mapped_file_is_a_fault() {
	isolated(|| {
		with_guest(|guest| {
			let hollow = guest.file + 2 * PAGE;
			assert_eq!(ret(guest, libc::SYS_getrandom, [hollow, 8, 0, 0, 0, 0]), EFAULT);
			assert_eq!(ret(guest, libc::SYS_openat, [libc::AT_FDCWD as u64, hollow, 0, 0, 0, 0]), EFAULT);
			guest.must(libc::SYS_getrandom, [hollow - 8, 8, 0, 0, 0, 0]);
			// Memory of the guest's own there is as good as any.
			guest.must(libc::SYS_mmap, [hollow, PAGE, RW as u64, ANON | FIXED, u64::MAX, 0]);
			guest.must(libc::SYS_getrandom, [hollow, 8, 0, 0, 0, 0]);
		});
	});
}

/// A file's size changes under its mapping, which then holds as much as the file does.
#[test]
fn a_mapped_file_holds_what_it_holds_now() {
	isolated(|| {
		with_guest(|guest| {
			let path = guest.d.mem.string(guest.arena, PAGE, 0).unwrap().to_str().unwrap().to_owned();
			let file = std::fs::File::options().write(true).open(path).unwrap();
			for pages in [4, 1, 3, 0, 2] {
				file.set_len(pages * PAGE).unwrap();
				assert_eq!(guest.d.mem.writable_prefix(guest.file, FILE_PAGES * PAGE), pages * PAGE);
				assert_eq!(guest.d.mem.writable_prefix(guest.file + PAGE + 1, PAGE), match pages {
					0 | 1 => 0,
					2 => PAGE - 1,
					_ => PAGE,
				});
			}
		});
	});
}

/// The pages past a file's end are part of its one mapping, which resizes and moves whole.
#[test]
fn a_mapping_past_its_files_end_resizes() {
	isolated(|| {
		with_guest(|guest| {
			let (at, mut len) = (guest.file, FILE_PAGES * PAGE);
			for pages in [3, 1, 2, 4] {
				assert_eq!(guest.must(libc::SYS_mremap, [at, len, pages * PAGE, 0, 0, 0]), at);
				len = pages * PAGE;
				guest.check();
				assert_eq!(guest.d.mem.writable_prefix(at, len), pages.min(2) * PAGE);
			}
			let to = at + 16 * PAGE;
			let moved = (libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64;
			assert_eq!(guest.must(libc::SYS_mremap, [at, len, len, moved, to, 0]), to);
			assert_eq!(guest.d.mem.writable_prefix(to, len), 2 * PAGE);
		});
	});
}

/// Jumping past a file's end raises the signal that touching it does, not the one for a page that
/// does not allow it.
#[test]
fn code_past_the_end_of_a_mapped_file_is_a_bus_error() {
	isolated(|| {
		with_guest(|guest| {
			let hollow = guest.file + 2 * PAGE;
			let handler = guest.arena + EXECUTABLE * PAGE;
			let flags = (libc::SA_SIGINFO | 0x0400_0000) as u64;
			for signal in [libc::SIGBUS, libc::SIGSEGV] {
				guest.d.sigactions[signal as usize - 1] = [handler, flags, handler, 0];
			}
			let mut jump = |prot: i32| {
				guest.must(libc::SYS_mprotect, [hollow, PAGE, prot as u64, 0, 0, 0]);
				guest.reset_stack();
				// SAFETY: this thread's state.
				let s = unsafe { &mut *guest.s };
				s.sigmask = 0;
				#[cfg(target_arch = "x86_64")]
				let info = {
					guest.d.go(s, hollow);
					s.gpr[reg::RSI]
				};
				#[cfg(target_arch = "aarch64")]
				let info = {
					s.next = hollow;
					guest.d.execute(s);
					s.cpu.guest.x[1]
				};
				let [signal, _, code, _] = guest.d.read_guest::<[i32; 4]>(info).unwrap();
				(signal, code)
			};
			assert_eq!(jump(libc::PROT_READ | libc::PROT_EXEC), (libc::SIGBUS, 2));
			assert_eq!(jump(libc::PROT_READ), (libc::SIGSEGV, 2));
		});
	});
}

/// Pages that shared memory grows by lie past its end.
#[test]
fn shared_memory_does_not_grow() {
	isolated(|| {
		with_guest(|guest| {
			let shared = (libc::MAP_SHARED | libc::MAP_ANONYMOUS) as u64;
			let at = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, shared, u64::MAX, 0]);
			let grow = || _ = guest.enter(libc::SYS_mremap, [at, PAGE, 2 * PAGE, 1, 0, 0]);
			let refusal = std::panic::catch_unwind(std::panic::AssertUnwindSafe(grow)).unwrap_err();
			let refusal = refusal.downcast_ref::<String>().unwrap();
			assert!(refusal.contains("unsupported mremap of shared memory"), "{refusal}");
		});
	});
}

/// `mmap` ignores protection bits it does not know, which changing the page's protection to write
/// through to translated code then passed to the host, which does not.
#[test]
fn a_page_keeps_no_unknown_protection() {
	isolated(|| {
		with_guest(|guest| {
			let at = guest.arena + WRITABLE_CODE * PAGE;
			let prot = (RW | libc::PROT_EXEC) as u64 | 1 << 30;
			guest.must(libc::SYS_mmap, [at, PAGE, prot, ANON | FIXED, u64::MAX, 0]);
			guest.d.copy_to_guest(at, CODE).unwrap();
			guest.translate();
			assert!(guest.d.mem.code_pages.contains(&at));
			guest.must(libc::SYS_getrandom, [at, 8, 0, 0, 0, 0]);
		});
	});
}

/// The host interrupts a scan that finds nothing ready, even one that does not wait, for a signal
/// that is not the guest's.
#[test]
fn a_poll_outlives_the_hosts_signals() {
	isolated(|| {
		let altstack = signal::install();
		with_guest(|guest| {
			let at = guest.arena;
			guest.must(libc::SYS_pipe2, [at, 0, 0, 0, 0, 0]);
			let read = guest.d.read_guest::<u32>(at).unwrap();
			guest.d.write_guest(at, [read, libc::POLLIN as u32]).unwrap();
			guest.d.write_guest(at + 16, [0u64; 2]).unwrap();
			// SAFETY: gettid has no preconditions.
			let thread = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
			let done = AtomicBool::new(false);
			std::thread::scope(|scope| {
				scope.spawn(|| {
					while !done.load(Ordering::SeqCst) {
						stress::interrupt(thread, signal::WAKE, &done);
					}
				});
				let polled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
					for _ in 0..20_000 {
						assert_eq!(ret(guest, libc::SYS_ppoll, [at, 1, at + 16, 0, 8, 0]), 0);
					}
				}));
				done.store(true, Ordering::SeqCst);
				polled.unwrap();
			});
		});
		drop(altstack);
	});
}

/// Guest `MAP_HUGETLB` always answers `-ENOMEM` without depending on the host's hugepage pool
/// or leaking host alignment errors (`-EINVAL`), and leaves existing mappings untouched.
#[test]
fn mmap_hugetlb_returns_enomem_and_preserves_ledger() {
	isolated(|| {
		with_guest(|guest| {
			// Shift the next anonymous gap to a non-2MiB-aligned address (`ANON + PAGE`).
			let existing = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, ANON, u64::MAX, 0]);
			guest.d.write_guest(existing, 0xdead_beef_u64).unwrap();
			let hugetlb = libc::MAP_HUGETLB as u64;
			let huge_2mb = 21u64 << 26;
			for (addr, len, extra) in [
				(0, PAGE, hugetlb),
				(0, 2 << 20, hugetlb),
				(0, 2 << 20, hugetlb | huge_2mb),
				(0, 2 << 20, hugetlb | libc::MAP_LOCKED as u64),
				(existing, PAGE, FIXED | hugetlb),
				(existing, PAGE, libc::MAP_FIXED_NOREPLACE as u64 | hugetlb),
			] {
				let got = ret(guest, libc::SYS_mmap, [addr, len, RW as u64, ANON | extra, u64::MAX, 0]);
				assert_eq!(got, -(libc::ENOMEM as i64), "flags={extra:#x}");
			}
			// Existing mapping and normal fallback allocation remain intact.
			assert_eq!(guest.d.read_guest::<u64>(existing).unwrap(), 0xdead_beef);
			let fallback = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, ANON, u64::MAX, 0]);
			guest.d.write_guest(fallback, 0xcafe_babe_u64).unwrap();
			assert_eq!(guest.d.read_guest::<u64>(fallback).unwrap(), 0xcafe_babe);
		});
	});
}

/// Guest `MAP_LOCKED` succeeds without pinning host memory or failing when `RLIMIT_MEMLOCK` is 0.
#[test]
fn mmap_locked_succeeds_without_pinning_under_zero_rlimit_memlock() {
	isolated(|| {
		let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
		// SAFETY: lowers only this isolated child process's RLIMIT_MEMLOCK.
		assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &zero) }, 0);
		with_guest(|guest| {
			let locked = libc::MAP_LOCKED as u64;
			let priv_map = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, ANON | locked, u64::MAX, 0]);
			guest.d.write_guest(priv_map, 0x1122_3344_u64).unwrap();
			assert_eq!(guest.d.read_guest::<u64>(priv_map).unwrap(), 0x1122_3344);

			let shared = (libc::MAP_SHARED | libc::MAP_ANONYMOUS) as u64;
			let shared_map = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, shared | locked, u64::MAX, 0]);
			guest.d.write_guest(shared_map, 0x5566_7788_u64).unwrap();
			assert_eq!(guest.d.read_guest::<u64>(shared_map).unwrap(), 0x5566_7788);

			let replaced = guest.must(
				libc::SYS_mmap,
				[priv_map, PAGE, RW as u64, ANON | FIXED | locked, u64::MAX, 0],
			);
			assert_eq!(replaced, priv_map);
			assert_eq!(guest.d.read_guest::<u64>(replaced).unwrap(), 0);

			let status = std::fs::read_to_string("/proc/self/status").unwrap();
			let vmlck = status
				.lines()
				.find(|line| line.starts_with("VmLck:"))
				.expect("VmLck line in /proc/self/status");
			assert!(vmlck.ends_with(" 0 kB") || vmlck.ends_with("\t0 kB"), "unexpected pinned pages: {vmlck}");
		});
	});
}
