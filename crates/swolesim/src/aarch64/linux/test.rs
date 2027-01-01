use super::super::{GuestState, SystemRegister};
use super::*;
use crate::{
	dispatch::{self, Dbt, Outcome},
	heap::{Fn as Allocator, Heap},
	loader::{self, Auxv, Elf, Loaded, STACK_BUDGET, TLS, fits, load},
	mem::{self, Mem, PAGE},
	state::*,
};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io::Write;

fn read<const N: usize>(mem: &Mem, at: u64) -> Option<[u8; N]> {
	mem.read_guest(at, N as u64).ok()?.try_into().ok()
}

fn map(mem: &mut Mem, at: u64, len: u64) {
	mem::map_new(at, len, RW, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
	mem.insert(at, at + len, RW, None);
}

fn syscall(d: &mut Dbt, nr: i64, args: [u64; 6]) -> i64 {
	let mut s = State::default();
	s.cpu.guest.x[..6].copy_from_slice(&args);
	s.cpu.guest.x[8] = nr as u64;
	let Outcome::Return(ret) = dispatch::syscall(d, &mut s, 4) else {
		panic!("expected syscall return")
	};
	ret
}

fn mmap(d: &mut Dbt, at: u64, len: u64, flags: u64) -> i64 {
	syscall(d, libc::SYS_mmap, [at, len, RW as u64, flags, u64::MAX, 0])
}

const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const PRIVATE: u64 = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
const FIXED: u64 = PRIVATE | libc::MAP_FIXED as u64;
const AUX: Auxv = Auxv {
	hwcap: 0x1234,
	hwcap2: 0x5678,

	minsigstksz: SIGFRAME_SIZE as u64,
};

// Both backends use the same fixed guest addresses. Exec a fresh harness
// for tests that need those addresses alongside native x86 measurements.
fn isolated(test: impl FnOnce()) {
	const CHILD: &str = "SWOLESIM_ARM64_TEST";
	let thread = std::thread::current();
	let name = thread.name().unwrap();
	if std::env::var(CHILD).as_deref() == Ok(name) {
		test();
		return;
	}
	let output = std::process::Command::new(std::env::current_exe().unwrap())
		.args(["--exact", name, "--format", "pretty", "--nocapture"])
		.env(CHILD, name)
		.output()
		.unwrap();
	if output.status.success() {
		eprint!("{}", String::from_utf8_lossy(&output.stderr));
	}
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

fn word(memory: &Mem, addr: u64) -> u64 {
	u64::from_le_bytes(read(memory, addr).unwrap())
}

fn auxv(memory: &Mem, loaded: &Loaded) -> BTreeMap<u64, u64> {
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
fn a_guest_has_what_swolesim_supports_of_the_host_alone() {
	const CRYPTO: u64 = libc::HWCAP_AES | libc::HWCAP_PMULL | libc::HWCAP_SHA1 | libc::HWCAP_SHA2;
	for (host, guest) in [
		(u64::MAX, 0x7b),
		(libc::HWCAP_FP | libc::HWCAP_ASIMD, 0x3),
		(libc::HWCAP_FP | libc::HWCAP_ASIMD | libc::HWCAP_ATOMICS, 0x3),
		(
			libc::HWCAP_FP | libc::HWCAP_ASIMD | libc::HWCAP_AES | libc::HWCAP_SHA512,
			0xb,
		),
		(libc::HWCAP_FP | libc::HWCAP_ASIMD | CRYPTO, 0x7b),
	] {
		let aux = guest_auxv(host);
		assert_eq!((aux.hwcap, aux.hwcap2), (guest, 0), "{host:#x}");
	}
	// SAFETY: getauxval only reads this process's own vector.
	let host = unsafe { libc::getauxval(libc::AT_HWCAP) };
	assert_eq!(super::auxv().hwcap, host & 0x7b);
	assert!(crate::cpu().starts_with(&format!("hwcap: {:016x}\nhwcap2: {:016x}\n", host & 0x7b, 0)));
}

#[test]
fn loads_fixed_exec_bss_stack_auxv_and_tls() {
	isolated(|| {
		with_image(&fixture_elf(), |path| {
			for name in ["fixture", "longer argument zero"] {
				let args = [CString::new(name).unwrap(), CString::new("arg").unwrap()];
				let env = [CString::new("A=B").unwrap(), CString::new("C=D").unwrap()];
				let mut mem = Mem::default();
				let loaded = load(path, &args, &env, AUX, None, &mut mem).unwrap();
				assert_eq!(loaded.entry, TEXT + 256);
				assert_eq!(read(&mem, loaded.entry), Some(0xd65f_03c0u32.to_le_bytes()));
				assert!(mem.access(TEXT, PAGE, libc::PROT_WRITE).is_err());
				assert!(mem.access(BSS, PAGE, RW).is_ok());
				assert_eq!(read(&mem, BSS), Some([0; PAGE as usize]));
				assert!(mem.maps[&BSS].file.is_none());
				assert_eq!(loaded.sp, STACK_TOP - STACK_BUDGET as u64);
				assert_eq!(word(&mem, loaded.sp), 2);
				assert_eq!(
					mem.string(word(&mem, loaded.sp + 8), PAGE, libc::EINVAL)
						.unwrap()
						.to_bytes(),
					name.as_bytes()
				);
				assert_eq!(
					mem.string(word(&mem, loaded.sp + 16), PAGE, libc::EINVAL)
						.unwrap()
						.to_bytes(),
					b"arg"
				);
				assert_eq!(word(&mem, loaded.sp + 24), 0);
				assert_eq!(loaded.environ, loaded.sp + 32..loaded.sp + 56);
				assert_eq!(word(&mem, loaded.environ.start), ENV);
				assert_eq!(word(&mem, loaded.environ.start + 8), ENV + ENV_STRIDE);
				assert_eq!(word(&mem, loaded.environ.end - 8), 0);
				assert_eq!(
					mem.string(ENV + ENV_STRIDE, 4, libc::EINVAL).unwrap().to_bytes(),
					b"C=D"
				);
				let aux = auxv(&mem, &loaded);
				assert_eq!(aux[&libc::AT_PHDR], TEXT + 64);
				assert_eq!(aux[&libc::AT_PHNUM], 3);
				assert_eq!(aux[&libc::AT_ENTRY], loaded.entry);
				assert_eq!(aux[&libc::AT_BASE], 0);
				assert_eq!(aux[&libc::AT_HWCAP], AUX.hwcap);
				assert_eq!(aux[&libc::AT_HWCAP2], AUX.hwcap2);
				assert_eq!(read(&mem, aux[&libc::AT_RANDOM]), Some(*b"swole-sim-random"));
				assert_eq!(
					mem.string(aux[&libc::AT_PLATFORM], PAGE, libc::EINVAL)
						.unwrap()
						.to_bytes(),
					b"aarch64"
				);
				assert_eq!(
					mem.string(aux[&libc::AT_EXECFN], PAGE, libc::EINVAL)
						.unwrap()
						.to_bytes(),
					loaded.exe.as_bytes()
				);
				let restorer = &mem.maps[&loader::SIGRETURN];
				assert_eq!(restorer.end, loader::SIGRETURN + PAGE);
				assert_eq!(restorer.prot, libc::PROT_READ | libc::PROT_EXEC);
				assert!(mem.find(loader::SIGRETURN - 1).is_none());
				assert_eq!(mem.maps[&TLS].prot, RW);
				assert_eq!(loaded.tpidr_el0, TLS + 32 * 1024);
				assert_eq!(read(&mem, loaded.tpidr_el0 + 32), Some(*b"init\0\0\0\0"));
				for (at, m) in mem.maps {
					// SAFETY: the isolated loader owns these pages until the next iteration.
					unsafe { libc::munmap(at as *mut _, (m.end - at) as usize) };
				}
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
			let mut mem = Mem::default();
			let loaded = load(path, &[], &[], AUX, None, &mut mem).unwrap();
			assert_eq!(read(&mem, loaded.tpidr_el0 + 16), Some(*b"init"));
		});
	});
}

#[test]
fn image_failure_unmaps_only_new_pages() {
	isolated(|| {
		with_image(&fixture_elf(), |path| {
			let image = Elf::open(path).unwrap();
			let mut mem = Mem::default();
			map(&mut mem, BSS, PAGE);
			mem.copy_to_guest(BSS, b"old").unwrap();
			assert!(image.map(0, &mut mem).is_err());
			assert_eq!(mem.maps.len(), 1);
			assert_eq!(read(&mem, BSS), Some(*b"old"));
			// Reacquiring the address proves the kernel mapping was removed too.
			map(&mut mem, TEXT, PAGE);
		})
	});
}

#[test]
fn load_rejects_oversized_tls_and_stack_inputs() {
	for size in [0, 16 * 1024, 64 * 1024] {
		assert!(loader::check_page_size(size).is_err());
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
			let mut mem = Mem::default();
			assert!(
				load(path, &[], &[], AUX, None, &mut mem)
					.unwrap_err()
					.contains("PT_TLS")
			);
			assert!(mem.maps.is_empty());
			map(&mut mem, TEXT, PAGE);
			map(&mut mem, loader::SIGRETURN, PAGE);
			map(&mut mem, TLS, PAGE);
		});
	});
}

#[cfg(all(target_arch = "aarch64", target_env = "gnu", not(target_feature = "crt-static")))]
#[test]
fn native_glibc_image_starts_at_its_interpreter() {
	isolated(|| {
		let exe = std::env::current_exe().unwrap();
		let mut mem = Mem::default();
		let loaded = load(
			exe.to_str().unwrap(),
			&[CString::new("guest").unwrap()],
			&[],
			AUX,
			None,
			&mut mem,
		)
		.unwrap();
		let path = loaded.interpreter_path.as_ref().unwrap();
		assert!(path.ends_with("ld-linux-aarch64.so.1"), "{path}");
		assert!(loaded.interpreter.contains(&loaded.entry));
		assert!(mem.access(loaded.entry, 4, libc::PROT_EXEC).is_ok());
		let aux = auxv(&mem, &loaded);
		assert_eq!(aux[&libc::AT_BASE], loaded.interpreter.start);
		assert!(!loaded.interpreter.contains(&aux[&libc::AT_ENTRY]));
		assert!(mem.access(aux[&libc::AT_ENTRY], 4, libc::PROT_EXEC).is_ok());
		assert_eq!(aux[&libc::AT_HWCAP2], AUX.hwcap2);
		assert!(mem.access(loaded.tpidr_el0, 16, RW).is_ok());
	});
}

#[test]
fn fixed_replacement_checks_holes_and_permissions() {
	isolated(|| {
		let (_, mut d) = dispatch::test_dbt();
		let start = ANON + 0x5000_0000;
		let mid = start + PAGE;
		assert_eq!(mmap(&mut d, mid, PAGE, FIXED), mid as i64);
		d.copy_to_guest(mid, b"old").unwrap();
		let mut other = Mem::default();
		map(&mut other, mid + PAGE, PAGE);
		other.copy_to_guest(mid + PAGE, b"host").unwrap();
		assert!(mmap(&mut d, start, 3 * PAGE, FIXED) < 0);
		assert_eq!(read(&other, mid + PAGE), Some(*b"host"));
		assert_eq!(read(&d.mem, mid), Some(*b"old"));
		assert!(d.mem.access(start, PAGE, 0).is_err());
		// SAFETY: the isolated test owns the reserved host page.
		unsafe { libc::munmap((mid + PAGE) as *mut _, PAGE as usize) };
		assert_eq!(mmap(&mut d, start, 3 * PAGE - 1, FIXED), start as i64);
		assert_eq!(read(&d.mem, mid), Some([0; 3]));
		assert_eq!(
			mmap(&mut d, mid, PAGE, PRIVATE | libc::MAP_FIXED_NOREPLACE as u64),
			-i64::from(libc::EEXIST)
		);
		assert_eq!(
			syscall(&mut d, libc::SYS_mprotect, [mid, 1, libc::PROT_READ as u64, 0, 0, 0]),
			0
		);
		assert!(d.mem.access(start, PAGE, RW).is_ok());
		assert!(d.mem.access(mid + PAGE, PAGE, RW).is_ok());
		assert!(d.mem.access(start, 3 * PAGE, libc::PROT_READ).is_ok());
		assert_eq!(d.copy_to_guest(mid - 1, &[1, 2]), Err(-i64::from(libc::EFAULT)));
		assert_eq!(read(&d.mem, mid - 1), Some([0, 0]));
		assert_eq!(mmap(&mut d, 0, u64::MAX, PRIVATE), -i64::from(libc::ENOMEM));
	});
}

#[test]
fn brk_rounds_mappings_but_returns_the_exact_byte() {
	isolated(|| {
		let (_, mut d) = dispatch::test_dbt();
		d.mem.brk_start = BRK;
		d.mem.brk = BRK;
		let brk = |d: &mut Dbt, at| syscall(d, libc::SYS_brk, [at, 0, 0, 0, 0, 0]) as u64;
		for bytes in [1, 17, PAGE, PAGE + 1, 4 * PAGE - 1, PAGE + 9, PAGE + 1, PAGE, 8, 0] {
			assert_eq!(brk(&mut d, BRK + bytes), BRK + bytes);
			for request in [0, BRK - 1, ENV + 1, u64::MAX] {
				assert_eq!(brk(&mut d, request), BRK + bytes);
			}
			for page in 0..5 {
				assert_eq!(d.mem.access(BRK + page * PAGE, PAGE, RW).is_ok(), page * PAGE < bytes);
			}
		}
		assert!(d.mem.maps.is_empty());
		map(&mut d.mem, BRK + PAGE, PAGE);
		assert_eq!(brk(&mut d, BRK + 3), BRK + 3);
		assert_eq!(brk(&mut d, BRK + PAGE + 1), BRK + 3);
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
	assert!(read_system_register(&state, DcZva, 42, &mut seed).is_err());
	assert!(read_system_register(&state, SystemRegister::from_encoding(0xc000), 42, &mut seed).is_err());
	assert_eq!(seed, 7);
	let stream = |mut seed| [Rndr, Rndrrs].map(|r| read_system_register(&state, r, 42, &mut seed).unwrap());
	let pair = stream(seed);
	assert_ne!(pair[0], pair[1]);
	assert_eq!(pair, stream(seed));
}

#[test]
fn aapcs64_malloc_matches_the_link_register_and_stack() {
	let mem = Mem::default();
	let mut heap = Heap::default();

	let mut state = State::default();
	state.set_sp(0x7000);
	state.cpu.guest.x[0] = 24;
	state.cpu.guest.x[30] = 0x1234;
	heap.start();
	let before = state.cpu.guest.clone();
	assert_eq!(
		heap.enter(Allocator::Malloc, state.call(&mem).unwrap(), Some(vec![])),
		Some(0x1234)
	);
	assert_eq!(state.cpu.guest, before);
	state.cpu.guest.x[0] = 0x9000;
	heap.returned(0x1200, state.sp(), state.result(), &mem).unwrap();
	state.cpu.guest.sp -= 16;
	heap.returned(0x1234, state.sp(), state.result(), &mem).unwrap();
	assert!(!heap.contains(0x9000));
	state.cpu.guest.sp += 16;
	heap.returned(0x1234, state.sp(), state.result(), &mem).unwrap();
	assert!(heap.contains(0x9000));
	assert_eq!(
		(
			heap.counts.allocs,
			heap.counts.bytes,
			heap.counts.peak,
			heap.counts.retained
		),
		(1, 24, 24, 24)
	);
	heap.enter(Allocator::Free, state.call(&mem).unwrap(), None);
	assert!(!heap.contains(0x9000));
	assert_eq!(heap.counts.retained, 0);
	heap.stop();
}

#[test]
fn posix_memalign_checks_the_output_only_on_success_and_tracks_cross_window_frees() {
	let mut mem = Mem::default();
	let out = ANON + 0x5600_0000;
	map(&mut mem, out, PAGE);
	let mut heap = Heap::default();
	let mut state = State::default();
	state.set_sp(0x7000);
	state.cpu.guest.x[30] = 0x1234;
	state.cpu.guest.x[2] = 64;
	heap.start();
	state.cpu.guest.x[0] = u64::MAX;
	heap.enter(Allocator::PosixMemalign, state.call(&mem).unwrap(), Some(vec![]));
	state.cpu.guest.x[0] = libc::ENOMEM as u64;
	heap.returned(0x1234, state.sp(), state.result(), &mem).unwrap();
	assert_eq!(heap.counts.allocs, 0);
	assert!(!heap.contains(libc::ENOMEM as u64));
	state.cpu.guest.x[0] = out;
	assert_eq!(
		heap.enter(Allocator::PosixMemalign, state.call(&mem).unwrap(), Some(vec![])),
		Some(0x1234)
	);
	mem.copy_to_guest(out, &0x9000u64.to_le_bytes()).unwrap();
	state.cpu.guest.x[0] = 0;
	heap.returned(0x1234, state.sp(), state.result(), &mem).unwrap();
	assert_eq!((heap.counts.allocs, heap.counts.bytes), (1, 64));
	heap.stop();
	heap.start();
	assert!(heap.contains(0x9000));
	state.cpu.guest.x[0] = 0x9000;
	heap.enter(Allocator::Free, state.call(&mem).unwrap(), Some(vec![]));
	assert!(!heap.contains(0x9000));
	assert_eq!((heap.counts.peak, heap.counts.retained), (0, -64));
	state.cpu.guest.x[0] = out + PAGE - 1;
	heap.enter(Allocator::PosixMemalign, state.call(&mem).unwrap(), Some(vec![]));
	state.cpu.guest.x[0] = 0;
	heap.returned(0x1200, state.sp(), state.result(), &mem).unwrap();
	assert!(heap.returned(0x1234, state.sp(), state.result(), &mem).is_err());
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
	let mut mem = Mem::default();
	let addr = ANON + 0x5700_0000;
	map(&mut mem, addr, 2 * PAGE);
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
	mem.protect(addr + PAGE, addr + 2 * PAGE, libc::PROT_READ);
	assert_eq!(
		write_signal_frame(&mut mem, addr, &state, 0x4000, fault),
		Err(-(libc::EFAULT as i64))
	);
	assert_eq!(word(&mem, addr), 0);
	mem.protect(addr + PAGE, addr + 2 * PAGE, RW);
	write_signal_frame(&mut mem, addr, &state, 0x4000, fault).unwrap();
	let bytes = read::<SIGFRAME_SIZE>(&mem, addr).unwrap();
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

mod oracle;
mod runtime;
