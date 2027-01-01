use super::*;

#[test]
fn rejects_stack_inputs_before_mapping_or_writing() {
	let huge = CString::new(vec![b'x'; STACK_BUDGET]).unwrap();
	assert!(!fits("guest", &[huge], &[]));
	let env = CString::new(vec![b'x'; ENV_STRIDE as usize]).unwrap();
	assert!(!fits("guest", &[], &[env]));
}

#[test]
fn rejects_short_and_non_little_endian_elf_headers() {
	assert!(!valid_header(b"\x7fELF\x02"));
	let mut header_bytes = vec![0; size_of::<libc::Elf64_Ehdr>()];
	header_bytes[..7].copy_from_slice(b"\x7fELF\x02\x02\x01");
	assert!(!valid_header(&header_bytes));
}

#[test]
fn malformed_elf_corpus_refuses_without_mapping() {
	let root = std::env::temp_dir().join(format!("swolesim-loader-{}", std::process::id()));
	std::fs::create_dir_all(&root).unwrap();
	let mut seed = 0x6c6f_6164_6572_5f31u64;
	for n in 0..128 {
		seed = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
		let len = (seed as usize) % size_of::<libc::Elf64_Ehdr>();
		let mut bytes = vec![0u8; len];
		for byte in &mut bytes {
			seed ^= seed << 7;
			seed ^= seed >> 9;
			*byte = seed as u8;
		}
		// Keep the corpus on the invalid-header side even when the random bytes happen to start
		// with a valid ELF magic sequence.
		if bytes.len() >= 4 {
			bytes[..4].copy_from_slice(b"NOPE");
		}
		let path = root.join(format!("{n}.elf"));
		std::fs::write(&path, bytes).unwrap();
		let mut mem = Mem::default();
		let result = load(
			path.to_str().unwrap(),
			&[CString::new("fixture").unwrap()],
			&[],
			Auxv {
				hwcap: 0,
				#[cfg(target_arch = "aarch64")]
				hwcap2: 0,
				minsigstksz: 0,
			},
			None,
			&mut mem,
		);
		assert!(result.is_err(), "malformed ELF {n} was accepted");
		assert!(mem.maps.is_empty(), "malformed ELF {n} mapped guest memory");
	}
	let _ = std::fs::remove_dir_all(root);
}

#[test]
fn malformed_program_headers_refuse_before_segment_mapping() {
	let root = std::env::temp_dir().join(format!("swolesim-loader-headers-{}", std::process::id()));
	std::fs::create_dir_all(&root).unwrap();
	for (n, (offset, count, entry_size)) in [
		(0, (u64::MAX, 1u16, 56u16)),
		(1, (64u64, u16::MAX, 56u16)),
		(2, (64u64, 1u16, 0u16)),
	] {
		let mut bytes = vec![0u8; size_of::<libc::Elf64_Ehdr>()];
		bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
		bytes[32..40].copy_from_slice(&offset.to_le_bytes());
		bytes[54..56].copy_from_slice(&entry_size.to_le_bytes());
		bytes[56..58].copy_from_slice(&count.to_le_bytes());
		let path = root.join(format!("{n}.elf"));
		std::fs::write(&path, bytes).unwrap();
		assert!(Elf::open(path.to_str().unwrap()).is_err());
	}
	let _ = std::fs::remove_dir_all(root);
}

fn elf_with_loads(loads: &[(u64, u64, u64, u64, u64)]) -> Vec<u8> {
	let mut bytes = vec![0u8; 64 + 56 * loads.len() + 4096];
	bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
	bytes[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
	bytes[18..20].copy_from_slice(&MACHINE.to_le_bytes());
	bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
	bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
	bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
	bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
	bytes[56..58].copy_from_slice(&(loads.len() as u16).to_le_bytes());
	for (index, &(offset, vaddr, filesz, memsz, align)) in loads.iter().enumerate() {
		let at = 64 + index * 56;
		bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
		bytes[at + 4..at + 8].copy_from_slice(&5u32.to_le_bytes());
		bytes[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
		bytes[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
		bytes[at + 32..at + 40].copy_from_slice(&filesz.to_le_bytes());
		bytes[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
		bytes[at + 48..at + 56].copy_from_slice(&align.to_le_bytes());
	}
	bytes
}

#[test]
fn malformed_load_segments_refuse_overlap_overflow_and_alignment() {
	let root = std::env::temp_dir().join(format!("swolesim-loader-segments-{}", std::process::id()));
	std::fs::create_dir_all(&root).unwrap();
	let cases = [
		(
			"overlap",
			elf_with_loads(&[(0, 0, 1, 0x2000, 0x1000), (0x1000, 0x1000, 1, 0x1000, 0x1000)]),
		),
		(
			"rounded-overlap",
			elf_with_loads(&[(1, 1, 1, 1, 1), (0x800, 0x800, 1, 1, 1)]),
		),
		("huge", elf_with_loads(&[(0, 0, 0, u64::MAX, 0x1000)])),
		("bad-align", elf_with_loads(&[(0, 0, 1, 1, 3)])),
		("file-after-memory", elf_with_loads(&[(0, 0, 2, 1, 0x1000)])),
	];
	for (name, bytes) in cases {
		let path = root.join(name);
		std::fs::write(&path, bytes).unwrap();
		let mut mem = Mem::default();
		let result = load(
			path.to_str().unwrap(),
			&[CString::new("fixture").unwrap()],
			&[],
			Auxv {
				hwcap: 0,
				#[cfg(target_arch = "aarch64")]
				hwcap2: 0,
				minsigstksz: 0,
			},
			None,
			&mut mem,
		);
		assert!(result.is_err(), "malformed PT_LOAD {name} was accepted");
		assert!(mem.maps.is_empty(), "malformed PT_LOAD {name} mapped guest memory");
	}
	let _ = std::fs::remove_dir_all(root);
}

#[test]
fn map_cleans_segments_mapped_before_a_later_segment_fails() {
	let root = std::env::temp_dir().join(format!("swolesim-loader-cleanup-{}", std::process::id()));
	std::fs::create_dir_all(&root).unwrap();
	let bytes = elf_with_loads(&[(0, 0, 256, 0x1000, 0x1000), (0x1000, 0x1000, 1, 0x1000, 0x1000)]);
	let path = root.join("partial");
	std::fs::write(&path, bytes).unwrap();
	let elf = Elf::open(path.to_str().unwrap()).unwrap();
	let mut mem = Mem::default();
	let base = FILES + 0x500_0000;
	mem::map_new(base + PAGE, PAGE, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
	assert!(elf.map(base, &mut mem).is_err());
	assert!(mem.maps.is_empty());
	mem::map_new(base, PAGE, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).unwrap();
	// SAFETY: both adjacent pages were acquired exclusively by this test.
	unsafe { libc::munmap(base as *mut _, (2 * PAGE) as usize) };
	let _ = std::fs::remove_dir_all(root);
}
