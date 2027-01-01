//! Full-state AArch64 trampoline. x28 is the only translator-owned register.

use std::arch::global_asm;
use std::mem::offset_of;

use super::ThreadState;

/// The assembly below names these fields by number, and steps through each array by its elements.
const _: () = {
	assert!(offset_of!(ThreadState, guest.x) == 0);
	assert!(offset_of!(ThreadState, guest.sp) == 248);
	assert!(offset_of!(ThreadState, guest.nzcv) == 256);
	assert!(offset_of!(ThreadState, guest.fpcr) == 260);
	assert!(offset_of!(ThreadState, guest.fpsr) == 264);
	assert!(offset_of!(ThreadState, guest.v) == 272);
	assert!(offset_of!(ThreadState, host_sp) == 800);
	assert!(offset_of!(ThreadState, exit_trampoline) == 808);
	assert!(offset_of!(ThreadState, next_code) == 816);
	assert!(offset_of!(ThreadState, exit_id) == 824);
	assert!(offset_of!(ThreadState, scratch) == 856);
};

global_asm!(
	r#"
    .text
    .align 2
    .global swolesim_aarch64_run
    .type swolesim_aarch64_run, %function
swolesim_aarch64_run:
    // x0 = ThreadState, x1 = translated entry. Keep the host frame below host SP.
    sub sp, sp, #256
    stp x19, x20, [sp, #0]
    stp x21, x22, [sp, #16]
    stp x23, x24, [sp, #32]
    stp x25, x26, [sp, #48]
    stp x27, x29, [sp, #64]
    str x28, [sp, #240]
    str x18, [sp, #80]
    str x30, [sp, #88]
    str x0, [sp, #96]
    stp q8, q9, [sp, #112]
    stp q10, q11, [sp, #144]
    stp q12, q13, [sp, #176]
    stp q14, q15, [sp, #208]
    add x2, sp, #0
    str x2, [x0, #800]
    str x1, [x0, #816]
    mov w2, #-1
    str w2, [x0, #824]
    adrp x2, swolesim_aarch64_exit
    add x2, x2, :lo12:swolesim_aarch64_exit
    str x2, [x0, #808]
    mrs x2, fpcr
    str w2, [sp, #104]
    mov x28, x0

    ldp x0, x1, [x28, #0]
    ldp x2, x3, [x28, #16]
    ldp x4, x5, [x28, #32]
    ldp x6, x7, [x28, #48]
    ldp x8, x9, [x28, #64]
    ldp x10, x11, [x28, #80]
    ldp x12, x13, [x28, #96]
    ldp x14, x15, [x28, #112]
    ldp x16, x17, [x28, #128]
    ldr x18, [x28, #144]
    ldp x19, x20, [x28, #152]
    ldp x21, x22, [x28, #168]
    ldp x23, x24, [x28, #184]
    ldp x25, x26, [x28, #200]
    ldr x27, [x28, #216]
    ldr x29, [x28, #232]
    ldp q0, q1, [x28, #272]
    ldp q2, q3, [x28, #304]
    ldp q4, q5, [x28, #336]
    ldp q6, q7, [x28, #368]
    ldp q8, q9, [x28, #400]
    ldp q10, q11, [x28, #432]
    ldp q12, q13, [x28, #464]
    ldp q14, q15, [x28, #496]
    ldp q16, q17, [x28, #528]
    ldp q18, q19, [x28, #560]
    ldp q20, q21, [x28, #592]
    ldp q22, q23, [x28, #624]
    ldp q24, q25, [x28, #656]
    ldp q26, q27, [x28, #688]
    ldp q28, q29, [x28, #720]
    ldp q30, q31, [x28, #752]
    ldr x2, [x28, #248]
    mov sp, x2
    ldr w2, [x28, #256]
    msr nzcv, x2
    ldr w2, [x28, #260]
    msr fpcr, x2
    ldr w2, [x28, #264]
    msr fpsr, x2
    ldr x2, [x28, #16]
    ldr x30, [x28, #816]
    blr x30
    b swolesim_aarch64_exit
    .size swolesim_aarch64_run, .-swolesim_aarch64_run

    .global swolesim_aarch64_exit
    .type swolesim_aarch64_exit, %function
swolesim_aarch64_exit:
    // Exit stubs preserve x16/x17 in scratch slots. Save x2 before the exit-id check because
    // the comparison itself changes it.
    str x2, [x28, #880]
    mrs x2, nzcv
    str x2, [x28, #872]
    ldr w2, [x28, #824]
    cmn w2, #1
    b.eq 0f
    ldr x16, [x28, #856]
    ldr x17, [x28, #864]
0:
    ldr x2, [x28, #880]
    // x28 still names ThreadState. Save guest state before touching host SP.
    stp x0, x1, [x28, #0]
    stp x2, x3, [x28, #16]
    stp x4, x5, [x28, #32]
    stp x6, x7, [x28, #48]
    stp x8, x9, [x28, #64]
    stp x10, x11, [x28, #80]
    stp x12, x13, [x28, #96]
    stp x14, x15, [x28, #112]
    stp x16, x17, [x28, #128]
    str x18, [x28, #144]
    stp x19, x20, [x28, #152]
    stp x21, x22, [x28, #168]
    stp x23, x24, [x28, #184]
    stp x25, x26, [x28, #200]
    str x27, [x28, #216]
    // guest x28 remains in its state slot while physical x28 names ThreadState
    str x29, [x28, #232]
    // x30 holds the trampoline return link. Guest x30 is state-backed by the emitter.
    mov x2, sp
    str x2, [x28, #248]
    ldr x2, [x28, #872]
    str w2, [x28, #256]
    mrs x2, fpcr
    str w2, [x28, #260]
    mrs x2, fpsr
    str w2, [x28, #264]
    stp q0, q1, [x28, #272]
    stp q2, q3, [x28, #304]
    stp q4, q5, [x28, #336]
    stp q6, q7, [x28, #368]
    stp q8, q9, [x28, #400]
    stp q10, q11, [x28, #432]
    stp q12, q13, [x28, #464]
    stp q14, q15, [x28, #496]
    stp q16, q17, [x28, #528]
    stp q18, q19, [x28, #560]
    stp q20, q21, [x28, #592]
    stp q22, q23, [x28, #624]
    stp q24, q25, [x28, #656]
    stp q26, q27, [x28, #688]
    stp q28, q29, [x28, #720]
    stp q30, q31, [x28, #752]
    ldr x2, [x28, #800]
    mov sp, x2
    ldr x18, [sp, #80]
    ldp x19, x20, [sp, #0]
    ldp x21, x22, [sp, #16]
    ldp x23, x24, [sp, #32]
    ldp x25, x26, [sp, #48]
    ldp x27, x29, [sp, #64]
    ldr x28, [sp, #240]
    ldr x30, [sp, #88]
    ldp q8, q9, [sp, #112]
    ldp q10, q11, [sp, #144]
    ldp q12, q13, [sp, #176]
    ldp q14, q15, [sp, #208]
    ldr x0, [sp, #96]
    ldr w2, [sp, #104]
    msr fpcr, x2
    add sp, sp, #256
    ret
    .size swolesim_aarch64_exit, .-swolesim_aarch64_exit
"#
);

/// Enters translated code with a complete guest register and vector state.
#[cfg(target_arch = "aarch64")]
pub unsafe fn run(state: *mut ThreadState, entry: *const u8) {
	// SAFETY: the assembly entry owns the state pointer for the duration of the call and restores
	// the host stack and callee-saved registers before returning.
	unsafe { swolesim_aarch64_run(state, entry) }
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
	fn swolesim_aarch64_run(state: *mut ThreadState, entry: *const u8);
}

#[cfg(target_arch = "aarch64")]
pub fn exit_address() -> *const u8 {
	swolesim_aarch64_exit as *const u8
}
#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
	fn swolesim_aarch64_exit();
}
