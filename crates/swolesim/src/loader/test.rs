use super::*;

#[test]
fn rejects_stack_inputs_before_mapping_or_writing() {
	let huge = CString::new(vec![b'x'; STACK_BUDGET]).unwrap();
	assert!(!fits("/bin/true", &[huge], &[]));
	let env = CString::new(vec![b'x'; ENV_STRIDE as usize]).unwrap();
	assert!(!fits("/bin/true", &[], &[env]));
}

#[test]
fn rejects_short_and_non_little_endian_elf_headers() {
	assert!(!header(b"\x7fELF\x02"));
	let mut header_bytes = vec![0; size_of::<libc::Elf64_Ehdr>()];
	header_bytes[..7].copy_from_slice(b"\x7fELF\x02\x02\x01");
	assert!(!header(&header_bytes));
}
