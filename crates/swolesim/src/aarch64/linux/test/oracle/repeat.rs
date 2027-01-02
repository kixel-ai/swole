use super::*;
use std::process::Command;
use std::sync::atomic::AtomicUsize;

const CHILD: &str = "SWOLESIM_REPEAT";
const N: u64 = TRACE_ENTRIES / 4; // more than one trace buffer even without retries
const LOOP: u64 = PC + 12;
const PROGRAM: [u32; 11] = [
	0xf940_03e5, // ldr x5,[sp] (argc)
	0xf940_0fe6, // ldr x6,[sp,#24] (envp[0])
	0x3940_00c7, // ldrb w7,[x6]
	0x885f_fc20, // ldaxr w0,[x1]
	NOP,
	0x1100_0400, // add w0,w0,#1
	0x8803_fc20, // stlxr w3,w0,[x1]
	0x35ff_ff83, // cbnz w3,loop
	0xf100_0484, // subs x4,x4,#1
	0x54ff_ff41, // b.ne loop
	RET,
];

static BREAK: AtomicUsize = AtomicUsize::new(0);
static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn interrupt(_: i32, _: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
	// SAFETY: synchronous SA_SIGINFO frame in this test's subprocess.
	// Resume immediately after the injected BRK with no reservation.
	unsafe {
		let mc = &mut (*ctx.cast::<libc::ucontext_t>()).uc_mcontext;
		if mc.pc as usize != BREAK.load(Ordering::Relaxed) {
			libc::_exit(128);
		}
		std::arch::asm!("clrex", options(nostack, preserves_flags));
		mc.pc += 4;
	}
	INTERRUPTS.fetch_add(1, Ordering::Relaxed);
}

// Inject a host exception between the exclusive instructions without
// changing guest words, metadata, trace entries or block boundaries.
fn preempt(d: &mut Dbt) {
	let input = bytes(&PROGRAM[3..]);
	let mut t = aarch64::translate_block(&input, LOOP, d.jit.next_address(), "interrupt").unwrap();
	let offset = t.points[1].cache_offset;
	assert_eq!(t.code[offset], NOP);
	t.code[offset] = BRK;
	d.jit.install(t).unwrap();
	let block = &d.jit.blocks[&LOOP];
	BREAK.store(block.entry as usize + 4 * offset, Ordering::Relaxed);
	// SAFETY: the handler runs on the alternate stack in an isolated process.
	unsafe {
		let mut act: libc::sigaction = std::mem::zeroed();
		act.sa_sigaction = interrupt as *const () as usize;
		act.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
		assert_eq!(libc::sigaction(libc::SIGTRAP, &act, std::ptr::null_mut()), 0);
	}
	d.sim.places.push(d.syms.place(&d.mem, LOOP));
}

fn run(path: &str, interrupt: bool) {
	let _alt = crate::signal::install();
	let (_, mut d) = dispatch::test_dbt();
	let env = std::env::vars()
		.filter(|(key, _)| matches!(key.as_str(), "A" | "B"))
		.map(|(k, v)| CString::new(format!("{k}={v}")).unwrap())
		.collect::<Vec<_>>();
	assert_eq!(env.len(), 2);
	assert_eq!(env[0].as_bytes()[0], if path.ends_with("/g") { b'A' } else { b'B' });
	let aux = crate::aarch64::linux::auxv();
	let expected = (aux.hwcap, aux.hwcap2);
	let loaded = load(path, &[CString::new(path).unwrap()], &env, aux, None, &mut d.mem).unwrap();
	let caps = auxv(&d.mem, &loaded);
	assert_eq!((caps[&libc::AT_HWCAP], caps[&libc::AT_HWCAP2]), expected);
	let mut s = State {
		tid: 1,
		next: loaded.entry,
		..Default::default()
	};
	s.cpu.guest = initial();
	s.cpu.guest.sp = loaded.sp;
	s.cpu.guest.x[4] = N;
	s.cpu.guest.x[30] = HANDLER;
	d.threads.insert(1, crate::thread::Thread::new(&mut s, 0));
	Dbt::reset_trace(&mut s);
	d.mode = 1;
	d.execute(&mut s);
	assert_eq!(s.next, LOOP);
	assert_eq!(s.cpu.guest.x[7], u64::from(env[0].as_bytes()[0]));
	if interrupt {
		preempt(&mut d);
	}
	let mut trace = Vec::new();
	for _ in 0..3 * N + 1 {
		let len = (s.cpu.trace_ptr as usize - s.trace.as_ptr() as usize) / 8;
		if s.blocks_left == 0 || s.trace.len() - len < aarch64::MAX_ENTRIES {
			trace.extend_from_slice(&s.trace[..len]);
			d.drain(&mut s);
			Dbt::reset_trace(&mut s);
		}
		d.execute(&mut s);
	}
	assert_eq!(s.next, HANDLER);
	assert_eq!(word(&d.mem, BSS), N);
	assert_eq!(
		INTERRUPTS.load(Ordering::Relaxed),
		if interrupt { N as usize } else { 0 }
	);
	trace.extend_from_slice(&s.trace[..(s.cpu.trace_ptr as usize - s.trace.as_ptr() as usize) / 8]);
	let costs = costs(&mut d, &mut s);
	assert_eq!(
		[IR, DR, DW, BC, BI].map(|i| costs.events[i]),
		[7 * N + 4, N + 3, N, 2 * N, 0]
	);
	assert_eq!(costs.base_cycles, costs.ir());
	let raw = trace.iter().flat_map(|e| e.to_le_bytes()).collect::<Vec<_>>();
	std::fs::write(format!("{path}.trace"), &raw).unwrap();
	let record = format!(
		"{} {} auxv={:#x}/{:#x} counts={:?} base_cycles={} trace={}",
		crate::BACKEND,
		crate::cpu().trim_end().replace('\n', " "),
		caps[&libc::AT_HWCAP],
		caps[&libc::AT_HWCAP2],
		costs.events,
		costs.base_cycles,
		blake3::hash(&raw)
	);
	std::fs::write(format!("{path}.counts"), record).unwrap();
}

#[test]
fn repeatability() {
	if let Ok(path) = std::env::var(CHILD) {
		run(&path, std::env::var_os("INTERRUPT").is_some());
		return;
	}
	let name = std::thread::current().name().unwrap().to_owned();
	let root = std::env::temp_dir().join(format!("swolesim-repeat-{}", std::process::id()));
	std::fs::create_dir(&root).unwrap();
	let mut image = fixture_elf();
	let program = bytes(&PROGRAM);
	image[256..256 + program.len()].copy_from_slice(&program);
	let mut baseline = None;
	for (long, no_aslr, preempt) in [
		(false, false, false),
		(true, false, true),
		(true, true, false),
		(false, true, true),
	] {
		let path = root.join(if long { "long".repeat(48) } else { "g".to_owned() });
		std::fs::write(&path, &image).unwrap();
		let mut command = if no_aslr {
			let mut c = Command::new("setarch");
			c.args(["aarch64", "-R", "env"]);
			c
		} else {
			Command::new("env")
		};
		command.arg("-i");
		if long {
			command.arg("B=2").arg(format!("A={}", "1".repeat(PAGE as usize)));
		} else {
			command.args(["A=1", "B=2"]);
		}
		if preempt {
			command.arg("INTERRUPT=yes");
		}
		let output = command
			.arg(format!("{CHILD}={}", path.display()))
			.arg(std::env::current_exe().unwrap())
			.args(["--exact", &name, "--nocapture"])
			.output()
			.unwrap();
		assert!(
			output.status.success(),
			"{:?}: {} {}",
			output.status,
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		);
		let trace = std::fs::read(path.with_extension("trace")).unwrap();
		let counts = std::fs::read_to_string(path.with_extension("counts")).unwrap();
		if let Some((ref expected, ref reference)) = baseline {
			assert_eq!(&counts, reference);
			assert!(&trace == expected, "trace bytes changed");
		} else {
			eprintln!("{counts}");
			baseline = Some((trace, counts));
		}
		std::fs::remove_file(path.with_extension("trace")).unwrap();
		std::fs::remove_file(path.with_extension("counts")).unwrap();
	}
	std::fs::remove_dir_all(root).unwrap();
	let (_, record) = baseline.unwrap();
	// The pin is of a host with every feature SwoleSim supports. One with fewer shows its guest
	// fewer, which moves those fields alone: this program reads none of them.
	let supported = crate::aarch64::linux::SUPPORTED_HWCAP;
	let hwcap = crate::aarch64::linux::auxv().hwcap;
	// Keep the raw host mask in the comparison log, outside the guest fingerprint.
	// SAFETY: getauxval reads the auxiliary vector of this process.
	let host = unsafe { libc::getauxval(libc::AT_HWCAP) };
	eprintln!("host AT_HWCAP={host:#x}");
	let mut pinned = include_str!("azure-arm.txt").trim_end().to_owned();
	for (from, to) in [
		(format!(" hwcap: {supported:016x} "), format!(" hwcap: {hwcap:016x} ")),
		(format!(" auxv={supported:#x}/"), format!(" auxv={hwcap:#x}/")),
	] {
		assert_eq!(pinned.matches(&from).count(), 1, "{from} in {pinned}");
		pinned = pinned.replace(&from, &to);
	}
	assert_eq!(record, pinned);
	if let Some(path) = std::env::var_os("SWOLESIM_ARM_ORACLE") {
		std::fs::write(path, format!("{record}\n")).unwrap();
	}
}
