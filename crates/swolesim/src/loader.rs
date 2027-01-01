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
	data: memmap2::Mmap,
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
	align: u64,
}

fn header(bytes: &[u8]) -> bool {
	bytes.len() >= size_of::<libc::Elf64_Ehdr>() && bytes.starts_with(b"\x7fELF\x02\x01\x01")
}

impl Elf {
	fn open(path: &str) -> Result<Elf, String> {
		let file = std::fs::File::open(path).map_err(|e| format!("cannot read {path}: {e}"))?;
		// SAFETY: the loaded executable is immutable during simulation.
		let data = unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("cannot map {path}: {e}"))?;
		let invalid = || format!("{path} is not a valid 64-bit ELF");
		if !header(&data) {
			return Err(invalid());
		}
		let off = u64_at(&data, 32);
		let size = u16_at(&data, 54);
		let n = u16_at(&data, 56);
		if size != 56 || n == 0 || off.checked_add(size * n).is_none_or(|end| end > data.len() as u64) {
			return Err(invalid());
		}
		let elf = Elf {
			path: path.to_owned(),
			data,
			file,
		};
		for p in elf.phdrs().iter().filter(|p| matches!(p.kind, 1 | 3)) {
			if p.off
				.checked_add(p.filesz)
				.is_none_or(|end| end > elf.data.len() as u64)
				|| p.kind == 1
					&& (p.filesz > p.memsz
						|| p.off % PAGE != p.vaddr % PAGE
						|| p.align > 1 && (!p.align.is_power_of_two() || p.off % p.align != p.vaddr % p.align)
						|| p.vaddr.checked_add(p.memsz).is_none())
			{
				return Err(invalid());
			}
		}
		let loads: Vec<_> = elf
			.phdrs()
			.into_iter()
			.filter(|p| p.kind == 1 && p.memsz != 0)
			.map(|p| {
				let end = p.vaddr.checked_add(p.memsz).and_then(mem::try_up);
				(mem::down(p.vaddr), end)
			})
			.collect();
		if loads.iter().any(|(_, end)| end.is_none()) {
			return Err(invalid());
		}
		let mut loads: Vec<_> = loads.into_iter().map(|(start, end)| (start, end.unwrap())).collect();
		loads.sort_unstable();
		if loads.windows(2).any(|pair| pair[1].0 < pair[0].1) {
			return Err(invalid());
		}
		Ok(elf)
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
					align: u64_at(&self.data, o + 48),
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
	fn map(&self, base: u64, mem: &mut Mem) -> Result<u64, String> {
		use std::os::fd::AsRawFd;
		if !matches!(self.kind(), 2 | 3) || u16_at(&self.data, 18) != u64::from(libc::EM_X86_64) {
			return Err(format!("{} is not an x86-64 executable or shared object", self.path));
		}
		let mut end = 0;
		let mut mapped = Vec::new();
		let cleanup = |mem: &mut Mem, mapped: &mut Vec<std::ops::Range<u64>>| {
			for range in mapped.drain(..).rev() {
				// SAFETY: each range was mapped by this loader invocation.
				unsafe { libc::munmap(range.start as *mut _, (range.end - range.start) as usize) };
				mem.remove(range.start, range.end);
			}
		};
		let result = (|| {
		for p in self.phdrs().iter().filter(|p| p.kind == 1) {
			if p.flags & 3 == 3 {
				return Err(format!("{} has a writable executable segment", self.path));
			}
			let prot = (if p.flags & 4 != 0 { libc::PROT_READ } else { 0 })
				| (if p.flags & 2 != 0 { libc::PROT_WRITE } else { 0 })
				| (if p.flags & 1 != 0 { libc::PROT_EXEC } else { 0 });
			let overflow = || format!("{}: ELF segment address overflow", self.path);
			let addr = base.checked_add(p.vaddr).ok_or_else(overflow)?;
			let start = mem::down(addr);
			let off = mem::down(p.off);
			let file_end = addr.checked_add(p.filesz).ok_or_else(overflow)?;
			let map_end = mem::try_up(file_end).ok_or_else(overflow)?;
			let mem_end = addr.checked_add(p.memsz).and_then(mem::try_up).ok_or_else(overflow)?;
			if p.filesz > 0 {
				let tail = p.memsz > p.filesz && file_end < map_end;
				mem::map_new(
					start,
					map_end - start,
					prot | if tail { libc::PROT_WRITE } else { 0 },
					libc::MAP_PRIVATE,
					self.file.as_raw_fd(),
					off,
				).map_err(|e| format!("cannot map {}: {e}", self.path))?;
				mapped.push(start..map_end);
				// Zero the tail of the last file page that belongs to .bss.
				if tail {
					// SAFETY: just mapped writable.
					unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, (map_end - file_end) as usize) };
					assert_eq!(
						// SAFETY: the loader just mapped these page-aligned segment pages.
						unsafe { libc::mprotect(start as *mut _, (map_end - start) as usize, prot & !libc::PROT_EXEC) },
						0
					);
				}
				mem.insert(start, map_end, prot, Some((self.path.clone(), off)));
			}
			if p.memsz != 0 && (p.filesz == 0 || mem_end > map_end) {
				let lo = if p.filesz > 0 { map_end } else { start };
				mem::map_new(lo, mem_end - lo, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0)
					.map_err(|e| format!("cannot map {}: {e}", self.path))?;
				mapped.push(lo..mem_end);
				mem.insert(lo, mem_end, prot, None);
			}
			end = end.max(mem_end);
		}
		Ok(end)
		})();
		if result.is_err() {
			cleanup(mem, &mut mapped);
		}
		result
	}
}

pub const STACK_BUDGET: usize = 1 << 20;
const AUX_ENTRIES: usize = 18;

/// The stack contains argc, two terminated vectors, auxv including AT_NULL,
/// AT_RANDOM and the platform, executable and argument strings. Environment
/// strings occupy separate fixed slots.
pub(super) fn fits(exe: &str, argv: &[CString], envp: &[CString]) -> bool {
	let fixed = 8 * (3 + 2 * (AUX_ENTRIES + 1)) + 16 + c"x86_64".to_bytes_with_nul().len();
	let Some(used) = fixed.checked_add(exe.len()).and_then(|n| n.checked_add(1)) else {
		return false;
	};
	let Some(room) = STACK_BUDGET.checked_sub(used) else {
		return false;
	};
	// Each pointer takes one word. This bound also keeps all the fixed
	// environment slots below the stack, even with no argv.
	const _: () = assert!(ENV + ENV_STRIDE * (STACK_BUDGET as u64 / 8) <= STACK_TOP - STACK_SIZE);
	let Some(pointers) = argv.len().checked_add(envp.len()).and_then(|n| n.checked_mul(8)) else {
		return false;
	};
	let Some(room) = room.checked_sub(pointers) else {
		return false;
	};
	argv.iter()
		.try_fold(room, |left, arg| left.checked_sub(arg.as_bytes_with_nul().len()))
		.is_some()
		&& envp
			.iter()
			.all(|var| var.as_bytes_with_nul().len() as u64 <= ENV_STRIDE)
}

pub struct Auxv {
	pub hwcap: u64,
	pub minsigstksz: u64,
}

/// Loads `exe`, its interpreter, and the initial stack, naming the image as `pin` shows it.
pub fn load(
	exe: &str,
	argv: &[CString],
	envp: &[CString],
	aux: Auxv,
	pin: Option<&Pin>,
	mem: &mut Mem,
) -> Result<Loaded, String> {
	let exe = std::fs::canonicalize(exe)
		.map_err(|e| format!("cannot find {exe}: {e}"))?
		.to_string_lossy()
		.into_owned();
	let shown = Pin::show(pin, &exe);
	if !fits(shown, argv, envp) {
		return Err("arguments and environment exceed the guest exec limits (1 MiB stack)".into());
	}
	let elf = Elf::open(&exe)?;
	let base = if elf.kind() == 2 { 0 } else { FILES };
	let end = elf.map(base, mem)?;
	let phdrs = elf.phdrs();
	let entry = base.checked_add(u64_at(&elf.data, 24)).ok_or("ELF entry overflow")?;
	let phdr = phdrs
		.iter()
		.find(|p| p.kind == 6)
		.and_then(|p| base.checked_add(p.vaddr))
		.or_else(|| {
			let off = u64_at(&elf.data, 32);
			let len = u16_at(&elf.data, 54) * u16_at(&elf.data, 56);
			phdrs.iter().filter(|p| p.kind == 1).find_map(|p| {
				let delta = off.checked_sub(p.off)?;
				(delta.checked_add(len)? <= p.filesz).then_some(base.checked_add(p.vaddr)?.checked_add(delta)?)
			})
		})
		.ok_or_else(|| format!("{} does not map its ELF program headers", elf.path))?;

	let interpreter_path = elf.interp();
	let (interp_base, start, interpreter) = match &interpreter_path {
		Some(path) => {
			let interp = Elf::open(path)?;
			let ib = end.max(FILES).checked_add(16 * PAGE).ok_or("ELF image end overflow")?;
			let end = interp.map(ib, mem)?;
			(
				ib,
				ib.checked_add(u64_at(&interp.data, 24))
					.ok_or("ELF interpreter entry overflow")?,
				ib..end,
			)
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
	.map_err(|e| format!("cannot map the guest stack: {e}"))?;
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
	let execfn = push_str(shown.as_bytes());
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
		.map_err(|e| format!("cannot map the guest environment: {e}"))?;
		mem.insert(ENV, ENV + env_len, libc::PROT_READ | libc::PROT_WRITE, None);
	}
	let envs: Vec<u64> = envp
		.iter()
		.enumerate()
		.map(|(index, var)| {
			let address = ENV + ENV_STRIDE * index as u64;
			let bytes = var.as_bytes_with_nul();
			// SAFETY: this string's complete slot was mapped above.
			unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len()) };
			address
		})
		.collect();
	let sp = STACK_TOP - STACK_BUDGET as u64;
	let auxv: [(u64, u64); AUX_ENTRIES] = [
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
	Ok(Loaded {
		entry: start,
		sp,
		exe,
		environ: env_start..env_end,
		interpreter,
		interpreter_path,
	})
}

#[cfg(test)]
mod test;
