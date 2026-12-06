//! A user-space ELF loader: the executable and its interpreter at fixed addresses, and an initial
//! stack whose pointer does not depend on the length of the arguments or environment.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

use crate::mem::{self, Mem, PAGE};
use crate::state::*;

pub struct Loaded {
	pub entry: u64,
	pub sp: u64,
	pub exe: String,
}

struct Elf {
	path: String,
	data: &'static [u8],
	file: std::fs::File,
}

fn u16_at(d: &[u8], o: usize) -> u64 {
	u16::from_le_bytes(d[o..o + 2].try_into().unwrap()) as u64
}
fn u32_at(d: &[u8], o: usize) -> u64 {
	u32::from_le_bytes(d[o..o + 4].try_into().unwrap()) as u64
}
fn u64_at(d: &[u8], o: usize) -> u64 {
	u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

struct Phdr {
	kind: u64,
	flags: u64,
	off: u64,
	vaddr: u64,
	filesz: u64,
	memsz: u64,
}

impl Elf {
	fn open(path: &str) -> Elf {
		let data = crate::symbols::map(path).unwrap_or_else(|| panic!("cannot read {path}"));
		assert!(&data[..4] == b"\x7fELF" && data[4] == 2, "{path} is not a 64-bit ELF");
		let file = std::fs::File::open(path).unwrap();
		Elf { path: path.to_owned(), data, file }
	}

	fn kind(&self) -> u64 {
		u16_at(&self.data, 16)
	}

	fn phdrs(&self) -> Vec<Phdr> {
		let (off, size, n) = (u64_at(&self.data, 32), u16_at(&self.data, 54), u16_at(&self.data, 56));
		(0..n)
			.map(|i| {
				let o = (off + i * size) as usize;
				Phdr {
					kind: u32_at(&self.data, o),
					flags: u32_at(&self.data, o + 4),
					off: u64_at(&self.data, o + 8),
					vaddr: u64_at(&self.data, o + 16),
					filesz: u64_at(&self.data, o + 32),
					memsz: u64_at(&self.data, o + 40),
				}
			})
			.collect()
	}

	fn interp(&self) -> Option<String> {
		self.phdrs().iter().find(|p| p.kind == 3).map(|p| {
			let s = &self.data[p.off as usize..(p.off + p.filesz) as usize];
			String::from_utf8_lossy(s.split(|b| *b == 0).next().unwrap()).into_owned()
		})
	}

	/// Maps every PT_LOAD at `base`, returning the end of the image.
	fn map(&self, base: u64, mem: &mut Mem) -> u64 {
		use std::os::fd::AsRawFd;
		assert_eq!(self.kind(), 3, "{} is not position independent (ET_DYN)", self.path);
		let mut end = 0;
		for p in self.phdrs().iter().filter(|p| p.kind == 1) {
			let prot = (if p.flags & 4 != 0 { libc::PROT_READ } else { 0 })
				| (if p.flags & 2 != 0 { libc::PROT_WRITE } else { 0 })
				| (if p.flags & 1 != 0 { libc::PROT_EXEC } else { 0 });
			let start = mem::down(base + p.vaddr);
			let off = mem::down(p.off);
			let file_end = base + p.vaddr + p.filesz;
			let map_end = mem::up(file_end);
			if p.filesz > 0 {
				mem::map_fixed(
					start,
					map_end - start,
					prot | libc::PROT_WRITE,
					libc::MAP_PRIVATE,
					self.file.as_raw_fd(),
					off,
				)
				.unwrap();
				// Zero the tail of the last file page that belongs to .bss.
				if p.memsz > p.filesz && file_end < map_end {
					// SAFETY: just mapped writable.
					unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, (map_end - file_end) as usize) };
				}
				mem.insert(start, map_end, prot, Some((self.path.clone(), off)));
			}
			let mem_end = mem::up(base + p.vaddr + p.memsz);
			if mem_end > map_end {
				let lo = if p.filesz > 0 { map_end } else { start };
				mem::map_fixed(lo, mem_end - lo, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
				mem.insert(lo, mem_end, prot, None);
			}
			// SAFETY: restore the segment's own protection after zeroing.
			unsafe { libc::mprotect(start as *mut _, (map_end.max(start) - start) as usize, prot) };
			end = end.max(mem_end);
		}
		end
	}
}

pub struct Auxv {
	pub hwcap: u64,
	pub minsigstksz: u64,
}

/// Loads `exe`, its interpreter, and the initial stack.
pub fn load(exe: &str, argv: &[CString], envp: &[CString], aux: Auxv, mem: &mut Mem) -> Loaded {
	let exe = std::fs::canonicalize(exe)
		.unwrap_or_else(|e| panic!("cannot find {exe}: {e}"))
		.to_string_lossy()
		.into_owned();
	let elf = Elf::open(&exe);
	let base = FILES;
	let end = elf.map(base, mem);
	let phdrs = elf.phdrs();
	let entry = base + u64_at(&elf.data, 24);
	let phdr = phdrs
		.iter()
		.find(|p| p.kind == 6)
		.map(|p| base + p.vaddr)
		.unwrap_or(base + u64_at(&elf.data, 32));

	let (interp_base, start) = match elf.interp() {
		Some(path) => {
			let interp = Elf::open(&path);
			let ib = mem::up(end) + 16 * PAGE;
			interp.map(ib, mem);
			(ib, ib + u64_at(&interp.data, 24))
		}
		None => (0, entry),
	};

	// The heap begins at a fixed address too.
	mem.brk_start = BRK;
	mem.brk = BRK;

	let lo = STACK_TOP - STACK_SIZE;
	mem::map_fixed(
		lo,
		STACK_SIZE,
		libc::PROT_READ | libc::PROT_WRITE,
		libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
		-1,
		0,
	)
	.unwrap();
	mem.insert(lo, STACK_TOP, libc::PROT_READ | libc::PROT_WRITE, None);

	// Strings go at the top; the pointer block starts at a fixed address 1 MiB below, as
	// swole's padded launch arranges for Valgrind, so every stack address is invariant.
	let mut top = STACK_TOP;
	let random = {
		top -= 16;
		let seed: [u8; 16] = *b"swole-sim-random";
		// SAFETY: within the stack mapping.
		unsafe { std::ptr::copy_nonoverlapping(seed.as_ptr(), top as *mut u8, 16) };
		top
	};
	let mut push_str = |s: &[u8]| {
		top -= s.len() as u64 + 1;
		// SAFETY: within the stack mapping.
		unsafe {
			std::ptr::copy_nonoverlapping(s.as_ptr(), top as *mut u8, s.len());
			*((top + s.len() as u64) as *mut u8) = 0;
		}
		top
	};
	let platform = push_str(b"x86_64");
	let execfn = push_str(std::path::Path::new(&exe).as_os_str().as_bytes());
	let args: Vec<u64> = argv.iter().map(|a| push_str(a.as_bytes())).collect();
	let envs: Vec<u64> = envp.iter().map(|e| push_str(e.as_bytes())).collect();
	let sp = STACK_TOP - (1 << 20);
	assert!(top > sp + 8 * (args.len() + envs.len() + 64) as u64, "arguments and environment exceed 1 MiB");

	// SAFETY: getuid and friends cannot fail.
	let (uid, euid, gid, egid) = unsafe { (libc::getuid(), libc::geteuid(), libc::getgid(), libc::getegid()) };
	let auxv: [(u64, u64); 18] = [
		(libc::AT_PHDR, phdr),
		(libc::AT_PHENT, 56),
		(libc::AT_PHNUM, phdrs.len() as u64),
		(libc::AT_PAGESZ, PAGE),
		(libc::AT_BASE, interp_base),
		(libc::AT_FLAGS, 0),
		(libc::AT_ENTRY, entry),
		(libc::AT_UID, uid as u64),
		(libc::AT_EUID, euid as u64),
		(libc::AT_GID, gid as u64),
		(libc::AT_EGID, egid as u64),
		(libc::AT_SECURE, 0),
		(libc::AT_RANDOM, random),
		(libc::AT_HWCAP, aux.hwcap),
		(libc::AT_CLKTCK, 100),
		(libc::AT_PLATFORM, platform),
		(libc::AT_EXECFN, execfn),
		(libc::AT_MINSIGSTKSZ, aux.minsigstksz),
	];
	let mut words = vec![args.len() as u64];
	words.extend(&args);
	words.push(0);
	words.extend(&envs);
	words.push(0);
	for (k, v) in auxv {
		words.extend([k, v]);
	}
	words.extend([libc::AT_NULL, 0]);
	for (i, w) in words.iter().enumerate() {
		// SAFETY: within the stack mapping, checked above.
		unsafe { *((sp + 8 * i as u64) as *mut u64) = *w };
	}
	Loaded { entry: start, sp, exe }
}
