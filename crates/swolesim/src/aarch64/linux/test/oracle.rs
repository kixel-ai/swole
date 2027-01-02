//! Each test re-execs into its own address space. The native run uses the
//! same guest addresses as the DBT, but Linux supplies the expected state.
use super::*;
use crate::aarch64::{self, ThreadState, trampoline};
use crate::sim::{BC, BI, Costs, DR, DW, IR};
use std::sync::atomic::{AtomicPtr, Ordering};

const PC: u64 = TEXT + 256;
const HANDLER: u64 = TEXT + PAGE - 4;
const RX: i32 = libc::PROT_READ | libc::PROT_EXEC;
const BRK: u32 = 0xd420_0020;
const RET: u32 = 0xd65f_03c0;
const NOP: u32 = 0xd503_201f;
const STACK: u64 = STACK_TOP - PAGE;

fn initial() -> GuestState {
	let mut g = GuestState {
		x: std::array::from_fn(|i| 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(i as u64 + 1)),
		sp: STACK,
		nzcv: 0xa000_0000,
		fpcr: 0x0040_0000,
		fpsr: 0x0800_0010,
		// The halves differ, as an instruction can take one or swap them.
		v: std::array::from_fn(|i| (i as u128 + 1) * 0x0123_4567_89ab_cdef_0f1e_2d3c_4b5a_6978),
		..Default::default()
	};
	g.x[1] = BSS;
	g.x[2] = 0;
	g
}

fn machine() -> (Dbt, Box<State>) {
	let (_, mut d) = dispatch::test_dbt();
	map(&mut d.mem, TEXT, PAGE);
	map(&mut d.mem, BSS, PAGE);
	map(&mut d.mem, ANON, PAGE);
	d.write_guest(ANON, 0xd400_0001u32).unwrap();
	d.mem.protect(ANON, ANON + PAGE, RX);
	map(&mut d.mem, STACK - 2 * PAGE, 3 * PAGE);
	let mut s = Box::new(State {
		tid: 1,
		next: PC,
		altstack: [0, libc::SS_DISABLE as u64, 0],
		..Default::default()
	});
	s.cpu.guest = initial();
	Dbt::reset_trace(&mut s);
	d.threads.insert(1, crate::thread::Thread::new(&mut *s, 0));
	for sig in [libc::SIGSEGV, libc::SIGILL, libc::SIGTRAP] {
		d.sigactions[sig as usize - 1] = [HANDLER, libc::SA_SIGINFO as u64, 0, 0];
	}
	(d, s)
}

fn protect(d: &mut Dbt, prot: i32) {
	let mut s = State {
		tid: 1,
		next: ANON,
		..Default::default()
	};
	Dbt::reset_trace(&mut s);
	s.cpu.guest = initial();
	s.cpu.guest.x[..3].copy_from_slice(&[TEXT, PAGE, prot as u64]);
	s.cpu.guest.x[8] = libc::SYS_mprotect as u64;
	d.execute(&mut s);
	assert_eq!(s.result(), 0);
	assert_eq!(s.next, ANON + 4);
}

fn bytes(words: &[u32]) -> Vec<u8> {
	words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Trap {
	signal: i32,
	code: i32,
	addr: u64,
	pc: u64,
	state: GuestState,
}

#[derive(Default)]
struct Native {
	cpu: ThreadState,
	trap: Trap,
}
static ACTIVE: AtomicPtr<Native> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn capture(signal: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
	// SAFETY: SA_SIGINFO supplies the kernel context on an alternate
	// stack. Only this isolated thread enters the native fixture.
	unsafe {
		let mc = &mut (*ctx.cast::<libc::ucontext_t>()).uc_mcontext;
		let ptr = ACTIVE.load(Ordering::Acquire);
		if ptr.is_null() || !(PC..TEXT + PAGE).contains(&mc.pc) {
			libc::_exit(126);
		}
		let native = &mut *ptr;
		let trap = &mut native.trap;
		trap.signal = signal;
		trap.code = (*info).si_code;
		trap.addr = (*info).si_addr() as u64;
		trap.pc = mc.pc;
		let g = &mut trap.state;
		g.x = mc.regs;
		g.sp = mc.sp;
		g.nzcv = mc.pstate as u32 & 0xf000_0000;
		g.pstate = u64::from(g.nzcv);
		// Linux places fpsimd_context first in sigcontext.__reserved;
		// SVE-capable kernels may append further records.
		let fp = std::ptr::from_ref(mc)
			.cast::<u8>()
			.add(size_of::<libc::mcontext_t>() - 4096)
			.cast::<u32>();
		if *fp != 0x4650_8001 || *fp.add(1) != 528 {
			libc::_exit(127);
		}
		g.fpsr = *fp.add(2);
		g.fpcr = *fp.add(3);
		g.v = fp.add(4).cast::<[u128; 32]>().read();
		mc.regs[28] = std::ptr::addr_of_mut!(native.cpu) as u64;
		mc.pc = trampoline::exit_address() as u64;
	}
}

fn native() -> Trap {
	let _alt = crate::signal::host_thread();
	let mut n = Native::default();
	n.cpu.guest = initial();
	// SAFETY: the isolated process owns the text mapping. Only the
	// hand-written, trap-terminated fixtures below run here. The two
	// prefix loads replace both trampoline registers with guest values.
	unsafe {
		let mut act: libc::sigaction = std::mem::zeroed();
		act.sa_sigaction = capture as *const () as usize;
		act.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
		for sig in [libc::SIGSEGV, libc::SIGILL, libc::SIGTRAP] {
			assert_eq!(libc::sigaction(sig, &act, std::ptr::null_mut()), 0);
		}
		assert_eq!(libc::mprotect(TEXT as *mut _, PAGE as usize, RX), 0);
		aarch64::flush_icache(TEXT as *const _, PAGE as usize);
		ACTIVE.store(&raw mut n, Ordering::Release);
		trampoline::run(&raw mut n.cpu, (PC - 8) as *const u8);
		ACTIVE.store(std::ptr::null_mut(), Ordering::Release);
		assert_eq!(libc::mprotect(TEXT as *mut _, PAGE as usize, libc::PROT_READ), 0);
	}
	n.trap
}

fn translated(d: &mut Dbt, s: &mut State, limit: usize) -> Trap {
	let _alt = crate::signal::install();
	for _ in 0..limit {
		d.execute(s);
		if s.next == HANDLER {
			let frame = s.sp();
			let mut t = Trap {
				signal: d.read_guest(frame).unwrap(),
				code: d.read_guest(frame + 8).unwrap(),
				addr: word(&d.mem, frame + 16),
				..Default::default()
			};
			recover_signal_frame(
				d.mem.read_guest(frame, SIGFRAME_SIZE as u64).unwrap(),
				&mut t.state,
				&mut t.pc,
			)
			.unwrap();
			return t;
		}
	}
	panic!("no trap at {:#x}", s.next);
}

#[test]
fn differential() {
	isolated(|| {
		let (mut d, mut s) = machine();
		let cases: &[(&str, &[u32], i32)] = &[
			// adds x28,x28,x30; adc x30,x16,x17; str x30,[x1]
			("flags", &[0xab1e_039c, 0x9a11_021e, 0xf900_003e, BRK], libc::SIGTRAP),
			("division", &[0x9ac2_0803, 0x9ac2_0c04, BRK], libc::SIGTRAP),
			// cbnz x1,+8; ...; adr x30,+12; blr x30; brk; add; ret
			(
				"indirect",
				&[0xb500_0041, NOP, 0x1000_007e, 0xd63f_03c0, BRK, 0x9100_0400, RET],
				libc::SIGTRAP,
			),
			(
				"relocation",
				&[0x1000_005c, 0x9000_001e, 0x5800_0043, BRK, 0xfeed_face, 0x7654_3210],
				libc::SIGTRAP,
			),
			(
				"neon",
				&[0x3d80_003f, 0x3dc0_003c, 0x4e3c_87fd, 0x3d80_043d, BRK],
				libc::SIGTRAP,
			),
			(
				"exclusive",
				&[0x885f_fc20, 0x1100_0400, 0x8803_fc20, 0x35ff_ffa3, BRK],
				libc::SIGTRAP,
			),
			("pair", &[0xc87f_9020, 0xc823_9825, 0x35ff_ffc3, BRK], libc::SIGTRAP),
			("fault", &[0xf900_003f, 0xaa02_03fc, 0xf940_039e], libc::SIGSEGV),
			("undefined", &[0xab1e_039c, 0x1234], libc::SIGILL),
		];
		for &(name, words, sig) in cases {
			let expected = compare(&mut d, &mut s, name, words);
			assert_eq!(expected.signal, sig, "{name}");
			if name == "division" {
				assert_eq!(&expected.state.x[3..5], &[0, 0]);
			}
		}
	});
}

fn simd_instructions() -> impl Iterator<Item = (&'static str, u32, u32)> {
	let hwcap = super::super::auxv().hwcap;
	[
		(libc::HWCAP_AES, "aese", 0x4e28_4800, 2),
		(libc::HWCAP_AES, "aesd", 0x4e28_5800, 2),
		(libc::HWCAP_AES, "aesmc", 0x4e28_6800, 2),
		(libc::HWCAP_AES, "aesimc", 0x4e28_7800, 2),
		(libc::HWCAP_PMULL, "pmull", 0x0ee0_e000, 3),
		(libc::HWCAP_PMULL, "pmull2", 0x4ee0_e000, 3),
		(libc::HWCAP_SHA1, "sha1c", 0x5e00_0000, 3),
		(libc::HWCAP_SHA1, "sha1p", 0x5e00_1000, 3),
		(libc::HWCAP_SHA1, "sha1m", 0x5e00_2000, 3),
		(libc::HWCAP_SHA1, "sha1su0", 0x5e00_3000, 3),
		(libc::HWCAP_SHA1, "sha1h", 0x5e28_0800, 2),
		(libc::HWCAP_SHA1, "sha1su1", 0x5e28_1800, 2),
		(libc::HWCAP_SHA2, "sha256h", 0x5e00_4000, 3),
		(libc::HWCAP_SHA2, "sha256h2", 0x5e00_5000, 3),
		(libc::HWCAP_SHA2, "sha256su1", 0x5e00_6000, 3),
		(libc::HWCAP_SHA2, "sha256su0", 0x5e28_2800, 2),
		(libc::HWCAP_SHA512, "sha512h", 0xce60_8000, 3),
		(libc::HWCAP_SHA512, "sha512h2", 0xce60_8400, 3),
		(libc::HWCAP_SHA512, "sha512su0", 0xcec0_8000, 2),
		(libc::HWCAP_SHA512, "sha512su1", 0xce60_8800, 3),
		(libc::HWCAP_SHA3, "eor3", 0xce00_0000, 4),
		(libc::HWCAP_SHA3, "bcax", 0xce20_0000, 4),
		(libc::HWCAP_SHA3, "rax1", 0xce60_8c00, 3),
		(libc::HWCAP_SHA3, "xar", 0xce80_fc00, 3),
		(libc::HWCAP_ASIMDDP, "sdot", 0x0e80_9400, 3),
		(libc::HWCAP_ASIMDDP, "udot", 0x6e80_9400, 3),
		(libc::HWCAP_ASIMDDP, "sdot lane", 0x4fa0_e800, 3),
		(libc::HWCAP_ASIMDDP, "udot lane", 0x2f80_e000, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlah scalar", 0x7e40_8400, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlsh scalar", 0x7e80_8c00, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlah vector", 0x6e80_8400, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlsh vector", 0x2e40_8c00, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlah scalar lane", 0x7fa0_d800, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlsh scalar lane", 0x7f70_f800, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlah vector lane", 0x2f40_d000, 3),
		(libc::HWCAP_ASIMDRDM, "sqrdmlsh vector lane", 0x6f80_f000, 3),
	]
	.into_iter()
	.filter_map(move |(bit, name, word, operands)| {
		if hwcap & bit == 0 {
			eprintln!("skipping {name}: the host lacks it");
			return None;
		}
		Some((name, word, operands))
	})
}

/// Each optional SIMD family the host has, over registers apart, aliased, and numbered as the
/// general ones the translator remaps, each stored so memory carries its result too.
#[test]
fn simd_differential() {
	isolated(|| {
		let (mut d, mut s) = machine();
		for (name, word, operands) in simd_instructions() {
			for [vd, vn, vm] in [[0, 1, 2], [28, 30, 31], [30, 28, 16], [17, 3, 17], [5, 5, 9], [7, 7, 7]] {
				let word = word
					| vd | vn << 5 | if operands >= 3 { vm << 16 } else { 0 }
					| if operands == 4 { 28 << 10 } else { 0 };
				let name = format!("{name} v{vd}, v{vn}, v{vm}");
				// Twice, so the second reads what the first wrote, past str qd,[x1] and before
				// str qd,[x1,#16].
				// Clear FPSR.QC so RDM saturation is observable.
				let words = [0xd51b_443f, word, 0x3d80_0020 | vd, word, 0x3d80_0420 | vd, BRK];
				let expected = compare(&mut d, &mut s, &name, &words);
				assert_eq!(expected.signal, libc::SIGTRAP, "{name}");
				let (before, mut after) = (initial(), expected.state);
				let [first, second] = [BSS, BSS + 16].map(|at| u128::from_le_bytes(read(&d.mem, at).unwrap()));
				assert_ne!(first, before.v[vd as usize], "{name}");
				assert_eq!(second, after.v[vd as usize], "{name}");
				after.v[vd as usize] = before.v[vd as usize];
				assert_eq!(after.v, before.v, "{name}");
			}
		}
	});
}

/// Runs `words` natively and translated from the same state, up to the trap they end in, and
/// compares every register, flag, vector, and byte of memory they leave.
fn compare(d: &mut Dbt, s: &mut State, name: &str, words: &[u32]) -> Trap {
	protect(d, RW);
	d.copy_to_guest(PC - 8, &bytes(&[0xf940_7b9e, 0xf940_739c])).unwrap();
	d.copy_to_guest(PC, &bytes(words)).unwrap();
	protect(d, RX);
	let memory = [0xa5; PAGE as usize];
	d.copy_to_guest(BSS, &memory).unwrap();
	let expected = native();
	let after = read::<{ PAGE as usize }>(&d.mem, BSS).unwrap();
	d.copy_to_guest(BSS, &memory).unwrap();
	s.cpu.guest = initial();
	s.next = PC;
	s.sigmask = 0;
	let got = translated(d, s, words.len());
	assert_eq!(got, expected, "{name}");
	assert_eq!(read(&d.mem, BSS), Some(after), "{name}");
	d.unpark(s);
	expected
}

/// Every structure load and store with x28 and x30, which the translator keeps in memory, as its
/// base, its post-index, or both.
#[test]
fn structure_post_index() {
	isolated(|| {
		let (mut d, mut s) = machine();
		let forms = [
			("ld1 {v5.16b}", 0x4cc0_7005u32),
			("st1 {v5.16b}", 0x4c80_7005),
			("ld1 {v5.16b-v8.16b}", 0x4cc0_2005),
			("st4 {v5.16b-v8.16b}", 0x4c80_0005),
			("ld3 {v5.16b-v7.16b}", 0x4cc0_4005),
			("ld1 {v5.b}[0]", 0x0dc0_0005),
			("st1 {v5.b}[0]", 0x0d80_0005),
			("ld4r {v5.16b-v8.16b}", 0x4de0_e005),
		];
		for (base, index) in [
			(28, 30),
			(30, 28),
			(1, 28),
			(1, 30),
			(28, 3),
			(30, 3),
			(28, 31),
			(30, 31),
		] {
			for (name, form) in forms {
				let mut words = vec![0x3d80_0020]; // str q0,[x1], so that a load sees more than one byte
				if base != 1 {
					words.push(0xaa01_03e0 | base); // mov base,x1
				}
				if index != 31 {
					words.push(0xd280_0600 | index); // mov index,#48
				}
				let form = form | index << 16 | base << 5;
				words.extend([form, form, BRK]);
				let name = format!("{name}, [x{base}], x{index}");
				let trap = compare(&mut d, &mut s, &name, &words);
				assert_eq!(
					(trap.signal, trap.pc),
					(libc::SIGTRAP, PC + 4 * (words.len() as u64 - 1))
				);
			}
		}
	});
}

/// Compare-and-swap loops whose mismatch branches to the next one's LDAXR, to code past the longest
/// block, or from a window with nothing but the branch.
#[test]
fn adjacent_exclusive_windows() {
	isolated(|| {
		let (mut d, mut s) = machine();
		let match0 = 0xb940_0022; // ldr w2,[x1]
		let match1 = 0xb940_00c7; // ldr w7,[x6]
		let second = 0x9101_0026; // add x6,x1,#64
		let pair = [
			0x885f_fc20, // 1: ldaxr w0,[x1]
			0x6b02_001f, // cmp w0,w2
			0x5400_0061, // b.ne 2f
			0x8803_fc24, // stlxr w3,w4,[x1]
			0x35ff_ff83, // cbnz w3,1b
			0x885f_fcc5, // 2: ldaxr w5,[x6]
			0x6b07_00bf, // cmp w5,w7
			0x5400_0061, // b.ne 3f
			0x8808_fcc9, // stlxr w8,w9,[x6]
			0x35ff_ff88, // cbnz w8,2b
			BRK,         // 3:
		];
		for (name, setup) in [
			("neither", [second, NOP, NOP]),
			("first", [second, match0, NOP]),
			("second", [second, NOP, match1]),
			("both", [second, match0, match1]),
		] {
			let trap = compare(&mut d, &mut s, name, &[&setup[..], &pair].concat());
			assert_eq!(trap.signal, libc::SIGTRAP, "{name}");
		}
		for (name, load, branch) in [
			("cbnz", 0x885f_fc20u32, 0x3500_0060u32), // ldaxr w0,[x1]; cbnz w0,2f
			("cbz", 0x885f_fc20, 0x3400_0060),
			("tbnz", 0x885f_fc20, 0x3700_0060),
			("tbz", 0x885f_fc20, 0x3600_0060),
			("cbnz x28", 0x885f_fc3c, 0x3500_007c), // ldaxr w28,[x1]; cbnz w28,2f
			("tbz x28", 0x885f_fc3c, 0x3608_007c),
			("cbnz x30", 0x885f_fc3e, 0x3500_007e), // ldaxr w30,[x1]; cbnz w30,2f
			("cbz x30", 0x885f_fc3e, 0x3400_007e),
			("tbnz x30", 0x885f_fc3e, 0x3700_007e),
			("tbz x30", 0x885f_fc3e, 0x3600_007e),
			("cbnz x28 x30", 0x885f_fc3c, 0xb500_007e), // ldaxr w28,[x1]; cbnz x30,2f
			("cbz x28 x30", 0x885f_fc3c, 0xb400_007e),
			("tbnz x28 x30", 0x885f_fc3c, 0x3708_007e),
			("tbz x28 x30", 0x885f_fc3c, 0x3608_007e),
		] {
			for (value, set) in [
				("as is", NOP),
				("zero word", 0xb900_003f), // str wzr,[x1]
				("zero x30", 0xd280_001e),  // mov x30,#0
			] {
				let prefix = [second, set];
				let near = [load, branch, 0x8803_fc24, 0x35ff_ffa3];
				// The same branch past every instruction a block could hold.
				let mut far = [load, branch + (64 << 5), 0x8803_fc24, 0x35ff_ffa3].to_vec();
				far.resize(68, NOP);
				// An LDAXR as a plain load, its branch over nothing.
				let bare = [load, (branch & !(0x3fff << 5)) | 1 << 5];
				for (form, window, rest) in [
					("near", &near[..], &pair[5..]),
					("far", &far, &[BRK]),
					("bare", &bare, &pair[5..]),
				] {
					let name = format!("{form} {name}, {value}");
					let words = [&prefix, window, rest].concat();
					assert_eq!(compare(&mut d, &mut s, &name, &words).signal, libc::SIGTRAP, "{name}");
				}
			}
		}
	});
}

fn returning() -> GuestState {
	let mut guest = initial();
	guest.x[30] = HANDLER;
	// A signal frame restores both PSTATE and the separate NZCV field.
	guest.pstate = u64::from(guest.nzcv);
	guest
}

/// Runs the instructions at `PC` instrumented until they return, as a caller of them would.
fn measure(d: &mut Dbt, s: &mut State, limit: usize) {
	s.cpu.guest = returning();
	s.next = PC;
	d.mode = 1;
	for _ in 0..limit {
		d.execute(s);
		if s.next == HANDLER {
			return;
		}
	}
	panic!("no return at {:#x}", s.next);
}

#[test]
fn adjacent_exclusive_windows_count_every_instruction() {
	isolated(|| {
		let (mut d, mut s) = machine();
		let words = [
			0x9101_0026, // add x6,x1,#64
			0x885f_fc20, // 1: ldaxr w0,[x1]
			0x6b02_001f, // cmp w0,w2
			0x5400_0061, // b.ne 2f, which x2 = 0 takes
			0x8803_fc24, // stlxr w3,w4,[x1]
			0x35ff_ff83, // cbnz w3,1b
			0x885f_fcc5, // 2: ldaxr w5,[x6]
			0x6b02_00bf, // cmp w5,w2, which the zeroed page matches
			0x5400_0061, // b.ne 3f
			0x8808_fcc9, // stlxr w8,w9,[x6]
			0x35ff_ff88, // cbnz w8,2b
			RET,         // 3:
		];
		d.copy_to_guest(PC, &bytes(&words)).unwrap();
		d.write_guest(BSS, 1u32).unwrap();
		protect(&mut d, RX);
		measure(&mut d, &mut s, words.len());
		let counts = costs(&mut d, &mut s).events;
		assert_eq!([IR, DR, DW, BC, BI].map(|i| counts[i]), [10, 2, 1, 3, 0]);
	});
}

/// Calls, a PLT stub, a tail call, and a `longjmp` past two calls, which leaves the stack pointer
/// where the first of them found it.
#[test]
fn indirect_jumps_unwind_the_shadow_stack() {
	isolated(|| {
		let (mut d, mut s) = machine();
		const MAIN: u32 = 0;
		const F: u32 = 1;
		const LONGJMP: u32 = 2;
		const H: u32 = 3;
		const TAIL: u32 = 4;
		const PLT: u32 = 5;
		let functions: [(u32, &[u32]); 6] = [
			(
				MAIN,
				&[
					0xaa1e_03eb, // mov x11,x30
					0xd100_43ff, // sub sp,sp,#16
					0x9100_03e9, // mov x9,sp
					0x1000_006a, // adr x10,1f
					0x9400_000c, // bl f
					BRK,
					0x9100_0400, // 1: add x0,x0,#1
					0x9400_0019, // bl h
					0x9400_0020, // bl tail
					0x9400_0027, // bl plt
					0x9100_43ff, // add sp,sp,#16
					0xd65f_0160, // ret x11
				],
			),
			(F, &[0xf81f_0ffe, 0x9400_0007]),       // str x30,[sp,#-16]!; bl longjmp
			(LONGJMP, &[0x9100_013f, 0xd61f_0140]), // mov sp,x9; br x10
			(H, &[NOP, RET]),
			(TAIL, &[0x10ff_ff0c, 0xd61f_0180]), // adr x12,h; br x12
			(PLT, &[0x10ff_fe10, 0xd61f_0200]),  // adr x16,h; br x16
		];
		let at = |function: u32| PC + [0, 64, 96, 128, 160, 192][function as usize];
		for (function, words) in functions {
			d.copy_to_guest(at(function), &bytes(words)).unwrap();
		}
		protect(&mut d, RX);
		measure(&mut d, &mut s, 64);
		d.sim.places = d
			.jit
			.infos
			.iter()
			.map(|info| {
				let (function, _) = functions.into_iter().rfind(|&(f, _)| at(f) <= info.addr).unwrap();
				crate::Place {
					function,
					entry: info.addr == at(function),
					skip: function == PLT,
				}
			})
			.collect();
		d.drain(&mut s);
		let mut calls: Vec<_> = d
			.sim
			.calls
			.iter()
			.map(|(&edge, call)| (((edge >> 32) as u32, edge as u32), (call.count, call.costs.ir())))
			.collect();
		calls.sort_unstable();
		assert_eq!(
			calls,
			[
				((MAIN, F), (1, 4)),
				((MAIN, H), (2, 4)),
				((MAIN, TAIL), (1, 4)),
				((F, LONGJMP), (1, 2)),
				((TAIL, H), (1, 2)),
			]
		);
		assert_eq!(d.sim.stack(), [MAIN]);
		let counts = costs(&mut d, &mut s).events;
		assert_eq!([IR, DR, DW, BC, BI].map(|i| counts[i]), [25, 0, 1, 0, 3]);
	});
}

/// A cache too small for the program flushes and retranslates, changing neither its state nor counts.
#[test]
fn a_full_code_cache_flushes_and_retries() {
	isolated(|| {
		let (mut d, mut s) = machine();
		let words = [
			0xd280_0064, // mov x4,#3
			0xf900_0024, // 1: str x4,[x1]
			0x1400_0002, // b 2f
			NOP,
			0xf940_003c, // 2: ldr x28,[x1]
			0x3600_005c, // tbz w28,#0,3f
			0xab1c_03de, // adds x30,x30,x28
			0xd100_0484, // 3: sub x4,x4,#1
			0xb5ff_ff24, // cbnz x4,1b
			BRK,
		];
		let compare = |d: &mut Dbt, s: &mut State| {
			let trap = compare(d, s, "loop", &words);
			assert_eq!(trap.signal, libc::SIGTRAP);
			let counts = costs(d, s);
			let largest = d.jit.blocks.values().map(|block| block.bytes).max().unwrap();
			(counts, d.jit.translated, largest)
		};
		d.mode = 1;
		let (expected, translated, largest) = compare(&mut d, &mut s);

		let (mut small, mut s) = {
			drop(d);
			for (at, len) in [(TEXT, PAGE), (BSS, PAGE), (ANON, PAGE), (STACK - 2 * PAGE, 3 * PAGE)] {
				// SAFETY: the dropped machine mapped these pages, and nothing else refers to them.
				assert_eq!(unsafe { libc::munmap(at as *mut _, len as usize) }, 0);
			}
			machine()
		};
		small.jit = crate::jit::Jit::new(super::super::auxv().hwcap, largest).unwrap();
		small.mode = 1;
		let (counts, retranslated, _) = compare(&mut small, &mut s);
		assert_eq!(counts, expected);
		assert!(retranslated > translated, "{retranslated} {translated}");
	});
}

fn costs(d: &mut Dbt, s: &mut State) -> Costs {
	d.drain(s);
	d.sim
		.block_costs(&d.jit.infos)
		.fold(Costs::default(), |mut sum, (_, c)| {
			sum.add(&c);
			sum
		})
}

mod extensions;
mod pmu;

#[test]
fn seeded_decode_and_relocation() {
	// Exercise both arbitrary words and the neighborhood of supported
	// instructions. Never execute arbitrary input as host code.
	let seeds = [
		0x1000_005c,
		0x9000_001e,
		0x5800_0043,
		0x5400_0040,
		0x3dc0_003c,
		0x885f_fc20,
		0xf8e3_0024,
		0xd53b_4200,
	];
	let mut x = 0x92ec_aa21u32;
	for i in 0..(1 << 14) {
		x ^= x << 13;
		x ^= x >> 17;
		x ^= x << 5;
		let mutated = seeds[i % seeds.len()] ^ (1u32 << (x % 32));
		for word in [x, mutated] {
			let cache = if i % 2 == 0 { PC + PAGE } else { ANON };
			let input = bytes(&[word, RET]);
			let decoded = aarch64::decode_one(word, PC, "seed");
			let block = aarch64::translate_block(&input, PC, cache, "seed");
			let function = aarch64::translate_function(&input, PC, cache, "seed");
			if decoded.is_err() {
				assert!(block.is_err() && function.is_err(), "{word:#x}");
			}
			for t in [block, function].into_iter().flatten() {
				assert_eq!(t.instructions[0].word, word);
				assert!(!t.code.is_empty());
				assert!(t.points.iter().all(|p| p.cache_offset < t.code.len()));
			}
		}
		// SVE, SME, reserved SIMD and unpinned ID register space.
		for word in [
			(x & !0x1e00_0000) | 0x0400_0000,
			(x & !0x9e00_0000) | 0x8000_0000,
			0xdc00_0000 | (x & 0xff_ffff),
			0xd538_0000 | (x & 0xfff),
		] {
			assert!(aarch64::decode_one(word, PC, "reject").is_err(), "{word:#x}");
			assert!(
				aarch64::translate_block(&word.to_le_bytes(), PC, ANON, "reject").is_err(),
				"{word:#x}"
			);
		}
	}
}

#[test]
fn refuses_invalid_monitor_windows_and_short_fetches() {
	for words in [
		&[0x8803_fc20][..],
		&[0x885f_fc20, 0xc803_fc20],
		&[0x885f_fc20, 0x8803_fc40],
		&[0x885f_fc20, 0x9100_1021, 0x8803_fc20],
		&[0x885f_fc20, 0x8800_fc20],
		&[0x7ca0_7800],
	] {
		assert!(
			aarch64::translate_block(&bytes(words), PC, ANON, "exclusive").is_err(),
			"{words:x?}"
		);
	}
	let cleared = bytes(&[0x885f_fc20, 0xd503_3f5f, 0x8803_fc20]);
	let first = aarch64::translate_block(&cleared, PC, ANON, "clear").unwrap();
	assert_eq!(first.instructions.len(), 2);
	assert!(aarch64::translate_block(&cleared[8..], PC + 8, ANON, "clear").is_err());
	let code = bytes(&[NOP, RET]);
	for len in [0, 1, 2, 3, 5, 6, 7] {
		assert!(aarch64::decode_function(&code[..len], PC, "short").is_err());
		assert!(aarch64::translate_block(&code[..len], PC, ANON, "short").is_err());
	}
	isolated(|| {
		let (mut d, mut s) = machine();
		d.write_guest(HANDLER, NOP).unwrap();
		protect(&mut d, RX);
		s.next = HANDLER;
		d.execute(&mut s);
		assert_eq!(s.next, TEXT + PAGE);
		let trap = translated(&mut d, &mut s, 1);
		assert_eq!(
			(trap.signal, trap.pc, trap.addr),
			(libc::SIGSEGV, TEXT + PAGE, TEXT + PAGE)
		);
	});
}

mod repeat;

#[test]
fn refuses_unpinned_inputs_and_shared_atomics() {
	const CHILD: &str = "SWOLESIM_REFUSAL";
	if let Ok(input) = std::env::var(CHILD) {
		crate::IMAGE.set("refusal".into()).unwrap();
		let (mut d, mut s) = machine();
		// Each refusal below is the guest's, whatever this host has: a guest with every feature
		// SwoleSim supports lacks the others, and one without optional features lacks those.
		let (input, hwcap) = match input.strip_prefix("baseline ") {
			Some(input) => (input, libc::HWCAP_FP | libc::HWCAP_ASIMD),
			None => (input.as_str(), super::super::SUPPORTED_HWCAP),
		};
		d.jit = crate::jit::Jit::new(hwcap, crate::state::CODE_SIZE as usize).unwrap();
		let words = match input {
			"unaligned" => vec![0x9100_2021, 0x4822_7c24], // add x1,x1,#8; casp x2,x3,x4,x5,[x1]
			"shared" | "shared lse" | "tagged lse" => {
				if input == "tagged lse" {
					s.cpu.guest.x[1] |= 0xab << 56;
				}
				d.mem
					.update_flags(BSS, BSS + PAGE, mem::VmaFlags::SHARED, mem::VmaFlags::default());
				if input == "shared" {
					vec![0x885f_fc20, 0x8803_fc20]
				} else {
					vec![0xaa01_03fe, 0xf8e3_03c4] // mov x30,x1; ldaddal x3,x4,[x30]
				}
			}
			"pac" => vec![0xdac1_0020],
			"mte" => vec![0xd920_0820],
			"i8mm" => vec![0x4e83_a441],
			"bf16" => vec![0x6e43_fc41],
			"sm3" => vec![0xce62_c020],
			"sm4" => vec![0xcec0_8420],
			"rcpc" => vec![0xb8bf_c020],
			"midr" => vec![0xd538_0000],
			"sve" => vec![0x2518_e3e0],
			"sme" => vec![0x8080_0000],
			"lse" => vec![0xf8e3_0024], // ldaddal x3, x4, [x1]
			"rdm" => vec![0x6e82_8420],
			"dotprod" => vec![0x4e82_9420],    // sdot v0.4s, v1.16b, v2.16b
			"crc32" => vec![NOP, 0x1ac2_4020], // crc32b w0, w1, w2, past one the baseline has
			"sha3" => vec![0xce02_0020],       // eor3 v0.16b, v1.16b, v2.16b, v0.16b
			"sha512" => vec![0xce62_8020],     // sha512h q0, q1, v2.2d
			"aes" => vec![0x4e28_4820],        // aese v0.16b, v1.16b
			"pmull" => vec![0x0ee2_e020],      // pmull v0.1q, v1.1d, v2.1d
			"sha1" => vec![0x5e02_0020],       // sha1c q0, s1, v2.4s
			"sha2" => vec![NOP, 0x5e02_4020],  // sha256h q0, q1, v2.4s, past one the baseline has
			n => {
				s.cpu.guest.x[8] = n.parse().unwrap();
				vec![0xd400_0001]
			}
		};
		d.copy_to_guest(PC, &bytes(&words)).unwrap();
		protect(&mut d, RX);
		d.execute(&mut s);
		if matches!(input, "shared lse" | "tagged lse" | "unaligned") {
			assert_eq!(s.next, PC + 4);
			d.execute(&mut s);
		}
		panic!("unexpected execution of {input}");
	}
	let mut seed = 0xabe3_2cd1u32;
	let numbers = (0..8).map(|_| {
		seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
		((seed | 0x10000).to_string(), "unsupported syscall")
	});
	for (case, diagnostic) in [
		("shared", "atomic access to shared memory"),
		("shared lse", "atomic access to shared memory"),
		("tagged lse", "atomic access to shared memory"),
		("unaligned", "unaligned LSE atomic"),
		("midr", "unsupported system register"),
		("pac", "PAC"),
		("mte", "MTE"),
		("i8mm", "I8MM"),
		("bf16", "BF16"),
		("sm3", "SM3"),
		("sm4", "SM4"),
		("rcpc", "RCpc"),
		("sve", "SVE/SME"),
		("sme", "SVE/SME"),
		// Each is refused when translated, before it could run, whatever the host has.
		("baseline lse", "needs the CPU feature atomics, which"),
		("baseline rdm", "needs the CPU feature asimdrdm, which"),
		("baseline dotprod", "needs the CPU feature asimddp, which"),
		("baseline crc32", "needs the CPU feature crc32, which"),
		("baseline sha3", "needs the CPU feature sha3, which"),
		("baseline sha512", "needs the CPU feature sha512, which"),
		("baseline aes", "needs the CPU feature aes, which"),
		("baseline pmull", "needs the CPU feature pmull, which"),
		("baseline sha1", "needs the CPU feature sha1, which"),
		("baseline sha2", "needs the CPU feature sha2, which"),
	]
	.map(|(k, v)| (k.to_owned(), v))
	.into_iter()
	.chain(numbers)
	{
		let output = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
			.env(CHILD, &case)
			.output()
			.unwrap();
		let message = String::from_utf8_lossy(&output.stderr);
		assert_eq!(output.status.code(), Some(125), "{case}: {message}");
		assert!(message.contains(diagnostic), "{case}: {message}");
	}
}

#[test]
fn writable_code_retranslation() {
	isolated(|| {
		let (mut d, mut s) = machine();
		// Native reference under W^X. The DBT runs the same final words
		// after a translated store patches an already cached RWX page.
		let replacement = 0x9100_079eu32; // add x30,x28,#1
		d.copy_to_guest(
			PC - 8,
			&bytes(&[0xf940_7b9e, 0xf940_739c, replacement, 0xf900_003e, BRK]),
		)
		.unwrap();
		let expected = native();
		assert_eq!(expected.signal, libc::SIGTRAP);
		let after = read::<{ PAGE as usize }>(&d.mem, BSS).unwrap();
		d.copy_to_guest(BSS, &[0; PAGE as usize]).unwrap();
		protect(&mut d, RW | libc::PROT_EXEC);
		d.write_guest(PC, NOP).unwrap();
		d.write_guest(PC + 64, 0xb900_0020u32).unwrap(); // str w0,[x1]
		let _alt = crate::signal::install();
		d.execute(&mut s);
		assert_eq!(s.next, PC + 4);
		assert!(d.jit.blocks.contains_key(&PC));
		s.next = PC + 64;
		s.cpu.guest.x[..2].copy_from_slice(&[u64::from(replacement), PC]);
		d.execute(&mut s);
		assert_eq!(d.read_guest::<u32>(PC), Ok(replacement));
		assert!(!d.jit.blocks.contains_key(&PC));
		s.next = PC;
		s.cpu.guest = initial();
		assert_eq!(translated(&mut d, &mut s, 3), expected);
		assert_eq!(read(&d.mem, BSS), Some(after));
	});
}
