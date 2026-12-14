//! A user-space ELF loader: the executable and its interpreter at fixed addresses, and an initial
//! stack whose pointer does not depend on the length of the arguments or environment.

use std::ffi::CString;

use super::mem::{self, Mem, PAGE};
use super::process::Pin;
use super::state::*;

pub struct Loaded {
	pub entry: u64,
	pub sp: u64,
	pub exe: String,
	pub environ: std::ops::Range<u64>,
	pub interpreter: std::ops::Range<u64>,
	pub interpreter_path: Option<String>,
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
		let data = super::symbols::map(path).unwrap_or_else(|| panic!("cannot read {path}"));
		assert!(&data[..4] == b"\x7fELF" && data[4] == 2, "{path} is not a 64-bit ELF");
		let file = std::fs::File::open(path).unwrap();
		Elf {
			path: path.to_owned(),
			data,
			file,
		}
	}

	fn kind(&self) -> u64 {
		u16_at(self.data, 16)
	}

	fn phdrs(&self) -> Vec<Phdr> {
		let (off, size, n) = (u64_at(self.data, 32), u16_at(self.data, 54), u16_at(self.data, 56));
		(0..n)
			.map(|i| {
				let o = (off + i * size) as usize;
				Phdr {
					kind: u32_at(self.data, o),
					flags: u32_at(self.data, o + 4),
					off: u64_at(self.data, o + 8),
					vaddr: u64_at(self.data, o + 16),
					filesz: u64_at(self.data, o + 32),
					memsz: u64_at(self.data, o + 40),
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
		assert!(
			matches!(self.kind(), 2 | 3),
			"{} is not an x86-64 executable or shared object",
			self.path
		);
		let mut end = 0;
		for p in self.phdrs().iter().filter(|p| p.kind == 1) {
			assert_ne!(p.flags & 3, 3, "{} has a writable executable segment", self.path);
			let prot = (if p.flags & 4 != 0 { libc::PROT_READ } else { 0 })
				| (if p.flags & 2 != 0 { libc::PROT_WRITE } else { 0 })
				| (if p.flags & 1 != 0 { libc::PROT_EXEC } else { 0 });
			let start = mem::down(base + p.vaddr);
			let off = mem::down(p.off);
			let file_end = base + p.vaddr + p.filesz;
			let map_end = mem::up(file_end);
			if p.filesz > 0 {
				let tail = p.memsz > p.filesz && file_end < map_end;
				mem::map_new(
					start,
					map_end - start,
					prot | if tail { libc::PROT_WRITE } else { 0 },
					libc::MAP_PRIVATE,
					self.file.as_raw_fd(),
					off,
				)
				.unwrap();
				// Zero the tail of the last file page that belongs to .bss.
				if tail {
					// SAFETY: just mapped writable.
					unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, (map_end - file_end) as usize) };
					// SAFETY: the pages were just mapped by this loader.
					assert_eq!(
						unsafe { libc::mprotect(start as *mut _, (map_end - start) as usize, prot & !libc::PROT_EXEC) },
						0
					);
				}
				mem.insert(start, map_end, prot, Some((self.path.clone(), off)));
			}
			let mem_end = mem::up(base + p.vaddr + p.memsz);
			if mem_end > map_end {
				let lo = if p.filesz > 0 { map_end } else { start };
				mem::map_new(lo, mem_end - lo, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
				mem.insert(lo, mem_end, prot, None);
			}
			end = end.max(mem_end);
		}
		end
	}
}

pub struct Auxv {
	pub hwcap: u64,
	pub minsigstksz: u64,
}

/// Loads `exe`, its interpreter, and the initial stack, naming the image as `pin` shows it.
pub fn load(exe: &str, argv: &[CString], envp: &[CString], aux: Auxv, pin: Option<&Pin>, mem: &mut Mem) -> Loaded {
	let exe = std::fs::canonicalize(exe)
		.unwrap_or_else(|e| panic!("cannot find {exe}: {e}"))
		.to_string_lossy()
		.into_owned();
	let elf = Elf::open(&exe);
	let base = if elf.kind() == 2 { 0 } else { FILES };
	let end = elf.map(base, mem);
	let phdrs = elf.phdrs();
	let entry = base + u64_at(elf.data, 24);
	let phdr = phdrs
		.iter()
		.find(|p| p.kind == 6)
		.map(|p| base + p.vaddr)
		.or_else(|| {
			let off = u64_at(elf.data, 32);
			let len = u16_at(elf.data, 54) * u16_at(elf.data, 56);
			phdrs.iter().filter(|p| p.kind == 1).find_map(|p| {
				let delta = off.checked_sub(p.off)?;
				(delta.checked_add(len)? <= p.filesz).then_some(base + p.vaddr + delta)
			})
		})
		.unwrap_or_else(|| panic!("{} does not map its ELF program headers", elf.path));

	let interpreter_path = elf.interp();
	let (interp_base, start, interpreter) = match &interpreter_path {
		Some(path) => {
			let interp = Elf::open(path);
			let ib = mem::up(end.max(FILES)) + 16 * PAGE;
			let end = interp.map(ib, mem);
			(ib, ib + u64_at(interp.data, 24), ib..end)
		}
		None => (0, entry, 0..0),
	};

	// The heap begins at a fixed address too.
	mem.brk_start = BRK;
	mem.brk = BRK;

	let lo = STACK_TOP - STACK_SIZE;
	mem::map_new(
		lo,
		STACK_SIZE,
		libc::PROT_READ | libc::PROT_WRITE,
		libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
		-1,
		0,
	)
	.unwrap();
	mem.insert(lo, STACK_TOP, libc::PROT_READ | libc::PROT_WRITE, None);

	// Strings go at the top; the pointer block starts at a fixed address 1 MiB below, so every
	// stack address is invariant however long the arguments and environment are.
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
	let execfn = push_str(Pin::show(pin, &exe).as_bytes());
	let args: Vec<u64> = argv.iter().map(|a| push_str(a.as_bytes())).collect();
	let env_len = ENV_STRIDE * envp.len() as u64;
	if env_len != 0 {
		mem::map_new(
			ENV,
			env_len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
			-1,
			0,
		)
		.expect("cannot map the guest environment");
		mem.insert(ENV, ENV + env_len, libc::PROT_READ | libc::PROT_WRITE, None);
	}
	let envs: Vec<u64> = envp
		.iter()
		.enumerate()
		.map(|(index, var)| {
			let address = ENV + ENV_STRIDE * index as u64;
			let bytes = var.as_bytes_with_nul();
			assert!(
				bytes.len() as u64 <= ENV_STRIDE,
				"environment variable exceeds Linux's exec limit"
			);
			// SAFETY: this string's complete slot was mapped above.
			unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) };
			address
		})
		.collect();
	let sp = STACK_TOP - (1 << 20);
	assert!(
		top > sp + 8 * (args.len() + envs.len() + 64) as u64,
		"arguments and environment exceed 1 MiB"
	);

	let auxv: [(u64, u64); 18] = [
		(libc::AT_PHDR, phdr),
		(libc::AT_PHENT, 56),
		(libc::AT_PHNUM, phdrs.len() as u64),
		(libc::AT_PAGESZ, PAGE),
		(libc::AT_BASE, interp_base),
		(libc::AT_FLAGS, 0),
		(libc::AT_ENTRY, entry),
		(libc::AT_UID, 1000),
		(libc::AT_EUID, 1000),
		(libc::AT_GID, 1000),
		(libc::AT_EGID, 1000),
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
	let env_start = sp + 8 * words.len() as u64;
	words.extend(&envs);
	words.push(0);
	let env_end = sp + 8 * words.len() as u64;
	for (k, v) in auxv {
		words.extend([k, v]);
	}
	words.extend([libc::AT_NULL, 0]);
	for (i, w) in words.iter().enumerate() {
		// SAFETY: within the stack mapping, checked above.
		unsafe { *((sp + 8 * i as u64) as *mut u64) = *w };
	}
	Loaded {
		entry: start,
		sp,
		exe,
		environ: env_start..env_end,
		interpreter,
		interpreter_path,
	}
}
