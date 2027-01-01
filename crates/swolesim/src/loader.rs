//! A user-space ELF loader: the executable and its interpreter at fixed addresses, and an initial
//! stack whose pointer does not depend on the length of the arguments or environment.

use std::ffi::CString;

use super::mem::{self, Mem, PAGE};
use super::process::Pin;
use super::state::*;

#[derive(Debug)]
pub struct Loaded {
	pub entry: u64,
	#[cfg(target_arch = "aarch64")]
	pub tpidr_el0: u64,
	pub sp: u64,
	pub exe: String,
	pub environ: std::ops::Range<u64>,
	pub interpreter: std::ops::Range<u64>,
	pub interpreter_path: Option<String>,
}

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};

const PHENT: usize = size_of::<libc::Elf64_Phdr>();
const PLATFORM: &str = std::env::consts::ARCH;
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = libc::EM_X86_64;
#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = libc::EM_AARCH64;
const INSTRUCTION: u64 = if cfg!(target_arch = "aarch64") { 4 } else { 1 };
#[cfg(target_arch = "aarch64")]
pub(crate) const TLS: u64 = 0x3900_0000_0000;
#[cfg(target_arch = "aarch64")]
const TLS_SIZE: u64 = 64 * 1024;

fn valid_header(bytes: &[u8]) -> bool {
	bytes.len() >= size_of::<libc::Elf64_Ehdr>() && bytes.starts_with(b"\x7fELF\x02\x01\x01")
}

pub(crate) fn host_page_size() -> Result<u64, String> {
	// SAFETY: sysconf reads an immutable host property.
	let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
	(size > 0)
		.then_some(size as u64)
		.ok_or_else(|| format!("cannot determine host page size: {}", io::Error::last_os_error()))
}

pub(crate) fn check_page_size(size: u64) -> Result<(), String> {
	if size != PAGE {
		return Err("SwoleSim requires a 4 KiB Linux page size".into());
	}
	Ok(())
}

pub(crate) struct Elf {
	path: String,
	file: File,
	kind: u16,
	entry: u64,
	headers: Vec<Phdr>,
	phdr: u64,
}

struct Phdr {
	kind: u32,
	flags: u32,
	off: u64,
	vaddr: u64,
	filesz: u64,
	memsz: u64,
	align: u64,
}

fn down(x: u64) -> u64 {
	x & !(PAGE - 1)
}

impl Elf {
	pub(crate) fn open(path: &str) -> Result<Self, String> {
		let read_error = |e| format!("cannot read {path}: {e}");
		let invalid = || format!("{path} is not a valid 64-bit ELF");
		let file = File::options()
			.read(true)
			.custom_flags(libc::O_NONBLOCK)
			.open(path)
			.map_err(read_error)?;
		let meta = file.metadata().map_err(read_error)?;
		if !meta.is_file() || meta.len() < size_of::<libc::Elf64_Ehdr>() as u64 {
			return Err(invalid());
		}
		// Snapshot only the headers. Positional reads fail on truncation and
		// never expose a mutable or truncated file as a Rust slice.
		let mut header = [0; size_of::<libc::Elf64_Ehdr>()];
		file.read_exact_at(&mut header, 0).map_err(read_error)?;
		let half = |at| u16::from_le_bytes(header[at..at + 2].try_into().unwrap());
		let kind = half(16);
		let entry = u64::from_le_bytes(header[24..32].try_into().unwrap());
		let phoff = u64::from_le_bytes(header[32..40].try_into().unwrap());
		let size = usize::from(half(56)) * PHENT;
		if !valid_header(&header)
			|| !matches!(kind, libc::ET_EXEC | libc::ET_DYN)
			|| half(18) != MACHINE
			|| header[20..24] != 1u32.to_le_bytes()
			|| usize::from(half(52)) != header.len()
			|| usize::from(half(54)) != PHENT
			|| size == 0
			|| phoff < header.len() as u64
			|| phoff.checked_add(size as u64).is_none_or(|end| end > meta.len())
		{
			return Err(invalid());
		}
		let mut table = vec![0; size];
		file.read_exact_at(&mut table, phoff).map_err(read_error)?;
		let mut headers = Vec::new();
		let mut loads = Vec::new();
		let mut phdr = None;
		let mut executable = false;
		for bytes in table.as_chunks::<PHENT>().0 {
			let word = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
			let p = Phdr {
				kind: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
				flags: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
				off: word(8),
				vaddr: word(16),
				filesz: word(32),
				memsz: word(40),
				align: word(48),
			};
			if matches!(p.kind, libc::PT_LOAD | libc::PT_INTERP | libc::PT_TLS)
				&& p.off.checked_add(p.filesz).is_none_or(|end| end > meta.len())
			{
				return Err(invalid());
			}
			if matches!(p.kind, libc::PT_LOAD | libc::PT_TLS)
				&& (p.filesz > p.memsz
					|| p.vaddr.checked_add(p.memsz).and_then(mem::try_up).is_none()
					|| p.align > 1 && (!p.align.is_power_of_two() || p.off % p.align != p.vaddr % p.align))
			{
				return Err(invalid());
			}
			if p.kind == libc::PT_LOAD && p.memsz != 0 {
				if p.off % PAGE != p.vaddr % PAGE {
					return Err(invalid());
				}
				loads.push((down(p.vaddr), mem::try_up(p.vaddr + p.memsz).unwrap()));
				executable |= p.flags & libc::PF_X != 0
					&& entry >= p.vaddr
					&& entry
						.checked_add(INSTRUCTION)
						.is_some_and(|end| end <= p.vaddr + p.filesz);
				// Derive AT_PHDR from the actual file-backed bytes, even if
				// the ELF has no PT_PHDR or supplies a bogus address there.
				if p.flags & libc::PF_R != 0 && p.off <= phoff && phoff + size as u64 <= p.off + p.filesz {
					phdr = Some(p.vaddr + (phoff - p.off));
				}
			}
			headers.push(p);
		}
		loads.sort_unstable();
		let duplicate = |kind| headers.iter().filter(|p| p.kind == kind).count() > 1;
		if headers.iter().any(|p| p.kind == libc::PT_LOAD && p.flags & 3 == 3)
			|| !executable
			|| !entry.is_multiple_of(INSTRUCTION)
			|| loads.windows(2).any(|p| p[1].0 < p[0].1)
			|| duplicate(libc::PT_INTERP)
			|| duplicate(libc::PT_TLS)
		{
			return Err(invalid());
		}
		Ok(Self {
			path: path.to_owned(),
			file,
			kind,
			entry,
			headers,
			phdr: phdr.ok_or_else(invalid)?,
		})
	}

	fn kind(&self) -> u16 {
		self.kind
	}
	fn entry(&self) -> u64 {
		self.entry
	}
	fn phdrs(&self) -> &[Phdr] {
		&self.headers
	}

	fn interp(&self) -> Result<Option<String>, String> {
		let Some(p) = self.phdrs().iter().find(|p| p.kind == libc::PT_INTERP) else {
			return Ok(None);
		};
		if !(2..=libc::PATH_MAX as u64).contains(&p.filesz) {
			return Err("invalid PT_INTERP length".into());
		}
		let mut bytes = vec![0; p.filesz as usize];
		self.file
			.read_exact_at(&mut bytes, p.off)
			.map_err(|e| format!("cannot read PT_INTERP: {e}"))?;
		let path = CStr::from_bytes_with_nul(&bytes)
			.ok()
			.and_then(|s| s.to_str().ok())
			.filter(|path| path.starts_with('/'))
			.ok_or("invalid PT_INTERP path")?;
		Ok(Some(path.to_owned()))
	}

	#[cfg(target_arch = "aarch64")]
	fn tls(&self) -> Option<&Phdr> {
		self.phdrs().iter().find(|p| p.kind == libc::PT_TLS)
	}

	#[cfg(target_arch = "aarch64")]
	fn tls_align(&self) -> u64 {
		self.tls().map_or(16, |p| p.align.max(16))
	}

	/// Maps every PT_LOAD at `base`, returning the end of the image.
	pub(crate) fn map(&self, base: u64, mem: &mut Mem) -> Result<u64, String> {
		use std::os::fd::AsRawFd;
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
			for p in self.phdrs().iter().filter(|p| p.kind == 1 && p.memsz != 0) {
				if cfg!(target_arch = "aarch64") && !base.is_multiple_of(p.align.max(PAGE)) {
					return Err("misaligned ELF load bias".into());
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
				if cfg!(target_arch = "aarch64") && mem_end > FILES_END {
					return Err("ELF segment exceeds guest image space".into());
				}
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
					.map_err(|e| format!("cannot map {}: {e}", self.path))?;
					mapped.push(start..map_end);
					// Zero the tail of the last file page that belongs to .bss.
					if tail {
						// SAFETY: just mapped writable.
						unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, (map_end - file_end) as usize) };
						assert_eq!(
							// SAFETY: the loader just mapped these page-aligned segment pages.
							unsafe {
								libc::mprotect(start as *mut _, (map_end - start) as usize, prot & !libc::PROT_EXEC)
							},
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
const AUX_ENTRIES: usize = 18 + cfg!(target_arch = "aarch64") as usize;

/// The stack contains argc, two terminated vectors, auxv including AT_NULL,
/// AT_RANDOM and the platform, executable and argument strings. Environment
/// strings occupy separate fixed slots.
pub(super) fn fits(exe: &str, argv: &[CString], envp: &[CString]) -> bool {
	let fixed = 8 * (3 + 2 * (AUX_ENTRIES + 1)) + 16 + PLATFORM.len() + 1;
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
	#[cfg(target_arch = "aarch64")]
	pub hwcap2: u64,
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
	check_page_size(host_page_size()?)?;
	let exe = std::fs::canonicalize(exe)
		.map_err(|e| format!("cannot find {exe}: {e}"))?
		.to_string_lossy()
		.into_owned();
	let shown = Pin::show(pin, &exe);
	if !fits(shown, argv, envp) {
		return Err("arguments and environment exceed the guest exec limits (1 MiB stack)".into());
	}
	// Publish only a complete launch. MAP_FIXED_NOREPLACE keeps every staged
	// range disjoint from the caller's existing mappings.
	let mut staged = Mem::default();
	let result = load_image(&exe, shown, argv, envp, aux, &mut staged);
	if result.is_ok() {
		mem.maps.append(&mut staged.maps);
		mem.brk_start = staged.brk_start;
		mem.brk = staged.brk;
	} else {
		for (start, map) in staged.maps {
			// SAFETY: this invocation acquired exactly these ranges.
			unsafe { libc::munmap(start as *mut _, (map.end - start) as usize) };
		}
	}
	result
}

fn load_image(
	exe: &str,
	shown: &str,
	argv: &[CString],
	envp: &[CString],
	aux: Auxv,
	mem: &mut Mem,
) -> Result<Loaded, String> {
	let elf = Elf::open(exe)?;
	let base = if elf.kind() == 2 { 0 } else { FILES };
	let end = elf.map(base, mem)?;
	let phdrs = elf.phdrs();
	let entry = base + elf.entry();
	let phdr = base + elf.phdr;
	let interpreter_path = elf.interp()?;
	let (interp_base, start, interpreter) = match &interpreter_path {
		Some(path) => {
			let interp = Elf::open(path)?;
			if interp.kind() != libc::ET_DYN || interp.interp()?.is_some() {
				return Err("expected an ET_DYN interpreter without PT_INTERP".into());
			}
			let ib = end.max(FILES).checked_add(16 * PAGE).ok_or("ELF image end overflow")?;
			#[cfg(target_arch = "aarch64")]
			let ib = {
				let align = interp
					.phdrs()
					.iter()
					.filter(|p| p.kind == libc::PT_LOAD)
					.fold(PAGE, |align, p| align.max(p.align));
				ib.checked_next_multiple_of(align)
					.ok_or("interpreter address overflow")?
			};
			let end = interp.map(ib, mem)?;
			(ib, ib + interp.entry(), ib..end)
		}
		None => (0, entry, 0..0),
	};
	#[cfg(target_arch = "aarch64")]
	let tpidr_el0 = initial_tls(&elf, mem)?;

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
	let platform = push_str(PLATFORM.as_bytes());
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
		#[cfg(target_arch = "aarch64")]
		(libc::AT_HWCAP2, aux.hwcap2),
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
		exe: exe.to_owned(),
		#[cfg(target_arch = "aarch64")]
		tpidr_el0,
		environ: env_start..env_end,
		interpreter,
		interpreter_path,
	})
}

#[cfg(target_arch = "aarch64")]
fn initial_tls(image: &Elf, mem: &mut Mem) -> Result<u64, String> {
	let prot = libc::PROT_READ | libc::PROT_WRITE;
	mem::map_new(SIGRETURN, PAGE, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0)
		.map_err(|e| format!("cannot map guest signal restorer: {e}"))?;
	mem.insert(SIGRETURN, SIGRETURN + PAGE, prot, None);
	// mov x8, #__NR_rt_sigreturn; svc #0
	mem.copy_to_guest(
		SIGRETURN,
		&[0xd280_1168u32.to_le_bytes(), 0xd400_0001u32.to_le_bytes()].concat(),
	)
	.expect("new writable restorer");
	// SAFETY: this is the private page just mapped above. All execution goes through the cache.
	if unsafe { libc::mprotect(SIGRETURN as *mut _, PAGE as usize, libc::PROT_READ) } != 0 {
		return Err("cannot protect guest signal restorer".into());
	}
	mem.protect(SIGRETURN, SIGRETURN + PAGE, libc::PROT_READ | libc::PROT_EXEC);
	mem::map_new(TLS, TLS_SIZE, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0)
		.map_err(|e| format!("cannot map guest TLS: {e}"))?;
	mem.insert(TLS, TLS + TLS_SIZE, prot, None);
	let tpidr = TLS + TLS_SIZE / 2;
	if let Some(tls) = image.tls() {
		// AArch64 variant I places the TLS image after the two-word TCB.
		let align = image.tls_align();
		// Preserve the first byte's p_vaddr residue, including when it
		// fits in the padding immediately after the TCB.
		let residue = tls.vaddr % tls.align.max(1);
		let first = tpidr + 16;
		let padding = residue.wrapping_sub(first) & (align - 1);
		let tls_start = first.checked_add(padding).ok_or("AArch64 TLS address overflows")?;
		if tls_start.checked_add(tls.memsz).is_none_or(|end| end > TLS + TLS_SIZE) {
			return Err("AArch64 PT_TLS exceeds deterministic TLS mapping".into());
		}
		let mut data = vec![0; tls.filesz as usize];
		image
			.file
			.read_exact_at(&mut data, tls.off)
			.map_err(|e| format!("cannot read PT_TLS: {e}"))?;
		mem.copy_to_guest(tls_start, &data)
			.map_err(|_| "cannot initialize PT_TLS")?;
	}

	Ok(tpidr)
}

#[cfg(test)]
mod test;

/// Linux normally supplies the return sequence through the vDSO. The guest
/// has no host vDSO, so give it only the two instructions for rt_sigreturn.
#[cfg(target_arch = "aarch64")]
pub(crate) const SIGRETURN: u64 = TLS - PAGE;
