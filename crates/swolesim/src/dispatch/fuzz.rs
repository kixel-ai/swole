//! Seeded sequences of guest syscalls with hostile pointers, lengths, descriptors, and ring
//! contents, on whatever address space and descriptor table the calls before them left.
//!
//! After each call the ledger of guest mappings must match what the host has mapped, page for page,
//! and no call may fault the translator, touch its memory, or return anything but a Linux result.
//! A guest that closes and unmaps everything must leave the host as it was before the guest began.

use std::collections::BTreeMap;

use super::*;
use crate::fuzzing::{End, Host, Log, Rng, cases, host_maps, isolated, ledger};

mod found;
mod stress;

const PAGE: u64 = guest_mem::PAGE;
const RW: i32 = libc::PROT_READ | libc::PROT_WRITE;
const ANON: u64 = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u64;
const EFAULT: i64 = -(libc::EFAULT as i64);

/// A `syscall; ret`, which the guest's handlers and its next instruction run.
#[cfg(target_arch = "x86_64")]
const CODE: &[u8] = &[0x0f, 0x05, 0xc3];
#[cfg(target_arch = "aarch64")]
const CODE: &[u8] = &[1, 0, 0, 0xd4, 0xc0, 3, 0x5f, 0xd6];

/// The guest's arena, one access to a page, so a buffer can cross from any into the next.
const PAGES: u64 = 12;
const SCRATCH: u64 = 0;
/// Where the scratch pages name a directory, after the file they start with.
const DIRECTORY: u64 = 0xf00;
const READONLY: u64 = 4;
const NONE: u64 = 5;
const WRITABLE_CODE: u64 = 6;
const EXECUTABLE: u64 = 7;
const HOLE: u64 = 8;
const WRITEONLY: u64 = 9;
/// The pages of a file that ends in its second.
const FILE_PAGES: u64 = 4;
const FILE_LEN: u64 = PAGE + 0x800;
const SIGNAL_STACK: u64 = 32 * PAGE;

/// A page of the host's that no guest address may reach.
const CANARY: u8 = 0xa5;

struct Uring {
	fd: u64,
	entries: u64,
	/// Where the guest mapped the rings and the submission entries.
	rings: u64,
	sqes: u64,
	/// The index array's offset in the rings, which `IORING_SETUP_NO_SQARRAY` leaves out.
	array: Option<u64>,
	tail: u32,
}

struct Guest<'a> {
	/// At one address, which its threads' states hold.
	d: Box<Dbt>,
	s: *mut State,
	rng: &'a mut Rng,
	log: &'a mut Log,
	arena: u64,
	file: u64,
	stack: u64,
	canary: u64,
	rings: Vec<Uring>,
	/// The UDP sockets, which alone take addresses and control data.
	datagrams: Vec<u64>,
	/// The bytes each writable code page held when it was last translated.
	translated: BTreeMap<u64, Vec<u8>>,
}

/// A thread's state, which lives as long as the process.
fn state() -> *mut State {
	#[cfg(target_arch = "x86_64")]
	let s = Box::leak(Box::new(
		memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap(),
	))
	.as_mut_ptr()
	.cast::<State>();
	#[cfg(target_arch = "aarch64")]
	let s = Box::into_raw(Box::new(State::default()));
	s
}

/// Registers the calling host thread, whose state is at `at`, as guest thread `tid`.
fn enroll(d: &mut Dbt, tid: u64, at: *mut State) {
	// SAFETY: fresh, zeroed state that only this thread refers to yet.
	let s = unsafe { &mut *at };
	s.tid = tid;
	s.altstack = [0, libc::SS_DISABLE as u64, 0];
	s.dbt = d;
	Dbt::reset_trace(s);
	d.threads.insert(tid, Thread::new(s, 0));
	d.unpark(s);
}

fn load_call(s: &mut State, nr: i64, a: [u64; 6]) {
	#[cfg(target_arch = "x86_64")]
	{
		s.gpr[reg::RAX] = nr as u64;
		for (at, arg) in [reg::RDI, reg::RSI, reg::RDX, 10, 8, 9].into_iter().zip(a) {
			s.gpr[at] = arg;
		}
	}
	#[cfg(target_arch = "aarch64")]
	{
		s.cpu.guest.x[8] = nr as u64;
		s.cpu.guest.x[..6].copy_from_slice(&a);
	}
}

fn bytes_of(words: &[u64]) -> Vec<u8> {
	words.iter().flat_map(|word| word.to_ne_bytes()).collect()
}

/// An IPv4 loopback address, as the kernel lays it out.
fn loopback(port: u16) -> [u8; 16] {
	let mut addr = [0; 16];
	addr[..2].copy_from_slice(&(libc::AF_INET as u16).to_ne_bytes());
	addr[2..4].copy_from_slice(&port.to_be_bytes());
	addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
	addr
}

impl<'a> Guest<'a> {
	/// A guest whose one thread is the calling one, with the host page at `canary` off limits, and
	/// the code cache it uses.
	fn new(file: &str, canary: u64, rng: &'a mut Rng, log: &'a mut Log) -> (Option<memmap2::MmapMut>, Self) {
		let (code, d) = test_dbt();
		let mut d = Box::new(d);
		log.take_stderr();
		let (tid, s) = (d.vpid(), state());
		enroll(&mut d, tid, s);
		let mut guest = Self {
			d,
			s,
			rng,
			log,
			arena: 0,
			file: 0,
			stack: 0,
			canary,
			rings: Vec::new(),
			datagrams: Vec::new(),
			translated: BTreeMap::new(),
		};
		guest.layout(file);
		(code, guest)
	}

	/// Closes and unmaps everything, which must leave the host as `before` the guest began.
	fn teardown(mut self, before: &Host, file: &str) {
		self.log.line(format_args!("teardown"));
		self.enter(libc::SYS_close_range, [0, u64::from(u32::MAX), 0, 0, 0, 0]);
		assert_eq!(self.d.fds.iter().count(), 0);
		assert_eq!(Host::now().fds, before.fds, "a closed descriptor is still open on the host");
		self.enter(libc::SYS_munmap, [0, 1 << 47, 0, 0, 0, 0]);
		assert!(self.d.mem.maps.is_empty());
		drop(self);
		assert_eq!(Host::now(), *before, "the guest left something behind");
		let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
		assert!(!maps.contains("swolesim-io-uring") && !maps.contains(file.trim_end_matches('\0')), "{maps}");
	}

	/// The dispatcher as the guest's syscall reaches it.
	fn enter(&mut self, nr: i64, a: [u64; 6]) -> Outcome {
		// SAFETY: this thread's state, which nothing else refers to.
		let s = unsafe { &mut *self.s };
		load_call(s, nr, a);
		let next = self.next();
		let outcome = syscall(&mut self.d, s, next);
		self.d.drop_translations();
		outcome
	}

	/// The instruction after the guest's syscall.
	fn next(&self) -> u64 {
		self.arena + EXECUTABLE * PAGE + state::SYSCALL_SIZE
	}

	/// A call the fixture depends on.
	fn must(&mut self, nr: i64, a: [u64; 6]) -> u64 {
		let Outcome::Return(ret) = self.enter(nr, a) else {
			panic!("the fixture's {} blocked", crate::syscall::describe(nr as u64))
		};
		assert!(ret >= 0, "the fixture's {} returned {ret}", crate::syscall::describe(nr as u64));
		ret as u64
	}

	/// Lays out an address space holding each kind of page a pointer can name.
	fn layout(&mut self, file: &str) {
		let whole = self.must(libc::SYS_mmap, [0, PAGES * PAGE, RW as u64, ANON, u64::MAX, 0]);
		self.arena = whole;
		for page in [WRITABLE_CODE, EXECUTABLE] {
			self.d.copy_to_guest(whole + page * PAGE, CODE).unwrap();
		}
		self.store(SCRATCH, 0, file.as_bytes());
		self.store(SCRATCH, DIRECTORY, b"/\0");
		for (page, prot) in [
			(READONLY, libc::PROT_READ),
			(NONE, libc::PROT_NONE),
			(WRITABLE_CODE, RW | libc::PROT_EXEC),
			(EXECUTABLE, libc::PROT_READ | libc::PROT_EXEC),
			(WRITEONLY, libc::PROT_WRITE),
		] {
			self.must(libc::SYS_mprotect, [whole + page * PAGE, PAGE, prot as u64, 0, 0, 0]);
		}
		self.must(libc::SYS_munmap, [whole + HOLE * PAGE, PAGE, 0, 0, 0, 0]);
		let fd = self.must(libc::SYS_openat, [libc::AT_FDCWD as u64, whole, libc::O_RDONLY as u64, 0, 0, 0]);
		let private = libc::MAP_PRIVATE as u64;
		self.file = self.must(libc::SYS_mmap, [0, FILE_PAGES * PAGE, RW as u64, private, fd, 0]);
		self.stack = self.must(libc::SYS_mmap, [0, SIGNAL_STACK, RW as u64, ANON, u64::MAX, 0]);
		self.d.mem.brk_start = state::BRK;
		self.d.mem.brk = state::BRK;
		self.must(libc::SYS_brk, [state::BRK + 2 * PAGE, 0, 0, 0, 0, 0]);
		self.reset_stack();
	}

	fn reset_stack(&mut self) {
		// SAFETY: this thread's state.
		unsafe { &mut *self.s }.set_sp(self.stack + SIGNAL_STACK - 256);
	}

	/// Writes into the arena as the guest's own instructions do, failing where they would fault.
	fn store(&mut self, page: u64, offset: u64, bytes: &[u8]) -> u64 {
		let at = self.arena + page * PAGE + offset;
		self.poke(at, bytes);
		at
	}

	fn poke(&mut self, at: u64, bytes: &[u8]) {
		let _ = self.d.copy_to_guest(at, bytes);
		self.d.drop_translations();
	}

	fn pointer(&mut self) -> u64 {
		let rng = &mut *self.rng;
		let base = match rng.below(20) {
			0..=9 => self.arena + rng.below(PAGES + 1) * PAGE,
			10 | 11 => self.file + rng.below(FILE_PAGES + 1) * PAGE,
			12 => state::BRK + rng.below(4) * PAGE,
			13 => self.stack + rng.pick(&[0, SIGNAL_STACK]),
			14 => self.canary,
			15 if !self.rings.is_empty() => {
				let ring = &self.rings[rng.below(self.rings.len() as u64) as usize];
				rng.pick(&[ring.rings, ring.sqes])
			}
			16 => return rng.pick(&[0, 1, 8, PAGE]),
			17 => return u64::MAX - rng.below(32),
			18 => return rng.pick(&[1 << 47, (1 << 47) - PAGE, 1 << 63, 0xffff_8000_0000_0000]) + rng.below(16),
			_ => return rng.next(),
		};
		match rng.below(6) {
			0..=2 => base,
			3 => base + 8 * rng.below(64),
			4 => base - 1 - rng.below(40),
			_ => base + rng.below(PAGE),
		}
	}

	fn length(&mut self) -> u64 {
		let rng = &mut *self.rng;
		match rng.below(12) {
			0..=4 => rng.below(80),
			5 => rng.pick(&[PAGE - 1, PAGE, PAGE + 1, 3 * PAGE]),
			6 => PAGE * rng.below(2 * PAGES),
			7 => 8,
			8 => rng.pick(&[u64::MAX, u64::MAX - PAGE + 1, i64::MAX as u64, i64::MAX as u64 + 1]),
			9 => rng.pick(&[i32::MAX as u64, 1 << 31, u32::MAX as u64, 1 << 32, 1 << 47]),
			_ => 1 + rng.below(PAGE),
		}
	}

	/// A buffer the call can use, most of the time.
	fn buffer(&mut self) -> (u64, u64) {
		if self.rng.one_in(3) {
			return (self.pointer(), self.length());
		}
		let at = self.rng.below(3 * PAGE);
		(self.arena + PAGE + at, self.rng.below(512))
	}

	/// Puts a structure the call reads in the arena, now and then across a page boundary.
	fn place(&mut self, bytes: &[u8]) -> u64 {
		if self.rng.one_in(24) {
			return self.pointer();
		}
		let end = if self.rng.one_in(12) {
			self.rng.pick(&[READONLY, NONE, WRITABLE_CODE]) * PAGE + self.rng.below(bytes.len() as u64 + 1)
		} else {
			READONLY * PAGE - self.rng.below(PAGE)
		};
		let at = self.arena + end - bytes.len() as u64;
		self.poke(at, bytes);
		at
	}

	fn words(&mut self, words: &[u64]) -> u64 {
		self.place(&bytes_of(words))
	}

	/// An open descriptor the call is for, since most others are refused, which ends the case.
	fn fd(&mut self, wanted: impl Fn(&fds::Entry) -> bool) -> u64 {
		let any = self.rng.one_in(300);
		let open: Vec<u64> = (self.d.fds.iter())
			.filter(|(_, entry)| any || wanted(entry))
			.map(|(fd, _)| fd as u64)
			.collect();
		if open.is_empty() || self.rng.one_in(20) {
			return self.rng.pick(&[u64::MAX, 77, 1023, 1024, i32::MAX as u64, 1 << 31]);
		}
		self.rng.pick(&open)
	}

	fn named(&mut self, names: &[&str]) -> u64 {
		self.fd(|entry| matches!(&entry.target, fds::Target::Reactor(file) if names.contains(&file.name())))
	}

	/// A socket to send or receive a message on, and whether it is a UDP one.
	fn socket(&mut self) -> (u64, bool) {
		if self.datagrams.is_empty() || self.rng.one_in(3) {
			let fd = self.named(&["socket", "socketpair"]);
			return (fd, self.datagrams.contains(&fd));
		}
		(self.rng.pick(&self.datagrams), true)
	}

	fn file(&mut self) -> u64 {
		self.fd(|entry| matches!(&entry.target, fds::Target::Host(_, fds::Object::File { .. })))
	}

	fn input(&mut self) -> u64 {
		self.fd(|entry| match &entry.target {
			fds::Target::Host(_, object) => matches!(object, fds::Object::File { .. } | fds::Object::Pipe(_)),
			fds::Target::Reactor(file) => !matches!(file.name(), "epoll" | "io_uring"),
			fds::Target::Forked(_) => false,
		})
	}

	fn output(&mut self) -> u64 {
		self.fd(|entry| match &entry.target {
			fds::Target::Host(_, object) => matches!(object, fds::Object::Stream(1 | 2) | fds::Object::Pipe(_)),
			fds::Target::Reactor(file) => matches!(file.name(), "eventfd" | "socketpair" | "socket"),
			fds::Target::Forked(_) => false,
		})
	}

	/// Maps the file where a later call's range spans it and something else: a page that can never
	/// be writable after one that is not yet, and sometimes one at the heap's top.
	fn entangle(&mut self) {
		let fd = self.must(libc::SYS_openat, [libc::AT_FDCWD as u64, self.arena, 0, 0, 0, 0]);
		let fixed = libc::MAP_FIXED as u64;
		let last = self.file + (FILE_PAGES - 1) * PAGE;
		let shared = libc::MAP_SHARED as u64 | fixed;
		self.must(libc::SYS_mprotect, [last - PAGE, PAGE, libc::PROT_READ as u64, 0, 0, 0]);
		self.must(libc::SYS_mmap, [last, PAGE, libc::PROT_READ as u64, shared, fd, 0]);
		if self.rng.one_in(3) {
			let private = libc::MAP_PRIVATE as u64 | fixed;
			self.must(libc::SYS_mmap, [state::BRK + PAGE, PAGE, RW as u64, private, fd, 0]);
		}
	}

	/// Opens one of each kind of file, so that even the first call finds what it is for.
	fn populate(&mut self) {
		let at = self.arena + 2 * PAGE;
		self.must(libc::SYS_eventfd2, [1, 0, 0, 0, 0, 0]);
		self.must(libc::SYS_epoll_create1, [0; 6]);
		self.must(libc::SYS_inotify_init1, [0; 6]);
		self.must(libc::SYS_pipe2, [at, 0, 0, 0, 0, 0]);
		self.must(libc::SYS_socketpair, [libc::AF_UNIX as u64, libc::SOCK_STREAM as u64, 0, at, 0, 0]);
		let pair = u64::from(self.d.read_guest::<u32>(at).unwrap());
		let flags = libc::SOCK_NONBLOCK as u64;
		let open = |guest: &mut Self, kind: i32, nr, port| {
			let fd = guest.must(libc::SYS_socket, [libc::AF_INET as u64, kind as u64 | flags, 0, 0, 0, 0]);
			guest.poke(at, &loopback(port));
			let Outcome::Return(ret) = guest.enter(nr, [fd, at, 16, 0, 0, 0]) else {
				panic!("a socket blocked")
			};
			assert!(ret == 0 || ret == -(libc::EINPROGRESS as i64), "a fixture's socket returned {ret}");
			fd
		};
		for nr in [libc::SYS_bind, libc::SYS_connect] {
			let fd = open(self, libc::SOCK_DGRAM, nr, 7000);
			self.datagrams.push(fd);
		}
		// Something to receive, here and on the socketpair.
		let sender = self.datagrams[1];
		for fd in [sender, sender, sender, pair] {
			self.must(libc::SYS_write, [fd, at, 24, 0, 0, 0]);
		}
		self.must(libc::SYS_openat, [libc::AT_FDCWD as u64, self.arena + DIRECTORY, 0, 0, 0, 0]);
		let listener = open(self, libc::SOCK_STREAM, libc::SYS_bind, 7001);
		self.must(libc::SYS_listen, [listener, 4, 0, 0, 0, 0]);
		for _ in 0..2 {
			open(self, libc::SOCK_STREAM, libc::SYS_connect, 7001);
		}
		// One connection is taken and one still waits, as a socket does for its address.
		self.must(libc::SYS_accept4, [listener, 0, 0, 0, 0, 0]);
		self.must(libc::SYS_socket, [libc::AF_INET as u64, libc::SOCK_STREAM as u64 | flags, 0, 0, 0, 0]);
		self.poke(at, &[0; 120]);
		let ring = self.must(libc::SYS_io_uring_setup, [8, at, 0, 0, 0, 0]);
		self.adopt(ring, 8, at);
	}

	fn vectors(&mut self) -> (u64, u64) {
		let count = self.rng.below(4);
		let mut words = Vec::new();
		for _ in 0..count {
			let (at, len) = self.buffer();
			words.extend([at, len]);
		}
		let at = self.words(&words);
		let count = if self.rng.one_in(24) {
			self.rng.pick(&[1024, 1025, 1 << 28, 1 << 60, u64::MAX])
		} else {
			count
		};
		(at, count)
	}

	fn port(&mut self) -> u16 {
		self.rng.pick(&[0, 7000, 7001, 7002, 7003])
	}

	fn message(&mut self, datagram: bool) -> u64 {
		let message = self.header(datagram);
		self.words(&message)
	}

	/// A `msghdr`: name, its length, vectors, their count, control, its length, and flags.
	fn header(&mut self, datagram: bool) -> [u64; 7] {
		let (iov, count) = self.vectors();
		if !datagram {
			return [0, 0, iov, count, 0, 0, 0];
		}
		let (name, size) = match self.rng.below(4) {
			0 => (0, 0),
			1 => {
				let (at, len) = self.buffer();
				(at, u64::from(len as u32))
			}
			_ => {
				let port = self.port();
				(self.place(&loopback(port)), 16)
			}
		};
		let (control, len) = match self.rng.below(4) {
			0 => self.buffer(),
			1 => {
				// A UDP_SEGMENT of a size that may or may not divide the payload.
				let size = self.rng.pick(&[0u64, 1, 16, 1200, 0xffff]);
				let header = [18, (libc::SOL_UDP as u64) | (libc::UDP_SEGMENT as u64) << 32, size];
				let len = self.rng.pick(&[24, 18, 16, 15, 0]);
				(self.words(&header), len)
			}
			_ => (0, 0),
		};
		[name, size, iov, count, control, len, 0]
	}

	fn timespec(&mut self) -> u64 {
		let spec = match self.rng.below(5) {
			0 => [0, 0],
			1 => [0, 1 + self.rng.below(1_000_000)],
			2 => [self.rng.pick(&[1, i64::MAX as u64, u64::MAX, 18_446_744_073]), 999_999_999],
			3 => [0, self.rng.pick(&[1_000_000_000, u64::MAX])],
			_ => return self.rng.pick(&[0, self.arena + NONE * PAGE]),
		};
		self.words(&spec)
	}

	fn call(&mut self) -> (i64, [u64; 6]) {
		let pick = self.rng.below(100);
		match pick {
			0..=27 => self.memory_call(),
			28..=47 => self.transfer_call(),
			48..=61 => self.descriptor_call(),
			62..=77 => self.socket_call(),
			78..=89 => self.signal_call(),
			_ => self.other_call(),
		}
	}

	/// A range of the guest's, or once in `wild` of anyone's.
	fn region(&mut self, wild: u64) -> (u64, u64) {
		let at = match self.rng.below(12) {
			_ if self.rng.one_in(2 * wild) => self.pointer(),
			_ if self.rng.one_in(2 * wild) => self
				.rng
				.pick(&[state::ANON, state::ANON_END, state::FILES, state::FILES_END, state::MAP32])
				.wrapping_sub(self.rng.below(3) * PAGE),
			0 | 1 => self.file + self.rng.below(FILE_PAGES) * PAGE,
			2 => state::BRK + self.rng.below(4) * PAGE,
			_ => self.arena + self.rng.below(2 * PAGES) * PAGE,
		};
		let len = if self.rng.one_in(8) {
			self.length()
		} else {
			PAGE * (1 + self.rng.below(5)) - self.rng.pick(&[0, 0, 0, 1])
		};
		(at, len)
	}

	fn access(&mut self) -> u64 {
		self.rng.pick(&[0, 1, 2, 3, 3, 3, 4, 5, 7, 7]) | self.rng.pick(&[0, 0, 0, 0, 0, 0, 8, 1 << 30, 1 << 40])
	}

	fn memory_call(&mut self) -> (i64, [u64; 6]) {
		let kind = self.rng.below(12);
		// What replaces a mapping is refused outside the guest's own.
		let (at, len) = self.region(if kind < 4 { 60 } else { 6 });
		match kind {
			0..=3 => {
				let fixed = self.rng.pick(&[0, 0, libc::MAP_FIXED, libc::MAP_FIXED, libc::MAP_FIXED_NOREPLACE]);
				let extra = self.rng.pick(&[
					0,
					0,
					0,
					libc::MAP_NORESERVE,
					libc::MAP_GROWSDOWN,
					libc::MAP_STACK,
					libc::MAP_LOCKED,
					libc::MAP_HUGETLB,
				]);
				let flags = (fixed | extra) as u64;
				if self.rng.one_in(3) {
					// A file page, or a private copy of one, over whatever lies there.
					let fd = self.fd(|entry| matches!(&entry.target, fds::Target::Host(_, fds::Object::File { .. })));
					let offset = self.rng.pick(&[0, 0, PAGE, 2 * PAGE, 1, 1 << 40, 1 << 63, u64::MAX - PAGE + 1]);
					let at = if self.rng.one_in(2) { self.file + self.rng.below(8) * PAGE } else { at };
					let (prot, kind) = self.rng.pick(&[
						(RW, libc::MAP_PRIVATE),
						(libc::PROT_READ, libc::MAP_PRIVATE),
						(libc::PROT_READ, libc::MAP_SHARED),
					]);
					return (libc::SYS_mmap, [at, len, prot as u64, flags | kind as u64, fd, offset]);
				}
				let kind = self.rng.pick(&[libc::MAP_PRIVATE, libc::MAP_PRIVATE, libc::MAP_SHARED, libc::MAP_TYPE]);
				let prot = self.access();
				(libc::SYS_mmap, [at, len, prot, flags | (kind | libc::MAP_ANONYMOUS) as u64, u64::MAX, 0])
			}
			4 => (libc::SYS_munmap, [at, len, 0, 0, 0, 0]),
			5 | 6 => {
				let prot = self.access();
				(libc::SYS_mprotect, [at, len, prot, 0, 0, 0])
			}
			7 | 8 => {
				// Whole mappings, since part of one is refused.
				let found = self.d.mem.find(at).map(|(start, map)| (start, map.end - start));
				let (old, old_len) = match found {
					Some(found) if !self.rng.one_in(60) => found,
					_ => (at, len),
				};
				let (to, new_len) = self.region(60);
				let flags = self.rng.pick(&[0, 1, 1, 1, 3, 3, 2]);
				(libc::SYS_mremap, [old, old_len, new_len, flags, to, 0])
			}
			9 => {
				let advice = self.rng.pick(&[
					libc::MADV_DONTNEED,
					libc::MADV_DONTNEED,
					libc::MADV_DONTFORK,
					libc::MADV_DOFORK,
					libc::MADV_HUGEPAGE,
					libc::MADV_WIPEONFORK,
					-1,
				]);
				(libc::SYS_madvise, [at, len, advice as u64, 0, 0, 0])
			}
			_ => {
				let to = match self.rng.below(8) {
					0 => 0,
					1 => self.rng.pick(&[u64::MAX, state::ENV, state::ENV - 1, state::BRK - 1, state::BRK]),
					_ => state::BRK + self.rng.below(6 * PAGE),
				};
				(libc::SYS_brk, [to, 0, 0, 0, 0, 0])
			}
		}
	}

	fn transfer_call(&mut self) -> (i64, [u64; 6]) {
		let (at, len) = self.buffer();
		let (iov, count) = self.vectors();
		let offset = self.rng.pick(&[0, 1, PAGE, i64::MAX as u64, 1 << 63, u64::MAX]);
		match self.rng.below(14) {
			0..=2 => (libc::SYS_read, [self.input(), at, len, 0, 0, 0]),
			3..=5 => {
				// Eight bytes is an eventfd's only write.
				let len = self.rng.pick(&[len, 8]);
				(libc::SYS_write, [self.output(), at, len, 0, 0, 0])
			}
			6 => {
				let fd = self.named(&["eventfd", "socketpair", "socket", "inotify"]);
				(libc::SYS_readv, [fd, iov, count, 0, 0, 0])
			}
			7 => (libc::SYS_writev, [self.output(), iov, count, 0, 0, 0]),
			8 => (libc::SYS_pread64, [self.file(), at, len, offset, 0, 0]),
			9 => {
				let whence = self.rng.below(4);
				(libc::SYS_lseek, [self.file(), offset, whence, 0, 0, 0])
			}
			10 => {
				(libc::SYS_getdents64, [self.file(), at, len, 0, 0, 0])
			}
			11 => (libc::SYS_getrandom, [at, len.min(1 << 20), 0, 0, 0, 0]),
			12 => {
				let (fd, datagram) = self.socket();
				let flags = self.rng.pick(&[0, libc::MSG_DONTWAIT, libc::MSG_TRUNC]) as u64;
				let (flags, name) = match datagram {
					false => (0, 0),
					true if self.rng.one_in(2) => (flags, self.pointer()),
					true => (flags, 0),
				};
				let size = self.words(&[16]);
				(libc::SYS_recvfrom, [fd, at, len, flags, name, size])
			}
			_ => (libc::SYS_getcwd, [at, len, 0, 0, 0, 0]),
		}
	}

	fn descriptor_call(&mut self) -> (i64, [u64; 6]) {
		let any = self.fd(|_| true);
		let (at, _) = self.buffer();
		let flag = self.rng.pick(&[0, 0, libc::O_CLOEXEC, libc::O_NONBLOCK, libc::O_NONBLOCK | libc::O_CLOEXEC]) as u64;
		match self.rng.below(18) {
			0 => (libc::SYS_eventfd2, [self.rng.pick(&[0, 1, u64::MAX]), flag | self.rng.below(2), 0, 0, 0, 0]),
			1 => (libc::SYS_epoll_create1, [flag & libc::O_CLOEXEC as u64, 0, 0, 0, 0, 0]),
			2 => {
				let pair = self.rng.pick(&[libc::SOCK_STREAM as u64 | flag, libc::SOCK_SEQPACKET as u64]);
				(libc::SYS_socketpair, [libc::AF_UNIX as u64, pair, 0, at, 0, 0])
			}
			3 => (libc::SYS_pipe2, [at, flag & libc::O_CLOEXEC as u64, 0, 0, 0, 0]),
			4 => (libc::SYS_inotify_init1, [flag, 0, 0, 0, 0, 0]),
			5 => {
				let kind = self.rng.pick(&[libc::SOCK_STREAM, libc::SOCK_DGRAM, libc::SOCK_DGRAM]) as u64;
				(libc::SYS_socket, [libc::AF_INET as u64, kind | flag, 0, 0, 0, 0])
			}
			6 => (libc::SYS_close, [any, 0, 0, 0, 0, 0]),
			7 => (libc::SYS_dup, [any, 0, 0, 0, 0, 0]),
			8 => {
				let to = self.fd(|_| true);
				(libc::SYS_dup3, [any, to, self.rng.pick(&[0, libc::O_CLOEXEC as u64, 1]), 0, 0, 0])
			}
			9 | 10 => {
				let op = self.rng.pick(&[
					libc::F_DUPFD,
					libc::F_DUPFD_CLOEXEC,
					libc::F_GETFD,
					libc::F_SETFD,
					libc::F_GETFL,
					libc::F_GETFL,
				]);
				let arg = self.rng.pick(&[0, 1, 9, 1023, 1024, u64::MAX, i32::MAX as u64]);
				(libc::SYS_fcntl, [any, op as u64, arg, 0, 0, 0])
			}
			11 => {
				let (request, fd) = if self.rng.one_in(2) {
					(libc::TIOCGWINSZ, any)
				} else {
					(libc::FIONBIO, self.named(&["eventfd", "socketpair", "socket", "inotify"]))
				};
				(libc::SYS_ioctl, [fd, request, at, 0, 0, 0])
			}
			12 | 13 => {
				let ep = self.named(&["epoll"]);
				let fd = self.named(&["eventfd", "socketpair", "socket", "inotify"]);
				let op = self.rng.below(5);
				let events = self.rng.pick(&[1, 4, 5, 0x8000_0005, 0x4000_0005, 0x2001]);
				let data = self.rng.next();
				let event = self.words(&[events | data << 32, data >> 32]);
				(libc::SYS_epoll_ctl, [ep, op, fd, event, 0, 0])
			}
			14 | 15 => {
				let ep = self.named(&["epoll"]);
				let max = self.rng.pick(&[1, 2, 8, 0, u64::MAX, i32::MAX as u64]);
				let mask = if self.rng.one_in(4) { self.pointer() } else { 0 };
				let timeout = self.rng.pick(&[0, 1, 1000, i32::MAX as u64]);
				(libc::SYS_epoll_pwait, [ep, at, max, timeout, mask, self.rng.pick(&[8, 8, 8, 128])])
			}
			16 => {
				let mut fds = Vec::new();
				let count = self.rng.below(4);
				for _ in 0..count {
					let fd = self.fd(|entry| {
						matches!(&entry.target, fds::Target::Host(_, fds::Object::Pipe(_)))
							|| matches!(&entry.target, fds::Target::Reactor(file) if !matches!(file.name(), "epoll" | "io_uring"))
					});
					fds.push(fd & 0xffff_ffff | self.rng.below(8) << 32);
				}
				let list = self.words(&fds);
				let timeout = self.timespec();
				let mask = if self.rng.one_in(4) { self.pointer() } else { 0 };
				(libc::SYS_ppoll, [list, count, timeout, mask, 8, 0])
			}
			_ => {
				let first = self.rng.pick(&[3, 20, 0, u64::from(u32::MAX)]);
				let last = self.rng.pick(&[first, first + 2, u64::from(u32::MAX)]);
				(libc::SYS_close_range, [first, last, self.rng.pick(&[0, 4, 4]), 0, 0, 0])
			}
		}
	}

	fn socket_call(&mut self) -> (i64, [u64; 6]) {
		if self.rng.one_in(2) {
			return self.uring_call();
		}
		let (fd, datagram) = self.socket();
		let (inet, port) = (self.named(&["socket"]), self.port());
		let address = self.place(&loopback(port));
		let (at, len) = self.buffer();
		let flags = self.rng.pick(&[0, libc::MSG_DONTWAIT, libc::MSG_DONTWAIT, libc::MSG_NOSIGNAL]) as u64;
		match self.rng.below(16) {
			0 | 1 => (libc::SYS_bind, [inet, address, 16, 0, 0, 0]),
			2 | 3 => (libc::SYS_connect, [inet, address, 16, 0, 0, 0]),
			4 => (libc::SYS_listen, [inet, self.rng.pick(&[0, 1, u64::MAX]), 0, 0, 0, 0]),
			5 => {
				let size = self.words(&[self.arena & 0xffff]);
				(libc::SYS_accept4, [inet, self.rng.pick(&[0, at]), size, self.rng.pick(&[0, 0x800, 1]), 0, 0])
			}
			6 | 7 => {
				let to = if datagram { self.rng.pick(&[0, address]) } else { 0 };
				(libc::SYS_sendto, [fd, at, len, flags, to, if to == 0 { 0 } else { 16 }])
			},
			8 => {
				let message = self.message(datagram);
				(libc::SYS_sendmsg, [fd, message, flags, 0, 0, 0])
			}
			9 => {
				let message = self.message(datagram);
				(libc::SYS_recvmsg, [fd, message, flags, 0, 0, 0])
			}
			10 => {
				let mut batch = Vec::new();
				let count = 1 + self.rng.below(3);
				for _ in 0..count {
					batch.extend(self.header(datagram));
					batch.push(0);
				}
				let batch = self.words(&batch);
				let call = self.rng.pick(&[libc::SYS_sendmmsg, libc::SYS_recvmmsg]);
				let count = self.rng.pick(&[count, count + 1, u64::MAX]);
				(call, [fd, batch, count, flags, 0, 0])
			}
			11 => {
				let word = self.rng.pick(&[0, 4, 16, 28, u32::MAX as u64]);
				let size = self.words(&[word]);
				(self.rng.pick(&[libc::SYS_getsockname, libc::SYS_getpeername]), [inet, at, size, 0, 0, 0])
			}
			12 => {
				let fd = self.named(&["socket", "socketpair"]);
				(libc::SYS_shutdown, [fd, self.rng.below(4), 0, 0, 0, 0])
			}
			13 | 14 => {
				let (level, option) = self.sockopt(false);
				let word = self.rng.pick(&[0, 1, 1200, 1 << 16, 1 << 31, u32::MAX as u64]);
				let value = self.words(&[word]);
				let len = self.rng.pick(&[4, 4, 4, 8, 1, 0, u64::MAX]);
				(libc::SYS_setsockopt, [inet, level, option, value, len, 0])
			}
			_ => {
				let (level, option) = self.sockopt(true);
				let word = self.rng.pick(&[0, 1, 4, 104, 1 << 31, u32::MAX as u64]);
				let size = self.words(&[word]);
				(libc::SYS_getsockopt, [inet, level, option, at, size, 0])
			}
		}
	}

	fn sockopt(&mut self, read: bool) -> (u64, u64) {
		if read && self.rng.one_in(3) {
			return (libc::SOL_SOCKET as u64, self.rng.pick(&[libc::SO_TYPE, libc::SO_ERROR]) as u64);
		}
		let (level, option) = self.rng.pick(&[
			(libc::SOL_SOCKET, libc::SO_REUSEADDR),
			(libc::SOL_SOCKET, libc::SO_RCVBUF),
			(libc::SOL_SOCKET, libc::SO_TIMESTAMPNS),
			(libc::IPPROTO_IP, libc::IP_PKTINFO),
			(libc::IPPROTO_IP, libc::IP_RECVTOS),
			(libc::IPPROTO_IP, libc::IP_TOS),
			(libc::SOL_UDP, libc::UDP_GRO),
			(libc::SOL_UDP, libc::UDP_SEGMENT),
		]);
		(level as u64, option as u64)
	}

	fn uring_call(&mut self) -> (i64, [u64; 6]) {
		if self.rings.is_empty() || self.rng.one_in(10) {
			let entries = self.rng.pick(&[1, 2, 4, 8, 8, 0, 32769, u64::from(u32::MAX)]);
			let setup = self.rng.pick(&[0, 0, 1 << 3, 1 << 4, 1 << 16, 1 << 9, 1 << 13]);
			let completions = self.rng.pick(&[0, 1, 8, 64, u64::from(u32::MAX)]);
			let mut params = [0; 15];
			params[0] = completions << 32;
			params[1] = setup;
			let params = self.words(&params);
			return (libc::SYS_io_uring_setup, [entries, params, 0, 0, 0, 0]);
		}
		let index = self.rng.below(self.rings.len() as u64) as usize;
		let fd = self.rings[index].fd;
		if self.rng.one_in(6) {
			let entries = self.rng.pick(&[1, 2, 8, 3, 0, 1 << 15, 1 << 16]);
			let at = self.rng.pick(&[self.arena + 2 * PAGE, self.arena + 2 * PAGE, self.arena + NONE * PAGE, 8]);
			let group = self.rng.below(2);
			let op = self.rng.pick(&[22, 22, 22, 23]);
			let registration = self.words(&[at, entries | group << 32, 0, 0, 0]);
			return (libc::SYS_io_uring_register, [fd, op, registration, self.rng.pick(&[1, 1, 1, 0]), 0, 0]);
		}
		let count = 1 + self.rng.below(4);
		for _ in 0..count {
			self.queue(index);
		}
		self.scribble(index);
		let flags = self.rng.pick(&[0, 0, 1, 1, 1 | 1 << 3, 1 << 5]);
		let least = self.rng.pick(&[0, 1, 1, u64::MAX]);
		let (arg, size) = if flags & 1 << 3 != 0 {
			let timeout = self.timespec();
			let mask = if self.rng.one_in(4) { self.pointer() } else { 0 };
			(self.words(&[mask, 8, timeout]), self.rng.pick(&[24, 24, 24, 8]))
		} else if self.rng.one_in(8) {
			(self.pointer(), 8)
		} else {
			(0, 8)
		};
		let count = self.rng.pick(&[count, count, count + 1, u64::MAX]);
		(libc::SYS_io_uring_enter, [fd, count, least, flags, arg, size])
	}

	/// Queues one request through the guest's own mapping of the rings, as a guest does.
	fn queue(&mut self, index: usize) {
		let opcode = self.rng.pick(&[0, 9, 9, 10, 10, 10, 14, 51, 51]);
		let opcode = if self.rng.one_in(64) { self.rng.below(256) } else { opcode };
		let (mut flags, mut priority, mut fd, mut op_flags, mut offset, mut addr3) = (0, 0, 0, 0, 0, 0);
		let mut addr = self.pointer();
		let user_data = self.rng.below(4);
		match opcode {
			9 | 10 => {
				let datagram;
				(fd, datagram) = self.socket();
				addr = self.message(datagram);
				op_flags = self.rng.pick(&[0, 0, libc::MSG_DONTWAIT as u64]);
				if opcode == 10 && datagram && self.rng.one_in(2) {
					(flags, priority) = (1 << 5, 1 << 1);
					op_flags = self.rng.pick(&[0, libc::MSG_TRUNC as u64]);
					// Only the template's lengths count, and a hostile one reserves too much room.
					let name = self.rng.pick(&[0, 16, 28, u64::from(u32::MAX)]);
					let control = self.rng.pick(&[0, 24, 64, u64::from(u32::MAX), 1 << 32]);
					addr = self.words(&[0, name, 0, 0, 0, control, 0]);
					self.provide();
				}
			}
			14 => {
				addr = self.rng.below(4);
				op_flags = self.rng.pick(&[0, 1, 1 << 4]);
			}
			51 => {
				fd = 2 | self.rng.pick(&[0, 128]);
				addr = self.arena + 8 * self.rng.below(8);
				offset = self.d.read_guest::<u32>(addr).map_or(0, u64::from);
				addr3 = self.rng.pick(&[u64::from(u32::MAX), 1, 0, 1 << 32]);
				if self.rng.one_in(4) {
					addr = self.pointer();
				}
			}
			_ => {}
		}
		let (fd, op_flags) = (fd & 0xffff_ffff, op_flags & 0xffff_ffff);
		let sqe = [
			opcode | flags << 8 | priority << 16 | fd << 32,
			offset,
			addr,
			op_flags << 32,
			user_data,
			self.rng.below(2),
			addr3,
			0,
		];
		let ring = &self.rings[index];
		let slot = u64::from(ring.tail) & (ring.entries - 1);
		let (sqes, rings, array) = (ring.sqes, ring.rings, ring.array);
		self.poke(sqes + 64 * slot, &bytes_of(&sqe));
		if let Some(array) = array {
			let index = if self.rng.one_in(24) { self.rng.next() as u32 } else { slot as u32 };
			self.poke(rings + array + 4 * slot, &index.to_ne_bytes());
		}
		let ring = &mut self.rings[index];
		ring.tail = ring.tail.wrapping_add(1);
		let tail = ring.tail;
		self.poke(rings + 4, &tail.to_ne_bytes());
	}

	/// Fills the provided-buffer ring the registrations name, its tail over the first entry's end.
	fn provide(&mut self) {
		let at = self.arena + 2 * PAGE;
		let mut entries = Vec::new();
		for bid in 0..4 {
			let (buffer, len) = self.buffer();
			entries.extend([buffer, len & 0xffff_ffff | bid << 32]);
		}
		self.poke(at, &bytes_of(&entries));
		let tail = self.rng.pick(&[1u16, 2, 4, 9, u16::MAX]);
		self.poke(at + 14, &tail.to_ne_bytes());
	}

	/// Overwrites ring words only a well-behaved guest would leave to the kernel.
	fn scribble(&mut self, index: usize) {
		let rings = self.rings[index].rings;
		if self.rng.one_in(3) {
			// Reap everything posted.
			if let Ok(tail) = self.d.read_guest::<u32>(rings + 12) {
				self.poke(rings + 8, &tail.to_ne_bytes());
			}
		}
		if self.rng.one_in(10) {
			let word = self.rng.below(16) * 4;
			let value = self.rng.pick(&[0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX]);
			self.poke(rings + word, &value.to_ne_bytes());
		}
	}

	fn signal_call(&mut self) -> (i64, [u64; 6]) {
		let signal = match self.rng.below(8) {
			0 => self.rng.pick(&[0, 9, 19, 65, u64::MAX, 1 << 32]),
			1 => 1 + self.rng.below(63),
			_ => self.rng.pick(&[libc::SIGUSR1, libc::SIGUSR2, libc::SIGCHLD, libc::SIGSEGV]) as u64,
		};
		let (at, _) = self.buffer();
		let old = if self.rng.one_in(2) { 0 } else { at };
		match self.rng.below(12) {
			0..=3 => {
				let handler = self.rng.pick(&[0, 1, self.arena + EXECUTABLE * PAGE, self.arena + WRITABLE_CODE * PAGE]);
				let handler = if self.rng.one_in(16) { self.pointer() } else { handler };
				let flags = self.rng.pick(&[0, libc::SA_RESTART, libc::SA_ONSTACK, libc::SA_RESETHAND, libc::SA_NODEFER]);
				let mask = self.rng.pick(&[0, u64::MAX]);
				let action = self.words(&[
					handler,
					flags as u64 | 0x0400_0000,
					self.arena + EXECUTABLE * PAGE,
					mask,
				]);
				(libc::SYS_rt_sigaction, [signal, action, old, self.rng.pick(&[8, 8, 8, 8, 8, 16]), 0, 0])
			}
			4..=6 => {
				let word = self.rng.pick(&[0, u64::MAX, signal::bit(libc::SIGUSR1)]);
				let set = self.words(&[word]);
				(libc::SYS_rt_sigprocmask, [self.rng.below(4), set, old, 8, 0, 0])
			}
			7 | 8 => {
				let size = self.rng.pick(&[16 * PAGE, libc::MINSIGSTKSZ as u64, 1, u64::MAX]);
				let base = self.rng.pick(&[self.stack, self.stack, self.arena]);
				let flags = self.rng.pick(&[0, 0, 2, 1 << 31, 1, 4]);
				let new = self.words(&[base, flags, size]);
				(libc::SYS_sigaltstack, [self.rng.pick(&[new, new, 0]), old, 0, 0, 0, 0])
			}
			9 => (libc::SYS_kill, [self.d.vpid(), signal, 0, 0, 0, 0]),
			10 => (libc::SYS_tgkill, [self.d.vpid(), self.rng.pick(&[self.d.vpid(), 1]), signal, 0, 0, 0]),
			_ => {
				// Mostly a frame the last delivery built, and sometimes whatever is there.
				let sp = if self.rng.one_in(4) { self.pointer() } else { self.stack + SIGNAL_STACK - 0x2000 };
				// SAFETY: this thread's state.
				unsafe { &mut *self.s }.set_sp(sp);
				(libc::SYS_rt_sigreturn, [0; 6])
			}
		}
	}

	fn other_call(&mut self) -> (i64, [u64; 6]) {
		let (at, len) = self.buffer();
		match self.rng.below(14) {
			0..=4 => {
				let word = self.arena + 4 * self.rng.below(64);
				let word = if self.rng.one_in(5) { self.pointer() } else { word };
				let value = self.d.read_guest::<u32>(word).map_or(0, u64::from);
				let value = self.rng.pick(&[value, value, value + 1]);
				let op = self.rng.pick(&[
					libc::FUTEX_WAIT,
					libc::FUTEX_WAIT,
					libc::FUTEX_WAIT_BITSET,
					libc::FUTEX_WAKE,
					libc::FUTEX_WAKE_BITSET,
					libc::FUTEX_REQUEUE,
					libc::FUTEX_CMP_REQUEUE,
					libc::FUTEX_WAKE_OP,
				]) | self.rng.pick(&[0, libc::FUTEX_PRIVATE_FLAG]);
				let timeout = self.timespec();
				(libc::SYS_futex, [word, op as u64, value, timeout, at, self.rng.pick(&[0, 1, u64::from(u32::MAX)])])
			}
			5 => {
				let option = self.rng.pick(&[libc::PR_SET_NAME, libc::PR_SET_MM, libc::PR_SET_VMA]) as u64;
				(libc::SYS_prctl, [option, 0, at, len, 0, 0])
			}
			6 => (libc::SYS_clock_gettime, [self.rng.below(12), at, 0, 0, 0, 0]),
			7 => {
				let timeout = self.timespec();
				(libc::SYS_clock_nanosleep, [1, self.rng.below(3), timeout, 0, 0, 0])
			}
			8 => {
				let word = self.rng.pick(&[1024, 2048, 4096, 8192]);
				let new = self.words(&[word, 4096]);
				let resource = self.rng.pick(&[libc::RLIMIT_NOFILE, libc::RLIMIT_NOFILE, libc::RLIMIT_STACK]) as u64;
				(libc::SYS_prlimit64, [0, resource, self.rng.pick(&[0, new]), at, 0, 0])
			}
			9 => (libc::SYS_sched_getaffinity, [0, len, at, 0, 0, 0]),
			10 => (libc::SYS_gettimeofday, [at, self.rng.pick(&[0, at]), 0, 0, 0, 0]),
			11 => {
				let path = self.rng.pick(&[self.arena, self.arena, self.arena + DIRECTORY, at]);
				let flags = self.rng.pick(&[libc::O_RDONLY, libc::O_CLOEXEC, libc::O_DIRECTORY]) as u64;
				(libc::SYS_openat, [libc::AT_FDCWD as u64, path, flags, 0, 0, 0])
			}
			12 => {
				let path = self.rng.pick(&[self.arena, self.arena, self.arena + NONE * PAGE - 3]);
				(libc::SYS_newfstatat, [libc::AT_FDCWD as u64, path, at, 0, 0, 0])
			}
			_ => (libc::SYS_sysinfo, [at, 0, 0, 0, 0, 0]),
		}
	}

	/// Maps the rings a setup made, as liburing does.
	fn adopt(&mut self, fd: u64, entries: u64, params: u64) {
		let Ok(params) = self.d.read_guest::<[u32; 30]>(params) else {
			return;
		};
		let array = (params[16] != 0).then_some(u64::from(params[16]));
		let rings = (64 + 16 * u64::from(params[1]) + 4 * u64::from(params[0])).next_multiple_of(PAGE);
		let rings = if array.is_some() { rings } else { (64 + 16 * u64::from(params[1])).next_multiple_of(PAGE) };
		let sqes = (64 * u64::from(params[0])).next_multiple_of(PAGE);
		assert!(u64::from(params[0]) >= entries.min(32768), "a ring smaller than asked");
		let map = |guest: &mut Self, len, offset| {
			guest.enter(libc::SYS_mmap, [0, len, RW as u64, libc::MAP_SHARED as u64, fd, offset])
		};
		let (Outcome::Return(rings), Outcome::Return(sqes)) =
			(map(self, rings, 0), map(self, sqes, 0x1000_0000))
		else {
			unreachable!("mmap never blocks")
		};
		if rings > 0 && sqes > 0 {
			self.rings.push(Uring {
				fd,
				entries: u64::from(params[0]),
				rings: rings as u64,
				sqes: sqes as u64,
				array,
				tail: 0,
			});
		}
	}

	/// One call, settled as the dispatcher settles it, or ended by a signal if it would wait.
	fn step(&mut self) {
		let (nr, a) = self.call();
		let name = crate::syscall::describe(nr as u64);
		self.log.line(format_args!("{name} {a:x?}"));
		let outcome = self.enter(nr, a);
		// SAFETY: this thread's state.
		let s = unsafe { &mut *self.s };
		let next = self.next();
		match outcome {
			Outcome::Return(ret) => {
				self.log.line(format_args!("= {ret:#x}"));
				assert!(ret >= -4095, "{name} returned no Linux result");
				if nr == libc::SYS_io_uring_setup && ret >= 0 {
					self.adopt(ret as u64, a[0], a[1]);
				}
				if nr == libc::SYS_socket && ret >= 0 && a[1] as i32 & 0xf == libc::SOCK_DGRAM {
					self.datagrams.push(ret as u64);
				}
				if self.rng.one_in(3) {
					returned(&mut self.d, s, ret, next);
				}
			}
			Outcome::Jump(at) => {
				self.log.line(format_args!("-> {at:#x}"));
				self.d.go(s, at);
			}
			Outcome::Block(blocked) => {
				self.log.line(format_args!("blocked"));
				self.interrupt(s, blocked);
			}
			Outcome::Exit(_) => unreachable!("no call here ends a thread"),
		}
		self.reset_stack();
		if [libc::SYS_mmap, libc::SYS_munmap, libc::SYS_mremap, libc::SYS_mprotect, libc::SYS_brk, libc::SYS_madvise]
			.contains(&nr)
		{
			self.check();
		}
		self.fresh();
	}

	/// Ends a wait with a signal, whose handler runs or whose call restarts.
	fn interrupt(&mut self, s: &mut State, blocked: Blocked) {
		// A deadline passes at once, and everything else waits for what no other thread will do.
		let step = match blocked {
			blocked @ Blocked::Yield { .. } => unblocked(&mut self.d, s, blocked, 0),
			blocked => {
				let flags = self.rng.pick(&[0, libc::SA_RESTART]) as u64 | 0x0400_0000;
				let handler = self.arena + EXECUTABLE * PAGE;
				self.d.sigactions[libc::SIGUSR1 as usize - 1] = [handler, flags, handler, 0];
				s.sigmask &= !signal::bit(libc::SIGUSR1);
				s.pending |= signal::bit(libc::SIGUSR1);
				match sleep(&mut self.d, s, blocked) {
					Err(step) => step,
					Ok(_) => panic!("a pending signal let a wait sleep"),
				}
			}
		};
		assert!(matches!(step, Step::Resume), "an interrupted call neither returned nor restarted");
		s.sigmask = 0;
	}

	fn check(&mut self) {
		assert_eq!(host_maps(), ledger(&self.d.mem), "the ledger and the host disagree");
		if self.canary != 0 {
			// SAFETY: the canary is this test's own live page.
			let canary = unsafe { std::slice::from_raw_parts(self.canary as *const u8, PAGE as usize) };
			assert!(canary == [CANARY; PAGE as usize], "a call wrote the translator's memory");
		}
		self.fresh();
	}

	/// Checks that each page with live translations still holds what they were made from.
	fn fresh(&mut self) {
		let held = |page: u64| {
			// SAFETY: a mapped guest page, which the ledger says is readable.
			unsafe { std::slice::from_raw_parts(page as *const u8, PAGE as usize) }.to_vec()
		};
		self.translated.retain(|page, _| self.d.mem.code_pages.contains(page));
		for &page in &self.d.mem.code_pages {
			let now = held(page);
			let then = self.translated.entry(page).or_insert_with(|| now.clone());
			assert!(*then == now, "stale translations of page {page:#x}");
		}
	}

	/// Keeps a translation of writable code live, so a call that writes there must drop it.
	fn translate(&mut self) {
		let at = self.arena + WRITABLE_CODE * PAGE;
		let prot = libc::PROT_READ | libc::PROT_EXEC;
		if self.d.mem.covers_prot(at, at + PAGE, prot | libc::PROT_WRITE) && self.rng.one_in(3) {
			self.poke(at, CODE);
		}
		if self.d.mem.covers_prot(at, at + PAGE, prot) && self.d.mem.read_guest(at, CODE.len() as u64) == Ok(CODE) {
			#[cfg(target_arch = "x86_64")]
			// SAFETY: this thread's state.
			self.d.code_for(unsafe { &mut *self.s }, at);
			#[cfg(target_arch = "aarch64")]
			if !self.d.jit.blocks.contains_key(&at) {
				self.d.translate(at);
			}
		}
	}
}

fn case(file: &str, steps: u64, rng: &mut Rng, log: &mut Log) {
	let mut canary = memmap2::MmapMut::map_anon(PAGE as usize).unwrap();
	canary.fill(CANARY);
	let before = Host::now();
	let (_code, mut guest) = Guest::new(file, canary.as_ptr() as u64, rng, log);
	guest.populate();
	guest.entangle();
	for _ in 0..1 + guest.rng.below(steps) {
		guest.translate();
		guest.fresh();
		guest.step();
	}
	guest.check();
	guest.teardown(&before, file);
}

#[test]
fn hostile_syscalls_keep_the_guest_contained() {
	isolated(|| {
		let path = std::env::temp_dir().join(format!("swolesim-syscall-fuzz-{}", std::process::id()));
		std::fs::write(&path, vec![b'f'; FILE_LEN as usize]).unwrap();
		let file = format!("{}\0", path.to_str().unwrap());
		// How many calls of each kind passed and failed.
		let mut succeeded = BTreeMap::<String, [usize; 2]>::new();
		let mut ends = [0usize; 3];
		let whole = cases(
			8,
			|rng, log| case(&file, 48, rng, log),
			|end, text| {
				ends[match end {
					End::Finished => 0,
					End::Refused => 1,
					End::Died => 2,
				}] += 1;
				let mut call = "";
				for line in text.lines() {
					if line == "blocked" {
						succeeded.entry(call.to_owned()).or_default()[0] += 1;
					} else if let Some(ret) = line.strip_prefix("= ") {
						let failed = ret.len() == 18 && ret.starts_with("0xffff");
						succeeded.entry(call.to_owned()).or_default()[usize::from(failed)] += 1;
					} else if let Some((name, _)) = line.split_once(" [") {
						call = name;
					}
				}
			},
		);
		std::fs::remove_file(&path).unwrap();
		if whole {
			assert!(ends.iter().all(|&n| n > 0), "finished, refused, and died: {ends:?}");
			let kinds = succeeded.values().filter(|[passed, _]| *passed > 0).count();
			assert!(kinds > 50, "only {kinds} kinds of call succeeded: {succeeded:?}");
		}
	});
}
