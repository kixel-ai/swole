//! Guest threads blocked in emulated calls while another forks, closes the files they wait on, and
//! signals them, and while the host interrupts every one of them.
//!
//! The host schedules the threads, so a seed fixes what each asks for but not how they interleave:
//! every check holds for any order.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const PEERS: u64 = 3;
/// What an interrupted call that a handler's `SA_RESTART` repeats reports here instead.
const RESTARTED: i64 = -512;
/// Peers' buffers, futex word, and the main thread's own, apart in the scratch pages.
const WORD: u64 = 0xff0;
const STATUS: u64 = PAGE;
const TABLE: u64 = PAGE + 0x100;

/// What the peers share beside the dispatcher, which they only use under its lock.
struct Shared {
	arena: u64,
	stacks: u64,
	pipe: [u64; 2],
	event: u64,
	epoll: u64,
	stop: AtomicBool,
}

/// Makes a call from the thread at `at` as its guest code would, waiting without the lock if it
/// blocks, and returning from every handler a signal runs meanwhile.
///
/// # Safety
///
/// `at` is the calling host thread's enrolled state, and the caller holds the lock.
unsafe fn call(at: *mut State, nr: i64, a: [u64; 6], next: u64) -> i64 {
	// SAFETY: as the caller promises, each time the lock was let go and taken again too.
	let held = || unsafe { (&mut *(*at).dbt, &mut *at) };
	let (d, s) = held();
	let sp = s.sp();
	load_call(s, nr, a);
	let step = service(d, s, next);
	assert!(!complete(at, step), "a call ended its thread");
	let (d, s) = held();
	let mut resumed = next;
	while s.sp() != sp {
		// The handler returns: on x86-64 by popping the restorer's address first.
		#[cfg(target_arch = "x86_64")]
		s.set_sp(s.sp() + 8);
		load_call(s, libc::SYS_rt_sigreturn, [0; 6]);
		let Outcome::Jump(to) = syscall(d, s, next) else {
			panic!("sigreturn does not return")
		};
		resumed = to;
		d.go(s, to);
	}
	if resumed == next {
		s.result() as i64
	} else {
		assert_eq!(resumed, next - state::SYSCALL_SIZE, "a handler returned elsewhere");
		RESTARTED
	}
}

/// One peer's life: calls that block until the main thread, a signal, or a deadline ends them.
///
/// # Safety
///
/// `dbt` outlives the thread, which uses it only under the lock.
unsafe fn peer(dbt: *mut Dbt, tid: u64, shared: &Shared, mut rng: Rng) {
	let _altstack = signal::host_thread();
	let at = state();
	thread::acquire();
	// SAFETY: the lock is held.
	enroll(unsafe { &mut *dbt }, tid, at);
	// SAFETY: this thread's own state, until it leaves below.
	unsafe { &mut *at }.set_sp(shared.stacks + (tid - 4242) * STACK);
	let next = shared.arena + EXECUTABLE * PAGE + state::SYSCALL_SIZE;
	let buffer = shared.arena + (tid - 4242) * 0x100;
	while !shared.stop.load(Ordering::SeqCst) {
		// SAFETY: as above.
		let call = |nr, a| unsafe { call(at, nr, a, next) };
		match rng.below(7) {
			0 | 1 => {
				let ret = call(libc::SYS_read, [shared.pipe[0], buffer, 64, 0, 0, 0]);
				assert!((0..=64).contains(&ret) || [RESTARTED, EINTR, EBADF].contains(&ret), "read: {ret}");
			}
			2 => {
				let word = shared.arena + WORD;
				// SAFETY: the lock is held.
				let value = unsafe { &*dbt }.read_guest::<u32>(word).unwrap();
				let ret = call(libc::SYS_futex, [word, libc::FUTEX_WAIT as u64, value.into(), 0, 0, 0]);
				assert!([0, EAGAIN, EINTR, RESTARTED].contains(&ret), "futex: {ret}");
			}
			3 => {
				let ret = call(libc::SYS_epoll_pwait, [shared.epoll, buffer, 4, u64::MAX, 0, 8]);
				assert!((0..=4).contains(&ret) || [EINTR, EBADF].contains(&ret), "epoll_pwait: {ret}");
			}
			4 => {
				let ret = call(libc::SYS_read, [shared.event, buffer, 8, 0, 0, 0]);
				assert!([8, EINTR, EBADF, RESTARTED].contains(&ret), "eventfd read: {ret}");
			}
			5 => {
				let slot = [shared.pipe[0] as u32, libc::POLLIN as u32];
				// SAFETY: as above.
				unsafe { &mut *dbt }.write_guest(buffer, slot).unwrap();
				let ret = call(libc::SYS_ppoll, [buffer, 1, 0, 0, 8, 0]);
				assert!([1, EINTR].contains(&ret), "ppoll: {ret}");
			}
			_ => {
				// SAFETY: as above.
				unsafe { &mut *dbt }.write_guest(buffer, [0u64, 100_000]).unwrap();
				let ret = call(libc::SYS_clock_nanosleep, [1, 0, buffer, 0, 0, 0]);
				assert!([0, EINTR].contains(&ret), "clock_nanosleep: {ret}");
			}
		}
		thread::release();
		thread::acquire();
	}
	// SAFETY: as above.
	let step = unsafe { (*dbt).exit_thread(&mut *at, 0) };
	assert!(complete(at, step), "an exited thread resumed");
}

const EINTR: i64 = -(libc::EINTR as i64);
const EBADF: i64 = -(libc::EBADF as i64);
const EAGAIN: i64 = -(libc::EAGAIN as i64);
const STACK: u64 = 8 * PAGE;

/// What a fork leaves the child: one thread, its memory, its host files, and nothing else.
fn child(guest: &mut Guest, before: &Host, secret: u64) {
	// SAFETY: ends this child with the case that started it, if that hangs.
	unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
	assert_eq!(guest.d.threads.len(), 1);
	assert!(guest.d.mem.find(secret).is_none(), "the child kept a page its parent withheld");
	guest.check();
	let names = guest.d.fds.iter().filter(|(_, entry)| matches!(entry.target, fds::Target::Reactor(_)));
	assert_eq!(names.count(), 0, "the child kept its parent's reactor files");

	// The child's own files and memory still work, whatever the parent's threads were doing.
	let table = guest.arena + TABLE;
	guest.must(libc::SYS_pipe2, [table, 0, 0, 0, 0, 0]);
	let [read, write] = guest.d.read_guest::<[u32; 2]>(table).unwrap().map(u64::from);
	let next = guest.next();
	let at = guest.s;
	// SAFETY: the forking thread's state, and the lock the fork left it.
	let echo = |nr, fd| unsafe { call(at, nr, [fd, table, 8, 0, 0, 0], next) };
	for (nr, fd) in [(libc::SYS_write, write), (libc::SYS_read, read)] {
		let mut ret = RESTARTED;
		while ret == RESTARTED {
			ret = echo(nr, fd);
		}
		assert!([8, EINTR].contains(&ret), "the child's pipe returned {ret}");
		if ret == EINTR {
			break;
		}
	}
	guest.enter(libc::SYS_close_range, [0, u64::from(u32::MAX), 0, 0, 0, 0]);
	assert_eq!(Host::now().fds, before.fds, "a file the child closed is still open");
}

/// Signals a thread of this process and returns once it handled that, it ended, or `stopped`.
/// Realtime signals queue, and the host limits how many all of a user's processes have queued
/// together, so a sender that did not wait would starve every other process of theirs.
pub fn interrupt(thread: i32, signal: i32, stopped: &AtomicBool) {
	let handled = signal::epoch();
	// SAFETY: a signal with a handler, or none, and an ended thread is only an error.
	let send = |signal: i32| unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), thread, signal) } == 0;
	if send(signal) {
		while signal::epoch() == handled && !stopped.load(Ordering::SeqCst) && send(0) {
			std::thread::yield_now();
		}
	}
}

/// Interrupts every thread's host calls until dropped, as other processes' signals do.
struct Noise(std::sync::Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);

impl Noise {
	fn start(threads: Vec<i32>, mut rng: Rng) -> Self {
		let stop = std::sync::Arc::new(AtomicBool::new(false));
		let stopped = stop.clone();
		let host = std::thread::spawn(move || {
			while !stopped.load(Ordering::SeqCst) {
				let signal = rng.pick(&[signal::WAKE, signal::WAKE, libc::SIGUSR1]);
				interrupt(rng.pick(&threads), signal, &stopped);
				std::thread::sleep(std::time::Duration::from_micros(20 + rng.below(200)));
			}
		});
		Self(stop, Some(host))
	}
}

impl Drop for Noise {
	fn drop(&mut self) {
		self.0.store(true, Ordering::SeqCst);
		let _ = self.1.take().unwrap().join();
	}
}

/// Runs `thread` on this host thread and ends the process if it panics, which is logged, since the
/// lock it held would hang the rest.
fn guarded(thread: impl FnOnce()) {
	if std::panic::catch_unwind(AssertUnwindSafe(thread)).is_err() {
		std::process::abort();
	}
}

/// Lets each blocked or waiting peer take its turn.
fn others() {
	thread::release();
	std::thread::yield_now();
	thread::acquire();
}

fn stress(file: &str, rng: &mut Rng, log: &mut Log) {
	let before = Host::now();
	let altstack = signal::install();
	thread::acquire();
	let (_code, mut guest) = Guest::new(file, 0, rng, log);
	let (at, next) = (guest.s, guest.next());
	// SAFETY: this thread's state, whose lock it holds.
	let call = |nr, a| unsafe { call(at, nr, a, next) };

	let table = guest.arena + TABLE;
	guest.must(libc::SYS_pipe2, [table, 0, 0, 0, 0, 0]);
	let pipe = guest.d.read_guest::<[u32; 2]>(table).unwrap().map(u64::from);
	let event = guest.must(libc::SYS_eventfd2, [0, 0, 0, 0, 0, 0]);
	let epoll = guest.must(libc::SYS_epoll_create1, [0; 6]);
	guest.d.write_guest(table, [1u64, 0]).unwrap();
	guest.must(libc::SYS_epoll_ctl, [epoll, libc::EPOLL_CTL_ADD as u64, event, table, 0, 0]);
	let secret = guest.must(libc::SYS_mmap, [0, PAGE, RW as u64, ANON, u64::MAX, 0]);
	guest.must(libc::SYS_madvise, [secret, PAGE, libc::MADV_DONTFORK as u64, 0, 0, 0]);
	let stacks = guest.must(libc::SYS_mmap, [0, PEERS * STACK, RW as u64, ANON, u64::MAX, 0]);
	let handler = guest.arena + EXECUTABLE * PAGE;
	let restart = guest.rng.pick(&[0, libc::SA_RESTART]) as u64 | 0x0400_0000;
	for (signal, action) in [(libc::SIGUSR1, [handler, restart, handler, 0]), (libc::SIGPIPE, [1, 0, 0, 0])] {
		guest.d.write_guest(table, action).unwrap();
		guest.must(libc::SYS_rt_sigaction, [signal as u64, table, 0, 8, 0, 0]);
	}

	let shared = Shared {
		arena: guest.arena,
		stacks,
		pipe,
		event,
		epoll,
		stop: AtomicBool::new(false),
	};
	let dbt = &raw mut *guest.d as usize;
	std::thread::scope(|scope| {
		guarded(|| {
			for n in 1..=PEERS {
				let (shared, rng) = (&shared, Rng::new(guest.rng.next()));
				// SAFETY: the dispatcher outlives this scope.
				scope.spawn(move || guarded(|| unsafe { peer(dbt as *mut Dbt, 4242 + n, shared, rng) }));
			}
			guest.d.launch.next = 4242 + PEERS + 1;
			while guest.d.threads.len() <= PEERS as usize {
				others();
			}
			let hosts = guest.d.threads.values().map(|thread| thread.host).collect();
			let noise = Noise::start(hosts, Rng::new(guest.rng.next()));

			let (mut forks, mut closed) = (0, false);
			for _ in 0..4 + guest.rng.below(8) {
				others();
				let target = 4242 + 1 + guest.rng.below(PEERS);
				let choice = guest.rng.below(8);
				guest.log.line(format_args!("round {choice}"));
				match choice {
					0 => _ = call(libc::SYS_write, [pipe[1], guest.arena, 32, 0, 0, 0]),
					1 => {
						guest.d.write_guest(table, 1u64).unwrap();
						call(libc::SYS_write, [event, table, 8, 0, 0, 0]);
					}
					2 => {
						let word = guest.arena + WORD;
						let value = guest.d.read_guest::<u32>(word).unwrap();
						guest.d.write_guest(word, value + 1).unwrap();
						call(libc::SYS_futex, [word, libc::FUTEX_WAKE as u64, 8, 0, 0, 0]);
					}
					3 => _ = call(libc::SYS_tgkill, [guest.d.vpid(), target, libc::SIGUSR1 as u64, 0, 0, 0]),
					4 if !closed => {
						// A call waiting on it still holds the file, but no process forked later does.
						closed = true;
						call(libc::SYS_close, [pipe[0], 0, 0, 0, 0, 0]);
					}
					_ => {
						let forked = libc::SIGCHLD as u64;
						let id = call(libc::SYS_clone, [forked, 0, 0, 0, 0, 0]);
						if guest.d.launch.parent_host.is_some() {
							// Its parent's threads are not here to join, as unwinding past this would.
							guarded(|| child(&mut guest, &before, secret));
							// SAFETY: ends the child without its parent's destructors.
							unsafe { libc::_exit(0) };
						}
						assert!(id > 0 || id == RESTARTED, "clone: {id}");
						let status = guest.arena + STATUS;
						let mut ret = RESTARTED;
						while [RESTARTED, EINTR].contains(&ret) {
							ret = call(libc::SYS_wait4, [u64::MAX, status, 0, 0, 0, 0]);
						}
						assert!(ret > 0, "wait4: {ret}");
						let status = guest.d.read_guest::<i32>(status).unwrap();
						assert_eq!(status, 0, "the child failed");
						forks += 1;
					}
				}
			}
			guest.log.line(format_args!("{forks} forks, closed {closed}"));
			drop(noise);
			shared.stop.store(true, Ordering::SeqCst);
			let pid = guest.d.vpid();
			for tid in 4243..=4242 + PEERS {
				call(libc::SYS_tgkill, [pid, tid, libc::SIGUSR1 as u64, 0, 0, 0]);
			}
			while guest.d.threads.len() > 1 {
				others();
			}
		});
	});
	guest.check();
	guest.teardown(&before, file);
	drop(altstack);
}

#[test]
fn threads_survive_forks_closes_and_interruptions() {
	isolated(|| {
		let path = std::env::temp_dir().join(format!("swolesim-stress-fuzz-{}", std::process::id()));
		std::fs::write(&path, vec![b'f'; FILE_LEN as usize]).unwrap();
		let file = format!("{}\0", path.to_str().unwrap());
		let (mut forked, mut closed) = (0, 0);
		let whole = cases(
			1,
			|rng, log| stress(&file, rng, log),
			|end, text| {
				assert!(matches!(end, End::Finished), "the stress ended its process: {end:?}\n{text}");
				forked += usize::from(!text.contains("\n0 forks"));
				closed += usize::from(text.contains("closed true"));
			},
		);
		std::fs::remove_file(&path).unwrap();
		assert!(!whole || forked > 16 && closed > 8, "{forked} cases forked and {closed} closed");
	});
}
