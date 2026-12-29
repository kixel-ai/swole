use super::Mem;
use super::ReturnKind::{self, *};
use libc::{PROT_READ, PROT_WRITE};

fn classify(code: &[u8], instrs: u32) -> ReturnKind {
	let addr = code.as_ptr() as u64;
	let mut mem = Mem::default();
	mem.insert(addr, addr + code.len() as u64, PROT_READ, None);
	ReturnKind::classify(&mem, addr, instrs)
}

#[test]
fn empty_returns_allow_frames_and_padding() {
	assert_eq!(classify(&[0xc3], 1), Empty);
	assert_eq!(classify(&[0xf3, 0x0f, 0x1e, 0xfa, 0xc3], 2), Empty); // endbr64
	assert_eq!(classify(&[0x55, 0x48, 0x89, 0xe5, 0x5d, 0xc3], 4), Empty); // push/mov/pop
	assert_eq!(classify(&[0x55, 0x48, 0x89, 0xe5, 0x66, 0x90, 0xc9, 0xc3], 5), Empty); // nop/leave
}

#[test]
fn constant_returns_include_register_copies_and_addresses() {
	assert_eq!(classify(&[0xb8, 42, 0, 0, 0, 0xc3], 2), Constant); // mov eax,42
	assert_eq!(classify(&[0x31, 0xc0, 0xc3], 2), Constant); // xor eax,eax
	assert_eq!(classify(&[0x31, 0xc0, 0x89, 0xc2, 0xc3], 3), Constant); // then mov edx,eax
	assert_eq!(classify(&[0xc5, 0xf9, 0xef, 0xc0, 0xc3], 2), Constant); // vpxor xmm0,xmm0,xmm0
	// lea rax,[rip]; mov edx,1; ret
	assert_eq!(
		classify(&[0x48, 0x8d, 5, 0, 0, 0, 0, 0xba, 1, 0, 0, 0, 0xc3], 3),
		Constant
	);
}

#[test]
fn arguments_stores_and_uncertain_decodes_are_work() {
	assert_eq!(classify(&[0x48, 0x89, 0xf8, 0xc3], 2), Work); // mov rax,rdi
	assert_eq!(classify(&[0x48, 0x8b, 0x07, 0xc3], 2), Work); // mov rax,[rdi]
	assert_eq!(classify(&[0x48, 0xc7, 0x07, 0, 0, 0, 0, 0xc3], 2), Work); // mov qword [rdi],0
	assert_eq!(classify(&[0x40, 0xb7, 1, 0x48, 0x89, 0xf8, 0xc3], 3), Work); // dil leaves upper rdi live
	assert_eq!(classify(&[0x30, 0xe0, 0xc3], 2), Work); // xor al,ah
	assert_eq!(classify(&[0x31, 0xc0], 2), Work); // missing return
	assert_eq!(classify(&[0xb8, 42], 2), Work); // truncated immediate
}

#[test]
fn rip_loads_depend_on_live_permissions_across_the_entire_operand() {
	// movsd xmm0,[rip+1]; ret; eight bytes of data
	let code: [u8; 17] = [0xf2, 0x0f, 0x10, 5, 1, 0, 0, 0, 0xc3, 0, 0, 0, 0, 0, 0, 0, 0];
	let addr = code.as_ptr() as u64;
	let end = addr + code.len() as u64;
	let mut mem = Mem::default();
	mem.insert(addr, end - 1, PROT_READ, None);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
	mem.insert(end - 1, end, PROT_READ, None);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Constant);
	mem.protect(end - 1, end, PROT_READ | PROT_WRITE);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
	mem.protect(addr + 9, end, PROT_READ);
	mem.protect(addr + 8, addr + 9, libc::PROT_NONE);
	assert_eq!(ReturnKind::classify(&mem, addr, 2), Work);
}
