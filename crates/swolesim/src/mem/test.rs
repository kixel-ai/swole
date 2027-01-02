use super::*;

const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const RX: i32 = libc::PROT_READ | libc::PROT_EXEC;

#[test]
fn reprotecting_or_discarding_code_drops_its_translations() {
	let mut mem = Mem::default();
	mem.insert(0x10000, 0x14000, RW, None);
	mem.protect(0x11000, 0x12000, RX);
	assert!(mem.dropped_code.is_empty());
	mem.discard(0x10000, 0x14000);
	assert_eq!(mem.dropped_code, vec![0x11000..0x12000_u64]);
	mem.dropped_code.clear();
	mem.protect(0x10000, 0x14000, RW);
	assert_eq!(mem.dropped_code, vec![0x11000..0x12000_u64]);
	mem.dropped_code.clear();
	mem.discard(0x10000, 0x14000);
	assert!(mem.dropped_code.is_empty());
}

#[test]
fn checked_ranges_and_strings_cross_mappings_without_host_faults() {
	assert_eq!(try_up(u64::MAX), None);
	let mut memory = memmap2::MmapMut::map_anon(2 * PAGE as usize).unwrap();
	let base = memory.as_mut_ptr() as u64;
	let split = base + PAGE;
	memory[PAGE as usize - 2..PAGE as usize].copy_from_slice(b"ab");
	memory[PAGE as usize..PAGE as usize + 2].copy_from_slice(b"c\0");
	let mut mem = Mem::default();
	mem.insert(base, split, libc::PROT_READ, None);
	mem.insert(split, split + PAGE, libc::PROT_READ, None);
	assert_eq!(mem.string(split - 2, 8, libc::ENAMETOOLONG).unwrap().to_bytes(), b"abc");
	assert!(mem.access(base, 1, libc::PROT_WRITE).is_err());
	assert!(mem.access(u64::MAX, 0, libc::PROT_WRITE).is_ok());
}

#[test]
fn page_table_operations_preserve_nonoverlap_offsets_permissions_and_flags() {
	let mut storage = memmap2::MmapMut::map_anon(8 * PAGE as usize).unwrap();
	let base = storage.as_mut_ptr() as u64;
	let mut mem = Mem::default();
	mem.insert_flags(base, base + 8 * PAGE, RW, VmaFlags::SHARED, Some(("fixture".into(), 0x2000)));
	mem.protect(base + 2 * PAGE, base + 4 * PAGE, libc::PROT_READ);
	mem.update_flags(base + 4 * PAGE, base + 6 * PAGE, VmaFlags::DONTFORK, VmaFlags::default());
	mem.remove(base + 6 * PAGE, base + 7 * PAGE);
	assert!(mem.covers_prot(base, base + 2 * PAGE, RW));
	assert!(mem.covers_prot(base + 2 * PAGE, base + 4 * PAGE, libc::PROT_READ));
	assert!(!mem.covers_prot(base + 2 * PAGE, base + 4 * PAGE, libc::PROT_WRITE));
	assert_eq!(mem.find(base + 4 * PAGE).unwrap().1.flags, VmaFlags::SHARED.insert(VmaFlags::DONTFORK));
	assert_eq!(mem.find(base + 7 * PAGE).unwrap().1.file.as_ref().unwrap().1, 0x9000);
	let mut previous = 0;
	for (&start, map) in &mem.maps {
		assert!(start >= previous);
		assert!(start < map.end);
		previous = map.end;
	}
	assert_eq!(mem.writable_prefix(base + 2 * PAGE - 0x10, 0x30), 0x10);
	assert_eq!(mem.writable_prefix(base + 2 * PAGE, PAGE), 0);
}

#[test]
fn randomized_page_table_matches_a_reference_oracle() {
	#[derive(Clone, Copy, PartialEq, Eq)]
	struct Page {
		prot: i32,
		flags: VmaFlags,
		file: Option<u64>,
	}
	let mut storage = memmap2::MmapMut::map_anon(16 * PAGE as usize).unwrap();
	let base = storage.as_mut_ptr() as u64;
	let mut mem = Mem::default();
	let mut oracle = [None; 16];
	let mut seed = 0x5eed_cafe_u64;
	let mut next = || {
		seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
		seed
	};
	let check = |mem: &Mem, oracle: &[Option<Page>; 16]| {
		let mut previous = base;
		for (&start, map) in &mem.maps {
			assert!(start >= previous && start < map.end);
			previous = map.end;
		}
		for (index, expected) in oracle.iter().enumerate() {
			let addr = base + index as u64 * PAGE;
			match (expected, mem.find(addr)) {
				(None, None) => {}
				(Some(expected), Some((start, actual))) => {
					assert!(start <= addr && actual.end > addr);
					assert_eq!(actual.prot, expected.prot);
					assert_eq!(actual.flags, expected.flags);
					let offset = actual.file.as_ref().map(|(_, offset)| *offset + (addr - start));
					assert_eq!(offset, expected.file);
				}
				_ => panic!("oracle and VMA disagree at {addr:#x}"),
			}
		}
	};
	for _ in 0..2_000 {
		let first = ((next() >> 32) as usize) % oracle.len();
		let count = 1 + ((next() >> 32) as usize % (oracle.len() - first));
		let start = base + first as u64 * PAGE;
		let end = start + count as u64 * PAGE;
		let prot = match (next() >> 32) as u32 & 3 {
			0 => libc::PROT_NONE,
			1 => libc::PROT_READ,
			2 => libc::PROT_READ | libc::PROT_WRITE,
			_ => libc::PROT_READ | libc::PROT_EXEC,
		};
		let flags = match (next() >> 32) as u32 & 3 {
			0 => VmaFlags::default(),
			1 => VmaFlags::DONTFORK,
			2 => VmaFlags::SHARED,
			_ => VmaFlags::DONTFORK.insert(VmaFlags::SHARED),
		};
		let op = ((next() >> 32) % 9) as u8;
		let old_dropped = mem.dropped_code.len();
		let before = oracle;
		match op {
			0 => {
				mem.insert_flags(start, end, prot, flags, Some(("fixture".into(), first as u64 * PAGE)));
				for (index, page) in oracle[first..first + count].iter_mut().enumerate() {
					*page = Some(Page { prot, flags, file: Some((first + index) as u64 * PAGE) });
				}
			}
			1 => {
				mem.insert(start, end, prot, None);
				for page in &mut oracle[first..first + count] {
					*page = Some(Page { prot, flags: VmaFlags::default(), file: None });
				}
			}
			2 => {
				mem.remove(start, end);
				for page in &mut oracle[first..first + count] {
					*page = None;
				}
			}
			3 => {
				mem.protect(start, end, prot);
				for page in oracle[first..first + count].iter_mut().flatten() {
					page.prot = prot;
				}
			}
			4 => {
				let remove = match (next() >> 32) as u32 & 3 {
					0 => VmaFlags::default(),
					1 => VmaFlags::DONTFORK,
					2 => VmaFlags::SHARED,
					_ => VmaFlags::DONTFORK.insert(VmaFlags::SHARED),
				};
				mem.update_flags(start, end, flags, remove);
				for page in oracle[first..first + count].iter_mut().flatten() {
					page.flags = page.flags.insert(flags).remove(remove);
				}
			}
			5 => {
				let expected = oracle[first..first + count].iter().all(|page| page.is_some());
				assert_eq!(mem.covers(start, end), expected);
			}
			6 => {
				let required = prot;
				let expected = oracle[first..first + count]
					.iter()
					.all(|page| page.is_some_and(|page| page.prot & required == required));
				assert_eq!(mem.covers_prot(start, end, required), expected);
			}
			7 => {
				let expected = oracle
					.iter()
					.position(Option::is_none)
					.map(|index| base + index as u64 * PAGE);
				assert_eq!(mem.gap(base, base + oracle.len() as u64 * PAGE, PAGE), expected);
			}
			_ => {
				mem.discard(start, end);
			}
		}
		for range in &mem.dropped_code[old_dropped..] {
			assert!(range.start < range.end && range.start >= start && range.end <= end);
			let first_page = ((range.start - base) / PAGE) as usize;
			let last_page = ((range.end - base) / PAGE) as usize;
			assert!(before[first_page..last_page]
				.iter()
				.all(|page| page.is_some_and(|page| page.prot & libc::PROT_EXEC != 0)));
		}
		if next() & 7 == 0 {
			mem.protect_code(start, end);
			assert!(mem.code_pages.iter().all(|page| {
				mem.find(*page).is_some_and(|(_, map)| map.prot & libc::PROT_WRITE != 0)
			}));
			mem.unprotect_code();
			assert!(mem.code_pages.is_empty());
		}
		check(&mem, &oracle);
	}
}
