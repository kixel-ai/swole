//! Seeded, dependency-free fuzzing of the host boundary: the loader, the symbol parser, and the
//! emulated syscalls.
//!
//! Each case runs in a forked child of an isolated test process, so a guest's own death, a host
//! signal disposition, or a mapping it leaves behind ends with it. `SWOLESIM_ORACLE_SEED` and
//! `SWOLESIM_ORACLE_ITERS` replay or extend a run, as they do the differential oracle's.

use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::mem::{Mem, PAGE};

/// Where the host places nothing of its own: every mapping below is the guest's.
const HOST: u64 = 0x5000_0000_0000;
/// How long a case may take on a loaded host before it counts as hung.
const TIMEOUT_MS: i32 = 60_000;
/// The peak memory of a case, far above the few MiB each needs, which an allocation sized by a
/// hostile length exceeds.
const PEAK_KIB: i64 = 512 << 10;
const DEFAULT_ITERS: usize = 64;

pub struct Rng(u64);

impl Rng {
	pub fn new(seed: u64) -> Self {
		Self(seed)
	}

	pub fn next(&mut self) -> u64 {
		// SplitMix64.
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	pub fn below(&mut self, end: u64) -> u64 {
		self.next() % end
	}

	/// True once in `n`.
	pub fn one_in(&mut self, n: u64) -> bool {
		self.below(n) == 0
	}

	pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
		items[self.below(items.len() as u64) as usize]
	}
}

fn setting(name: &str) -> Option<u64> {
	match std::env::var(name) {
		Ok(value) => Some(
			value
				.parse()
				.unwrap_or_else(|err| panic!("{name} must be an unsigned integer: {err}")),
		),
		Err(std::env::VarError::NotPresent) => None,
		Err(err) => panic!("cannot read {name}: {err}"),
	}
}

/// Runs `test` alone in a fresh process, whose fixed guest addresses and signals are its own.
pub fn isolated(test: impl FnOnce()) {
	// The caller's path, whichever thread libtest runs it on.
	let name = std::any::type_name_of_val(&test);
	let name = name.strip_suffix("::{{closure}}").expect("a closure in a test");
	let (_, name) = name.split_once("::").expect("a path in this crate");
	crate::test_support::isolated_as(name, test);
}

/// What a case did, written as it goes, so a crash still names the operation that caused it.
pub struct Log(std::fs::File);

impl Log {
	pub fn to(file: std::fs::File) -> Self {
		Self(file)
	}

	pub fn line(&mut self, line: std::fmt::Arguments<'_>) {
		// One write keeps a line whole even if the next instruction crashes.
		self.0.write_all(format!("{line}\n").as_bytes()).expect("cannot log a fuzz case");
	}

	/// Logs the translator's own diagnostics from here on. Call it once the guest's descriptor
	/// table holds a copy of the standard error it may write to.
	pub fn take_stderr(&self) {
		// SAFETY: replaces this process's standard error with a copy of the log.
		assert_eq!(unsafe { libc::dup2(self.0.as_raw_fd(), 2) }, 2);
	}
}

/// A range of guest memory, its access, and whether a file backs it.
pub type Mapped = (u64, u64, i32, bool);

/// Every mapping or descriptor of a case's that must be gone once it ends.
#[derive(Debug, PartialEq)]
pub struct Host {
	pub maps: Vec<Mapped>,
	pub fds: BTreeSet<i32>,
}

impl Host {
	pub fn now() -> Self {
		let listed: Vec<i32> = std::fs::read_dir("/proc/self/fd")
			.unwrap()
			.map(|entry| entry.unwrap().file_name().to_str().unwrap().parse().unwrap())
			.collect();
		Self {
			maps: host_maps(),
			fds: listed
				.into_iter()
				// The listing's own descriptor is closed by now.
				// SAFETY: F_GETFD only reads a flag.
				.filter(|&fd| unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1)
				.collect(),
		}
	}
}

/// Joins neighbours of one kind, which the kernel and the ledger split differently.
fn merged(maps: impl IntoIterator<Item = Mapped>) -> Vec<Mapped> {
	let mut out: Vec<Mapped> = Vec::new();
	for (start, end, prot, file) in maps {
		match out.last_mut() {
			Some(last) if (last.1, last.2, last.3) == (start, prot, file) => last.1 = end,
			_ => out.push((start, end, prot, file)),
		}
	}
	out
}

/// The host's mappings in the guest's part of the address space, by access, but for the one the
/// translator executes its own code from there.
pub fn host_maps() -> Vec<Mapped> {
	let text = std::fs::read_to_string("/proc/self/maps").unwrap();
	merged(text.lines().filter(|line| !line.contains("swolesim-code")).map_while(|line| {
		let (range, rest) = line.split_once(' ').unwrap();
		let (start, end) = range.split_once('-').unwrap();
		let [start, end] = [start, end].map(|at| u64::from_str_radix(at, 16).unwrap());
		let bit = |at: usize, c, prot| if rest.as_bytes()[at] == c { prot } else { 0 };
		(start < HOST).then(|| {
			let prot = bit(0, b'r', libc::PROT_READ) | bit(1, b'w', libc::PROT_WRITE);
			// The kernel backs shared memory with files of its own.
			let file = rest.contains('/') && !rest.contains("/memfd:") && !rest.contains("/dev/zero");
			(start, end, prot | bit(2, b'x', libc::PROT_EXEC), file)
		})
	}))
}

/// What the host should show for `mem`: no guest page executes, and a page with live
/// translations is read-only until the guest writes it.
pub fn ledger(mem: &Mem) -> Vec<Mapped> {
	merged(mem.maps.iter().flat_map(|(&start, map)| {
		let prot = map.prot & (libc::PROT_READ | libc::PROT_WRITE);
		let file = map.file.is_some();
		let mut pieces = Vec::new();
		let mut at = start;
		for &page in mem.code_pages.range(start..map.end) {
			pieces.push((at, page, prot, file));
			pieces.push((page, page + PAGE, prot & !libc::PROT_WRITE, file));
			at = page + PAGE;
		}
		pieces.push((at, map.end, prot, file));
		pieces.into_iter().filter(|(start, end, ..)| start < end)
	}))
}

/// How a case ended other than by a failure.
#[derive(Debug)]
pub enum End {
	Finished,
	/// A loud refusal, which names what SwoleSim does not support.
	Refused,
	/// The guest died of this signal, as it would natively.
	Died,
}

/// Runs `per_iteration` cases for each configured iteration, each from its own seed in a forked
/// child, and passes what each logged to `seen`. Returns whether the run was at least as long as
/// the default, which is what a coverage check needs.
pub fn cases(
	per_iteration: usize,
	case: impl Fn(&mut Rng, &mut Log),
	mut seen: impl FnMut(&End, &str),
) -> bool {
	let seed = setting("SWOLESIM_ORACLE_SEED").unwrap_or(0x5357_4f4c_4553_494d);
	let iterations = setting("SWOLESIM_ORACLE_ITERS").map_or(DEFAULT_ITERS, |n| (n as usize).max(1));
	// SAFETY: a fresh descriptor this process owns.
	let mut log = unsafe {
		let fd = libc::memfd_create(c"swolesim-fuzz-log".as_ptr(), libc::MFD_CLOEXEC);
		assert!(fd >= 0, "cannot create the fuzz log");
		std::fs::File::from_raw_fd(fd)
	};
	// A refusal is a panic too, in a test. Only the last line says which a case's was.
	let hook = std::panic::take_hook();
	let panics = log.try_clone().unwrap();
	std::panic::set_hook(Box::new(move |info| {
		let _ = writeln!(&panics, "{info}");
	}));
	for n in 0..iterations * per_iteration {
		log.set_len(0).unwrap();
		log.rewind().unwrap();
		let ended = run(&case, Rng(seed.wrapping_add(n as u64)), &log);
		let mut text = String::new();
		log.rewind().unwrap();
		log.read_to_string(&mut text).unwrap();
		let ended = ended.and_then(|end| match end {
			End::Died if !text.contains("swole: SwoleSim's guest died of signal ") => {
				Err("died of a signal no guest took".to_owned())
			}
			end => Ok(end),
		});
		match ended {
			Ok(end) => seen(&end, &text),
			Err(why) => {
				std::panic::set_hook(hook);
				panic!("case {n} of seed {seed} {why}:\n{text}");
			}
		}
	}
	std::panic::set_hook(hook);
	iterations >= DEFAULT_ITERS
}

const FINISHED: i32 = 10;
const REFUSED: i32 = 11;
const PANICKED: i32 = 12;
const FAULTED: i32 = 13;

/// A fault in the translator itself. What kills a guest restores the default action first.
extern "C" fn faulted(signal: i32, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
	// SAFETY: one write of a stack buffer, and the exit, are async-signal-safe.
	unsafe {
		let mut line = *b"translator fault, signal 00 at 0x0000000000000000\n";
		line[25..27].copy_from_slice(&[b'0' + (signal / 10) as u8, b'0' + (signal % 10) as u8]);
		let addr = (*info).si_addr() as u64;
		for (i, digit) in line[33..49].iter_mut().enumerate() {
			*digit = b"0123456789abcdef"[(addr >> (60 - 4 * i)) as usize & 15];
		}
		libc::write(LOG.load(std::sync::atomic::Ordering::Relaxed), line.as_ptr().cast(), line.len());
		libc::_exit(FAULTED);
	}
}
static LOG: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

fn child(case: &impl Fn(&mut Rng, &mut Log), mut rng: Rng, log: &std::fs::File) -> i32 {
	LOG.store(log.as_raw_fd(), std::sync::atomic::Ordering::Relaxed);
	// SAFETY: the forked child's own signals and standard streams, which hostile guest writes reach.
	unsafe {
		let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
		for fd in 0..=2 {
			assert_eq!(libc::dup2(null, fd), fd);
		}
		libc::close(null);
		let mut action: libc::sigaction = std::mem::zeroed();
		action.sa_sigaction = faulted as *const () as usize;
		action.sa_flags = libc::SA_SIGINFO;
		for signal in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE] {
			assert_eq!(libc::sigaction(signal, &action, std::ptr::null_mut()), 0);
		}
	}
	let mut log = Log::to(log.try_clone().unwrap());
	match catch_unwind(AssertUnwindSafe(|| case(&mut rng, &mut log))) {
		Ok(()) => FINISHED,
		Err(payload) => {
			let message = payload.downcast_ref::<String>().map_or("", String::as_str);
			if message.starts_with("SwoleSim running guest: ") && message.contains("\nhint: ") {
				REFUSED
			} else {
				PANICKED
			}
		}
	}
}

fn run(case: &impl Fn(&mut Rng, &mut Log), rng: Rng, log: &std::fs::File) -> Result<End, String> {
	// SAFETY: the child runs its case on this thread's copy and exits without unwinding past it.
	let pid = unsafe { libc::fork() };
	assert!(pid >= 0, "cannot fork a fuzz case: {}", std::io::Error::last_os_error());
	if pid == 0 {
		let code = child(case, rng, log);
		// SAFETY: ends the child without running the parent's destructors.
		unsafe { libc::_exit(code) };
	}
	// SAFETY: waits for, and if need be kills, the child this thread just forked and has not reaped.
	let (status, usage, timely) = unsafe {
		let pidfd = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
		assert!(pidfd >= 0, "cannot watch a fuzz case: {}", std::io::Error::last_os_error());
		let pidfd = OwnedFd::from_raw_fd(pidfd);
		let mut poll = libc::pollfd {
			fd: pidfd.as_raw_fd(),
			events: libc::POLLIN,
			revents: 0,
		};
		let timely = libc::poll(&mut poll, 1, TIMEOUT_MS) == 1;
		if !timely {
			libc::kill(pid, libc::SIGKILL);
		}
		let (mut status, mut usage) = (0, std::mem::zeroed::<libc::rusage>());
		assert_eq!(libc::wait4(pid, &mut status, 0, &mut usage), pid);
		(status, usage, timely)
	};
	if !timely {
		return Err("hung".to_owned());
	}
	if usage.ru_maxrss > PEAK_KIB {
		return Err(format!("used {} KiB of host memory", usage.ru_maxrss));
	}
	if libc::WIFSIGNALED(status) {
		return Ok(End::Died);
	}
	match libc::WEXITSTATUS(status) {
		FINISHED => Ok(End::Finished),
		REFUSED => Ok(End::Refused),
		PANICKED => Err("panicked".to_owned()),
		FAULTED => Err("faulted the translator".to_owned()),
		// `signal::die`, for a signal whose default action does not end a process.
		code if code > 128 => Ok(End::Died),
		code => Err(format!("exited with {code}")),
	}
}
