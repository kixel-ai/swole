use crate::{Launch, Report, Request, ReturnKind, Scope};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn dynamic_guest() {
	const CHILD: &str = "SWOLESIM_DYNAMIC_GUEST";
	if std::env::var_os(CHILD).is_some() {
		crate::worker().unwrap();
		unreachable!()
	}
	let root = std::env::temp_dir().join(format!("swolesim-glibc-{}", std::process::id()));
	std::fs::create_dir(&root).unwrap();
	let program = root.join("guest");
	let source = root.join("guest.c");
	std::fs::write(&source, include_str!("../guest.c")).unwrap();
	assert!(
		Command::new("cc")
			.args(["-g", "-O2", "-fno-builtin", "-o"])
			.arg(&program)
			.arg(source)
			.status()
			.unwrap()
			.success()
	);
	let run = |arg: Option<&str>| {
		let mut request = Request {
			program: program.as_os_str().as_encoded_bytes().to_vec(),
			args: vec![b"guest".to_vec()],
			env: vec![b"LD_BIND_NOW=1".to_vec(), b"FIXTURE=yes".to_vec()],
			launch: Launch::new(Some(root.clone()), None, crate::cpu(), true),
		};
		if let Some(arg) = arg {
			request.args.push(arg.as_bytes().to_vec());
		}
		let mut child = Command::new(std::env::current_exe().unwrap())
			.arg(module_path!().split_once("::").unwrap().1.to_owned() + "::dynamic_guest")
			.env(CHILD, "1")
			.env("RUST_TEST_NOCAPTURE", "1")
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.unwrap();
		child
			.stdin
			.take()
			.unwrap()
			.write_all(&serde_json::to_vec(&request).unwrap())
			.unwrap();
		let report = format!("{:07}-{:07}-00000", request.launch.pid, child.id());
		(root.join(report), child.wait_with_output().unwrap())
	};
	let (report, output) = run(None);
	assert!(
		output.status.success(),
		"guest {} failed: {}\n{}\n{}",
		program.display(),
		output.status,
		String::from_utf8_lossy(&output.stdout),
		String::from_utf8_lossy(&output.stderr)
	);
	let report: Report = serde_json::from_slice(&std::fs::read(report.with_extension("json")).unwrap()).unwrap();
	assert!(
		report
			.inputs
			.libraries
			.keys()
			.any(|p| p.ends_with("ld-linux-aarch64.so.1"))
	);
	assert!(report.inputs.libraries.keys().any(|p| p.ends_with("libc.so.6")));
	assert!(report.inputs.files.iter().any(|f| f.loader
		&& f.errno == 0
		&& f.call == "openat"
		&& std::path::Path::new(&f.path).ends_with("libc.so.6")));
	assert!(report.inputs.env.contains_key("FIXTURE"));
	assert_eq!(report.allocator_reaches, Some(false));
	let [replace, plus] = report.dumps.as_slice() else {
		panic!("missing measurements")
	};
	assert_eq!(replace.name, "replace");
	assert_eq!(
		replace.heap,
		crate::Counts {
			allocs: 1,
			bytes: 53,
			peak: 53,
			retained: 22,
			setup: Some(31)
		}
	);
	assert!(
		replace
			.functions
			.iter()
			.any(|((_, name), _)| name == "malloc" || name == "__libc_malloc")
	);
	assert_eq!(plus.name, "plus");
	assert!(matches!(plus.scope, Scope::Function(ReturnKind::Work)));
	assert_eq!(plus.costs[crate::sim::IR], 2);
	assert_eq!(plus.heap, crate::Counts::default());
	for (arg, diagnostic) in [
		("client", "unsupported AArch64 client request"),
		("wait", "unsupported AArch64 hint"),
		("svc", "unsupported AArch64 SVC immediate"),
		("mrs", "unsupported system register"),
		("syscall", "unsupported syscall"),
		("env", "measured call read the environment"),
		("thread", "unsupported AArch64 thread clone"),
	] {
		let (report, output) = run(Some(arg));
		assert_eq!(
			output.status.code(),
			Some(125),
			"{arg}: {}",
			String::from_utf8_lossy(&output.stderr)
		);
		let message = std::fs::read_to_string(report.with_extension("failed")).unwrap();
		assert!(message.contains(diagnostic), "{arg}: {message}");
	}
	std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fault_and_sigreturn_preserve_the_complete_context() {
	use super::*;
	isolated(|| {
		let _alt = crate::signal::install();
		let mut image = fixture_elf();
		// Observe a successful store, then a fault in an instruction
		// materializing both reserved registers, followed by a BRK.
		let instructions = [0xf900_0041u32, 0xf940_039e, 0xd420_0020, 0xd65f_03c0];
		for (word, dst) in instructions.iter().zip(image[256..].as_chunks_mut::<4>().0) {
			dst.copy_from_slice(&word.to_le_bytes());
		}
		with_image(&image, |path| {
			let (_, mut d) = dispatch::test_dbt();
			let loaded = load(path, &[], &[], AUX, None, &mut d.mem).unwrap();
			let mut s = State {
				tid: 1,
				next: loaded.entry,
				altstack: [0, libc::SS_DISABLE as u64, 0],
				..Default::default()
			};
			s.cpu.guest = GuestState {
				x: std::array::from_fn(|i| 0x1001_0000_0000_0001 * (i as u64 % 15) + i as u64),
				v: std::array::from_fn(|i| (i as u128 + 1) * 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef),
				sp: loaded.sp,
				fpcr: 0x0040_0000,
				fpsr: 0x0800_0010,
				nzcv: 0xa000_0000,
				pstate: 0xa000_0000,
				tpidr_el0: loaded.tpidr_el0,
			};
			s.cpu.guest.x[2] = BSS;
			s.cpu.guest.x[28] = 0;
			let initial = s.cpu.guest.clone();
			Dbt::reset_trace(&mut s);
			d.threads.insert(1, crate::thread::Thread::new(&mut s, 0));
			d.mode = 1;
			let handler = loaded.entry + 12;
			for (sig, pc) in [(libc::SIGSEGV, loaded.entry + 4), (libc::SIGTRAP, loaded.entry + 8)] {
				d.sigactions[sig as usize - 1] = [handler, libc::SA_SIGINFO as u64, 0, 0];
				d.execute(&mut s);
				assert_eq!(s.next, handler);
				if sig == libc::SIGSEGV {
					let costs = d.sim.block_costs(&d.jit.infos).map(|(_, c)| c.0).collect::<Vec<_>>();
					assert_eq!(costs.len(), 1);
					assert_eq!(
						(
							costs[0][crate::sim::IR],
							costs[0][crate::sim::DW],
							costs[0][crate::sim::DR]
						),
						(1, 1, 0)
					);
				}
				let frame = s.sp();
				assert_eq!(word(&d.mem, frame), sig as u64);
				let mut saved = GuestState {
					tpidr_el0: initial.tpidr_el0,
					..Default::default()
				};
				let mut saved_pc = 0;
				recover_signal_frame(
					d.mem.read_guest(frame, SIGFRAME_SIZE as u64).unwrap(),
					&mut saved,
					&mut saved_pc,
				)
				.unwrap();
				assert_eq!((saved_pc, &saved), (pc, &initial));
				d.write_guest(frame + 304 + 264, pc + 4).unwrap();
				d.execute(&mut s); // handler RET
				assert_eq!(s.next, loader::SIGRETURN);
				d.execute(&mut s); // MOV x8, #139 and SVC
				assert_eq!(s.next, pc + 4);
				assert_eq!(s.cpu.guest, initial);
				assert_eq!(s.sigmask, 0);
				assert!(d.threads[&1].saved.is_empty());
				let mut expected = [0; PAGE as usize];
				expected[..8].copy_from_slice(&initial.x[1].to_le_bytes());
				assert_eq!(read(&d.mem, BSS), Some(expected));
			}
		});
	});
}

#[test]
fn folded_leaves_require_constant_sources_and_read_only_operands() {
	use super::Mem;
	use ReturnKind::*;
	use libc::{PROT_READ, PROT_WRITE};

	// ADRP addresses the page containing the instruction. Keep the fixture
	// on that page and place data at byte 16 for its scaled LDR offset.
	#[repr(align(4096))]
	struct Page([u32; 8]);
	let classify = |body: &[u32], len: u64, writable: bool| {
		let mut page = Page([0; 8]);
		page.0[..body.len()].copy_from_slice(body);
		page.0[body.len()] = 0xd65f_03c0;
		let addr = page.0.as_ptr() as u64;
		let mut mem = Mem::default();
		mem.insert(addr, addr + len, PROT_READ, None);
		if writable {
			mem.protect(addr + len - 1, addr + len, PROT_READ | PROT_WRITE);
		}
		ReturnKind::classify(&mem, addr, body.len() as u32 + 1)
	};
	for (body, expected) in [
		(&[][..], Empty),
		(&[0xd503_245f], Empty),                          // BTI c
		(&[0x2f00_e400], Constant),                       // MOVI d0, #0
		(&[0x4f00_0460], Constant),                       // MOVI v0.4s, #3
		(&[0x1e6f_1000], Constant),                       // FMOV d0, #1.5
		(&[0x1e2f_1000], Constant),                       // FMOV s0, #1.5
		(&[0x9e67_03e0], Constant),                       // FMOV d0, xzr
		(&[0xd280_00a8, 0x9e67_0100], Constant),          // MOV x8, #5; FMOV d0, x8
		(&[0xb200_f3e0], Constant),                       // ORR x0, xzr, #0x5555555555555555
		(&[0xb200_f020], Work),                           // ORR reads x1
		(&[0x4f00_9580], Work),                           // ORR v0.8h, #12 reads v0
		(&[0x1e27_0100], Work),                           // FMOV s0, w8
		(&[0x2f00_e400, 0x9e67_0000], Work),              // d0 is known, x0 isn't
		(&[0xfd40_0900], Work),                           // LDR d0, [x8,#16] without ADRP
		(&[0x9000_0008, 0xf900_0900], Work),              // STR
		(&[0x9000_0008, 0xd280_00a8, 0xf940_0900], Work), // clobbered ADRP
	] {
		assert_eq!(classify(body, 32, false), expected, "{body:x?}");
	}
	for (body, len) in [
		(&[0x5800_0040][..], 16),          // LDR x0, .+8
		(&[0x5c00_0040], 16),              // LDR d0, .+8
		(&[0x9000_0008, 0xf940_0900], 24), // ADRP; LDR x0
		(&[0x9000_0008, 0xfd40_0900], 24), // ADRP; LDR d0
		(&[0x9000_0008, 0x3dc0_0500], 32), // ADRP; LDR q0
	] {
		assert_eq!(classify(body, len, false), Constant, "{body:x?}");
		assert_eq!(classify(body, len - 1, false), Work);
		assert_eq!(classify(body, len, true), Work);
	}
}
