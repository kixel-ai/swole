//! io_uring as moq-uring drives it, exercised both on Linux directly and under SwoleSim.
use std::io::Write;
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant};

use io_uring::{IoUring, cqueue, opcode, squeue, types};

const FUTEX2_SIZE_U32: u32 = 2;
const FUTEX2_PRIVATE: u32 = 128;

/// A ring set up as moq-uring's worker sets up its own.
fn ring() -> IoUring {
	let ring = IoUring::builder()
		.setup_single_issuer()
		.setup_defer_taskrun()
		.setup_coop_taskrun()
		.setup_taskrun_flag()
		.setup_cqsize(16)
		.dontfork()
		.build(4)
		.unwrap();
	let params = ring.params();
	assert!(params.is_feature_min_timeout() && params.is_feature_nodrop() && params.is_feature_ext_arg());
	assert_eq!((params.sq_entries(), params.cq_entries()), (4, 16));
	ring
}

fn push(ring: &mut IoUring, entry: &squeue::Entry) {
	// SAFETY: every buffer an entry names outlives its completion, which each caller reaps.
	unsafe { ring.submission().push(entry).unwrap() };
}

fn reap(ring: &mut IoUring) -> Vec<(u64, i32, u32)> {
	ring.completion()
		.map(|c| (c.user_data(), c.result(), c.flags()))
		.collect()
}

fn pair() -> (UdpSocket, UdpSocket) {
	let [a, b] = [(); 2].map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
	// moq-uring's sockets are nonblocking, which io_uring requests ignore.
	b.set_nonblocking(true).unwrap();
	(a, b)
}

/// A message header naming one buffer and room for an IPv4 name.
struct Message {
	hdr: libc::msghdr,
	iov: libc::iovec,
	name: libc::sockaddr_in,
}

impl Message {
	fn new(bytes: &mut [u8]) -> Box<Self> {
		// SAFETY: all-zero is a valid msghdr, iovec, and sockaddr_in.
		let mut msg: Box<Self> = Box::new(unsafe { std::mem::zeroed() });
		msg.iov = libc::iovec {
			iov_base: bytes.as_mut_ptr().cast(),
			iov_len: bytes.len(),
		};
		msg.hdr.msg_iov = &raw mut msg.iov;
		msg.hdr.msg_iovlen = 1;
		msg.hdr.msg_name = (&raw mut msg.name).cast();
		msg.hdr.msg_namelen = size_of::<libc::sockaddr_in>() as u32;
		msg
	}

	fn stream(bytes: &mut [u8]) -> Box<Self> {
		let mut msg = Self::new(bytes);
		msg.hdr.msg_name = std::ptr::null_mut();
		msg.hdr.msg_namelen = 0;
		msg
	}

	fn to(bytes: &mut [u8], to: &UdpSocket) -> Box<Self> {
		let mut msg = Self::new(bytes);
		let addr = to.local_addr().unwrap();
		msg.name.sin_family = libc::AF_INET as u16;
		msg.name.sin_port = addr.port().to_be();
		msg.name.sin_addr.s_addr = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
		msg
	}
}

/// One thread's submissions, completions, multishot receives into provided buffers, cancels,
/// futex waits and timeouts.
pub(super) fn exchange() {
	let mut ring = ring();
	push(&mut ring, &opcode::Nop::new().build().user_data(1));
	assert_eq!(ring.submit_and_wait(1).unwrap(), 1);
	assert_eq!(reap(&mut ring), [(1, 0, 0)]);

	// A receive waits for the send behind it in the same submission.
	let (a, b) = pair();
	let mut sent = *b"hello";
	let mut received = [0u8; 8];
	let out = Message::to(&mut sent, &b);
	let mut into = Message::new(&mut received);
	push(
		&mut ring,
		&opcode::RecvMsg::new(types::Fd(b.as_raw_fd()), &raw mut into.hdr)
			.build()
			.user_data(2),
	);
	push(
		&mut ring,
		&opcode::SendMsg::new(types::Fd(a.as_raw_fd()), &raw const out.hdr)
			.build()
			.user_data(3),
	);
	assert_eq!(ring.submit_and_wait(2).unwrap(), 2);
	let mut done = reap(&mut ring);
	done.sort_unstable();
	assert_eq!(done, [(2, 5, 0), (3, 5, 0)]);
	assert_eq!(&received[..5], b"hello");
	assert_eq!(into.hdr.msg_namelen, size_of::<libc::sockaddr_in>() as u32);
	assert_eq!(u16::from_be(into.name.sin_port), a.local_addr().unwrap().port());

	multishot(&mut ring, &a, &b);
	cancel(&mut ring, &b);
	futex(&mut ring);
	timeouts(&mut ring);
	// Run before dropping any other ring. On Linux its teardown can leave the next
	// blocking syscall interrupted with EINTR.
	hangup();
	eof();
	overflow();
}

/// Finishing a receive on a closed socket must also complete a pending read of the peer's EOF.
fn eof() {
	let (a, mut b) = UnixStream::pair().unwrap();
	let mut ring = IoUring::new(2).unwrap();
	let mut bytes = [[0]; 2];
	let mut messages = bytes.each_mut().map(|byte| Message::stream(byte));
	for (fd, msg) in [a.as_raw_fd(), b.as_raw_fd()].into_iter().zip(&mut messages) {
		push(
			&mut ring,
			&opcode::RecvMsg::new(types::Fd(fd), &raw mut msg.hdr)
				.build()
				.user_data(fd as u64),
		);
	}
	assert_eq!(ring.submit().unwrap(), 2);
	drop(a);
	b.write_all(b"x").unwrap();
	ring.submit_and_wait(2).unwrap();
	let done = reap(&mut ring);
	assert!(done.contains(&(b.as_raw_fd() as u64, 0, 0)), "{done:?}");
	assert_eq!(bytes[0], *b"x");
}

/// Only in the isolated guest, where no other test can take either descriptor.
pub(super) fn descriptors() {
	let (a, b) = pair();
	let expected = (a.as_raw_fd(), b.as_raw_fd());
	drop((a, b));
	let ring = ring();
	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
	assert_eq!((ring.as_raw_fd(), socket.as_raw_fd()), expected);
}

/// Cancelling the last receive releases the closed socket and raises a new edge on its peer.
fn hangup() {
	let (a, b) = UnixStream::pair().unwrap();
	let mut ring = IoUring::new(2).unwrap();
	let mut byte = [0];
	let mut into = Message::stream(&mut byte);
	push(
		&mut ring,
		&opcode::RecvMsg::new(types::Fd(a.as_raw_fd()), &raw mut into.hdr)
			.build()
			.user_data(1),
	);
	assert_eq!(ring.submit().unwrap(), 1);
	// SAFETY: ep and b stay open for all waits, with room for one event.
	unsafe {
		let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		let mut event = libc::epoll_event {
			events: (libc::EPOLLOUT | libc::EPOLLET) as u32,
			u64: 0,
		};
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, b.as_raw_fd(), &mut event), 0);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
		drop(a);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 0);
		push(&mut ring, &opcode::AsyncCancel::new(1).build().user_data(2));
		ring.submit_and_wait(2).unwrap();
		let mut done = reap(&mut ring);
		done.sort_unstable();
		assert_eq!(done, [(1, -libc::ECANCELED, 0), (2, 0, 0)]);
		let ready = libc::epoll_wait(ep, &mut event, 1, 60_000);
		assert_ne!(
			ready,
			-1,
			"epoll_wait after cancellation: {}",
			std::io::Error::last_os_error()
		);
		assert_eq!(ready, 1);
		assert_ne!(event.events & libc::EPOLLHUP as u32, 0);
		assert_eq!(libc::close(ep), 0);
	}
}

/// Each datagram lands in the next provided buffer behind its header, name and control
/// room, until the buffers run out.
fn multishot(ring: &mut IoUring, a: &UdpSocket, b: &UdpSocket) {
	const BUFFER: usize = 64;
	let layout = std::alloc::Layout::from_size_align(4096, 4096).unwrap();
	// SAFETY: a nonzero layout, freed below once the ring has released it.
	let entries = unsafe { std::alloc::alloc_zeroed(layout) }.cast::<types::BufRingEntry>();
	let mut buffers = [[0u8; BUFFER]; 2];
	// SAFETY: the allocation holds two entries and outlives the registration.
	unsafe {
		ring.submitter()
			.register_buf_ring_with_flags(entries as u64, 2, 7, 0)
			.unwrap();
		for (bid, buffer) in buffers.iter_mut().enumerate() {
			let entry = &mut *entries.add(bid);
			entry.set_addr(buffer.as_mut_ptr() as u64);
			entry.set_len(BUFFER as u32);
			entry.set_bid(bid as u16);
		}
		*types::BufRingEntry::tail(entries).cast_mut() = 2;
	}
	// SAFETY: all-zero is a valid msghdr; the template only reserves room.
	let mut template: libc::msghdr = unsafe { std::mem::zeroed() };
	template.msg_namelen = size_of::<libc::sockaddr_in>() as u32;
	push(
		ring,
		&opcode::RecvMsgMulti::new(types::Fd(b.as_raw_fd()), &template, 7)
			.build()
			.user_data(4),
	);
	ring.submit().unwrap();
	assert!(reap(ring).is_empty());
	let to = b.local_addr().unwrap();
	for payload in [&b"one"[..], b"two", b"three"] {
		a.send_to(payload, to).unwrap();
	}
	ring.submit_and_wait(3).unwrap();
	let done = reap(ring);
	assert_eq!(done.len(), 3, "{done:?}");
	for (i, (&(user_data, res, flags), payload)) in done.iter().zip([b"one", b"two"]).enumerate() {
		assert_eq!(user_data, 4);
		assert!(cqueue::more(flags));
		let bid = cqueue::buffer_select(flags).unwrap();
		assert_eq!(bid, i as u16);
		let out = types::RecvMsgOut::parse(&buffers[bid as usize][..res as usize], &template).unwrap();
		assert_eq!(out.payload_data(), payload);
		assert_eq!(out.incoming_name_len(), size_of::<libc::sockaddr_in>() as u32);
		assert!(!out.is_payload_truncated());
	}
	assert_eq!(done[2], (4, -libc::ENOBUFS, 0));
	ring.submitter().unregister_buf_ring(7).unwrap();
	// SAFETY: unregistered, so nothing reads the entries again.
	unsafe { std::alloc::dealloc(entries.cast(), layout) };
	let mut rest = [0; 8];
	assert_eq!(b.recv(&mut rest).unwrap(), 5);
}

/// A cancel ends the receive it names, and fails on one that is gone.
fn cancel(ring: &mut IoUring, b: &UdpSocket) {
	let mut bytes = [0u8; 4];
	let mut into = Message::new(&mut bytes);
	push(
		ring,
		&opcode::RecvMsg::new(types::Fd(b.as_raw_fd()), &raw mut into.hdr)
			.build()
			.user_data(5),
	);
	push(ring, &opcode::AsyncCancel::new(5).build().user_data(6));
	ring.submit_and_wait(2).unwrap();
	// Linux may post the cancel's own completion before its target's.
	let mut done = reap(ring);
	done.sort_unstable();
	assert_eq!(done, [(5, -libc::ECANCELED, 0), (6, 0, 0)]);
	push(ring, &opcode::AsyncCancel::new(5).build().user_data(7));
	ring.submit_and_wait(1).unwrap();
	assert_eq!(reap(ring), [(7, -libc::ENOENT, 0)]);
}

/// A futex wait fails on a changed word, and a plain FUTEX_WAKE completes one that matched.
fn futex(ring: &mut IoUring) {
	let word = AtomicU32::new(0);
	let flags = FUTEX2_SIZE_U32 | FUTEX2_PRIVATE;
	for (user_data, expected) in [(8, 1), (9, 0)] {
		push(
			ring,
			&opcode::FutexWait::new(word.as_ptr(), expected, u64::from(u32::MAX), flags)
				.build()
				.user_data(user_data),
		);
	}
	ring.submit().unwrap();
	assert_eq!(reap(ring), [(8, -libc::EAGAIN, 0)]);
	assert_eq!(wake(&word), 1);
	ring.submit_and_wait(1).unwrap();
	assert_eq!(reap(ring), [(9, 0, 0)]);
	assert_eq!(wake(&word), 0);
}

fn wake(word: &AtomicU32) -> i64 {
	// SAFETY: a wake reads no memory beyond the address.
	unsafe {
		libc::syscall(
			libc::SYS_futex,
			word.as_ptr(),
			libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
			i32::MAX,
		)
	}
}

/// A wait for completions that never come ends at its relative or absolute deadline, reporting
/// the submissions it carried over the timeout.
fn timeouts(ring: &mut IoUring) {
	let span = Duration::from_millis(5);
	let start = Instant::now();
	let ts = types::Timespec::from(span);
	let args = types::SubmitArgs::new().timespec(&ts);
	let err = ring.submitter().submit_with_args(1, &args).unwrap_err();
	assert_eq!(err.raw_os_error(), Some(libc::ETIME));
	assert!(start.elapsed() >= span);

	let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
	// SAFETY: writes the monotonic time.
	unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
	let at = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + span;
	let ts = types::Timespec::new().sec(at.as_secs()).nsec(at.subsec_nanos());
	let args = types::SubmitArgs::new().timespec(&ts);
	let flags = io_uring::EnterFlags::GETEVENTS | io_uring::EnterFlags::EXT_ARG | io_uring::EnterFlags::ABS_TIMER;
	let start = Instant::now();
	// SAFETY: args and its timespec outlive the call, and EXT_ARG matches its type.
	let err = unsafe { ring.submitter().enter(0, 1, flags.bits(), Some(&args)) }.unwrap_err();
	assert_eq!(err.raw_os_error(), Some(libc::ETIME));
	assert!(start.elapsed() >= span - Duration::from_millis(1));

	let word = AtomicU32::new(0);
	push(
		ring,
		&opcode::FutexWait::new(word.as_ptr(), 0, u64::from(u32::MAX), FUTEX2_SIZE_U32 | FUTEX2_PRIVATE)
			.build()
			.user_data(10),
	);
	let ts = types::Timespec::from(span);
	let args = types::SubmitArgs::new().timespec(&ts);
	assert_eq!(ring.submitter().submit_with_args(1, &args).unwrap(), 1);
	assert!(reap(ring).is_empty());
	assert_eq!(wake(&word), 1);
	ring.submit_and_wait(1).unwrap();
	assert_eq!(reap(ring), [(10, 0, 0)]);
}

/// Completions past the CQ wait in the kernel until the guest makes room, none dropped.
fn overflow() {
	let mut ring = IoUring::builder().setup_cqsize(4).build(4).unwrap();
	for user_data in 0..6 {
		push(&mut ring, &opcode::Nop::new().build().user_data(user_data));
		if user_data % 4 == 3 {
			ring.submit().unwrap();
		}
	}
	ring.submit().unwrap();
	let first: Vec<_> = reap(&mut ring).into_iter().map(|c| c.0).collect();
	assert_eq!(first, [0, 1, 2, 3]);
	ring.submit().unwrap();
	let rest: Vec<_> = reap(&mut ring).into_iter().map(|c| c.0).collect();
	assert_eq!(rest, [4, 5]);
}

/// A ring's owner parks in io_uring_enter until another thread's datagram and futex wake
/// complete its requests.
pub(super) fn parked() {
	shared();
	let mut ring = ring();
	let (a, b) = pair();
	let word = std::sync::Arc::new(AtomicU32::new(0));
	let mut bytes = [0u8; 4];
	let mut into = Message::new(&mut bytes);
	push(
		&mut ring,
		&opcode::RecvMsg::new(types::Fd(b.as_raw_fd()), &raw mut into.hdr)
			.build()
			.user_data(1),
	);
	push(
		&mut ring,
		&opcode::FutexWait::new(word.as_ptr(), 0, u64::from(u32::MAX), FUTEX2_SIZE_U32 | FUTEX2_PRIVATE)
			.build()
			.user_data(2),
	);
	let to = b.local_addr().unwrap();
	let waker = {
		let word = word.clone();
		std::thread::spawn(move || {
			std::thread::sleep(Duration::from_millis(2));
			a.send_to(b"ping", to).unwrap();
			std::thread::sleep(Duration::from_millis(2));
			while wake(&word) == 0 {
				std::thread::yield_now();
			}
		})
	};
	ring.submit_and_wait(2).unwrap();
	let mut done = reap(&mut ring);
	while done.len() < 2 {
		ring.submit_and_wait(1).unwrap();
		done.extend(reap(&mut ring));
	}
	assert_eq!(done, [(1, 4, 0), (2, 0, 0)]);
	assert_eq!(&bytes, b"ping");
	waker.join().unwrap();
}

/// The first completion proves the waiter entered before the second thread submits its NOP.
fn shared() {
	let mut ring = IoUring::new(2).unwrap();
	push(&mut ring, &opcode::Nop::new().build().user_data(1));
	std::thread::scope(|scope| {
		let waiter = scope.spawn(|| ring.submit_and_wait(2).unwrap());
		// SAFETY: the waiter only enters the ring. This thread alone accesses both queues.
		unsafe {
			while ring.completion_shared().is_empty() {
				std::thread::yield_now();
			}
			ring.submission_shared()
				.push(&opcode::Nop::new().build().user_data(2))
				.unwrap();
		}
		assert_eq!(ring.submit().unwrap(), 1);
		assert_eq!(waiter.join().unwrap(), 1);
	});
	assert_eq!(reap(&mut ring), [(1, 0, 0), (2, 0, 0)]);
}

/// What SwoleSim refuses, by the fixture case that submits it.
pub(super) fn refuse(case: &str) {
	let mut ring = IoUring::new(4).unwrap();
	match case {
		"uring-setup" => {
			let _: IoUring = IoUring::builder().setup_sqpoll(10).build(4).unwrap();
		}
		"uring-opcode" => {
			let ts = types::Timespec::new();
			push(&mut ring, &opcode::Timeout::new(&ts).build());
		}
		"uring-sqe" => push(&mut ring, &opcode::Nop::new().build().flags(squeue::Flags::IO_LINK)),
		"uring-host" => {
			// SAFETY: all-zero is a valid msghdr, which the refusal never reads.
			let hdr: libc::msghdr = unsafe { std::mem::zeroed() };
			push(&mut ring, &opcode::SendMsg::new(types::Fd(1), &hdr).build());
			ring.submit().unwrap();
		}
		"uring-enter" => {
			// SAFETY: SQ_WAKEUP reads no argument.
			unsafe { ring.submitter().enter::<libc::sigset_t>(0, 0, 2, None) }.unwrap();
		}
		"uring-register" => ring.submitter().register_files_sparse(4).unwrap(),
		_ => unreachable!(),
	}
	ring.submit().unwrap();
}
