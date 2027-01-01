use moq_net::{Version, fuzz::LiteSample};
use std::{collections::HashMap, hint::black_box, ptr};
use swole::bench;
use swolesim::{aarch64::*, sim::*, trace::*};
#[path = "../../../.tmp/trampoline.rs"]
mod trampoline;
unsafe extern "C" {
	fn stack_top() -> u64;
	fn image(bounds: *mut u64, verbose: i32);
	fn jit_info(p: *mut u8);
	fn tls();
	fn zone_only();
	fn negative(p: *mut u8, execute: i32);
	fn retired() -> u64;
	fn pthread_jit_write_protect_np(on: i32);
	fn sys_icache_invalidate(p: *mut u8, n: usize);
}
#[repr(align(64))]
struct Aligned([u8; 64]);
struct Input {
	sample: LiteSample,
	version: Version,
	wire: Vec<u8>,
	zeros: Box<Aligned>,
	digest: [u8; 32],
}
type Body = extern "C" fn(&mut Input) -> u64;
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn fixture(_: &mut Input) -> u64 {
	let mut sum = 0u64;
	for i in 0..1000 {
		sum = black_box(sum.wrapping_add(i));
	}
	sum
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn varint(p: &mut Input) -> u64 {
	p.sample.decode(p.version, &p.wire) as u64
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn sha(p: &mut Input) -> u64 {
	let d = black_box(rind::digest::digest(&rind::digest::SHA256, &p.zeros.0));
	p.digest.copy_from_slice(d.as_ref());
	d.as_ref()[0] as u64
}
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn heap(_: &mut Input) -> u64 {
	let v = black_box(Box::new(black_box(17u64)));
	*v
}
fn input() -> Input {
	let sample = LiteSample::Group;
	let version = "moq-lite-07".parse().unwrap();
	Input {
		sample,
		version,
		wire: sample.encode(version),
		zeros: Box::new(Aligned([0; 64])),
		digest: [0; 32],
	}
}
const BODIES: [Body; 4] = [fixture, varint, sha, heap];
struct Run {
	mem: *mut u8,
	used: usize,
	bounds: [u64; 2],
	sp: u64,
	trace: Vec<u64>,
	events: Vec<Event>,
	blocks: Vec<BlockInfo>,
	code: HashMap<u64, (*const u8, Vec<ExitSite>)>,
	input: Box<Input>,
	allocs: usize,
	frees: usize,
}
const SIZE: usize = 1 << 20;
fn write(p: *mut u8, bytes: &[u8]) {
	// One writer, no other executors. Never call out while writable.
	unsafe {
		pthread_jit_write_protect_np(0);
		ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
		pthread_jit_write_protect_np(1);
		sys_icache_invalidate(p, bytes.len());
	}
}
impl Run {
	fn new(verbose: bool) -> Self {
		unsafe {
			let mut bounds = [0; 2];
			image(bounds.as_mut_ptr(), verbose as i32);
			let mem = libc::mmap(
				ptr::null_mut(),
				SIZE,
				7,
				libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
				-1,
				0,
			);
			assert_ne!(mem, libc::MAP_FAILED);
			Self {
				mem: mem.cast(),
				used: 0,
				bounds,
				sp: stack_top(),
				trace: vec![0; SIZE],
				events: vec![],
				blocks: vec![],
				code: HashMap::new(),
				input: Box::new(input()),
				allocs: 0,
				frees: 0,
			}
		}
	}
	fn add(&mut self, pc: u64) -> Result<(), String> {
		let mut end = pc;
		loop {
			assert!(end + 4 <= self.bounds[1]);
			let i = decode_one(unsafe { *(end as *const u32) }, end, "body")
				.map_err(|e| format!("{e}, offset {:#x}", end - self.bounds[0]))?;
			if i.uses
				.iter()
				.any(|u| u.class == RegisterClass::General && u.number == 18)
			{
				return Err("x18".into());
			}
			end += 4;
			use InstructionKind::*;
			match i.kind {
				Branch { .. }
				| ConditionalBranch { .. }
				| CompareBranch { .. }
				| TestBranch { .. }
				| IndirectBranch { .. } => break,
				System { .. } | Svc { .. } | Undefined | Break { .. } | Exclusive { .. } => {
					return Err(format!("refuse {:?}", i.kind));
				}
				_ => (),
			}
		}
		let bytes = unsafe { std::slice::from_raw_parts(pc as *const u8, (end - pc) as usize) };
		let p = unsafe { self.mem.add(self.used) };
		let mut t = translate_function(bytes, pc, p as u64, "body").map_err(|e| e.to_string())?;
		t.rebase_metadata(self.blocks.len() as u32, self.events.len() as u32);
		self.blocks.extend(t.blocks.iter().cloned());
		self.events.extend(t.events.iter().copied());
		let code = t.bytes();
		self.used += code.len();
		assert!(self.used <= SIZE);
		write(p, &code);
		self.code.insert(pc, (p, t.exits));
		Ok(())
	}
	fn run(&mut self, body: Body) -> Result<(u64, usize), String> {
		self.allocs = 0;
		self.frees = 0;
		let mut s = ThreadState::default();
		s.guest.sp = self.sp;
		s.guest.x[0] = ptr::from_mut(&mut *self.input) as u64;
		s.trace_ptr = self.trace.as_mut_ptr();
		s.trace_end = self.trace.as_mut_ptr_range().end;
		let mut pc = body as usize as u64;
		while pc != 0 {
			if !(self.bounds[0]..self.bounds[1]).contains(&pc) {
				unsafe {
					let x = &mut s.guest.x;
					if pc == libc::malloc as *const () as u64 {
						self.allocs += 1;
						x[0] = libc::malloc(x[0] as usize) as u64;
					} else if pc == libc::free as *const () as u64 {
						self.frees += 1;
						libc::free(x[0] as _);
					} else if pc == libc::memcpy as *const () as u64 {
						libc::memcpy(x[0] as _, x[1] as _, x[2] as usize);
					} else if pc == libc::memset as *const () as u64 {
						libc::memset(x[0] as _, x[1] as _, x[2] as usize);
					} else {
						let mut info = std::mem::zeroed();
						libc::dladdr(pc as _, &mut info);
						let name = if info.dli_sname.is_null() {
							None
						} else {
							Some(std::ffi::CStr::from_ptr(info.dli_sname))
						};
						return Err(format!("external {pc:x} {name:?}"));
					}
					pc = x[30];
					continue;
				}
			}
			if !self.code.contains_key(&pc) {
				self.add(pc)?;
			}
			let (p, exits) = &self.code[&pc];
			unsafe {
				trampoline::swolesim_aarch64_run(&mut s, *p);
			}
			use DispatcherExit::*;
			pc = match exits.iter().find(|e| e.id == s.exit_id).unwrap().kind {
				Branch { target, .. } | Fallthrough { target } => target,
				Indirect {
					register,
					return_address,
					..
				} => {
					let t = s.guest.x[register as usize];
					if let Some(link) = return_address {
						s.guest.x[30] = link;
					}
					t
				}
				Conditional {
					taken_target,
					fallthrough,
					..
				}
				| Compare {
					taken_target,
					fallthrough,
					..
				}
				| Test {
					taken_target,
					fallthrough,
					..
				} => {
					if unsafe { *s.trace_ptr.sub(1) } != 0 {
						taken_target
					} else {
						fallthrough
					}
				}
				x => return Err(format!("exit {x:?}")),
			};
		}
		assert_eq!(s.guest.sp, self.sp);
		Ok((s.guest.x[0], unsafe { s.trace_ptr.offset_from(self.trace.as_ptr()) }
			as usize))
	}
	fn stats(&self, n: usize) -> [u64; 14] {
		let mut sim = Sim::new();
		sim.places.resize(self.blocks.len(), Default::default());
		sim.process(&self.trace[..n], &self.events, &self.blocks);
		let mut costs = Costs::default();
		for (_, c) in sim.block_costs(&self.blocks) {
			costs.add(&c);
		}
		costs.0
	}
}
#[bench]
fn toggle() {
	unsafe {
		pthread_jit_write_protect_np(0);
		pthread_jit_write_protect_np(1);
	}
}
#[bench(args=[0,1,2,3],setup=|i:usize|(i,input()))]
fn native((i, p): &mut (usize, Input)) -> u64 {
	black_box(BODIES[*i])(p)
}
#[bench(args=[0,1,2,3],setup=|i:usize|(i,Run::new(false)))]
fn translated((i, r): &mut (usize, Run)) -> u64 {
	r.run(black_box(BODIES[*i])).unwrap().0
}
#[inline(never)]
extern "C" fn control(_: &mut Input) -> u64 {
	black_box(1)
}
#[inline(never)]
fn count(f: Body, p: &mut Input) -> u64 {
	let start = unsafe { retired() };
	for _ in 0..100000 {
		black_box(f(p));
	}
	unsafe { retired() - start }
}
fn main() {
	let _dit = rind::cpu::Dit::hold();
	if std::env::var_os("RETIRE").is_some() {
		let mut p = input();
		for b in BODIES {
			b(&mut p);
			println!("retired {} {}", count(control, &mut p), count(b, &mut p));
		}
		return;
	}
	if let Ok(mode) = std::env::var("NEGATIVE") {
		let r = Run::new(false);
		write(r.mem, &0xd65f03c0u32.to_le_bytes());
		unsafe {
			negative(r.mem, mode.parse().unwrap());
		}
		panic!();
	}
	if std::env::var_os("SWOLE_LIST").is_some() || std::env::var_os("SWOLE_BENCH").is_some() {
		return swole::main();
	}
	if let Ok(i) = std::env::var("NATIVE") {
		let mut p = input();
		let f = BODIES[i.parse::<usize>().unwrap()];
		f(&mut p);
		unsafe {
			let sym = libc::dlsym(libc::RTLD_DEFAULT, c"scope".as_ptr());
			assert!(!sym.is_null());
			let scope: extern "C" fn(i32) = std::mem::transmute(sym);
			scope(1);
			let v = f(&mut p);
			scope(0);
			println!("{v}");
			if std::env::var_os("ZONE").is_some() {
				scope(1);
				zone_only();
				scope(0);
			}
		}
		return;
	}
	let mut r = Run::new(true);
	if std::env::var_os("SHIFT").is_some() {
		let mut w = Vec::with_capacity(64);
		w.extend_from_slice(&r.input.wire);
		r.input.wire = w;
	}
	if let Ok(offset) = std::env::var("OFFSET") {
		let n = offset.parse::<u64>().unwrap();
		assert!(n < 16384 && n % 16 == 0);
		r.sp -= n;
	}
	unsafe {
		jit_info(r.mem);
		tls();
	}
	std::thread::spawn(|| unsafe { tls() }).join().unwrap();
	let p = unsafe { r.mem.add(16384 - 4) };
	for i in 0..1024u32 {
		write(
			p,
			&[(0x52800000 | (i << 5)).to_le_bytes(), 0xd65f03c0u32.to_le_bytes()].concat(),
		);
		let f: extern "C" fn() -> u32 = unsafe { std::mem::transmute(p) };
		assert_eq!(f(), i);
	}
	println!(
		"jit={:p} input={:p} wire={:p} stack={:x}",
		r.mem,
		&*r.input,
		r.input.wire.as_ptr(),
		r.sp
	);
	for (i, b) in BODIES.into_iter().enumerate() {
		let mut native = input();
		let expected = b(&mut native);
		match r.run(b) {
			Err(e) => println!("refusal {i} native={expected} {e}"),
			Ok((value, n)) => {
				assert_eq!(expected, value);
				assert_eq!(native.digest, r.input.digest);
				println!(
					"case {i} value={value} alloc={} free={} events={n} costs={:?}",
					r.allocs,
					r.frees,
					r.stats(n)
				);
				if std::env::var_os("DUMP").is_some() {
					let mut k = 0;
					while k < n {
						let block = &r.blocks[r.events[r.trace[k] as usize].block as usize];
						for pc in &block.pcs {
							println!("pc {i} {:x}", pc - r.bounds[0]);
						}
						k += 1 + r.events[block.first_event as usize + 1..][..block.events as usize]
							.iter()
							.map(|e| e.kind.entries())
							.sum::<usize>();
					}
				}
			}
		}
	}
	if std::env::var_os("DUMP").is_some() {
		std::fs::write("target/emitted.bin", unsafe {
			std::slice::from_raw_parts(r.mem, r.used)
		})
		.unwrap();
	}
}
