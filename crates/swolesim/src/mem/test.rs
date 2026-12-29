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
