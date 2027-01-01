//! Linux ELF64 startup. The guest interpreter owns relocations.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};

use super::mem::up;
use super::{ENV, ENV_STRIDE, FILES, FILES_END, GuestMemory, PAGE, STACK_BUDGET, STACK_SIZE, STACK_TOP, TLS};

const TLS_SIZE: u64 = 64 * 1024;
const RANDOM: [u8; 16] = *b"swole-sim-random";
const AT_HWCAP2: u64 = 26;
const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const PHENT: usize = size_of::<libc::Elf64_Phdr>();

pub(super) fn host_page_size() -> Result<u64, String> {
	// SAFETY: sysconf reads an immutable host property.
	let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
	(size > 0)
		.then_some(size as u64)
		.ok_or_else(|| format!("cannot determine host page size: {}", io::Error::last_os_error()))
}

pub(super) fn check_page_size(size: u64) -> Result<(), String> {
	if size != PAGE {
		return Err("AArch64 SwoleSim requires a 4 KiB Linux page size".into());
	}
	Ok(())
}

pub(super) struct Elf {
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
	pub(super) fn open(path: &str) -> Result<Self, String> {
		let read_error = |e| format!("cannot read {path}: {e}");
		let invalid = || format!("{path} is not a valid AArch64 ELF64 image");
		let file = File::options()
			.read(true)
			.custom_flags(libc::O_NONBLOCK)
			.open(path)
			.map_err(read_error)?;
		let meta = file.metadata().map_err(read_error)?;
		if !meta.is_file() {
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
		if !header.starts_with(b"\x7fELF\x02\x01\x01")
			|| !matches!(kind, libc::ET_EXEC | libc::ET_DYN)
			|| half(18) != libc::EM_AARCH64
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
					|| p.vaddr.checked_add(p.memsz).and_then(up).is_none()
					|| p.align > 1 && (!p.align.is_power_of_two() || p.off % p.align != p.vaddr % p.align))
			{
				return Err(invalid());
			}
			if p.kind == libc::PT_LOAD && p.memsz != 0 {
				if p.off % PAGE != p.vaddr % PAGE || p.flags & (libc::PF_W | libc::PF_X) == (libc::PF_W | libc::PF_X) {
					return Err(invalid());
				}
				loads.push((down(p.vaddr), up(p.vaddr + p.memsz).unwrap()));
				executable |= p.flags & libc::PF_X != 0
					&& entry >= p.vaddr
					&& entry.checked_add(4).is_some_and(|end| end <= p.vaddr + p.filesz);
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
		if !executable
			|| !entry.is_multiple_of(4)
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

	fn tls(&self) -> Option<&Phdr> {
		self.phdrs().iter().find(|p| p.kind == libc::PT_TLS)
	}

	fn tls_align(&self) -> u64 {
		self.tls().map_or(16, |p| p.align.max(16))
	}

	pub(super) fn map(&self, base: u64, mem: &mut GuestMemory) -> Result<u64, String> {
		mem.stage(|segments| {
			let mut end = 0;
			for p in self.phdrs().iter().filter(|p| p.kind == libc::PT_LOAD && p.memsz != 0) {
				let addr = base.checked_add(p.vaddr).ok_or("ELF segment address overflows")?;
				let mem_end = addr
					.checked_add(p.memsz)
					.and_then(up)
					.filter(|&v| v <= FILES_END)
					.ok_or("ELF segment exceeds guest image space")?;
				if !base.is_multiple_of(p.align.max(PAGE)) {
					return Err("misaligned ELF load bias".into());
				}
				let prot = (if p.flags & libc::PF_R != 0 { libc::PROT_READ } else { 0 })
					| (if p.flags & libc::PF_W != 0 { libc::PROT_WRITE } else { 0 })
					| (if p.flags & libc::PF_X != 0 { libc::PROT_EXEC } else { 0 });
				let mut start = down(addr);
				if p.filesz != 0 {
					segments.map_file_copy(start, prot, &self.path, &self.file, down(p.off)..p.off + p.filesz)?;
					start = up(addr + p.filesz).unwrap();
				}
				if start < mem_end {
					segments.map(start, mem_end - start, prot)?;
				}
				end = end.max(mem_end);
			}
			Ok(end)
		})
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Auxv {
	pub hwcap: u64,
	pub hwcap2: u64,
	pub minsigstksz: u64,
}

#[derive(Debug)]
pub struct Loaded {
	pub entry: u64,
	pub sp: u64,
	pub exe: String,
	pub environ: std::ops::Range<u64>,
	pub interpreter: std::ops::Range<u64>,
	pub interpreter_path: Option<String>,
	pub tls: std::ops::Range<u64>,
	pub tpidr_el0: u64,
}

// argc, two vector terminators, and the auxiliary vector including AT_NULL.
const AUX_ENTRIES: usize = 20;

pub fn fits(exe: &str, argv: &[CString], envp: &[CString]) -> bool {
	let fixed = 8 * (3 + 2 * AUX_ENTRIES) + RANDOM.len() + b"aarch64\0".len() + 1;
	let Some(room) = STACK_BUDGET
		.checked_sub(fixed + exe.len())
		.and_then(|v| v.checked_sub((argv.len() + envp.len()) * 8))
	else {
		return false;
	};
	argv.iter()
		.try_fold(room, |left, arg| left.checked_sub(arg.as_bytes_with_nul().len()))
		.is_some()
		&& envp.iter().all(|v| v.as_bytes_with_nul().len() as u64 <= ENV_STRIDE)
}

pub fn load(exe: &str, argv: &[CString], envp: &[CString], aux: Auxv, mem: &mut GuestMemory) -> Result<Loaded, String> {
	check_page_size(host_page_size()?)?;
	let exe = std::fs::canonicalize(exe)
		.map_err(|e| format!("cannot find {exe}: {e}"))?
		.into_os_string()
		.into_string()
		.map_err(|_| "non-UTF-8 executable path")?;
	if !fits(&exe, argv, envp) {
		return Err("arguments and environment exceed the guest exec limits (1 MiB stack)".into());
	}
	mem.stage(|mem| {
		let image = Elf::open(&exe)?;
		let base = if image.kind() == libc::ET_EXEC { 0 } else { FILES };
		let end = image.map(base, mem)?;
		let entry = base + image.entry();
		let interpreter_path = image.interp()?;
		let (interp_base, start, interpreter) = if let Some(path) = &interpreter_path {
			let interp = Elf::open(path)?;
			if interp.kind() != libc::ET_DYN || interp.interp()?.is_some() {
				return Err("expected an ET_DYN interpreter without PT_INTERP".into());
			}
			let align = interp
				.phdrs()
				.iter()
				.filter(|p| p.kind == libc::PT_LOAD)
				.fold(PAGE, |align, p| align.max(p.align));
			let ib = end
				.max(FILES)
				.checked_next_multiple_of(align)
				.ok_or("interpreter address overflows")?;
			let ie = interp.map(ib, mem)?;
			(ib, ib + interp.entry(), ib..ie)
		} else {
			(0, entry, 0..0)
		};

		mem.map(TLS, TLS_SIZE, RW)?;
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
			mem.write(tls_start, &data).map_err(|_| "cannot initialize PT_TLS")?;
		}

		// Keep SP and environment slots stable as argv and envp lengths vary.
		mem.map(STACK_TOP - STACK_SIZE, STACK_SIZE, RW)?;
		let sp = STACK_TOP - STACK_BUDGET as u64;
		let random = STACK_TOP - RANDOM.len() as u64;
		mem.write(random, &RANDOM).map_err(|_| "cannot write AT_RANDOM")?;
		let mut top = random;
		let mut push = |bytes: &[u8]| -> Result<u64, String> {
			top -= bytes.len() as u64 + 1;
			// The anonymous mapping supplies the trailing NUL.
			mem.write(top, bytes).map_err(|_| "cannot write guest stack")?;
			Ok(top)
		};
		let platform = push(b"aarch64")?;
		let execfn = push(exe.as_bytes())?;
		let mut words = vec![argv.len() as u64];
		for arg in argv {
			words.push(push(arg.as_bytes())?);
		}
		words.push(0);
		let env_start = sp + words.len() as u64 * 8;
		if !envp.is_empty() {
			mem.map(ENV, ENV_STRIDE * envp.len() as u64, RW)?;
		}
		for (i, var) in envp.iter().enumerate() {
			let slot = ENV + ENV_STRIDE * i as u64;
			mem.write(slot, var.as_bytes_with_nul())
				.map_err(|_| "cannot write guest environment")?;
			words.push(slot);
		}
		words.push(0);
		let env_end = sp + words.len() as u64 * 8;
		let auxv: [(u64, u64); AUX_ENTRIES] = [
			(libc::AT_PHDR, base + image.phdr),
			(libc::AT_PHENT, PHENT as u64),
			(libc::AT_PHNUM, image.phdrs().len() as u64),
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
			(AT_HWCAP2, aux.hwcap2),
			(libc::AT_CLKTCK, 100),
			(libc::AT_PLATFORM, platform),
			(libc::AT_EXECFN, execfn),
			(libc::AT_MINSIGSTKSZ, aux.minsigstksz),
			(libc::AT_NULL, 0),
		];
		for (key, value) in auxv {
			words.extend([key, value]);
		}
		debug_assert!(sp + words.len() as u64 * 8 <= top);
		for (i, w) in words.into_iter().enumerate() {
			mem.write(sp + i as u64 * 8, &w.to_le_bytes())
				.map_err(|_| "cannot write guest auxv")?;
		}
		Ok(Loaded {
			entry: start,
			sp,
			exe,
			environ: env_start..env_end,
			interpreter,
			interpreter_path,
			tls: TLS..TLS + TLS_SIZE,
			tpidr_el0: tpidr,
		})
	})
}
