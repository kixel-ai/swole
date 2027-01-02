//! A reactor change interrupts the same host wait that watches the guest's pipes.

use std::os::fd::{AsRawFd as _, OwnedFd};
use std::rc::Rc;

use super::{Blocked, Dbt, File, INPUT, INVALID, Kind, OUTPUT, Outcome, State, get, poll_args, signal};
use crate::dispatch::deadline;

pub struct Poll {
	pub next: u64,
	pub original: u64,
	addr: u64,
	deadline: Option<(libc::timespec, u64)>,
	// Only pipes' host numbers reach the kernel. Negative slots preserve guest order.
	fds: Vec<libc::pollfd>,
	/// The pipes among them, held open past another thread's close.
	held: Vec<Rc<OwnedFd>>,
	/// The slots the reactor answers, by number: its files, and numbers no descriptor holds.
	reactor: Vec<(usize, i32)>,
}

pub fn poll_fds(d: &mut Dbt, s: &mut State, nr: i64, a: [u64; 6], next: u64) -> Outcome {
	let [addr, count, timeout, mask, size, _] = a;
	if count > d.launch.nofile_soft {
		return Outcome::Return(INVALID);
	}
	let ppoll = nr == libc::SYS_ppoll;
	let (span, original) = match poll_args(d, s, ppoll, timeout, if ppoll { mask } else { 0 }, size) {
		Ok(args) => args,
		Err(e) => return Outcome::Return(e),
	};
	let Some(bytes) = count.checked_mul(size_of::<libc::pollfd>() as u64) else {
		s.sigmask = original;
		return Outcome::Return(-(libc::EFAULT as i64));
	};
	if d.mem.access(addr, bytes, libc::PROT_READ | libc::PROT_WRITE).is_err() {
		s.sigmask = original;
		return Outcome::Return(-(libc::EFAULT as i64));
	}
	let mut poll = Poll {
		next,
		original,
		addr,
		deadline: span.map(|ns| deadline(d.clock, d.clock.saturating_add(ns))),
		fds: Vec::with_capacity(count as usize),
		reactor: Vec::new(),
		held: Vec::new(),
	};
	for i in 0..count as usize {
		// SAFETY: the entire guest array was checked above.
		let mut p = unsafe { (addr as *const libc::pollfd).add(i).read_unaligned() };
		p.revents = 0;
		if p.fd >= 0 {
			if d.fds.reactor(p.fd) {
				let kind = &get(d, p.fd).expect("a reactor descriptor").kind;
				require!(
					d,
					!matches!(kind, Kind::Poll(_) | Kind::Uring(_)),
					"unsupported poll of {} descriptor {}",
					kind.name(),
					p.fd
				);
				poll.reactor.push((i, p.fd));
				p.fd = -1;
			} else if d.fds.pipe(p.fd).is_some() {
				setup_only!(d, "its measured call polled a pipe");
				let (host, _) = d.fds.host(p.fd).expect("a pipe");
				p.fd = host.as_raw_fd();
				poll.held.push(host.clone());
			} else if d.fds.get(p.fd).is_none() {
				// A number no descriptor holds, which reads as invalid, as the reactor's closed ones do.
				poll.reactor.push((i, p.fd));
				p.fd = -1;
			} else {
				// Rust probes inherited standard streams at startup with no interests.
				require!(
					d,
					span == Some(0) && p.fd <= 2 && p.events == 0,
					"unsupported poll descriptor {}",
					p.fd
				);
				p.fd = -1;
			}
		}
		poll.fds.push(p);
	}
	poll.resume(d, s, span == Some(0))
}

impl Poll {
	pub fn files(&self) -> Vec<i32> {
		self.held.iter().map(|file| file.as_raw_fd()).collect()
	}

	/// A pipe can become ready even when every guest thread is asleep.
	pub fn can_finish(&self) -> bool {
		!self.held.is_empty() || self.deadline.is_some()
	}

	pub fn run(&mut self, before: u64) -> i64 {
		// ppoll takes a relative timeout and overwrites it. Keep the original
		// deadline across unrelated reactor wakes.
		let mut left = self.deadline.map(|(at, _)| {
			let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
			// SAFETY: one writable timespec.
			unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
			let ns = (at.tv_sec - now.tv_sec) as i128 * 1_000_000_000 + i128::from(at.tv_nsec - now.tv_nsec);
			let ns = ns.max(0);
			libc::timespec {
				tv_sec: (ns / 1_000_000_000) as i64,
				tv_nsec: (ns % 1_000_000_000) as i64,
			}
		});
		let timeout = left.as_mut().map_or(0, |t| std::ptr::from_mut(t) as u64);
		let result = signal::wait(
			libc::SYS_ppoll,
			&[self.fds.as_mut_ptr() as u64, self.fds.len() as u64, timeout, 0, 0, 0],
			before,
		);
		assert!(
			result >= 0 || result == -i64::from(libc::EINTR),
			"host ppoll failed: {result}"
		);
		result
	}

	pub fn resume(mut self, d: &mut Dbt, s: &mut State, expired: bool) -> Outcome {
		// Sample both sources under the dispatcher lock, including after a wake.
		if !self.held.is_empty() {
			// Linux interrupts even a scan that does not wait, when it finds nothing ready and the
			// host has a signal for this thread, which its handler then takes.
			// SAFETY: the private array stays live and writable throughout the call.
			while unsafe { libc::poll(self.fds.as_mut_ptr(), self.fds.len() as _, 0) } < 0 {
				let err = std::io::Error::last_os_error();
				assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "host poll failed: {err}");
			}
		}
		for &(i, fd) in &self.reactor {
			let p = &mut self.fds[i];
			// Linux looks each number up again on every scan, and reports one closed meanwhile.
			p.revents = match get(d, fd) {
				Some(file) => readiness(d, file) & (p.events | libc::POLLERR | libc::POLLHUP),
				None => libc::POLLNVAL,
			};
		}
		let ready = self.fds.iter().filter(|p| p.revents != 0).count();
		if ready == 0 {
			if let Some((_, limit)) = self.deadline
				&& (expired || (self.held.is_empty() && d.threads.len() == 1 && signal::restarts(d, s).is_none()))
			{
				d.clock = d.clock.max(limit);
			} else {
				return Outcome::Block(Blocked::Poll(Box::new(self)));
			}
		}
		let len = self.fds.len() * size_of::<libc::pollfd>();
		if d.mem.access(self.addr, len as u64, libc::PROT_WRITE).is_err() {
			s.sigmask = self.original;
			return Outcome::Return(-(libc::EFAULT as i64));
		}
		d.output(self.addr, len as u64);
		for (i, p) in self.fds.iter().enumerate() {
			// SAFETY: only revents in each checked, possibly unaligned slot is output.
			unsafe { (&raw mut (*(self.addr as *mut libc::pollfd).add(i)).revents).write_unaligned(p.revents) };
		}
		s.sigmask = self.original;
		Outcome::Return(ready as i64)
	}
}

/// A reactor file's readiness as `poll` reports it: its epoll events, with the normal-data bits
/// Linux's sockets add, and the priority-band write bit its sockets but TCP's add.
fn readiness(d: &Dbt, file: &File) -> i16 {
	let ready = file.ready(d);
	let mut revents = ready as i16;
	let band = match &file.kind {
		Kind::Stream(_) => true,
		Kind::Inet(socket) => socket.datagram(),
		_ => return revents,
	};
	if ready & INPUT != 0 {
		revents |= libc::POLLRDNORM;
	}
	if ready & OUTPUT != 0 {
		revents |= libc::POLLWRNORM | if band { libc::POLLWRBAND } else { 0 };
	}
	revents
}
