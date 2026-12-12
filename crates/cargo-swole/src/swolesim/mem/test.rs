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
fn writable_code_fails() {
	let mut mem = Mem::default();
	mem.insert(0x10000, 0x11000, RX, None);
	let err = std::panic::catch_unwind(move || mem.protect(0x10000, 0x11000, RW | libc::PROT_EXEC)).unwrap_err();
	assert_eq!(
		err.downcast_ref::<&str>(),
		Some(&"writable and executable guest memory is unsupported")
	);
}
