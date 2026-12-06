use std::{
	arch::asm,
	env,
	fs::OpenOptions,
	io::{BufRead, BufReader, Write},
	time::Instant,
};

#[repr(align(64))]
struct Line(usize);

#[inline(always)]
fn chase(pointer: usize) -> usize {
	let next;
	// The chain contains addresses of initialized words in the live, cache-line-aligned allocation.
	unsafe {
		asm!("mov {next}, [{pointer}]", next = lateout(reg) next, pointer = in(reg) pointer, options(readonly, nostack, preserves_flags));
	}
	next
}

#[inline(always)]
fn cheap(mut value: usize) -> usize {
	// Each add uses the initialized register output by the preceding add.
	unsafe {
		asm!(".rept 8", "add {value}, 1", ".endr", value = inout(reg) value, options(nomem, nostack));
	}
	value
}

#[unsafe(no_mangle)]
#[inline(never)]
fn cheap_callee(value: usize) -> usize {
	cheap(value)
}

#[unsafe(no_mangle)]
#[inline(never)]
fn slow_caller(mut pointer: usize, rounds: usize) -> (usize, usize) {
	let mut sum = 0;
	for _ in 0..rounds {
		pointer = chase(pointer);
		sum = cheap_callee(sum);
	}
	(pointer, sum)
}

#[unsafe(no_mangle)]
#[inline(never)]
fn slow_callee(pointer: usize) -> usize {
	chase(pointer)
}

#[unsafe(no_mangle)]
#[inline(never)]
fn cheap_caller(mut pointer: usize, rounds: usize) -> (usize, usize) {
	let mut sum = 0;
	for _ in 0..rounds {
		pointer = slow_callee(pointer);
		sum = cheap(sum);
	}
	(pointer, sum)
}

fn main() {
	let args: Vec<_> = env::args().collect();
	let runner = match args[1].as_str() {
		"caller" => slow_caller,
		"callee" => cheap_caller,
		_ => panic!("expected caller or callee"),
	};
	let size: usize = args[2].parse().unwrap();
	let rounds: usize = args[3].parse().unwrap();
	let mut order: Vec<_> = (0..size).collect();
	let mut rng = 0x2ac_78c2_aad5_5911_u64;
	for i in (1..size).rev() {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		order.swap(i, rng as usize % (i + 1));
	}
	let mut lines: Vec<_> = (0..size).map(|_| Line(0)).collect();
	let base = lines.as_mut_ptr();
	for (a, b) in order.iter().zip(order.iter().cycle().skip(1)) {
		// Both indices address initialized lines in this allocation, which outlives the chase.
		unsafe { (*base.add(*a)).0 = base.add(*b) as usize };
	}
	let start = lines[order[0]].0;
	let (pointer, _) = runner(start, size);
	let mut control = OpenOptions::new().write(true).open(&args[4]).unwrap();
	let mut ack = BufReader::new(OpenOptions::new().read(true).open(&args[5]).unwrap());
	let mut command = |cmd| {
		writeln!(control, "{cmd}").unwrap();
		let mut response = String::new();
		ack.read_line(&mut response).unwrap();
		assert_eq!(response.trim_matches(['\n', '\0']), "ack");
	};
	command("enable");
	let now = Instant::now();
	let (pointer, sum) = runner(pointer, rounds);
	let elapsed = now.elapsed();
	command("disable");
	assert_eq!(sum, 8 * rounds);
	println!(
		"{} ns/step ({} rounds, final address {pointer:x})",
		elapsed.as_nanos() as f64 / rounds as f64,
		rounds
	);
}
