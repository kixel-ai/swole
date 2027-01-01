use super::super::{GuestState, SystemRegister};
use super::elf::Elf;
use super::*;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io::Write;

const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const PRIVATE: u64 = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
const FIXED: u64 = PRIVATE | libc::MAP_FIXED as u64;
const AUX: Auxv = Auxv {
	hwcap: 0x1234,
	hwcap2: 0x5678,
	minsigstksz: SIGFRAME_SIZE as u64,
};

// Both backends use the same fixed guest addresses. Exec a fresh harness
// for tests that need those addresses, even when x86 oracle tests fork.
fn isolated(test: impl FnOnce()) {
	const CHILD: &str = "SWOLESIM_ARM64_TEST";
	let thread = std::thread::current();
	let name = thread.name().unwrap();
	if std::env::var(CHILD).as_deref() == Ok(name) {
		test();
		return;
	}
	let output = std::process::Command::new(std::env::current_exe().unwrap())
		.args(["--exact", name, "--format", "pretty"])
		.env(CHILD, name)
		.output()
		.unwrap();
	let stdout = String::from_utf8_lossy(&output.stdout);
	assert!(
		output.status.success() && stdout.contains("1 passed"),
		"{stdout}\n{}",
		String::from_utf8_lossy(&output.stderr)
	);
}

// A file-backed executable page, a separate zero-fill PT_LOAD, and a TLS
// template whose initialized prefix is shorter than its in-memory size.
const TEXT: u64 = 0x100000;
const BSS: u64 = TEXT + 2 * PAGE;
fn fixture_elf() -> Vec<u8> {
	let mut data = vec![0; PAGE as usize];
	data[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
	data[16..18].copy_from_slice(&libc::ET_EXEC.to_le_bytes());
	data[18..20].copy_from_slice(&libc::EM_AARCH64.to_le_bytes());
	data[20..24].copy_from_slice(&1u32.to_le_bytes());
	data[24..32].copy_from_slice(&(TEXT + 256).to_le_bytes());
	data[32..40].copy_from_slice(&64u64.to_le_bytes());
	data[52..54].copy_from_slice(&64u16.to_le_bytes());
	data[54..56].copy_from_slice(&56u16.to_le_bytes());
	data[56..58].copy_from_slice(&3u16.to_le_bytes());
	let headers = [
		(libc::PT_LOAD, 5u32, 0u64, TEXT, PAGE, PAGE, PAGE),
		(libc::PT_LOAD, 6, PAGE, BSS, 0, PAGE, PAGE),
		(libc::PT_TLS, 4, 512, TEXT + 512, 4, 64, 32),
	];
	for (dst, (kind, flags, off, addr, file, mem, align)) in data[64..].as_chunks_mut::<56>().0.iter_mut().zip(headers)
	{
		dst[..4].copy_from_slice(&kind.to_le_bytes());
		dst[4..8].copy_from_slice(&flags.to_le_bytes());
		for (slot, word) in dst[8..]
			.as_chunks_mut::<8>()
			.0
			.iter_mut()
			.zip([off, addr, 0, file, mem, align])
		{
			slot.copy_from_slice(&word.to_le_bytes());
		}
	}
	data[256..260].copy_from_slice(&0xd65f_03c0u32.to_le_bytes());
	data[512..516].copy_from_slice(b"init");
	data
}

fn with_image(bytes: &[u8], test: impl FnOnce(&str)) {
	let path = std::env::temp_dir().join(format!(
		"swolesim-arm-{}-{}",
		std::process::id(),
		std::thread::current().name().unwrap()
	));
	std::fs::File::create_new(&path).unwrap().write_all(bytes).unwrap();
	test(path.to_str().unwrap());
	std::fs::remove_file(path).unwrap();
}

#[test]
fn rejects_malformed_elf_before_mapping() {
	with_image(&[0; 16], |path| assert!(Elf::open(path).is_err()));
	for (offset, value) in [
		(5, 2u64.to_le_bytes().to_vec()),  // big endian
		(16, 1u16.to_le_bytes().to_vec()), // ET_REL
		(18, libc::EM_X86_64.to_le_bytes().to_vec()),
		(24, BSS.to_le_bytes().to_vec()), // entry outside executable text
		(32, u64::MAX.to_le_bytes().to_vec()),
		(54, 0u16.to_le_bytes().to_vec()),
		(56, u16::MAX.to_le_bytes().to_vec()),
		(68, 7u32.to_le_bytes().to_vec()), // writable executable
		(80, (TEXT + 1).to_le_bytes().to_vec()),
		(104, 1u64.to_le_bytes().to_vec()), // filesz > memsz
		(112, 3u64.to_le_bytes().to_vec()),
		(136, TEXT.to_le_bytes().to_vec()), // overlapping pages
		(160, u64::MAX.to_le_bytes().to_vec()),
		(184, u64::MAX.to_le_bytes().to_vec()), // bad TLS offset
		(216, 1u64.to_le_bytes().to_vec()),     // TLS filesz > memsz
		(224, 3u64.to_le_bytes().to_vec()),
	] {
		let mut data = fixture_elf();
		data[offset..offset + value.len()].copy_from_slice(&value);
		with_image(&data, |path| assert!(Elf::open(path).is_err(), "offset {offset}"));
	}
}

fn word(memory: &GuestMemory, addr: u64) -> u64 {
	u64::from_le_bytes(memory.read(addr).unwrap())
}

fn auxv(memory: &GuestMemory, loaded: &Loaded) -> BTreeMap<u64, u64> {
	let mut entries = BTreeMap::new();
	for at in (loaded.environ.end..STACK_TOP).step_by(16) {
		let key = word(memory, at);
		let value = word(memory, at + 8);
		if key == libc::AT_NULL {
			assert_eq!(value, 0);
			return entries;
		}
		assert_eq!(entries.insert(key, value), None);
	}
	panic!("unterminated auxv");
}

#[test]
fn loads_fixed_exec_bss_stack_auxv_and_tls() {
	isolated(|| {
		with_image(&fixture_elf(), |path| {
			for name in ["fixture", "longer argument zero"] {
				let args = [CString::new(name).unwrap(), CString::new("arg").unwrap()];
				let env = [CString::new("A=B").unwrap(), CString::new("C=D").unwrap()];
				let mut mem = GuestMemory::default();
				let loaded = load(path, &args, &env, AUX, &mut mem).unwrap();
				assert_eq!(loaded.entry, TEXT + 256);
				assert_eq!(mem.read(loaded.entry), Some(0xd65f_03c0u32.to_le_bytes()));
				assert!(!mem.access(TEXT, PAGE, libc::PROT_WRITE));
				assert!(mem.access(BSS, PAGE, RW));
				assert_eq!(mem.read(BSS), Some([0; PAGE as usize]));
				assert!(mem.maps()[&BSS].file.is_none());
				assert_eq!(loaded.sp, STACK_TOP - STACK_BUDGET as u64);
				assert_eq!(word(&mem, loaded.sp), 2);
				assert_eq!(mem.string(word(&mem, loaded.sp + 8), PAGE).unwrap(), name.as_bytes());
				assert_eq!(mem.string(word(&mem, loaded.sp + 16), PAGE).unwrap(), b"arg");
				assert_eq!(word(&mem, loaded.sp + 24), 0);
				assert_eq!(loaded.environ, loaded.sp + 32..loaded.sp + 56);
				assert_eq!(word(&mem, loaded.environ.start), ENV);
				assert_eq!(word(&mem, loaded.environ.start + 8), ENV + ENV_STRIDE);
				assert_eq!(word(&mem, loaded.environ.end - 8), 0);
				assert_eq!(mem.string(ENV + ENV_STRIDE, 4).unwrap(), b"C=D");
				let aux = auxv(&mem, &loaded);
				assert_eq!(aux[&libc::AT_PHDR], TEXT + 64);
				assert_eq!(aux[&libc::AT_PHNUM], 3);
				assert_eq!(aux[&libc::AT_ENTRY], loaded.entry);
				assert_eq!(aux[&libc::AT_BASE], 0);
				assert_eq!(aux[&libc::AT_HWCAP], AUX.hwcap);
				assert_eq!(aux[&libc::AT_HWCAP2], AUX.hwcap2);
				assert_eq!(mem.read(aux[&libc::AT_RANDOM]), Some(*b"swole-sim-random"));
				assert_eq!(mem.string(aux[&libc::AT_PLATFORM], PAGE).unwrap(), b"aarch64");
				assert_eq!(mem.string(aux[&libc::AT_EXECFN], PAGE).unwrap(), loaded.exe.as_bytes());
				assert_eq!(loaded.tpidr_el0, TLS + 32 * 1024);
				assert_eq!(mem.read(loaded.tpidr_el0 + 32), Some(*b"init\0\0\0\0"));
			}
		})
	});
}

#[test]
fn tls_respects_the_first_byte_alignment_offset() {
	isolated(|| {
		let mut data = fixture_elf();
		data[184..192].copy_from_slice(&528u64.to_le_bytes());
		data[192..200].copy_from_slice(&(TEXT + 528).to_le_bytes());
		data[528..532].copy_from_slice(b"init");
		with_image(&data, |path| {
			let mut mem = GuestMemory::default();
			let loaded = load(path, &[], &[], AUX, &mut mem).unwrap();
			assert_eq!(mem.read(loaded.tpidr_el0 + 16), Some(*b"init"));
		});
	});
}

#[test]
fn image_failure_unmaps_only_new_pages() {
	isolated(|| {
		with_image(&fixture_elf(), |path| {
			let image = Elf::open(path).unwrap();
			let mut mem = GuestMemory::default();
			mem.map(BSS, PAGE, RW).unwrap();
			mem.write(BSS, b"old").unwrap();
			assert!(image.map(0, &mut mem).is_err());
			assert_eq!(mem.maps().len(), 1);
			assert_eq!(mem.read(BSS), Some(*b"old"));
			// Reacquiring the address proves the kernel mapping was removed too.
			mem.map(TEXT, PAGE, RW).unwrap();
		})
	});
}

#[test]
fn load_rejects_oversized_tls_and_stack_inputs() {
	for size in [0, 16 * 1024, 64 * 1024] {
		assert!(elf::check_page_size(size).is_err());
	}
	assert!(!fits("guest", &[CString::new(vec![1; STACK_BUDGET]).unwrap()], &[]));
	assert!(!fits(
		"guest",
		&[],
		&[CString::new(vec![1; ENV_STRIDE as usize]).unwrap()]
	));
	isolated(|| {
		let mut data = fixture_elf();
		data[216..224].copy_from_slice(&(64u64 * 1024).to_le_bytes());
		with_image(&data, |path| {
			let mut mem = GuestMemory::default();
			assert!(load(path, &[], &[], AUX, &mut mem).unwrap_err().contains("PT_TLS"));
			assert!(mem.maps().is_empty());
			mem.map(TEXT, PAGE, RW).unwrap();
			mem.map(TLS, PAGE, RW).unwrap();
		});
	});
}

#[cfg(all(target_arch = "aarch64", target_env = "gnu", not(target_feature = "crt-static")))]
#[test]
fn native_glibc_image_starts_at_its_interpreter() {
	isolated(|| {
		let exe = std::env::current_exe().unwrap();
		let mut mem = GuestMemory::default();
		let loaded = load(
			exe.to_str().unwrap(),
			&[CString::new("guest").unwrap()],
			&[],
			AUX,
			&mut mem,
		)
		.unwrap();
		let path = loaded.interpreter_path.as_ref().unwrap();
		assert!(path.ends_with("ld-linux-aarch64.so.1"), "{path}");
		assert!(loaded.interpreter.contains(&loaded.entry));
		assert!(mem.access(loaded.entry, 4, libc::PROT_EXEC));
		let aux = auxv(&mem, &loaded);
		assert_eq!(aux[&libc::AT_BASE], loaded.interpreter.start);
		assert!(!loaded.interpreter.contains(&aux[&libc::AT_ENTRY]));
		assert!(mem.access(aux[&libc::AT_ENTRY], 4, libc::PROT_EXEC));
		assert_eq!(aux[&libc::AT_HWCAP2], AUX.hwcap2);
		assert!(mem.access(loaded.tpidr_el0, 16, RW));
	});
}

#[test]
fn guest_memory_checks_permissions_and_replaces_only_owned_pages() {
	let mut mem = GuestMemory::default();
	let start = ANON + 0x5000_0000;
	assert_eq!(mem.mmap(start, 3 * PAGE - 1, RW, FIXED), Ok(start));
	let mid = start + PAGE;
	mem.write(mid, &[1]).unwrap();
	mem.mprotect(mid, 1, libc::PROT_READ).unwrap();
	assert!(mem.access(start, PAGE, RW));
	assert!(mem.access(mid + PAGE, PAGE, RW));
	assert!(mem.access(start, 3 * PAGE, libc::PROT_READ));
	assert!(!mem.access(start, 3 * PAGE, RW));
	assert_eq!(mem.write(mid - 1, &[1, 2]), Err(-(libc::EFAULT as i64)));
	assert_eq!(mem.read(mid - 1), Some([0, 1]));
	assert_eq!(
		mem.mmap(mid, PAGE, RW, PRIVATE | libc::MAP_FIXED_NOREPLACE as u64),
		Err(-(libc::EEXIST as i64))
	);
	assert_eq!(mem.read(mid), Some([1]));
	assert_eq!(mem.mmap(mid, PAGE, RW, FIXED), Ok(mid));
	assert_eq!(mem.read(mid), Some([0]));
	assert!(mem.access(start, 3 * PAGE, RW));
	assert!(!mem.access(u64::MAX, 1, 0));
	assert_eq!(mem.mprotect(mid + 1, PAGE, 0), Err(-(libc::EINVAL as i64)));
	assert_eq!(mem.mprotect(start, 4 * PAGE, 0), Err(-(libc::ENOMEM as i64)));
	assert_eq!(mem.mmap(start, 0, RW, PRIVATE), Err(-(libc::EINVAL as i64)));
	assert_eq!(mem.mmap(0, u64::MAX, RW, PRIVATE), Err(-(libc::ENOMEM as i64)));
	assert_eq!(mem.mmap(ENV, PAGE, RW, FIXED), Err(-(libc::ENOMEM as i64)));
	let files = FILES_END - PAGE;
	assert_eq!(mem.mmap(files, PAGE, RW, FIXED), Ok(files));
}

#[test]
fn fixed_replacement_reserves_holes_without_overwriting_other_mappings() {
	let mut mem = GuestMemory::default();
	let mut other = GuestMemory::default();
	let start = ANON + 0x5200_0000;
	mem.mmap(start + PAGE, PAGE, RW, PRIVATE).unwrap();
	mem.write(start + PAGE, b"old").unwrap();
	other.map(start + 2 * PAGE, PAGE, RW).unwrap();
	other.write(start + 2 * PAGE, b"host").unwrap();
	assert_eq!(mem.mmap(start, 3 * PAGE, RW, FIXED), Err(-(libc::EEXIST as i64)));
	assert_eq!(other.read(start + 2 * PAGE), Some(*b"host"));
	assert_eq!(mem.read(start + PAGE), Some(*b"old"));
	assert!(!mem.access(start, PAGE, 0));
	drop(other);
	assert_eq!(mem.mmap(start, 3 * PAGE, RW, FIXED), Ok(start));
	assert!(mem.access(start, 3 * PAGE, RW));
	assert_eq!(mem.read(start + PAGE), Some([0; 3]));
}

#[test]
fn guest_strings_stop_at_the_limit_or_first_inaccessible_byte() {
	let mut mem = GuestMemory::default();
	let at = ANON + 0x5100_0000;
	mem.mmap(at, PAGE, RW, FIXED).unwrap();
	mem.write(at + PAGE - 2, b"x\0").unwrap();
	assert_eq!(mem.string(at + PAGE - 2, PAGE).unwrap(), b"x");
	mem.write(at + PAGE - 1, b"y").unwrap();
	assert_eq!(mem.string(at + PAGE - 2, PAGE), None);
	mem.mmap(at + PAGE, PAGE, RW, FIXED).unwrap();
	assert_eq!(mem.string(at + PAGE - 2, 2), None);
	assert_eq!(mem.string(at + PAGE - 2, 3).unwrap(), b"xy");
	mem.mprotect(at + PAGE, PAGE, libc::PROT_NONE).unwrap();
	assert_eq!(mem.string(at + PAGE - 2, 3), None);
}

#[test]
fn brk_rounds_mappings_but_returns_the_exact_byte() {
	isolated(|| {
		let mut mem = GuestMemory::default();
		assert_eq!(mem.brk(0), BRK);
		for bytes in [1, 17, PAGE, PAGE + 1, 4 * PAGE - 1, PAGE + 9, PAGE + 1, PAGE, 8, 0] {
			assert_eq!(mem.brk(BRK + bytes), BRK + bytes);
			for request in [0, BRK - 1, ENV + 1, u64::MAX] {
				assert_eq!(mem.brk(request), BRK + bytes);
			}
			for page in 0..5 {
				assert_eq!(mem.access(BRK + page * PAGE, PAGE, RW), page * PAGE < bytes);
			}
		}
		assert!(mem.maps().is_empty());
		mem.map(BRK + PAGE, PAGE, RW).unwrap();
		assert_eq!(mem.brk(BRK + 3), BRK + 3);
		assert_eq!(mem.brk(BRK + PAGE + 1), BRK + 3);
		assert_eq!(mem.brk(0), BRK + 3);
	});
}

#[test]
fn system_registers_are_pinned_and_unknown_reads_refuse() {
	use SystemRegister::*;
	let state = GuestState {
		tpidr_el0: TLS + 32,
		nzcv: 0xa000_0000,
		fpcr: 0x1234,
		fpsr: 0x5678,
		..GuestState::default()
	};
	let mut seed = 7;
	for (encoding, expected) in [
		(0xde82, TLS + 32),
		(0xde83, 0),
		(0xdf02, 42),
		(0xdf00, 1_000_000_000),
		(0xd801, 0x40004),
		(0xd807, 0x14),
		(0xda20, 0x1234),
		(0xda21, 0x5678),
		(0xda10, 0xa000_0000),
	] {
		assert_eq!(
			read_system_register(&state, SystemRegister::from_encoding(encoding), 42, &mut seed),
			Ok(expected)
		);
	}
	assert_eq!(read_system_register(&state, DcZva, 42, &mut seed), Ok(64));
	assert!(read_system_register(&state, SystemRegister::from_encoding(0xc000), 42, &mut seed).is_err());
	assert_eq!(seed, 7);
	let stream = |mut seed| [Rndr, Rndrrs].map(|r| read_system_register(&state, r, 42, &mut seed).unwrap());
	let pair = stream(seed);
	assert_ne!(pair[0], pair[1]);
	assert_eq!(pair, stream(seed));
}

#[test]
fn aapcs64_malloc_matches_the_link_register_and_stack() {
	let mem = GuestMemory::default();
	let mut heap = Heap::default();
	heap.note_glibc_symbols(0x1000, [(16, "malloc@@GLIBC_2.17"), (32, "free")]);
	let mut state = GuestState {
		sp: 0x7000,
		..GuestState::default()
	};
	state.x[0] = 24;
	state.x[30] = 0x1234;
	heap.start();
	let before = state.clone();
	assert_eq!(heap.enter_at(0x1010, &state), Some(0x1234));
	assert_eq!(state, before);
	state.x[0] = 0x9000;
	heap.returned(0x1200, &state, &mem).unwrap();
	state.sp -= 16;
	heap.returned(0x1234, &state, &mem).unwrap();
	assert!(!heap.contains(0x9000));
	state.sp += 16;
	heap.returned(0x1234, &state, &mem).unwrap();
	assert!(heap.contains(0x9000));
	assert_eq!((heap.allocs, heap.bytes, heap.peak, heap.retained), (1, 24, 24, 24));
	heap.enter_at(0x1020, &state);
	assert!(!heap.contains(0x9000));
	assert_eq!(heap.retained, 0);
	heap.stop();
}

#[test]
fn posix_memalign_checks_the_output_only_on_success_and_tracks_cross_window_frees() {
	let mut mem = GuestMemory::default();
	let out = mem.mmap(ANON + 0x5600_0000, PAGE, RW, FIXED).unwrap();
	let mut heap = Heap::default();
	let mut state = GuestState {
		sp: 0x7000,
		..GuestState::default()
	};
	state.x[30] = 0x1234;
	state.x[2] = 64;
	heap.start();
	state.x[0] = u64::MAX;
	heap.enter(Allocator::PosixMemalign, &state);
	state.x[0] = libc::ENOMEM as u64;
	heap.returned(0x1234, &state, &mem).unwrap();
	assert_eq!(heap.allocs, 0);
	assert!(!heap.contains(libc::ENOMEM as u64));
	state.x[0] = out;
	assert_eq!(heap.enter(Allocator::PosixMemalign, &state), Some(0x1234));
	mem.write(out, &0x9000u64.to_le_bytes()).unwrap();
	state.x[0] = 0;
	heap.returned(0x1234, &state, &mem).unwrap();
	assert_eq!((heap.allocs, heap.bytes), (1, 64));
	heap.stop();
	heap.start();
	assert!(heap.contains(0x9000));
	state.x[0] = 0x9000;
	heap.enter(Allocator::Free, &state);
	assert!(!heap.contains(0x9000));
	assert_eq!((heap.peak, heap.retained), (0, -64));
	state.x[0] = out + PAGE - 1;
	heap.enter(Allocator::PosixMemalign, &state);
	state.x[0] = 0;
	heap.returned(0x1200, &state, &mem).unwrap();
	assert!(heap.returned(0x1234, &state, &mem).is_err());
}

#[cfg(all(target_arch = "aarch64", target_env = "gnu"))]
#[test]
fn signal_layout_matches_native_linux() {
	use std::mem::offset_of;
	assert_eq!(
		SIGFRAME_SIZE,
		size_of::<libc::siginfo_t>() + size_of::<libc::ucontext_t>()
	);
	assert_eq!(
		size_of::<libc::siginfo_t>() + offset_of!(libc::ucontext_t, uc_mcontext),
		304
	);
	assert_eq!(offset_of!(libc::mcontext_t, regs), 8);
	assert_eq!(offset_of!(libc::mcontext_t, sp), 256);
	assert_eq!(offset_of!(libc::mcontext_t, pc), 264);
	assert_eq!(offset_of!(libc::mcontext_t, pstate), 272);
	assert_eq!(size_of::<libc::mcontext_t>() - 4096, 288);
}

#[test]
fn real_signal_frame_restores_all_registers_and_refuses_invalid_state_atomically() {
	let mut mem = GuestMemory::default();
	let addr = mem.mmap(ANON + 0x5700_0000, 2 * PAGE, RW, FIXED).unwrap();
	let mut state = GuestState {
		x: std::array::from_fn(|i| i as u64 * 17 + 3),
		v: std::array::from_fn(|i| (i as u128 + 1) * 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef),
		sp: 0x8000,
		fpcr: 0x1234,
		fpsr: 0x5678,
		nzcv: 0x4000_0000,
		pstate: 0xa000_0200,
		tpidr_el0: TLS,
	};
	let fault = 0xfeed;
	mem.mprotect(addr + PAGE, PAGE, libc::PROT_READ).unwrap();
	assert_eq!(
		write_signal_frame(&mut mem, addr, &state, 0x4000, fault),
		Err(-(libc::EFAULT as i64))
	);
	assert_eq!(word(&mem, addr), 0);
	mem.mprotect(addr + PAGE, PAGE, RW).unwrap();
	write_signal_frame(&mut mem, addr, &state, 0x4000, fault).unwrap();
	let bytes = mem.read::<SIGFRAME_SIZE>(addr).unwrap();
	assert_eq!(word(&mem, addr), libc::SIGSEGV as u64);
	assert_eq!(word(&mem, addr + 16), fault);
	assert_eq!(word(&mem, addr + 304), fault);
	assert_eq!(word(&mem, addr + 304 + 272), 0x4000_0200);
	assert_eq!(word(&mem, addr + 592), (528 << 32) | 0x4650_8001);
	assert_eq!(word(&mem, addr + 600), (0x1234 << 32) | 0x5678);
	let mut restored = GuestState {
		tpidr_el0: TLS,
		..GuestState::default()
	};
	let mut pc = 0;
	let before = restored.clone();
	for len in [0, 288, SIGFRAME_SIZE - 1] {
		assert!(recover_signal_frame(&bytes[..len], &mut restored, &mut pc).is_err());
	}
	for offset in [304 + 256, 304 + 264, 304 + 272, 592, 596, 592 + 528] {
		let mut bad = bytes;
		bad[offset] ^= 1;
		assert!(recover_signal_frame(&bad, &mut restored, &mut pc).is_err());
		assert_eq!(restored, before);
		assert_eq!(pc, 0);
	}
	recover_signal_frame(&bytes, &mut restored, &mut pc).unwrap();
	state.pstate = 0x4000_0200;
	assert_eq!(restored, state);
	assert_eq!(pc, 0x4000);
}
