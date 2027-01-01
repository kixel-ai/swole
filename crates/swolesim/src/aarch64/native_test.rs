use super::*;
use crate::trace;
use std::arch::global_asm;

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_native_fixture
    .type swole_aarch64_native_fixture, %function
swole_aarch64_native_fixture:
    add x0, x0, x1
    ret
    .size swole_aarch64_native_fixture, .-swole_aarch64_native_fixture
"#
);

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_cas_clrex
    .type swole_aarch64_cas_clrex, %function
swole_aarch64_cas_clrex:
0:
    ldaxr w0, [x1]
    cmp w0, w2
    b.ne 1f
    stlxr w3, w4, [x1]
    cbnz w3, 0b
    ret
1:
    clrex
    ret
    .size swole_aarch64_cas_clrex, .-swole_aarch64_cas_clrex
"#
);

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_host_x28_probe
    .type swole_aarch64_host_x28_probe, %function
swole_aarch64_host_x28_probe:
    stp x19, x30, [sp, #-48]!
    stp x28, x29, [sp, #16]
    // Keep the sentinel in a callee-saved register while the trampoline
    // loads arbitrary guest values into the caller-saved registers.
    movz x28, #0x28
    movk x28, #0x2828, lsl #16
    movk x28, #0x2828, lsl #32
    movk x28, #0x2828, lsl #48
    mov x19, x28
    movz x29, #0x29
    movk x29, #0x2929, lsl #16
    movk x29, #0x2929, lsl #32
    movk x29, #0x2929, lsl #48
    bl swole_aarch64_host_x28_runner
    cmp x28, x19
    cset x9, eq
    movz x10, #0x29
    movk x10, #0x2929, lsl #16
    movk x10, #0x2929, lsl #32
    movk x10, #0x2929, lsl #48
    cmp x29, x10
    cset x11, eq
    and x9, x9, x11
    ldp x28, x29, [sp, #16]
    ldp x19, x30, [sp], #48
    mov x0, x9
    ret
    .size swole_aarch64_host_x28_probe, .-swole_aarch64_host_x28_probe
"#
);

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_canonical_cas
    .type swole_aarch64_canonical_cas, %function
swole_aarch64_canonical_cas:
0:
    ldaxr w0, [x1]
    cmp w0, w2
    b.ne 1f
    stlxr w3, w4, [x1]
    cbnz w3, 0b
1:
    ret
    .size swole_aarch64_canonical_cas, .-swole_aarch64_canonical_cas
"#
);

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_atomic_fixture
    .type swole_aarch64_atomic_fixture, %function
swole_aarch64_atomic_fixture:
1:
    ldaxr w0, [x1]
    add w0, w0, #1
    stlxr w2, w0, [x1]
    cbnz w2, 1b
    ret
    .size swole_aarch64_atomic_fixture, .-swole_aarch64_atomic_fixture
"#
);

global_asm!(
	r#"
    .text
    .align 2
    .global swole_aarch64_memory_fixture
    .type swole_aarch64_memory_fixture, %function
swole_aarch64_memory_fixture:
    str x0, [x1, #8]
    ldr x2, [x1, #8]
    ret
    .size swole_aarch64_memory_fixture, .-swole_aarch64_memory_fixture
"#
);

unsafe extern "C" {
	fn swole_aarch64_native_fixture();
	fn swole_aarch64_atomic_fixture();
	fn swole_aarch64_canonical_cas();
	fn swole_aarch64_cas_clrex();
	fn swole_aarch64_host_x28_probe(state: *mut ThreadState, entry: *const u8) -> u64;
}

#[unsafe(no_mangle)]
extern "C" fn swole_aarch64_host_x28_runner(state: *mut ThreadState, entry: *const u8) {
	// SAFETY: the probe passes a live ThreadState and a valid AArch64 entry.
	unsafe { trampoline::run(&mut *state, entry) };
}

#[test]
fn native_and_translated_state_match_through_full_trampoline() {
	let words = [0x8b01_0000u32, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x1000, cache.base(), "native_fixture").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut native_state = ThreadState::default();
	for (index, register) in native_state.guest.x.iter_mut().enumerate() {
		*register = 0x1000_0000_0000_0000 | (index as u64 * 0x101);
	}
	for (index, vector) in native_state.guest.v.iter_mut().enumerate() {
		*vector = (index as u128) << 96 | 0xfeed_beef_u128;
	}
	native_state.guest.x[0] = 7;
	native_state.guest.x[1] = 11;
	native_state.guest.x[18] = 0x1818;
	native_state.guest.x[28] = 0x2828;
	native_state.guest.nzcv = 0xa000_0000;
	native_state.guest.fpcr = 0x1234;
	native_state.guest.fpsr = 0x5678;
	native_state.guest.tpidr_el0 = 0xfeed_face;
	let mut guest_stack = [0xa5_u8; 512];
	let guest_sp = (guest_stack.as_mut_ptr() as usize + guest_stack.len() - 16) & !15;
	native_state.guest.sp = guest_sp as u64;
	native_state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace_native = vec![0u64; 128];
	native_state.trace_ptr = trace_native.as_mut_ptr();
	native_state.trace_end = trace_native.as_mut_ptr().wrapping_add(trace_native.len());
	let mut translated_state = native_state.clone();
	let mut trace_translated = vec![0u64; 128];
	translated_state.trace_ptr = trace_translated.as_mut_ptr();
	translated_state.trace_end = trace_translated.as_mut_ptr().wrapping_add(trace_translated.len());
	// SAFETY: the fixture has a valid AAPCS64 entry and returns through the trampoline exit.
	unsafe {
		trampoline::run(&mut native_state, swole_aarch64_native_fixture as *const u8);
	}
	// SAFETY: the cache contains only the translated fixture and its typed RET exit stub.
	unsafe {
		trampoline::run(&mut translated_state, translated);
	}
	assert_eq!(native_state.guest, translated_state.guest);
	assert_eq!(native_state.guest.x[0], 18);
	assert_eq!(native_state.guest.x[18], 0x1818);
	assert_eq!(native_state.guest.x[28], 0x2828);
	assert!(guest_stack.iter().all(|byte| *byte == 0xa5));
}

#[test]
fn trampoline_preserves_host_x28() {
	let mut state = ThreadState::default();
	state.guest.x[0] = 7;
	state.guest.x[1] = 11;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 32];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the native fixture and wrapper use the same valid trampoline ABI.
	let preserved = unsafe { swole_aarch64_host_x28_probe(&mut state, swole_aarch64_native_fixture as *const u8) };
	assert_eq!(preserved, 1);
	assert_eq!(state.guest.x[0], 18);
}

#[test]
fn exclusive_atomic_fixture_matches_native_and_keeps_outside_trace() {
	let words = [0x885f_fc20u32, 0x1100_0400, 0x8802_fc20, 0x35ff_ffa2, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x1100, cache.base(), "atomic_fixture").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut value = 41u32;
	let mut native = ThreadState::default();
	native.guest.x[1] = (&mut value as *mut u32) as u64;
	native.guest.x[30] = trampoline::exit_address() as u64;
	let mut translated_state = native.clone();
	let mut native_trace = [0u64; 128];
	let mut translated_trace = [0u64; 128];
	native.trace_ptr = native_trace.as_mut_ptr();
	native.trace_end = native_trace.as_mut_ptr().wrapping_add(native_trace.len());
	translated_state.trace_ptr = translated_trace.as_mut_ptr();
	translated_state.trace_end = translated_trace.as_mut_ptr().wrapping_add(translated_trace.len());
	// SAFETY: both entries are valid AArch64 functions and the atomic address is aligned.
	unsafe {
		trampoline::run(&mut native, swole_aarch64_atomic_fixture as *const u8);
		value = 41;
		trampoline::run(&mut translated_state, translated);
	}
	assert_eq!(value, 42);
	assert_eq!(native.guest, translated_state.guest);
	let trace_len = (translated_state.trace_ptr as usize - translated_trace.as_ptr() as usize) / 8;
	assert!(translated_trace[..trace_len].contains(&((&value as *const u32) as u64)));
}

#[test]
fn early_branch_monitor_trace_remains_decodable() {
	let words = [0x885f_fc41u32, 0x3400_0041, 0x1100_0463, 0x8803_fc41, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let error = translate_function(&bytes, 0x1200, 0x4000_0000, "early_branch").unwrap_err();
	assert_eq!(error.function, "early_branch");
	assert!(error.reason.contains("targets inside"));
}

#[test]
fn monitor_load_reserves_full_window_before_a_trace_flush() {
	let words = [
		0x885f_fc20u32, // ldaxr w0, [x1]
		0x6b02_001fu32, // cmp w0, w2
		0x5400_0061u32, // b.ne 1f
		0x8803_fc24u32, // stlxr w3, w4, [x1]
		0x35ff_ff83u32, // cbnz w3, 0b
		0xd65f_03c0u32, // 1: ret
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x1400, cache.base(), "three_entry_flush").unwrap();
	let entry = cache.write(&translation.bytes()).unwrap();
	let flush_id = translation
		.exits
		.iter()
		.find_map(|exit| matches!(exit.kind, DispatcherExit::Flush { .. }).then_some(exit.id))
		.expect("monitor load must have a flush exit");
	let mut value = 41u32;
	let mut state = ThreadState::default();
	state.guest.x[1] = (&mut value as *mut u32) as u64;
	state.guest.x[2] = 41;
	state.guest.x[4] = 42;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut short_trace = [0u64; 4];
	short_trace[3] = 0xfeed_face_dead_beefu64;
	state.trace_ptr = short_trace.as_mut_ptr();
	state.trace_end = short_trace.as_mut_ptr().wrapping_add(3);
	// SAFETY: the translated entry is a valid monitor fixture and the flush exit
	// returns through the state-owned trampoline before the guard can be touched.
	unsafe { trampoline::run(&mut state, entry) };
	assert_eq!(state.exit_id, flush_id);
	assert_eq!(short_trace[3], 0xfeed_face_dead_beefu64);

	let mut full_trace = [0u64; 128];
	state.trace_ptr = full_trace.as_mut_ptr();
	state.trace_end = full_trace.as_mut_ptr().wrapping_add(full_trace.len());
	// SAFETY: the same translated entry now has enough trace capacity to finish.
	unsafe { trampoline::run(&mut state, entry) };
	assert_eq!(value, 42);
}

#[test]
fn mid_window_block_marker_rebases_and_trace_walks_on_both_edges() {
	let words = [
		0x885f_fc08u32, // ldaxr w8, [x0]
		0x3500_0088u32, // cbnz w8, 1f
		0x5280_0029u32, // mov w9, #1
		0x880a_fc09u32, // stlxr w10, w9, [x0]
		0x35ff_ff8au32, // cbnz w10, 0b
		0xd65f_03c0u32, // 1: ret
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let mut translation = translate_function(&bytes, 0x1500, cache.base(), "mid_window_marker").unwrap();
	assert_retry_is_internal(&translation);
	let entry = cache.write(&translation.bytes()).unwrap();
	for initial in [0u32, 7] {
		let mut value = initial;
		let mut state = ThreadState::default();
		state.guest.x[0] = (&mut value as *mut u32) as u64;
		state.guest.x[30] = trampoline::exit_address() as u64;
		let mut trace = [0u64; 256];
		state.trace_ptr = trace.as_mut_ptr();
		state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
		// SAFETY: the translated entry contains only the monitor fixture and RET,
		// and returns through the state-owned trampoline.
		unsafe { trampoline::run(&mut state, entry) };
		let entries = (state.trace_ptr as usize - trace.as_ptr() as usize) / 8;
		struct Visitor(usize);
		impl trace::Visit for Visitor {
			fn block(&mut self, _: u32) {
				self.0 += 1;
			}
			fn access(&mut self, _: u32, _: trace::Access) {
				self.0 += 1;
			}
			fn cond(&mut self, _: u32, _: bool) {
				self.0 += 1;
			}
			fn indirect(&mut self, _: u32, _: u64) {
				self.0 += 1;
			}
			fn stack(&mut self, _: u64) {}
			fn record(&mut self, _: u32, _: trace::Record) {
				self.0 += 1;
			}
		}
		let mut visitor = Visitor(0);
		assert_eq!(
			trace::walk(
				&trace[..entries],
				&translation.events,
				&translation.blocks,
				&mut visitor,
			),
			entries
		);
	}
	translation.rebase_metadata(9, 0);
	assert!(translation.marker_offsets.iter().all(Option::is_some));
}

#[test]
fn native_trace_records_effective_addresses_through_the_trampoline() {
	let words = [0xf900_0420u32, 0xf940_0422, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x2000, cache.base(), "memory_fixture").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut memory = [0u64; 4];
	let mut state = ThreadState::default();
	state.guest.x[0] = 0xfeed_beef;
	state.guest.x[1] = memory.as_mut_ptr() as u64;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 64];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the translated fixture contains only the encodings above and returns through the
	// state-owned exit trampoline.
	unsafe {
		trampoline::run(&mut state, translated);
	}
	assert_eq!(memory[1], 0xfeed_beef);
	assert_eq!(state.guest.x[2], 0xfeed_beef);
	let entries = (state.trace_ptr as usize - trace.as_ptr() as usize) / std::mem::size_of::<u64>();
	assert!(entries >= 3);
	assert_eq!(trace[1], memory.as_ptr().wrapping_add(1) as u64);
	assert_eq!(trace[2], memory.as_ptr().wrapping_add(1) as u64);
}

#[test]
fn x28_memory_base_is_remapped_and_traced() {
	let words = [0xf900_0780u32, 0xf940_0782, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x3000, cache.base(), "x28_memory").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut memory = [0u64; 4];
	let mut state = ThreadState::default();
	state.guest.x[0] = 0x1234_5678;
	state.guest.x[28] = memory.as_mut_ptr() as u64;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 64];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the translated fixture contains only the encodings above and returns through the
	// state-owned exit trampoline.
	unsafe {
		trampoline::run(&mut state, translated);
	}
	assert_eq!(memory[1], 0x1234_5678);
	assert_eq!(state.guest.x[2], 0x1234_5678);
	assert_eq!(trace[1], memory.as_ptr().wrapping_add(1) as u64);
	assert_eq!(trace[2], memory.as_ptr().wrapping_add(1) as u64);
}

#[test]
fn x28_arithmetic_operand_is_remapped_without_clobbering_x18() {
	let words = [0x8b01_0380u32, 0xd65f_03c0]; // add x0, x28, x1; ret
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x4000, cache.base(), "x28_arithmetic").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut state = ThreadState::default();
	state.guest.x[1] = 2;
	state.guest.x[18] = 0x1818;
	state.guest.x[28] = 0x2828;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 32];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the translated fixture contains only the arithmetic and return encodings above.
	unsafe {
		trampoline::run(&mut state, translated);
	}
	assert_eq!(state.guest.x[0], 0x282a);
	assert_eq!(state.guest.x[18], 0x1818);
	assert_eq!(state.guest.x[28], 0x2828);
}

#[test]
fn scalar_fp_integer_forms_preserve_x28_through_translation() {
	let words = [
		0x1e62_0000u32 | (28 << 5), // scvtf d0, w28
		0x4e18_3c1c,                // mov x28, v0.d[1]
		0x9e70_001c,                // fcvtms x28, d0
		0xd65f_03c0,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x4500, cache.base(), "scalar_fp").unwrap();
	let entry = cache.write(&translation.bytes()).unwrap();
	let mut state = ThreadState::default();
	state.guest.x[28] = 37;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 64];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the fixture uses only scalar conversion, UMOV, and RET forms
	// accepted by the decoder and returns through the trampoline.
	unsafe { trampoline::run(&mut state, entry) };
	assert_eq!(state.guest.x[28], 37);
}

#[test]
fn far_literal_into_x28_keeps_other_guest_registers_exact() {
	static LITERAL: [u64; 2] = [0, 0xfeed_face_cafe_beef];
	let guest_pc = LITERAL.as_ptr() as u64;
	let words = [0x5800_001cu32 | (2 << 5), 0xd65f_03c0]; // ldr x28, [pc, #8]; ret
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, guest_pc, cache.base(), "far_x28_literal").unwrap();
	let entry = cache.write(&translation.bytes()).unwrap();
	let mut state = ThreadState::default();
	state.guest.x[0] = 0x1111_2222_3333_4444;
	state.guest.x[16] = 0x5555_6666_7777_8888;
	state.guest.x[28] = 0x9999_aaaa_bbbb_cccc;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 64];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the literal points at the aligned static fixture and the translated
	// function returns through the trampoline.
	unsafe { trampoline::run(&mut state, entry) };
	assert_eq!(state.guest.x[0], 0x1111_2222_3333_4444);
	assert_eq!(state.guest.x[16], 0x5555_6666_7777_8888);
	assert_eq!(state.guest.x[28], 0xfeed_face_cafe_beef);
}

#[test]
fn conditional_trace_entry_preserves_flags_and_branch_result() {
	let words = [0xf100_0400u32, 0x5400_0040, 0x9100_0421, 0xd65f_03c0];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x5000, cache.base(), "conditional").unwrap();
	let translated = cache.write(&translation.bytes()).unwrap();
	let mut state = ThreadState::default();
	state.guest.x[0] = 1;
	state.guest.x[1] = 7;
	state.guest.x[30] = trampoline::exit_address() as u64;
	let mut trace = [0u64; 64];
	state.trace_ptr = trace.as_mut_ptr();
	state.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: the translated fixture contains only arithmetic, a conditional branch, and RET.
	unsafe {
		trampoline::run(&mut state, translated);
	}
	assert_eq!(state.guest.x[1], 7);
	assert_ne!(state.guest.nzcv & 0x4000_0000, 0);
	assert!(trace[..16].contains(&1));
}

/// A retry target outside the function silently becomes a dispatcher exit, which only
/// runs when the host clears the exclusive reservation.
fn assert_retry_is_internal(translation: &Translation) {
	assert!(
		!translation
			.exits
			.iter()
			.any(|exit| matches!(exit.kind, DispatcherExit::Compare { .. })),
		"retry branch leaves the function: {:x?}",
		translation.exits
	);
}

/// How often the branch at `retry_pc` was taken. A host context switch can fail any
/// store-exclusive, so exact counts depend on this.
fn retries(translation: &Translation, trace: &[u64], retry_pc: u64) -> u64 {
	struct Visitor<'a> {
		translation: &'a Translation,
		retry_pc: u64,
		taken: u64,
	}
	impl trace::Visit for Visitor<'_> {
		fn block(&mut self, _: u32) {}
		fn access(&mut self, _: u32, _: trace::Access) {}
		fn cond(&mut self, event: u32, taken: bool) {
			let event = self.translation.events[event as usize];
			let pc = self.translation.blocks[event.block as usize].pcs[event.instr as usize];
			self.taken += u64::from(taken && pc == self.retry_pc);
		}
		fn indirect(&mut self, _: u32, _: u64) {}
		fn stack(&mut self, _: u64) {}
		fn record(&mut self, _: u32, _: trace::Record) {}
	}
	let mut visitor = Visitor {
		translation,
		retry_pc,
		taken: 0,
	};
	assert_eq!(
		trace::walk(trace, &translation.events, &translation.blocks, &mut visitor),
		trace.len()
	);
	visitor.taken
}

#[test]
fn canonical_monitor_trace_walks_into_sim_with_matching_and_mismatching_values() {
	let words = [
		0x885f_fc20u32,
		0x6b02_001fu32,
		0x5400_0061u32,
		0x8803_fc24u32,
		0x35ff_ff83u32,
		0xd65f_03c0u32,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x1000, cache.base(), "canonical_cas").unwrap();
	assert_retry_is_internal(&translation);
	let entry = cache.write(&translation.bytes()).unwrap();
	for (initial, expected, expected_counts) in [(7u32, 7u32, (6, 1, 1, 2, 0)), (7u32, 9u32, (4, 1, 0, 1, 0))] {
		let mut native_memory = initial;
		let mut translated_memory = initial;
		let mut native = ThreadState::default();
		native.guest.x[1] = (&mut native_memory as *mut u32) as u64;
		native.guest.x[2] = expected as u64;
		native.guest.x[4] = 9;
		native.guest.x[30] = trampoline::exit_address() as u64;
		let mut translated = native.clone();
		translated.guest.x[1] = (&mut translated_memory as *mut u32) as u64;
		let mut trace = [0u64; 256];
		translated.trace_ptr = trace.as_mut_ptr();
		translated.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
		// SAFETY: both entries contain the same aligned canonical monitor
		// sequence and return through the state-owned trampoline.
		unsafe {
			trampoline::run(&mut native, swole_aarch64_canonical_cas as *const u8);
			trampoline::run(&mut translated, entry);
		}
		for register in 0..31 {
			if register != 1 {
				assert_eq!(native.guest.x[register], translated.guest.x[register], "x{register}");
			}
		}
		assert_eq!(native.guest.sp, translated.guest.sp);
		assert_eq!(native.guest.nzcv, translated.guest.nzcv);
		assert_eq!(native.guest.v, translated.guest.v);
		assert_eq!(native_memory, translated_memory);
		let entries = (translated.trace_ptr as usize - trace.as_ptr() as usize) / 8;
		let mut sim = crate::sim::Sim::new();
		sim.places = vec![
			crate::Place {
				function: 0,
				entry: true,
				skip: false
			};
			translation.blocks.len()
		];
		sim.benchmark(1, 0);
		sim.process(&trace[..entries], &translation.events, &translation.blocks);
		sim.returned(2, &translation.blocks);
		let total = sim
			.block_costs(&translation.blocks)
			.fold(crate::sim::Costs::default(), |mut total, (_, costs)| {
				total.add(&costs);
				total
			});
		// Each failed store repeats all five instructions before RET.
		let retries = retries(&translation, &trace[..entries], 0x1010);
		assert_eq!(total.events[crate::sim::IR], expected_counts.0 + 5 * retries);
		assert_eq!(total.events[crate::sim::DR], expected_counts.1 + retries);
		assert_eq!(total.events[crate::sim::DW], expected_counts.2 + retries);
		assert_eq!(total.events[crate::sim::BC], expected_counts.3 + 2 * retries);
		assert_eq!(total.events[crate::sim::BI], expected_counts.4);
		assert!(sim.stack().is_empty());
	}
}

#[test]
fn monitor_clrex_exit_walks_and_rebases_without_trace_desynchronization() {
	let words = [
		0x885f_fc20u32,
		0x6b02_001fu32,
		0x5400_0081u32,
		0x8803_fc24u32,
		0x35ff_ff83u32,
		0xd65f_03c0u32,
		0xd503_305fu32,
		0xd65f_03c0u32,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let mut translation = translate_function(&bytes, 0x1000, cache.base(), "cas_clrex").unwrap();
	assert_retry_is_internal(&translation);
	let entry = cache.write(&translation.bytes()).unwrap();
	let mut native_memory = 7u32;
	let mut translated_memory = native_memory;
	let mut native = ThreadState::default();
	native.guest.x[1] = (&mut native_memory as *mut u32) as u64;
	native.guest.x[2] = 9;
	native.guest.x[4] = 11;
	native.guest.x[30] = trampoline::exit_address() as u64;
	let mut translated = native.clone();
	translated.guest.x[1] = (&mut translated_memory as *mut u32) as u64;
	let mut trace = [0u64; 256];
	translated.trace_ptr = trace.as_mut_ptr();
	translated.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
	// SAFETY: both entries contain the same aligned monitor sequence and return
	// through the state-owned trampoline.
	unsafe {
		trampoline::run(&mut native, swole_aarch64_cas_clrex as *const u8);
		trampoline::run(&mut translated, entry);
	}
	assert_eq!(native_memory, translated_memory);
	for register in 0..31 {
		if register != 1 {
			assert_eq!(native.guest.x[register], translated.guest.x[register], "x{register}");
		}
	}
	assert_eq!(native.guest.sp, translated.guest.sp);
	assert_eq!(native.guest.nzcv, translated.guest.nzcv);
	assert_eq!(native.guest.fpcr, translated.guest.fpcr);
	assert_eq!(native.guest.fpsr, translated.guest.fpsr);
	assert_eq!(native.guest.v, translated.guest.v);
	let entries = (translated.trace_ptr as usize - trace.as_ptr() as usize) / 8;
	let mut sim = crate::sim::Sim::new();
	sim.places = vec![
		crate::Place {
			function: 0,
			entry: true,
			skip: false,
		};
		translation.blocks.len()
	];
	sim.benchmark(1, 0);
	sim.process(&trace[..entries], &translation.events, &translation.blocks);
	sim.returned(2, &translation.blocks);
	let total = sim
		.block_costs(&translation.blocks)
		.fold(crate::sim::Costs::default(), |mut total, (_, costs)| {
			total.add(&costs);
			total
		});
	assert_eq!(
		(
			total.events[crate::sim::IR],
			total.events[crate::sim::DR],
			total.events[crate::sim::DW],
			total.events[crate::sim::BC],
			total.events[crate::sim::BI],
		),
		(5, 1, 0, 1, 0)
	);
	assert!(sim.stack().is_empty());
	translation.rebase_metadata(9, 11);
	assert!(translation.marker_offsets.iter().all(Option::is_some));
}

#[test]
fn monitor_cbz_x28_preserves_deferred_value_across_state_swap() {
	let words = [
		0x885f_fc3cu32,
		0x3500_007cu32,
		0x8803_fc24u32,
		0x35ff_ffa3u32,
		0xd65f_03c0u32,
	];
	let bytes: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
	let mut cache = CodeCache::new(64 * 1024).unwrap();
	let translation = translate_function(&bytes, 0x1000, cache.base(), "cas_cbz_x28").unwrap();
	assert_retry_is_internal(&translation);
	let entry = cache.write(&translation.bytes()).unwrap();
	for (initial, expected_memory) in [(0u32, 11u32), (7u32, 7u32)] {
		let mut translated_memory = initial;
		let mut translated = ThreadState::default();
		translated.guest.x[1] = (&mut translated_memory as *mut u32) as u64;
		translated.guest.x[3] = 0x3333;
		translated.guest.x[5] = 0x5555;
		translated.guest.x[4] = 11;
		translated.guest.x[28] = 0x2828;
		translated.guest.x[30] = trampoline::exit_address() as u64;
		let mut trace = [0u64; 256];
		translated.trace_ptr = trace.as_mut_ptr();
		translated.trace_end = trace.as_mut_ptr().wrapping_add(trace.len());
		// SAFETY: the translated entry contains only the monitor sequence and RET,
		// and returns through the state-owned trampoline.
		unsafe { trampoline::run(&mut translated, entry) };
		assert_eq!(translated_memory, expected_memory);
		assert_eq!(translated.guest.x[28], initial as u64);
		assert_eq!(translated.guest.x[5], 0x5555);
		let entries = (translated.trace_ptr as usize - trace.as_ptr() as usize) / 8;
		let mut sim = crate::sim::Sim::new();
		sim.places = vec![
			crate::Place {
				function: 0,
				entry: true,
				skip: false,
			};
			translation.blocks.len()
		];
		sim.benchmark(1, 0);
		sim.process(&trace[..entries], &translation.events, &translation.blocks);
		sim.returned(2, &translation.blocks);
		let total = sim
			.block_costs(&translation.blocks)
			.fold(crate::sim::Costs::default(), |mut total, (_, costs)| {
				total.add(&costs);
				total
			});
		// Each failed store repeats all four instructions before RET.
		let retries = retries(&translation, &trace[..entries], 0x100c);
		let expected_counts = if initial == 0 {
			(5 + 4 * retries, 1 + retries, 1 + retries, 2 + 2 * retries, 0)
		} else {
			assert_eq!(retries, 0);
			(3, 1, 0, 1, 0)
		};
		assert_eq!(
			(
				total.events[crate::sim::IR],
				total.events[crate::sim::DR],
				total.events[crate::sim::DW],
				total.events[crate::sim::BC],
				total.events[crate::sim::BI],
			),
			expected_counts
		);
		assert!(sim.stack().is_empty());
	}
}
