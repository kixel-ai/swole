//! Retired user instructions, including the guest RET, against the instrumented dispatcher.
use super::*;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};

struct Counter {
	fd: File,
	totals: [u64; 3],
}

fn unavailable(errno: Option<i32>) -> bool {
	matches!(
		errno,
		Some(libc::EACCES | libc::EPERM | libc::ENOENT | libc::ENODEV | libc::ENOSYS | libc::EOPNOTSUPP)
	)
}

impl Counter {
	fn open() -> Option<Self> {
		// PERF_ATTR_SIZE_VER0: hardware instructions, read time enabled and running,
		// disabled, pinned to the calling thread, exclude kernel and hypervisor.
		let attr = [64u64 << 32, 1, 0, 0, 3, 1 | 4 | 32 | 64, 0, 0];
		const PERF_FLAG_FD_CLOEXEC: u64 = 1 << 3;
		// SAFETY: attr is the complete initialized 64-byte Linux ABI prefix.
		let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &attr, 0, -1, -1, PERF_FLAG_FD_CLOEXEC) };
		if fd < 0 {
			let err = io::Error::last_os_error();
			assert!(unavailable(err.raw_os_error()), "instructions:u perf_event_open: {err}");
			eprintln!("skipping instructions:u: perf_event_open: {err}");
			return None;
		}
		// SAFETY: perf_event_open returned a fresh descriptor.
		let fd = unsafe { File::from_raw_fd(fd as i32) };
		Some(Self { fd, totals: [0; 3] })
	}

	fn ioctl(&self, request: u64, name: &str) {
		// SAFETY: PERF_EVENT_IOC_ENABLE and DISABLE take a scalar zero argument.
		let result = unsafe { libc::ioctl(self.fd.as_raw_fd(), request, 0) };
		assert_eq!(
			result,
			0,
			"{name}: instructions:u ioctl {request:#x}: {}",
			io::Error::last_os_error()
		);
	}

	// Keep the same compiled bracket and trampoline (including BLR) for the empty RET and every case.
	#[inline(never)]
	fn measure(&mut self, name: &str) -> (u64, GuestState) {
		let mut cpu = ThreadState {
			guest: returning(),
			..Default::default()
		};
		self.ioctl(0x2400, name);
		// SAFETY: only the fixed, returning programs below run on the isolated machine's stack.
		// They preserve x28 (trampoline state) and return through the BLR link in x30.
		unsafe { trampoline::run(&raw mut cpu, PC as *const u8) };
		self.ioctl(0x2401, name);
		let count =
			read_interval(&self.fd, &mut self.totals).unwrap_or_else(|err| panic!("{name}: instructions:u: {err}"));
		(count, cpu.guest)
	}
}

fn read_interval(mut fd: impl Read, totals: &mut [u64; 3]) -> io::Result<u64> {
	let mut bytes = [0; size_of::<[u64; 3]>()];
	match fd.read(&mut bytes)? {
		0 => return Err(io::Error::other("pinned counter could not be scheduled (EOF)")),
		n if n == bytes.len() => (),
		n => return Err(io::Error::other(format!("short perf counter read: {n} bytes"))),
	}
	let now = std::array::from_fn(|i| u64::from_ne_bytes(bytes.as_chunks::<8>().0[i]));
	let mut interval = [0; 3];
	for i in 0..3 {
		interval[i] = now[i]
			.checked_sub(totals[i])
			.ok_or_else(|| io::Error::other(format!("perf counter went backwards: {totals:?} -> {now:?}")))?;
	}
	let [instructions, enabled, running] = interval;
	if enabled == 0 {
		return Err(io::Error::other("time_enabled is zero"));
	}
	if running != enabled {
		return Err(io::Error::other(format!(
			"multiplexed (time_enabled={enabled}, time_running={running})"
		)));
	}
	*totals = now;
	Ok(instructions)
}

fn load_program(d: &mut Dbt, words: &[u32]) {
	protect(d, RW);
	d.copy_to_guest(PC, &bytes(words)).unwrap();
	protect(d, RX);
	// SAFETY: the isolated machine owns this page. Guest mprotect leaves host execution off.
	assert_eq!(unsafe { libc::mprotect(TEXT as *mut _, PAGE as usize, RX) }, 0);
	aarch64::flush_icache(TEXT as *const _, PAGE as usize);
}

fn calibrate(mut empty: impl FnMut() -> u64) -> u64 {
	let baseline = empty();
	assert!(baseline > 0, "calibration did not retire RET");
	assert_eq!(empty(), baseline, "unstable instructions:u calibration");
	baseline
}

fn assert_parity(name: &str, measured: u64, baseline: u64, ir: u64) {
	// Restore the guest RET included in the empty fixture.
	let native = measured
		.checked_sub(baseline)
		.and_then(|body| body.checked_add(1))
		.unwrap_or_else(|| {
			panic!("{name}: invalid instructions:u interval (measured={measured}, empty RET={baseline})")
		});
	assert_eq!(
		native, ir,
		"{name}: instructions:u vs Ir (measured={measured}, empty RET={baseline})"
	);
}

// Use the very same SA_SIGINFO handler and rt_sigreturn on both sides. Check the fault PC,
// return it in x0 and skip only the offending instruction. x2 points at Linux's ucontext.
const RECOVER: &[u32] = &[
	0xf940_dc43, // ldr x3,[x2,#440] (saved PC)
	0x1000_0824, // adr x4,PC+8
	0xeb04_007f, // cmp x3,x4
	0x5400_00c1, // b.ne unexpected
	0xf900_5c43, // str x3,[x2,#184] (saved x0)
	0x9100_1063, // add x3,x3,#4
	0xf900_dc43, // str x3,[x2,#440]
	0xd280_1168, // mov x8,#139
	0xd400_0001, // svc #0
	BRK,         // unexpected
];

// As in repeat::preempt, lose the host reservation at a guest NOP. CLREX forces the
// translator's private STLXR retry without changing any guest word, trace or branch.
fn lose_reservation(d: &mut Dbt, words: &[u32]) {
	let mut t = aarch64::translate_block(&bytes(words), PC, d.jit.next_address(), "lost reservation").unwrap();
	let slot = &mut t.code[t.points[1].cache_offset];
	assert_eq!(*slot, NOP);
	*slot = 0xd503_3f5f; // clrex
	d.jit.install(t).unwrap();
	d.sim.places.push(d.syms.place(&d.mem, PC));
}

enum Path {
	Return,
	LoseReservation,
	Fault,
}

#[test]
fn instructions_u() {
	isolated(|| {
		let Some(mut counter) = Counter::open() else { return };
		let (mut d, mut s) = machine();
		d.copy_to_guest(TEXT, &bytes(RECOVER)).unwrap();
		d.sigactions[libc::SIGSEGV as usize - 1][0] = TEXT;
		load_program(&mut d, &[RET]);
		let baseline = calibrate(|| counter.measure("empty RET").0);

		let _alt = crate::signal::install();
		let mut cases = 0;
		let mut run = |name: &str, words: &[u32], path: Path| {
			load_program(&mut d, words);
			let memory = [0xa5; PAGE as usize];
			d.copy_to_guest(BSS, &memory).unwrap();
			let (measured, native) = if matches!(path, Path::Fault) {
				// SAFETY: TEXT is the RX handler above. Both handlers use the installed alternate stack.
				unsafe {
					let mut act: libc::sigaction = std::mem::zeroed();
					act.sa_sigaction = TEXT as usize;
					act.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
					let mut old = std::mem::zeroed();
					assert_eq!(libc::sigaction(libc::SIGSEGV, &act, &mut old), 0);
					let result = counter.measure(name);
					assert_eq!(libc::sigaction(libc::SIGSEGV, &old, std::ptr::null_mut()), 0);
					result
				}
			} else {
				counter.measure(name)
			};
			let after = read::<{ PAGE as usize }>(&d.mem, BSS).unwrap();
			d.copy_to_guest(BSS, &memory).unwrap();
			d.sim.zero();
			if matches!(path, Path::LoseReservation) {
				lose_reservation(&mut d, words);
			}
			// The longest fixture dispatches the ALU loop 1024 times, then the final RET.
			measure(&mut d, &mut s, 1024 + 1);
			let ir = costs(&mut d, &mut s).ir();
			assert_parity(name, measured, baseline, ir);
			if matches!(path, Path::Fault) {
				assert_eq!(native.x[0], PC + 8, "{name}");
			}
			assert_eq!(s.cpu.guest, native, "{name}");
			assert_eq!(read(&d.mem, BSS), Some(after), "{name}");
			cases += 1;
			eprintln!("{name}: instructions:u = Ir = {ir}");
		};
		programs(&mut run);
		eprintln!("instructions:u: {cases} cases, empty RET={baseline}");
	});
}

fn programs(run: &mut impl FnMut(&str, &[u32], Path)) {
	use Path::*;
	run(
		"ALU loop",
		&[
			0xd280_8000, // mov x0,#1024
			0xb100_1c43, // adds x3,x2,#7
			0x8b00_0464, // add x4,x3,x0,lsl #1
			0x8b23_4885, // add x5,x4,w3,uxtw #2
			0x9b05_7c86, // mul x6,x4,x5
			0x9ac3_08c7, // udiv x7,x6,x3
			0x9ac4_0cc8, // sdiv x8,x6,x4
			0x9a88_10e9, // csel x9,x7,x8,ne
			0x9a89_0522, // cinc x2,x9,ne
			0xf100_0400, // subs x0,x0,#1
			0x54ff_fee1, // b.ne adds
			RET,
		],
		Return,
	);
	// Measure each edge separately so opposite counting errors cannot cancel.
	for (name, branch) in [
		("b.eq", 0x5400_0040),
		("cbz", 0x3400_0040),
		("cbnz", 0xb500_0040),
		("tbz", 0x3600_0040),
		("tbnz", 0x3700_0040),
	] {
		for value in [0, 1] {
			// mov w0,#value; cmp w0,#0; branch +8; nop; ret
			let words = [0x5280_0000 | value << 5, 0x7100_001f, branch, NOP, RET];
			run(&format!("{name} on {value}"), &words, Return);
		}
	}
	run(
		"direct and indirect calls",
		&[
			0xaa1e_03eb, // mov x11,x30
			0x9400_0006, // bl f
			0x1000_00a4, // adr x4,f
			0xd63f_0080, // blr x4
			0x1000_00a5, // adr x5,done
			0xd61f_00a0, // br x5
			BRK,
			0x9100_0400, // f: add x0,x0,#1
			RET,
			0xaa0b_03fe, // done: mov x30,x11
			0xaa1f_03eb, // mov x11,xzr
			RET,
		],
		Return,
	);
	run(
		"PC relative",
		&[
			0x1000_00a0, // adr x0,data
			0x9000_0003, // adrp x3,.
			0x5800_0064, // ldr x4,data
			0x5c00_0045, // ldr d5,data
			RET,
			0x89ab_cdef,
			0x0123_4567,
		],
		Return,
	);
	run(
		"integer memory",
		&[
			0xa981_1424, // stp x4,x5,[x1,#16]!
			0xa8c1_2027, // ldp x7,x8,[x1],#16
			0xf800_8428, // str x8,[x1],#8
			0xf85f_8c29, // ldr x9,[x1,#-8]!
			RET,
		],
		Return,
	);
	run(
		"NEON and FP",
		&[
			0xad81_0821, // stp q1,q2,[x1,#32]!
			0xacc1_1023, // ldp q3,q4,[x1],#32
			0x4ea4_8465, // add v5.4s,v3.4s,v4.4s
			0x4c9f_7025, // st1 {v5.16b},[x1],#16
			0xd100_4021, // sub x1,x1,#16
			0x4cdf_7026, // ld1 {v6.16b},[x1],#16
			0xfd00_0026, // str d6,[x1]
			0xfd40_0027, // ldr d7,[x1]
			0x1e67_28c0, // fadd d0,d6,d7
			RET,
		],
		Return,
	);
	run("stlr and ldar", &[0xc89f_fc22, 0xc8df_fc20, RET], Return);
	// ldaxp x0,x2,[x1]; stlxp w3,x4,x5,[x1]; cbnz w3,ldaxp
	run("exclusive pair", &[0xc87f_8820, 0xc823_9424, 0x35ff_ffc3, RET], Return);
	run(
		"lost reservation",
		&[
			0x885f_fc20, // ldaxr w0,[x1]
			NOP,
			0x1100_0400, // add w0,w0,#1
			0x8803_fc20, // stlxr w3,w0,[x1]
			0x35ff_ff83, // cbnz w3,ldaxr
			RET,
		],
		LoseReservation,
	);
	run(
		"compare mismatch then success",
		&[
			0x5280_0023, // mov w3,#1
			0x885f_fc20, // ldaxr w0,[x1]
			0x6b02_001f, // cmp w0,w2 (initially zero, unlike memory)
			0x5400_0061, // b.ne mismatch
			0x8803_fc24, // stlxr w3,w4,[x1]
			0x1400_0003, // b retry
			0xd503_3f5f, // mismatch: clrex
			0x2a00_03e2, // mov w2,w0
			0x35ff_ff23, // retry: cbnz w3,ldaxr
			RET,
		],
		Return,
	);
	if extensions::supported(libc::HWCAP_CRC32, "crc32") {
		for (name, op) in extensions::CRC {
			run(name, &[op | 0x3_0020, RET], Return);
		}
	}
	extensions::atomics(|name, op, _| {
		let word = op | 4 << 16 | 1 << 5 | 6;
		run(&format!("{name} {word:#x}"), &[word, word, RET], Return);
	});
	for (name, word, operands) in simd_instructions() {
		let op = word | 1 << 5 | if operands >= 3 { 2 << 16 } else { 0 } | if operands == 4 { 3 << 10 } else { 0 };
		run(name, &[op, RET], Return);
	}
	for (name, op) in [("faulting ldr", 0xf940_0080), ("faulting str d", 0xfd00_0086)] {
		// str x3,[x1]; mov x4,x2 (zero); fault; add x5,x5,#1; ret
		run(name, &[0xf900_0023, 0xaa02_03e4, op, 0x9100_04a5, RET], Fault);
	}
}

#[test]
fn only_unavailable_events_can_skip() {
	for errno in [
		libc::EACCES,
		libc::EPERM,
		libc::ENOENT,
		libc::ENODEV,
		libc::ENOSYS,
		libc::EOPNOTSUPP,
	] {
		assert!(unavailable(Some(errno)));
	}
	for errno in [libc::EINVAL, libc::EMFILE, libc::EBUSY, libc::EFAULT] {
		assert!(!unavailable(Some(errno)));
	}
}

#[test]
fn checks_each_interval_before_advancing_totals() {
	let previous = [20, 60, 60];
	let mut totals = previous;
	for (values, reason) in [
		(&[][..], "could not be scheduled"),
		(&[30, 90], "short perf counter read"),
		(&[30, 60, 60], "time_enabled is zero"),
		(&[30, 90, 89], "multiplexed"),
		(&[19, 90, 90], "backwards"),
		(&[30, 59, 59], "backwards"),
		(&[30, 90, 59], "backwards"),
	] {
		let bytes: Vec<_> = values.iter().copied().flat_map(u64::to_ne_bytes).collect();
		let error = read_interval(&bytes[..], &mut totals).unwrap_err();
		assert!(error.to_string().contains(reason), "{error}");
		assert_eq!(totals, previous);
	}
	let error = read_interval(File::open(".").unwrap(), &mut totals).unwrap_err();
	assert_eq!(error.raw_os_error(), Some(libc::EISDIR));
	assert_eq!(totals, previous);
	let bytes: Vec<_> = [30, 90, 90].into_iter().flat_map(u64::to_ne_bytes).collect();
	assert_eq!(read_interval(&bytes[..], &mut totals).unwrap(), 10);
	assert_eq!(totals, [30, 90, 90]);
}

#[test]
#[should_panic(expected = "instructions:u ioctl")]
fn post_open_ioctl_failure_is_fatal() {
	let counter = Counter {
		fd: File::open("/dev/null").unwrap(),
		totals: [0; 3],
	};
	counter.ioctl(0x2400, "unusable fd");
}

#[test]
#[should_panic(expected = "calibration did not retire RET")]
fn rejects_a_counter_stuck_at_zero() {
	calibrate(|| 0);
}

#[test]
#[should_panic(expected = "unstable instructions:u calibration")]
fn rejects_unstable_calibration() {
	let mut counts = [100, 101].into_iter();
	calibrate(|| counts.next().unwrap());
}

#[test]
#[should_panic(expected = "invalid instructions:u interval")]
fn rejects_measurement_shorter_than_empty() {
	assert_parity("missing RET", 99, 100, 0);
}

#[test]
#[should_panic(expected = "one extra instruction: instructions:u vs Ir")]
fn rejects_one_extra_instruction() {
	assert_parity("one extra instruction", 101, 100, 1);
}
