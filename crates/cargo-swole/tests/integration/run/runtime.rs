//! What CPython, Node, and Rust's `Command` ask of Linux as they start, checked on the host's
//! kernel and under SwoleSim alike.

use std::os::unix::process::CommandExt as _;
use std::process::Command;

pub const PAGE: usize = 4096;

pub fn failed(ret: isize) -> i32 {
	assert_eq!(ret, -1);
	std::io::Error::last_os_error().raw_os_error().unwrap()
}

/// libuv's signal pipe: nonblocking at both ends, and waited on through epoll. Holds as many pages
/// as Linux gave it, two once its user's pipes pass `pipe-user-pages-soft`, or as `resize` left it.
pub fn pipe(resize: impl FnOnce(i32)) {
	// SAFETY: each buffer is as long as its call says, and each descriptor is this function's own.
	unsafe {
		let mut ends = [-1; 2];
		assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK), 0);
		let [read, write] = ends;
		resize(write);
		let capacity = libc::fcntl(read, libc::F_GETPIPE_SZ);
		assert_eq!(libc::fcntl(write, libc::F_GETPIPE_SZ), capacity);
		let pages = usize::try_from(capacity).unwrap() / PAGE;
		assert!(pages >= 2, "{capacity}");
		// More than the pipe holds.
		let most = (pages + 4) * PAGE;
		let mut buf = vec![7u8; most];
		let push = |len: usize| libc::write(write, vec![1u8; len].as_ptr().cast(), len);
		let mut pull = |len: usize| libc::read(read, buf.as_mut_ptr().cast(), len);
		for (end, access) in [(read, libc::O_RDONLY), (write, libc::O_WRONLY)] {
			assert_eq!(libc::fcntl(end, libc::F_GETFL), access | libc::O_NONBLOCK);
			assert_eq!(libc::fcntl(end, libc::F_GETFD), libc::FD_CLOEXEC);
		}
		assert_eq!(failed(pull(1)), libc::EAGAIN);
		assert_eq!(failed(libc::read(write, [0u8].as_mut_ptr().cast(), 1)), libc::EBADF);
		assert_eq!(failed(libc::write(read, [0u8].as_ptr().cast(), 1)), libc::EBADF);

		let epoll = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		let (input, output) = (libc::EPOLLIN as u32, libc::EPOLLOUT as u32);
		for (end, events) in [(read, input), (write, output | libc::EPOLLET as u32)] {
			let mut event = libc::epoll_event {
				events,
				u64: end as u64,
			};
			assert_eq!(libc::epoll_ctl(epoll, libc::EPOLL_CTL_ADD, end, &mut event), 0);
		}
		// Each ready end and its events, the read end's first.
		let wait_for = |timeout| {
			let mut events = [libc::epoll_event { events: 0, u64: 0 }; 4];
			let n = super::epoll_wait(epoll, &mut events, timeout);
			let mut ready: Vec<_> = events[..n].iter().map(|e| ({ e.u64 } as i32, { e.events })).collect();
			ready.sort_by_key(|&(fd, _)| fd != read);
			ready
		};
		let wait = || wait_for(0);
		assert_eq!(wait(), [(write, output)]);
		assert_eq!(wait(), []);

		// Short writes share a page.
		assert_eq!(push(16), 16);
		assert_eq!(wait(), [(read, input)]);
		// A read from a pipe with room left wakes no writer.
		assert_eq!(pull(1), 1);
		assert_eq!(wait(), [(read, input)]);
		assert_eq!(push(PAGE - 16), PAGE as isize - 16);
		// A write that fits no page's room takes the next, given pages to spare.
		let short: &[usize] = if pages >= 4 { &[3000, 2000] } else { &[] };
		for &len in short {
			assert_eq!(push(len), len as isize);
		}
		// A write longer than the pages left goes in part.
		let left = pages - 1 - short.len();
		assert_eq!(push(most), (left * PAGE) as isize);
		assert_eq!(failed(push(1)), libc::EAGAIN);
		// Reading within a page frees no room, and reading past it frees one page.
		assert_eq!(pull(99), 99);
		assert_eq!(failed(push(1)), libc::EAGAIN);
		assert_eq!(wait(), [(read, input)]);
		assert_eq!(pull(PAGE - 100), PAGE as isize - 100);
		assert_eq!(wait(), [(read, input), (write, output)]);
		// A write of a page is whole or not at all.
		assert_eq!(push(PAGE), PAGE as isize);
		assert_eq!(failed(push(PAGE)), libc::EAGAIN);
		assert_eq!(pull(most), (short.iter().sum::<usize>() + (left + 1) * PAGE) as isize);
		// The bytes a page held before a read keep their room until the page is empty.
		assert_eq!(push(4000), 4000);
		assert_eq!(pull(3999), 3999);
		for _ in 1..pages {
			assert_eq!(push(4000), 4000);
		}
		assert_eq!(failed(push(4000)), libc::EAGAIN);
		assert_eq!(pull(most), 1 + (pages as isize - 1) * 4000);

		// The bytes come back in order, across several buffers.
		let parts = [&b"sig"[..], b"nal"].map(|part| libc::iovec {
			iov_base: part.as_ptr().cast_mut().cast(),
			iov_len: part.len(),
		});
		assert_eq!(libc::writev(write, parts.as_ptr(), 2), 6);
		let mut signal = [0u8; 8];
		assert_eq!(libc::read(read, signal.as_mut_ptr().cast(), 8), 6);
		assert_eq!(&signal[..6], b"signal");

		// A closed write end wakes its reader, and leaves what it wrote, then an end of file.
		assert_eq!(push(3), 3);
		let mut edge = libc::epoll_event {
			events: input | libc::EPOLLET as u32,
			u64: read as u64,
		};
		assert_eq!(libc::epoll_ctl(epoll, libc::EPOLL_CTL_MOD, read, &mut edge), 0);
		assert_eq!(wait().first(), Some(&(read, input)));
		assert_eq!(wait(), []);
		assert_eq!(libc::close(write), 0);
		let hup = libc::EPOLLHUP as u32;
		// A child another test forks holds a copy of each end until it execs.
		assert_eq!(wait_for(-1), [(read, input | hup)]);
		edge.events = input;
		assert_eq!(libc::epoll_ctl(epoll, libc::EPOLL_CTL_MOD, read, &mut edge), 0);
		assert_eq!(pull(8), 3);
		assert_eq!(wait(), [(read, hup)]);
		assert_eq!(pull(8), 0);
		// A held copy would keep the closed end in the epoll set.
		assert_eq!(
			libc::epoll_ctl(epoll, libc::EPOLL_CTL_DEL, read, std::ptr::null_mut()),
			0
		);
		assert_eq!(libc::close(read), 0);

		assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_NONBLOCK), 0);
		for end in ends {
			assert_eq!(libc::fcntl(end, libc::F_GETFD), 0);
			assert_eq!(libc::close(end), 0);
		}
		assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK), 0);
		assert_eq!(libc::close(ends[0]), 0);
		let mut polled = libc::pollfd {
			fd: ends[1],
			events: 0,
			revents: 0,
		};
		assert_eq!(libc::poll(&mut polled, 1, -1), 1);
		assert_eq!(polled.revents, libc::POLLERR);
		polled.events = libc::POLLOUT;
		assert_eq!(libc::poll(&mut polled, 1, 0), 1);
		assert_eq!(polled.revents, libc::POLLOUT | libc::POLLERR);
		// epoll reports the missing reader whether or not it was asked to.
		let mut none = libc::epoll_event {
			events: 0,
			u64: ends[1] as u64,
		};
		assert_eq!(libc::epoll_ctl(epoll, libc::EPOLL_CTL_ADD, ends[1], &mut none), 0);
		assert_eq!(wait(), [(ends[1], libc::EPOLLERR as u32)]);
		// Rust ignores the SIGPIPE a write with no reader raises.
		assert_eq!(failed(libc::write(ends[1], [0u8].as_ptr().cast(), 1)), libc::EPIPE);
		for fd in [ends[1], epoll] {
			assert_eq!(libc::close(fd), 0);
		}
	}
}

/// Only a pipe has a pipe's capacity.
pub fn no_pipe() {
	// SAFETY: the descriptor is this function's own.
	unsafe {
		let event = libc::eventfd(0, libc::EFD_CLOEXEC);
		assert_eq!(failed(libc::fcntl(event, libc::F_GETPIPE_SZ) as isize), libc::EBADF);
		assert_eq!(
			failed(libc::fcntl(event, libc::F_SETPIPE_SZ, 2 * PAGE) as isize),
			libc::EBADF
		);
		assert_eq!(libc::close(event), 0);
	}
}

/// What each runtime asks about its own process.
pub fn queries() {
	// SAFETY: each output is as large as its call writes, and each descriptor is this function's own.
	unsafe {
		// CPython opens its script, then marks it close-on-exec by ioctl.
		let script = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
		let event = libc::eventfd(0, 0);
		for fd in [script, event] {
			assert_eq!(libc::fcntl(fd, libc::F_GETFD), 0);
			assert_eq!(libc::ioctl(fd, libc::FIOCLEX), 0);
			assert_eq!(libc::fcntl(fd, libc::F_GETFD), libc::FD_CLOEXEC);
			assert_eq!(libc::close(fd), 0);
		}
		// CPython asks its position in each module cache it writes, a file it cannot read.
		let cache = libc::open(c".".as_ptr(), libc::O_WRONLY | libc::O_TMPFILE, 0o600);
		assert!(cache >= 0, "{}", std::io::Error::last_os_error());
		assert_eq!(libc::lseek(cache, 0, libc::SEEK_CUR), 0);
		assert_eq!(libc::write(cache, b"pyc".as_ptr().cast(), 3), 3);
		assert_eq!(libc::lseek(cache, 0, libc::SEEK_CUR), 3);
		assert_eq!(libc::close(cache), 0);
		// asyncio learns whether it can watch a child by its pidfd.
		let pidfd = libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) as i32;
		if pidfd >= 0 {
			assert_eq!(libc::close(pidfd), 0);
		} else {
			assert_eq!(failed(pidfd as isize), libc::ENOSYS);
		}
		// Python's socket module names each end of a socketpair.
		let mut pair = [-1; 2];
		assert_eq!(
			libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()),
			0
		);
		let mut name: libc::sockaddr_un = std::mem::zeroed();
		let mut len = size_of_val(&name) as libc::socklen_t;
		assert_eq!(libc::getsockname(pair[0], (&raw mut name).cast(), &mut len), 0);
		assert_eq!((i32::from(name.sun_family), len), (libc::AF_UNIX, 2));
		for fd in pair {
			assert_eq!(libc::close(fd), 0);
		}
		// libuv picks its clock by its resolution.
		let mut resolution = libc::timespec { tv_sec: 1, tv_nsec: 0 };
		for clock in [libc::CLOCK_MONOTONIC, libc::CLOCK_REALTIME] {
			assert_eq!(libc::clock_getres(clock, &mut resolution), 0);
			assert!(resolution.tv_sec == 0 && (1..=1_000_000).contains(&resolution.tv_nsec));
		}
		assert_eq!(
			libc::clock_getres(libc::CLOCK_MONOTONIC_COARSE, std::ptr::null_mut()),
			0
		);
		// Node's process.cpuUsage, which moves on as the process runs.
		let usage = || {
			let mut usage: libc::rusage = std::mem::zeroed();
			assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut usage), 0);
			(usage.ru_utime.tv_sec, usage.ru_utime.tv_usec)
		};
		assert!(usage() <= usage());
	}
}

/// libffi finds the file of the code it runs from in its process's maps, by the process's id, and
/// opens it by the path there.
pub fn maps() {
	let maps = std::fs::read_to_string(format!("/proc/{}/maps", std::process::id())).unwrap();
	let address = libc::getpid as *const () as u64;
	let found = maps.lines().find_map(|line| {
		let (range, rest) = line.split_once(' ').unwrap();
		let (start, end) = range.split_once('-').unwrap();
		let [start, end] = [start, end].map(|at| u64::from_str_radix(at, 16).unwrap());
		(start..end)
			.contains(&address)
			.then(|| rest.split_whitespace().nth(4).unwrap().to_owned())
	});
	let path = found.expect("the maps hold libc");
	assert!(path.starts_with('/'), "{path}");
	assert_eq!(&std::fs::read(&path).unwrap()[..4], b"\x7fELF", "{path}");
}

/// `Command`'s own fork, which hands the parent a failed exec over a `SOCK_SEQPACKET` pair.
pub fn spawn() {
	let command = |program: &str| {
		let mut command = Command::new(program);
		// SAFETY: the hook does nothing. Setting one rules out posix_spawn.
		unsafe { command.pre_exec(|| Ok(())) };
		command
	};
	assert!(command("true").status().unwrap().success());
	let missing = command("/swole-missing/program").status().unwrap_err();
	assert_eq!(missing.raw_os_error(), Some(libc::ENOENT));
}

/// Exercise the same faults through Linux and the translator, with a real page
/// boundary between the two halves of a pathname.
pub fn memory() {
	use std::os::fd::AsRawFd;
	// SAFETY: the calls with invalid pointers go through the raw syscall ABI.
	// Only the kernel (or simulator) accesses them. We own both mapped pages.
	unsafe {
		let rw = libc::PROT_READ | libc::PROT_WRITE;
		let pages = libc::mmap(
			std::ptr::null_mut(),
			2 * PAGE,
			rw,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
			-1,
			0,
		);
		assert_ne!(pages, libc::MAP_FAILED);
		let split = pages.byte_add(PAGE);
		let path = split.byte_sub(5).cast::<u8>();
		let name = c"/proc/self/exe".to_bytes_with_nul();
		path.copy_from_nonoverlapping(name.as_ptr(), name.len());
		assert_eq!(libc::mprotect(split, PAGE, libc::PROT_READ), 0);
		let mut output = [0u8; 256];
		assert!(libc::readlink(path.cast(), output.as_mut_ptr().cast(), output.len()) > 0);
		// A null oldset would just skip the rt_sigprocmask output.
		for target in [split, std::ptr::without_provenance_mut(usize::MAX)] {
			assert_eq!(
				failed(libc::syscall(libc::SYS_clock_gettime, 0, target) as isize),
				libc::EFAULT
			);
			assert_eq!(
				failed(libc::syscall(libc::SYS_getrandom, target, 8, 0) as isize),
				libc::EFAULT
			);
			assert_eq!(
				failed(libc::syscall(libc::SYS_rt_sigprocmask, 0, 0usize, target, 8) as isize),
				libc::EFAULT
			);
		}
		assert_eq!(libc::mprotect(split, PAGE, libc::PROT_NONE), 0);
		assert_eq!(
			failed(libc::syscall(libc::SYS_nanosleep, split, 0usize) as isize),
			libc::EFAULT
		);
		assert_eq!(
			failed(libc::syscall(libc::SYS_rt_sigprocmask, 0, split, 0usize, 8) as isize),
			libc::EFAULT
		);
		assert_eq!(
			failed(libc::syscall(libc::SYS_readlink, path, pages, 8) as isize),
			libc::EFAULT
		);
		let argv = [path, std::ptr::null_mut()];
		assert_eq!(
			failed(libc::syscall(libc::SYS_execve, c"/proc/self/exe".as_ptr(), argv.as_ptr(), 0usize) as isize),
			libc::EFAULT
		);
		assert_eq!(libc::munmap(pages, 2 * PAGE), 0);

		let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
		socket.connect(socket.local_addr().unwrap()).unwrap();
		let mut hdr: libc::msghdr = std::mem::zeroed();
		let mut control = libc::cmsghdr {
			cmsg_level: libc::SOL_UDP,
			cmsg_type: libc::UDP_SEGMENT,
			cmsg_len: 0,
		};
		hdr.msg_controllen = size_of::<libc::cmsghdr>();
		// Even an exact header leaves UDP_SEGMENT without its u16 payload.
		for len in [0, hdr.msg_controllen - 1, hdr.msg_controllen, hdr.msg_controllen + 1] {
			control.cmsg_len = len;
			hdr.msg_control = (&raw mut control).cast();
			assert_eq!(failed(libc::sendmsg(socket.as_raw_fd(), &hdr, 0)), libc::EINVAL);
		}
	}
}
